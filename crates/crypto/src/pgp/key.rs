//! Creating, importing, describing and exporting keys.

use super::armor;
use super::packets::{self, Keys, tag};
use super::policy::{self, Budget, Part, Subkey, View};
use crate::text;
use pgp::composed::{
    ArmorOptions, KeyType, PublicOrSecret, SignedKeyDetails, SignedPublicKey, SignedPublicSubKey,
    SignedSecretKey, SignedSecretSubKey,
};
use pgp::crypto::ecc_curve::ECCCurve;
use pgp::crypto::hash::HashAlgorithm;
use pgp::crypto::public_key::PublicKeyAlgorithm;
use pgp::crypto::sym::SymmetricKeyAlgorithm;
use pgp::packet::{
    self, Features, KeyFlags, RevocationCode, Signature, SignatureConfig, SignatureType, Subpacket,
    SubpacketData, UserId,
};
use pgp::ser::Serialize as _;
use pgp::types::{
    CompressionAlgorithm, ExpirationDuration, KeyDetails, KeyVersion, Password, PublicParams,
    S2kParams, SecretParams, SignedUser, SigningKey, StringToKey, Tag,
};
use pr_types::api::{CryptoScheme, Key, KeySource, KeyTrust};
use pr_types::{Error, ErrorKind, Result, Timestamp};
use rand::Rng as _;
use secrecy::{ExposeSecret, SecretString};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt;
use std::hash::Hash;
use std::io::{self, Read as _};
use std::mem;
use std::num::NonZero;
use zeroize::Zeroizing;

/// Longest text or binary accepted as keys.
const MAX_INPUT: usize = 16 << 20;
/// Most keys accepted at once. Whole key rings have hundreds.
const MAX_KEYS: usize = 2000;
/// Most user ids, subkeys, and signatures on each, kept per key. The newest signatures are kept.
const MAX_PARTS: usize = 64;
const MAX_SIGNATURES: usize = 32;

/// Signatures checked per file. A thousand people have some ten thousand.
const MAX_CHECKS: u64 = 50_000;

/// Highest memory cost of a password-protected key that is still opened (2^20 KiB = 1 GiB).
const MAX_ARGON2_EXPONENT: u8 = 20;
/// Data to hash and memory to fill for the passwords in one file, in KiB. Takes about ten seconds.
/// GnuPG uses 62 MiB for each part of a key.
const MAX_PASSWORD_WORK: u64 = 16 << 20;

/// Someone's public key: a primary key that signs, their user ids, and usually a subkey to encrypt
/// to.
#[derive(Clone)]
pub struct PublicKey {
    pub(super) cert: SignedPublicKey,
}

/// A private key of the user, ready for use. It has no password any more: protect
/// [`to_bytes`](Self::to_bytes) with a [`Sealer`](crate::vault::Sealer) when storing it.
///
/// Memory is wiped when the key is dropped.
#[derive(Clone)]
pub struct SecretKey {
    pub(super) key: SignedSecretKey,
    public: PublicKey,
}

/// What [`import`] found.
#[derive(Debug, Default)]
pub struct Import {
    /// Keys of other people.
    pub public: Vec<PublicKey>,
    /// Keys with their private part, which are therefore the user's own.
    ///
    /// One key can be here several times: a file can hold it as it was before and after a subkey was added, or with
    /// and without the main key. None of them may get lost, because mail can be encrypted to any part.
    pub secret: Vec<SecretKey>,
    /// Number of keys and private subkeys left out because they are damaged or of a kind that Postrider cannot use.
    pub skipped: usize,
}

/// Why the owner withdraws a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RevocationReason {
    /// Someone else may have the private key. Everything it ever signed becomes doubtful.
    Compromised,
    /// The owner has a new key. What was signed before stays valid.
    Replaced,
    /// The owner no longer uses OpenPGP. What was signed before stays valid.
    Retired,
}

const UNREADABLE: &str = "The key is damaged or of a kind that Postrider cannot use.";

/// Reads all keys from armored text, which may contain several blocks and other text, or from
/// binary data.
///
/// Private keys need the password they are protected with. A missing or wrong one is reported as
/// [`ErrorKind::Auth`](pr_types::ErrorKind::Auth), so that the user can be asked. Parts of a
/// private key that are not in the file, because the owner keeps the primary key elsewhere or on a
/// smart card, are left out: what is there still works.
///
/// Public keys are reduced to what their owner signed. Certifications by others, photos and
/// anything with a wrong signature are dropped, so a key bloated by a third party stays small.
pub fn import(data: &[u8], password: Option<&SecretString>) -> Result<Import> {
    import_within(data, password, MAX_CHECKS)
}

/// Like [`import`], but gives up if more than `checks` signatures have to be checked. For keys that
/// arrive without anybody having asked for them.
pub(crate) fn import_within(
    data: &[u8],
    password: Option<&SecretString>,
    checks: u64,
) -> Result<Import> {
    if data.len() > MAX_INPUT {
        return Err(Error::invalid("The key file is too large."));
    }
    let mut reading = Reading {
        password,
        checks: Budget::new(checks),
        work: Budget::new(MAX_PASSWORD_WORK),
        locked: None,
        problem: None,
        found: Import::default(),
    };
    let mut any = packets::is_binary(data);
    if any {
        reading.binary(data)?;
    } else {
        let mut rest = data;
        while let Some(block) = armor::find(rest) {
            let block = block.map_err(|_| {
                Error::invalid("The key is incomplete: its last lines are missing.")
            })?;
            if matches!(block.kind, armor::Kind::PublicKey | armor::Kind::PrivateKey) {
                any = true;
                let mut binary = Zeroizing::new(Vec::with_capacity(block.body.len() / 4 * 3 + 3));
                armor::Decoder::new(block.body)
                    .read_to_end(&mut binary)
                    .map_err(|_| Error::invalid("The key is damaged and cannot be read."))?;
                reading.binary(&binary)?;
            }
            rest = rest.get(block.end..).unwrap_or_default();
        }
        if !any && armor::may_be_binary(data) {
            any = true;
            reading.binary(data)?;
        }
    }
    let Reading {
        locked,
        problem,
        found,
        ..
    } = reading;
    let tried = password.is_some_and(|p| !p.expose_secret().is_empty());
    match locked {
        // A password problem has to surface in any case: the user can solve it.
        Some(_) if tried && !found.secret.is_empty() => Err(Error::auth(
            "The password opens only some of the private keys in the file.",
        )),
        Some(e) => Err(e),
        None if !found.public.is_empty() || !found.secret.is_empty() => Ok(found),
        None => Err(problem.unwrap_or_else(|| {
            Error::invalid(if any {
                UNREADABLE
            } else {
                "No OpenPGP key was found."
            })
        })),
    }
}

/// A file while it is being read.
struct Reading<'a> {
    password: Option<&'a SecretString>,
    /// Signatures to check.
    checks: Budget,
    /// For opening private keys.
    work: Budget,
    /// The first private key that needs another password.
    locked: Option<Error>,
    /// The first key that cannot be used.
    problem: Option<Error>,
    found: Import,
}

impl Reading<'_> {
    fn binary(&mut self, data: &[u8]) -> Result<()> {
        for key in Keys::of(data) {
            if self.found.public.len() + self.found.secret.len() >= MAX_KEYS {
                return Err(Error::invalid(format!(
                    "The file has more than {MAX_KEYS} keys."
                )));
            }
            let key = key.map_err(|_| Error::invalid(UNREADABLE));
            let result = key.and_then(|key| self.add(&key));
            if self.checks.is_overdrawn() {
                return Err(Error::invalid(
                    "The keys have more signatures than Postrider can check at once.",
                ));
            }
            if self.work.is_overdrawn() {
                return Err(Error::unsupported(
                    "The private keys are protected in a way that takes too long to open.",
                ));
            }
            // One key of an unknown kind must not keep the others from being imported.
            if let Err(e) = result {
                let slot = if e.kind == ErrorKind::Auth {
                    &mut self.locked
                } else {
                    self.found.skipped += 1;
                    &mut self.problem
                };
                slot.get_or_insert(e);
            }
        }
        Ok(())
    }

    /// One key with everything that belongs to it.
    fn add(&mut self, key: &[u8]) -> Result<()> {
        let (key, unknown) = without_unknown_parts(key).map_err(|_| Error::invalid(UNREADABLE))?;
        self.found.skipped += unknown;
        let mut found = PublicOrSecret::from_bytes_many(&key[..])
            .into_iter()
            .flatten();
        match found.next() {
            Some(Ok(PublicOrSecret::Public(cert))) => self.add_public(cert),
            Some(Ok(PublicOrSecret::Secret(key))) => self.add_secret(key),
            Some(Err(_)) | None => Err(Error::invalid(UNREADABLE)),
        }
    }

    fn add_public(&mut self, cert: SignedPublicKey) -> Result<()> {
        let key = PublicKey::reduced(cert, &self.checks)?;
        let print = key.fingerprint();
        let mut known = self.found.public.iter_mut();
        match known.find(|k| k.fingerprint() == print) {
            Some(known) => *known = known.merged(&key, &self.checks)?,
            None => self.found.public.push(key),
        }
        Ok(())
    }

    fn add_secret(&mut self, key: SignedSecretKey) -> Result<()> {
        let key = SecretKey::unlocked(key, self.password, &self.work)?;
        let bytes = key.to_bytes()?;
        for known in &self.found.secret {
            if known.fingerprint() == key.fingerprint() && *known.to_bytes()? == *bytes {
                return Ok(());
            }
        }
        self.found.secret.push(key);
        Ok(())
    }
}

/// Leaves out private subkeys that nothing can be computed with here, and says how many. For one of them rPGP would
/// refuse the whole key.
fn without_unknown_parts(key: &[u8]) -> io::Result<(Zeroizing<Vec<u8>>, usize)> {
    // Enough room from the start, because growing would leave copies behind.
    let mut known = Zeroizing::new(Vec::with_capacity(key.len()));
    let (mut left_out, mut leaving_out) = (0, false);
    let mut rest = key;
    while let Some(raw) = packets::cut(&mut rest)? {
        match raw.header.tag {
            tag::SECRET_SUBKEY => {
                let header = raw.header.for_rpgp()?;
                let subkey = packet::SecretSubkey::try_from_reader(header, raw.body);
                leaving_out =
                    !subkey.is_ok_and(|k| policy::is_private_use_possible(k.public_params()));
                left_out += usize::from(leaving_out);
            }
            // It belongs to the subkey before it.
            tag::SIGNATURE => {}
            _ => leaving_out = false,
        }
        if !leaving_out {
            known.extend_from_slice(raw.whole);
        }
    }
    Ok((known, left_out))
}

impl PublicKey {
    /// Reads one key as written by [`to_bytes`](Self::to_bytes), or armored.
    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        let mut found = import(data, None)?;
        match (
            found.public.pop(),
            found.public.is_empty() && found.secret.is_empty(),
        ) {
            (Some(key), true) => Ok(key),
            _ => Err(Error::invalid("Expected exactly one public key.")),
        }
    }

    /// Checked here once, so that writing the key cannot fail later.
    fn new(cert: SignedPublicKey) -> Result<Self> {
        cert.to_bytes().map_err(internal)?;
        Ok(Self { cert })
    }

    /// Drops everything the owner of the key did not sign.
    fn reduced(mut cert: SignedPublicKey, checks: &Budget) -> Result<Self> {
        let primary = cert.primary_key.clone();
        if primary.version() != KeyVersion::V4 && primary.version() != KeyVersion::V6 {
            return Err(Error::unsupported(
                "The key uses an outdated or unknown format.",
            ));
        }
        if !policy::is_checkable(primary.public_params()) {
            return Err(Error::unsupported(
                "The key is of a kind that Postrider cannot use.",
            ));
        }
        type Check<'a> = &'a dyn Fn(&Signature) -> pgp::errors::Result<()>;
        let own = |sigs: &mut Vec<Signature>, check: Check<'_>| {
            sigs.retain(|s| policy::is_by(s, &primary));
            sigs.sort_by_cached_key(policy::importance);
            sigs.truncate(4 * MAX_SIGNATURES);
            let all = mem::take(sigs);
            join(sigs, all);
            sigs.retain(|s| checks.verify(&primary, s, check));
            sigs.truncate(MAX_SIGNATURES);
        };
        let details = &mut cert.details;
        own(&mut details.revocation_signatures, &|s| {
            s.verify_key(&primary)
        });
        own(&mut details.direct_signatures, &|s| s.verify_key(&primary));
        cert.details.user_attributes.clear();
        // A key can have a part twice, and a revocation has to reach all of it.
        gather(
            &mut cert.details.users,
            |u| u.id.id().to_vec(),
            |u| &mut u.signatures,
        );
        gather(
            &mut cert.public_subkeys,
            |s| s.key.fingerprint(),
            |s| &mut s.signatures,
        );
        cert.details.users.truncate(4 * MAX_PARTS);
        for user in &mut cert.details.users {
            own(&mut user.signatures, &|s| {
                s.verify_certification(&primary, Tag::UserId, &user.id)
            });
        }
        cert.details.users.retain(|u| !u.signatures.is_empty());
        cert.details.users.truncate(MAX_PARTS);
        cert.public_subkeys.truncate(4 * MAX_PARTS);
        for sub in &mut cert.public_subkeys {
            own(&mut sub.signatures, &|s| {
                s.verify_subkey_binding(&primary, &sub.key)
            });
            for sig in &mut sub.signatures {
                let consent = sig.embedded_signature();
                let genuine = consent.is_none_or(|back| {
                    !policy::is_checkable(sub.key.public_params())
                        || checks.verify(&sub.key, back, |back| {
                            back.verify_primary_key_binding(&sub.key, &primary)
                        })
                });
                if !genuine {
                    drop_consent(sig);
                }
            }
        }
        cert.public_subkeys.retain(|s| !s.signatures.is_empty());
        cert.public_subkeys.truncate(MAX_PARTS);
        let signed = cert
            .details
            .direct_signatures
            .iter()
            .chain(&cert.details.revocation_signatures)
            .next();
        if cert.details.users.is_empty() && signed.is_none() {
            return Err(Error::invalid(
                "The key is not signed by its owner and cannot be trusted.",
            ));
        }
        Self::new(cert)
    }

    /// The key in binary form, for storing.
    pub fn to_bytes(&self) -> Vec<u8> {
        self.cert.to_bytes().unwrap_or_default()
    }

    /// The key as text to give to others.
    pub fn to_armored(&self) -> Result<String> {
        self.cert
            .to_armored_string(ArmorOptions::default())
            .map_err(internal)
    }

    /// Upper-case hexadecimal, without spaces.
    pub fn fingerprint(&self) -> String {
        text::hex(self.cert.primary_key.fingerprint().as_bytes())
    }

    /// Key ids of the primary key and all subkeys, as 16 upper-case hexadecimal digits.
    ///
    /// Signatures name the subkey that made them, so a store needs an index from these to the
    /// fingerprint to answer [`Context::public`](super::Context::public).
    pub fn key_ids(&self) -> Vec<String> {
        let subkeys = self.cert.public_subkeys.iter().map(|s| key_id(&s.key));
        std::iter::once(key_id(&self.cert.primary_key))
            .chain(subkeys)
            .collect()
    }

    /// The key as the UI shows it.
    ///
    /// Lists only user ids that the owner of the key signed. That does not mean that they are true:
    /// anyone can create a key for any address. The caller fills in `private` and `in_use`.
    pub fn describe(&self, trust: KeyTrust, source: KeySource, now: Timestamp) -> Key {
        let view = self.view(now);
        let mut emails: Vec<String> = Vec::new();
        for email in view.shown_users().filter_map(|u| u.email.as_ref()) {
            if !emails.contains(email) {
                emails.push(email.clone());
            }
        }
        Key {
            scheme: CryptoScheme::OpenPgp,
            fingerprint: self.fingerprint(),
            user_ids: view.shown_users().map(|u| u.text.clone()).collect(),
            emails,
            private: false,
            created: self.cert.primary_key.created_at().as_secs().into(),
            expires: view.useful_until(),
            revoked: view.revoked.is_some(),
            algorithm: view.algorithm(),
            trust,
            source,
            issuer: None,
            issuer_trusted: None,
            in_use: false,
        }
    }

    /// Whether the key claims to belong to `email` and has not withdrawn that.
    pub fn has_email(&self, email: &str, now: Timestamp) -> bool {
        text::canonical_email(email).is_some_and(|email| self.view(now).has_email(&email))
    }

    /// Why nothing can be encrypted to this key, as a sentence for the user. `None` if all is well.
    pub fn encryption_problem(&self, now: Timestamp) -> Option<String> {
        self.view(now)
            .encryption_key(now)
            .err()
            .map(|e| sentence(&e))
    }

    /// Combines two versions of the same key. Nothing the owner ever stated is lost, above all not
    /// a revocation.
    pub fn merge(&self, other: &Self) -> Result<Self> {
        self.merged(other, &Budget::new(MAX_CHECKS))
    }

    fn merged(&self, other: &Self, checks: &Budget) -> Result<Self> {
        if self.cert.primary_key.fingerprint() != other.cert.primary_key.fingerprint() {
            return Err(Error::invalid(
                "Only versions of the same key can be merged.",
            ));
        }
        let mut cert = self.cert.clone();
        let other = other.cert.clone();
        join(
            &mut cert.details.revocation_signatures,
            other.details.revocation_signatures,
        );
        join(
            &mut cert.details.direct_signatures,
            other.details.direct_signatures,
        );
        for user in other.details.users {
            match cert
                .details
                .users
                .iter_mut()
                .find(|u| u.id.id() == user.id.id())
            {
                Some(known) => join(&mut known.signatures, user.signatures),
                None => cert.details.users.push(user),
            }
        }
        for sub in other.public_subkeys {
            match cert
                .public_subkeys
                .iter_mut()
                .find(|s| s.key.fingerprint() == sub.key.fingerprint())
            {
                Some(known) => join(&mut known.signatures, sub.signatures),
                None => cert.public_subkeys.push(sub),
            }
        }
        Self::reduced(cert, checks)
    }

    /// The least that lets someone encrypt to `email` and check signatures: the primary key, one
    /// user id, and the subkeys in use, each with its newest signature. Autocrypt sends this along
    /// with every message, so size matters.
    pub fn minimal(&self, email: &str, now: Timestamp) -> Result<Self> {
        let email = text::canonical_email(email);
        let view = self.view(now);
        let user = view
            .users
            .iter()
            .find(|u| u.revoked.is_none() && u.email.is_some() && u.email == email);
        let user =
            user.ok_or_else(|| Error::invalid("The key has no user id with this address."))?;
        let encryption = match view.encryption_key(now) {
            Ok(Part::Subkey(k)) => Some(k.fingerprint()),
            Ok(Part::Primary(_)) => None,
            Err(e) => return Err(Error::crypto(sentence(&e))),
        };
        let id = view
            .cert
            .details
            .users
            .get(user.index)
            .map(|u| u.id.clone());
        let is_v6 = self.cert.primary_key.version() == KeyVersion::V6;
        let direct = view
            .direct
            .filter(|s| is_v6 || s.key_expiration_time().is_some());
        let details = SignedKeyDetails {
            revocation_signatures: Vec::new(),
            direct_signatures: direct.cloned().into_iter().collect(),
            users: id
                .map(|id| SignedUser {
                    id,
                    signatures: vec![user.binding.clone()],
                })
                .into_iter()
                .collect(),
            user_attributes: Vec::new(),
        };
        let wanted = view.subkeys.iter().filter(|s| {
            let current = s.revoked.is_none() && s.expires.is_none_or(|e| e > now);
            Some(s.key.fingerprint()) == encryption || (s.can_sign && current)
        });
        let subkeys = wanted.map(|s| SignedPublicSubKey {
            key: s.key.clone(),
            signatures: vec![s.binding.clone()],
        });
        let public_subkeys = subkeys.collect();
        Self::new(SignedPublicKey {
            primary_key: self.cert.primary_key.clone(),
            details,
            public_subkeys,
        })
    }

    pub(super) fn view(&self, now: Timestamp) -> View<'_> {
        View::new(&self.cert, now)
    }

    /// Keeps only the user ids with the given address.
    pub(crate) fn only_email(&self, email: &str, now: Timestamp) -> Option<Self> {
        let email = text::canonical_email(email)?;
        let view = self.view(now);
        let wanted: Vec<usize> = view
            .users
            .iter()
            .filter(|u| u.email.as_deref() == Some(&email))
            .map(|u| u.index)
            .collect();
        let mut cert = self.cert.clone();
        let mut index = 0;
        cert.details.users.retain(|_| {
            index += 1;
            wanted.contains(&(index - 1))
        });
        if cert.details.users.is_empty() {
            return None;
        }
        Self::new(cert).ok()
    }
}

impl SecretKey {
    /// Creates a key for one address.
    ///
    /// The format is the one that works everywhere today: version 4 with an Ed25519 key for signing
    /// and a Curve25519 subkey for encryption, using the algorithm numbers from before RFC 9580.
    /// GnuPG up to 2.4, which most distributions ship, understands neither version 6 keys nor the
    /// new numbers, while every current implementation reads these. The mathematics are the same.
    ///
    /// `expires` applies to the whole key and can be moved later with
    /// [`set_expiry`](Self::set_expiry).
    pub fn generate(
        name: Option<&str>,
        email: &str,
        expires: Option<Timestamp>,
        now: Timestamp,
    ) -> Result<Self> {
        let user = user_id(name, email)?;
        let created = time(now)?;
        let mut rng = rand::rng();
        let (public, secret) = KeyType::Ed25519Legacy
            .generate(&mut rng)
            .map_err(internal)?;
        let public = packet::PublicKey::new(
            KeyVersion::V4,
            PublicKeyAlgorithm::EdDSALegacy,
            created,
            None,
            public,
        )
        .map_err(internal)?;
        let primary = packet::SecretKey::new(public, secret).map_err(internal)?;

        let (public, secret) = KeyType::ECDH(ECCCurve::Curve25519Legacy)
            .generate(&mut rng)
            .map_err(internal)?;
        let public = packet::PublicSubkey::new(
            KeyVersion::V4,
            PublicKeyAlgorithm::ECDH,
            created,
            None,
            public,
        )
        .map_err(internal)?;
        let subkey = packet::SecretSubkey::new(public, secret).map_err(internal)?;

        let mut flags = KeyFlags::default();
        flags.set_certify(true);
        flags.set_sign(true);
        let mut packets = vec![SubpacketData::IsPrimary(true)];
        packets.extend(abilities(flags));
        let id = UserId::from_str(Default::default(), &user).map_err(internal)?;
        let config = statement(
            &primary,
            SignatureType::CertPositive,
            now,
            expiry(expires, &primary)?,
            packets,
        )?;
        let signature = config
            .sign_certification(
                &primary,
                primary.public_key(),
                &Password::empty(),
                Tag::UserId,
                &id,
            )
            .map_err(internal)?;
        let user = SignedUser {
            id,
            signatures: vec![signature],
        };

        let mut flags = KeyFlags::default();
        flags.set_encrypt_comms(true);
        flags.set_encrypt_storage(true);
        let packets = vec![SubpacketData::KeyFlags(flags)];
        let config = statement(
            &primary,
            SignatureType::SubkeyBinding,
            now,
            expiry(expires, &subkey)?,
            packets,
        )?;
        let signature = config
            .sign_subkey_binding(
                &primary,
                primary.public_key(),
                &Password::empty(),
                subkey.public_key(),
            )
            .map_err(internal)?;

        let details = SignedKeyDetails {
            revocation_signatures: Vec::new(),
            direct_signatures: Vec::new(),
            users: vec![user],
            user_attributes: Vec::new(),
        };
        let subkeys = vec![SignedSecretSubKey {
            key: subkey,
            signatures: vec![signature],
        }];
        Self::new(SignedSecretKey {
            primary_key: primary,
            details,
            public_subkeys: Vec::new(),
            secret_subkeys: subkeys,
        })
    }

    fn new(key: SignedSecretKey) -> Result<Self> {
        if ![KeyVersion::V4, KeyVersion::V6].contains(&key.primary_key.version()) {
            return Err(Error::unsupported(
                "The key uses an outdated or unknown format.",
            ));
        }
        let public = PublicKey::new(key.to_public_key())?;
        Ok(Self { key, public })
    }

    /// Removes the password from every part that is present.
    fn unlocked(
        mut key: SignedSecretKey,
        password: Option<&SecretString>,
        work: &Budget,
    ) -> Result<Self> {
        if key.secret_subkeys.len() > MAX_PARTS || key.details.users.len() > MAX_PARTS {
            return Err(Error::invalid("The key has too many parts."));
        }
        let subkeys = key.secret_subkeys.iter().map(|s| s.key.secret_params());
        let mut locks = std::iter::once(key.primary_key.secret_params())
            .chain(subkeys)
            .map(Lock::of)
            .collect::<Vec<_>>()
            .into_iter();
        if locks.clone().all(|lock| lock == Lock::Absent) {
            return Err(Error::invalid(
                "The file names a private key but does not contain it. It may be on a smart card.",
            ));
        }
        // Counted for all parts together before the first is tried.
        for lock in locks.clone() {
            let affordable = match lock {
                Lock::Password(cost) => cost.is_some_and(|cost| work.spend(cost)),
                Lock::Open | Lock::Absent => true,
            };
            if !affordable {
                return Err(Error::unsupported(
                    "The private key is protected in a way Postrider cannot open.",
                ));
            }
        }
        let password = password
            .map(|p| p.expose_secret())
            .filter(|p| !p.is_empty());
        let mut unlock = |remove: &mut dyn FnMut(&Password) -> pgp::errors::Result<()>| {
            let Some(Lock::Password(_)) = locks.next() else {
                return Ok(());
            };
            let password = password
                .ok_or_else(|| Error::auth("The private key is protected by a password."))?;
            // rPGP cannot tell a wrong password from damaged data, and neither can anyone else: the
            // checksum is inside the encryption. The password is the likelier cause.
            remove(&password.into())
                .map_err(|_| Error::auth("The password of the private key is wrong."))
        };
        unlock(&mut |password| key.primary_key.remove_password(password))?;
        for sub in &mut key.secret_subkeys {
            unlock(&mut |password| sub.key.remove_password(password))?;
        }
        Self::new(key)
    }

    /// Reads one key as written by [`to_bytes`](Self::to_bytes).
    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        let mut found = import(data, None)?;
        match (
            found.secret.pop(),
            found.secret.is_empty() && found.public.is_empty(),
        ) {
            (Some(key), true) => Ok(key),
            _ => Err(Error::invalid("Expected exactly one private key.")),
        }
    }

    /// The key in binary form without password. Only for storing it sealed.
    pub fn to_bytes(&self) -> Result<Zeroizing<Vec<u8>>> {
        // Enough room from the start, because growing would leave copies behind.
        let mut out = Zeroizing::new(Vec::with_capacity(self.key.write_len()));
        self.key.to_writer(&mut *out).map_err(internal)?;
        Ok(out)
    }

    /// The key as text protected by a password, for a backup or another program.
    ///
    /// Uses the strongest protection that GnuPG 2.4 can read: AES-256 with 65 MB of iterated
    /// SHA-256. That is far weaker than Argon2, so the password should be long.
    pub fn to_armored(&self, password: &SecretString) -> Result<String> {
        if password.expose_secret().is_empty() {
            return Err(Error::invalid(
                "Choose a password to protect the exported private key.",
            ));
        }
        let password = Password::from(password.expose_secret());
        let mut rng = rand::rng();
        let mut protection = || {
            let mut iv = [0u8; 16];
            rng.fill_bytes(&mut iv);
            S2kParams::Cfb {
                sym_alg: SymmetricKeyAlgorithm::AES256,
                s2k: StringToKey::new_iterated(&mut rng, HashAlgorithm::Sha256, 255),
                iv: iv.to_vec().into(),
            }
        };
        let mut key = self.key.clone();
        if is_present(key.primary_key.secret_params()) {
            key.primary_key
                .set_password_with_s2k(&password, protection())
                .map_err(internal)?;
        }
        for sub in &mut key.secret_subkeys {
            if is_present(sub.key.secret_params()) {
                sub.key
                    .set_password_with_s2k(&password, protection())
                    .map_err(internal)?;
            }
        }
        key.to_armored_string(ArmorOptions::default())
            .map_err(internal)
    }

    /// The part to give to others.
    pub fn public(&self) -> &PublicKey {
        &self.public
    }

    /// Upper-case hexadecimal, without spaces.
    pub fn fingerprint(&self) -> String {
        self.public.fingerprint()
    }

    /// The key as the UI shows it. Our own keys count as verified.
    pub fn describe(&self, now: Timestamp) -> Key {
        Key {
            private: true,
            ..self
                .public
                .describe(KeyTrust::Verified, KeySource::Own, now)
        }
    }

    /// Why this key cannot sign, as a sentence for the user. `None` if all is well.
    pub fn signing_problem(&self, now: Timestamp) -> Option<String> {
        self.signer(now).err()
    }

    /// Moves the expiry of the key, its user ids and its subkeys. `None` means that it never
    /// expires.
    ///
    /// Others only learn about it when they get the new public key, which Autocrypt sends along
    /// with the next message.
    pub fn set_expiry(&self, expires: Option<Timestamp>, now: Timestamp) -> Result<Self> {
        if expires.is_some_and(|e| e <= now) {
            return Err(Error::invalid("The new expiry date must be in the future."));
        }
        let primary = self.primary()?;
        let view = self.public.view(now);
        if view.revoked.is_some() {
            return Err(Error::crypto(
                "The key was revoked. Create a new one instead.",
            ));
        }
        // Statements have to be newer than those they replace.
        let mut key = self.key.clone();
        for user in view.users.iter().filter(|u| u.revoked.is_none()) {
            let Some(target) = key.details.users.get_mut(user.index) else {
                continue;
            };
            let typ = user.binding.typ().unwrap_or(SignatureType::CertPositive);
            let config = restated(user.binding, primary, typ, now, expiry(expires, primary)?)?;
            let signature = config
                .sign_certification(
                    primary,
                    primary.public_key(),
                    &Password::empty(),
                    Tag::UserId,
                    &target.id,
                )
                .map_err(internal)?;
            replace(&mut target.signatures, user.binding, signature);
        }
        // Without this, programs that look here first would not notice the change.
        if let Some(old) = view.direct {
            let config = restated(
                old,
                primary,
                SignatureType::Key,
                now,
                expiry(expires, primary)?,
            )?;
            let signature = config
                .sign_key(primary, &Password::empty(), primary.public_key())
                .map_err(internal)?;
            replace(&mut key.details.direct_signatures, old, signature);
        }
        for sub in view.subkeys.iter().filter(|s| goes_on(s, &view, now)) {
            let config = restated(
                sub.binding,
                primary,
                SignatureType::SubkeyBinding,
                now,
                expiry(expires, sub.key)?,
            )?;
            let signature = config
                .sign_subkey_binding(primary, primary.public_key(), &Password::empty(), sub.key)
                .map_err(internal)?;
            let id = sub.key.fingerprint();
            let secret = key
                .secret_subkeys
                .iter_mut()
                .filter(|s| s.key.fingerprint() == id)
                .map(|s| &mut s.signatures);
            let public = key
                .public_subkeys
                .iter_mut()
                .filter(|s| s.key.fingerprint() == id)
                .map(|s| &mut s.signatures);
            for signatures in secret.chain(public) {
                replace(signatures, sub.binding, signature.clone());
            }
        }
        Self::new(key)
    }

    /// Withdraws the key for good. The result still decrypts old messages. Its public part has to
    /// be given to everybody who has the key.
    pub fn revoke(&self, reason: RevocationReason, now: Timestamp) -> Result<Self> {
        let primary = self.primary()?;
        let code = match reason {
            RevocationReason::Compromised => RevocationCode::KeyCompromised,
            RevocationReason::Replaced => RevocationCode::KeySuperseded,
            RevocationReason::Retired => RevocationCode::KeyRetired,
        };
        let packets = vec![SubpacketData::RevocationReason(code, Default::default())];
        let config = statement(primary, SignatureType::KeyRevocation, now, None, packets)?;
        let signature = config
            .sign_key(primary, &Password::empty(), primary.public_key())
            .map_err(internal)?;
        let mut key = self.key.clone();
        key.details.revocation_signatures.push(signature);
        Self::new(key)
    }

    /// The primary key, which alone can change the key as a whole.
    fn primary(&self) -> Result<&packet::SecretKey> {
        let primary = &self.key.primary_key;
        if !is_present(primary.secret_params()) {
            return Err(Error::crypto(
                "The main private key is not on this computer, so the key cannot be changed here.",
            ));
        }
        Ok(primary)
    }
}

/// What stands between us and one part of a private key.
#[derive(Clone, Copy, PartialEq)]
enum Lock {
    Open,
    /// The part is not in the file, which is what GnuPG writes if it is on a smart card.
    Absent,
    /// With the work it takes to try a password, in KiB to hash or to fill. `None` if it is of an
    /// unknown kind or takes too much memory.
    Password(Option<u64>),
}

impl Lock {
    fn of(params: &SecretParams) -> Self {
        let SecretParams::Encrypted(encrypted) = params else {
            return Self::Open;
        };
        let s2k = match encrypted.string_to_key_params() {
            S2kParams::Cfb { s2k, .. }
            | S2kParams::MalleableCfb { s2k, .. }
            | S2kParams::Aead { s2k, .. } => s2k,
            S2kParams::LegacyCfb { .. } | S2kParams::Unprotected => return Self::Password(Some(1)),
        };
        Self::Password(match s2k {
            StringToKey::Private { .. } => return Self::Absent,
            StringToKey::Simple { .. } | StringToKey::Salted { .. } => Some(1),
            // The count stands for (16 + low bits) << (high bits + 6) bytes.
            StringToKey::IteratedAndSalted { count, .. } => {
                Some((16 + u64::from(count & 15)) << (count >> 4) >> 4)
            }
            StringToKey::Argon2 { t, m_enc, .. } if *m_enc <= MAX_ARGON2_EXPONENT => {
                Some(u64::from(*t) << m_enc)
            }
            _ => None,
        })
    }
}

impl fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PublicKey({})", self.fingerprint())
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SecretKey({})", self.fingerprint())
    }
}

/// Whether this part of a private key is here and unlocked.
pub(super) fn is_present(params: &SecretParams) -> bool {
    matches!(params, SecretParams::Plain(_))
}

pub(super) fn key_id(key: &(impl KeyDetails + ?Sized)) -> String {
    text::hex(key.legacy_key_id().as_ref())
}

/// `Name <address>`, the form every other program expects.
fn user_id(name: Option<&str>, email: &str) -> Result<String> {
    let email = email.trim();
    if text::canonical_email(email).is_none() {
        return Err(Error::invalid("A key needs a valid email address."));
    }
    // Brackets in the name would let it pose as another address.
    let name = text::display(name.unwrap_or_default()).replace(['<', '>', '"'], "");
    Ok(match name.trim() {
        "" => format!("<{email}>"),
        name => format!("{name} <{email}>"),
    })
}

pub(super) fn time(at: Timestamp) -> Result<pgp::types::Timestamp> {
    u32::try_from(at)
        .map(pgp::types::Timestamp::from_secs)
        .map_err(|_| {
            Error::invalid("The date is outside the range OpenPGP can express (1970 to 2106).")
        })
}

fn expiry(at: Option<Timestamp>, key: &impl KeyDetails) -> Result<Option<ExpirationDuration>> {
    let Some(at) = at else { return Ok(None) };
    let duration = u32::try_from(at.saturating_sub(key.created_at().as_secs().into()))
        .ok()
        .and_then(NonZero::new);
    let duration = duration.ok_or_else(|| {
        Error::invalid("The expiry date is before the key was created or too far away.")
    })?;
    Ok(Some(ExpirationDuration::Expiring { duration }))
}

/// The hash to sign with: as strong as the key, and accepted by it.
pub(super) fn hash_for(key: &(impl KeyDetails + ?Sized)) -> HashAlgorithm {
    match key.public_params() {
        PublicParams::ECDSA(p) => match p.curve() {
            ECCCurve::P384 | ECCCurve::BrainpoolP384r1 => HashAlgorithm::Sha384,
            ECCCurve::P521 | ECCCurve::BrainpoolP512r1 => HashAlgorithm::Sha512,
            _ => HashAlgorithm::Sha256,
        },
        PublicParams::DSA(_) => HashAlgorithm::Sha256,
        _ => HashAlgorithm::Sha512,
    }
}

/// An empty signature by `key` with a date and its issuer.
pub(super) fn signature_by(
    key: &(impl SigningKey + ?Sized),
    typ: SignatureType,
    now: Timestamp,
    packets: impl IntoIterator<Item = SubpacketData>,
) -> Result<SignatureConfig> {
    let hash = hash_for(key);
    let mut config = match key.version() {
        KeyVersion::V6 => {
            SignatureConfig::v6(&mut rand::rng(), typ, key.algorithm(), hash).map_err(internal)?
        }
        _ => SignatureConfig::v4(typ, key.algorithm(), hash),
    };
    let fixed = [
        SubpacketData::IssuerFingerprint(key.fingerprint()),
        SubpacketData::SignatureCreationTime(time(now)?),
    ];
    for data in fixed.into_iter().chain(packets) {
        config
            .hashed_subpackets
            .push(Subpacket::regular(data).map_err(internal)?);
    }
    if key.version() != KeyVersion::V6 {
        // Old programs look for this one only.
        let id = Subpacket::regular(SubpacketData::IssuerKeyId(key.legacy_key_id()))
            .map_err(internal)?;
        config.unhashed_subpackets.push(id);
    }
    Ok(config)
}

/// A statement by the primary key about itself or one of its parts.
fn statement(
    primary: &packet::SecretKey,
    typ: SignatureType,
    now: Timestamp,
    expires: Option<ExpirationDuration>,
    packets: Vec<SubpacketData>,
) -> Result<SignatureConfig> {
    signature_by(
        primary,
        typ,
        now,
        packets
            .into_iter()
            .chain(expires.map(SubpacketData::KeyExpirationTime)),
    )
}

/// Repeats what `old` says with a new date and expiry.
fn restated(
    old: &Signature,
    primary: &packet::SecretKey,
    typ: SignatureType,
    now: Timestamp,
    expires: Option<ExpirationDuration>,
) -> Result<SignatureConfig> {
    let kept = |data: &SubpacketData| {
        !matches!(
            data,
            SubpacketData::SignatureCreationTime(_)
                | SubpacketData::SignatureExpirationTime(_)
                | SubpacketData::KeyExpirationTime(_)
                | SubpacketData::IssuerKeyId(_)
                | SubpacketData::IssuerFingerprint(_)
                | SubpacketData::EmbeddedSignature(_)
        )
    };
    let hashed = old.config().into_iter().flat_map(|c| c.hashed_subpackets());
    let mut packets: Vec<_> = hashed
        .map(|p| &p.data)
        .filter(|d| kept(d))
        .cloned()
        .collect();
    // The subkey's own consent to belong to this key does not change.
    packets.extend(
        old.embedded_signature()
            .map(|s| SubpacketData::EmbeddedSignature(Box::new(s.clone()))),
    );
    let made = policy::created(old).map_or(now, |t| now.max(t + 1));
    statement(primary, typ, made, expires, packets)
}

/// Capabilities and preferences of a new key.
fn abilities(flags: KeyFlags) -> Vec<SubpacketData> {
    // Only the encryption that every other program can produce is announced. Announcing the newer
    // one of RFC 9580 gains nothing here, because it is as safe, and GnuPG would not use it.
    let mut features = Features::default();
    features.set_seipd_v1(true);
    use SymmetricKeyAlgorithm as Cipher;
    vec![
        SubpacketData::KeyFlags(flags),
        SubpacketData::Features(features),
        SubpacketData::PreferredSymmetricAlgorithms(
            [Cipher::AES256, Cipher::AES192, Cipher::AES128]
                .into_iter()
                .collect(),
        ),
        SubpacketData::PreferredHashAlgorithms(
            [
                HashAlgorithm::Sha512,
                HashAlgorithm::Sha384,
                HashAlgorithm::Sha256,
            ]
            .into_iter()
            .collect(),
        ),
        SubpacketData::PreferredCompressionAlgorithms(
            [CompressionAlgorithm::ZLIB, CompressionAlgorithm::ZIP]
                .into_iter()
                .collect(),
        ),
    ]
}

/// Whether a subkey is part of the key's future when that gets a new expiry.
///
/// Many people get a new subkey every year and let the old ones run out. Whoever has an old one, on a computer that
/// was given away or a lost card, must not be able to use it again. So a subkey that ran out before the key itself
/// only comes back if nothing else can do its work.
fn goes_on(sub: &Subkey<'_>, view: &View<'_>, now: Timestamp) -> bool {
    let current = |s: &Subkey<'_>| s.expires.is_none_or(|end| end > now);
    if sub.revoked.is_some() || current(sub) || sub.expires == view.expires {
        return sub.revoked.is_none();
    }
    let (signs, encrypts) = view.primary_capabilities();
    let others = |able: fn(&Subkey<'_>) -> bool| {
        let age = |s: &Subkey<'_>| s.key.created_at().as_secs();
        let mut others = view
            .subkeys
            .iter()
            .filter(|s| s.revoked.is_none() && able(s));
        others.any(|s| current(s) || age(s) > age(sub))
    };
    (sub.can_encrypt && !encrypts && !others(|s| s.can_encrypt))
        || (sub.can_sign && !signs && !others(|s| s.can_sign))
}

fn replace(signatures: &mut Vec<Signature>, old: &Signature, new: Signature) {
    signatures.retain(|s| s != old);
    signatures.push(new);
}

/// Adds the signatures that are not there yet. Compares the signatures proper, because anybody can
/// make a copy look different by changing the part that is not signed.
fn join(into: &mut Vec<Signature>, from: Vec<Signature>) {
    for sig in from {
        let known = into
            .iter_mut()
            .find(|s| s.signature().is_some() && s.signature() == sig.signature());
        match known {
            // The consent of a subkey stands outside of what is signed, so it can have been cut out.
            Some(known) => {
                if known.embedded_signature().is_none() && sig.embedded_signature().is_some() {
                    *known = sig;
                }
            }
            None => into.push(sig),
        }
    }
}

/// Takes out a consent that the subkey did not give. Otherwise it would keep the genuine one from being added when
/// a better copy of the key arrives.
fn drop_consent(sig: &mut Signature) {
    let (Some(config), Some(hash), Some(value)) =
        (sig.config(), sig.signed_hash_value(), sig.signature())
    else {
        return;
    };
    let mut config = config.clone();
    config
        .unhashed_subpackets
        .retain(|p| !matches!(p.data, SubpacketData::EmbeddedSignature(_)));
    // A new packet, because taking it out in place can leave a header with the wrong length, and then nobody can
    // read the key again.
    if let Ok(new) = Signature::from_config(config, hash, value.clone()) {
        *sig = new;
    }
}

/// Puts together what belongs to the same part of a key.
fn gather<T, N: Eq + Hash>(
    parts: &mut Vec<T>,
    name: impl Fn(&T) -> N,
    signatures: impl Fn(&mut T) -> &mut Vec<Signature>,
) {
    let mut places = HashMap::new();
    let mut kept: Vec<T> = Vec::with_capacity(parts.len());
    for mut part in mem::take(parts) {
        match places.entry(name(&part)) {
            Entry::Vacant(place) => {
                place.insert(kept.len());
                kept.push(part);
            }
            Entry::Occupied(place) => {
                if let Some(first) = kept.get_mut(*place.get()) {
                    signatures(first).append(signatures(&mut part));
                }
            }
        }
    }
    *parts = kept;
}

/// Turns a clause such as "the key expired" into a sentence.
pub(super) fn sentence(clause: &str) -> String {
    let mut chars = clause.chars();
    let first = chars
        .next()
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_default();
    format!("{first}{}.", chars.as_str())
}

/// For failures that can only come from a bug here or in rPGP. The details could quote key data.
pub(super) fn internal(_: impl fmt::Display) -> Error {
    Error::internal("OpenPGP failed unexpectedly.")
}
