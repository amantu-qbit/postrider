//! Which parts of a certificate count.
//!
//! An OpenPGP certificate is an append-only bag of packets that anybody can add to. Nothing in it
//! means anything until a signature by the primary key says so. [`View`] does that work: it picks
//! the self-signature in force for the key, each user id and each subkey, checks it, and answers
//! what the key may be used for. rPGP verifies single signatures but has no policy of its own.

use super::ecdsa;
use crate::{CLOCK_SKEW, SHA1_MESSAGES_UNTIL, text};
use pgp::composed::{SignedPublicKey, SignedPublicSubKey};
use pgp::crypto::hash::HashAlgorithm;
use pgp::packet::{
    PublicKey, PublicSubkey, RevocationCode, Signature, SignatureType, SubpacketData,
};
use pgp::types::{
    EcdsaPublicParams, EddsaLegacyPublicParams, ExpirationDuration, KeyDetails, KeyVersion,
    PublicParams, Tag,
};
use pr_types::Timestamp;
use rsa::traits::PublicKeyParts;
use std::cell::Cell;
use std::cmp::Reverse;

/// SHA-1 signatures over keys count up to 2024-01-19, the date Thunderbird uses. Forging older ones
/// would take a collision that rPGP's SHA-1 detects.
const SHA1_KEYS_UNTIL: i64 = 1_705_629_600;

/// Signatures checked whenever a certificate is used. Real ones need one per user id and two per
/// subkey.
const MAX_CHECKS: u64 = 2000;

/// Limits work that anybody can ask for at no cost to themselves, such as checking thousands of
/// signatures that only claim to be by a key.
pub(super) struct Budget(Cell<Option<u64>>);

impl Budget {
    pub fn new(units: u64) -> Self {
        Self(Cell::new(Some(units)))
    }

    /// Whether there was enough left. Once there was not, nothing else is granted either.
    pub fn spend(&self, units: u64) -> bool {
        let left = self.0.get().and_then(|n| n.checked_sub(units));
        self.0.set(left);
        left.is_some()
    }

    /// Runs `check`, which verifies `sig` as one by `key`.
    ///
    /// One unit stands for up to two milliseconds, which is enough for every algorithm but DSA.
    /// With 3072 bits that needs fifty, and the time grows with the third power of the size.
    pub fn verify(
        &self,
        key: &(impl KeyDetails + ?Sized),
        sig: &Signature,
        check: impl FnOnce(&Signature) -> pgp::errors::Result<()>,
    ) -> bool {
        let cost = match key.public_params() {
            PublicParams::DSA(p) => {
                let size = p.key.components().p().bit_width().div_ceil(1024);
                2 * u64::from(size).pow(3)
            }
            _ => 1,
        };
        self.spend(cost) && check(&ecdsa::fitting_packet(sig, key)).is_ok()
    }

    /// Whether something was refused, so that the result is incomplete.
    pub fn is_overdrawn(&self) -> bool {
        self.0.get().is_none()
    }
}

/// What a signature protects, for judging its hash algorithm.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Over {
    Message,
    Key,
}

pub(super) fn hash_is_acceptable(hash: HashAlgorithm, made: i64, over: Over) -> bool {
    use HashAlgorithm as H;
    match hash {
        H::Sha256 | H::Sha384 | H::Sha512 | H::Sha224 | H::Sha3_256 | H::Sha3_512 => true,
        H::Sha1 | H::Ripemd160 => {
            made < match over {
                Over::Message => SHA1_MESSAGES_UNTIL,
                Over::Key => SHA1_KEYS_UNTIL,
            }
        }
        _ => false,
    }
}

/// Whether a signature demands something we do not understand. rPGP refuses unknown critical
/// subpackets, but lets private and notation subpackets through.
pub(super) fn has_unknown_demands(sig: &Signature) -> bool {
    sig.config().is_none_or(|c| {
        c.hashed_subpackets().any(|p| {
            p.is_critical
                && matches!(
                    p.data,
                    SubpacketData::Notation(_)
                        | SubpacketData::Experimental(..)
                        | SubpacketData::Other(..)
                )
        })
    })
}

/// Whether a signature names `key` as its maker, or nobody. Only a hint before the real check.
pub(super) fn is_by(sig: &Signature, key: &(impl KeyDetails + ?Sized)) -> bool {
    let ids = sig.issuer_key_id();
    sig.issuer_fingerprint()
        .iter()
        .all(|f| **f == key.fingerprint())
        && (ids.is_empty() || ids.iter().any(|id| **id == key.legacy_key_id()))
}

pub(super) fn created(sig: &Signature) -> Option<i64> {
    sig.created().map(|t| i64::from(t.as_secs()))
}

/// When the signature itself stops being valid.
pub(super) fn signature_expiry(sig: &Signature) -> Option<i64> {
    match sig.signature_expiration_time()? {
        ExpirationDuration::Expiring { duration } => {
            Some(created(sig)? + i64::from(duration.get()))
        }
        ExpirationDuration::NoExpiration => None,
    }
}

fn key_expiry(sig: &Signature, key: &impl KeyDetails) -> Option<i64> {
    match sig.key_expiration_time()? {
        ExpirationDuration::Expiring { duration } => {
            Some(i64::from(key.created_at().as_secs()) + i64::from(duration.get()))
        }
        ExpirationDuration::NoExpiration => None,
    }
}

/// Why and since when a key or user id no longer counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Revocation {
    pub at: i64,
    /// The key may be in the wrong hands, so older signatures are worthless too. Assumed unless the
    /// owner says that the key was merely replaced or retired.
    pub hard: bool,
}

/// The order in which to keep signatures if there are too many: newest first, but before them those
/// that withdraw a key, the strongest first. Otherwise a thief could bury the revocation of a stolen
/// key under milder ones.
pub(super) fn importance(sig: &Signature) -> impl Ord + use<> {
    let made = created(sig).unwrap_or(0);
    match sig.typ() {
        Some(SignatureType::KeyRevocation | SignatureType::SubkeyRevocation) => {
            (0, !Revocation::from(sig).hard, made)
        }
        _ => (1, false, made.saturating_neg()),
    }
}

impl Revocation {
    fn from(sig: &Signature) -> Self {
        let soft = matches!(
            sig.revocation_reason_code(),
            Some(
                RevocationCode::KeySuperseded
                    | RevocationCode::KeyRetired
                    | RevocationCode::CertUserIdInvalid
            )
        );
        Self {
            at: created(sig).unwrap_or(0),
            hard: !soft,
        }
    }

    /// Whether something done at `time` is affected.
    pub fn covers(self, time: i64) -> bool {
        self.hard || self.at <= time
    }
}

/// A user id that the key owner vouches for.
pub(super) struct User<'a> {
    pub text: String,
    pub email: Option<String>,
    pub revoked: Option<Revocation>,
    pub binding: &'a Signature,
    /// Position in the certificate.
    pub index: usize,
}

/// A subkey that the key owner vouches for. May still be expired or revoked.
pub(super) struct Subkey<'a> {
    pub key: &'a PublicSubkey,
    pub binding: &'a Signature,
    pub can_sign: bool,
    pub can_encrypt: bool,
    pub expires: Option<i64>,
    pub revoked: Option<Revocation>,
}

/// One of the keys in a certificate.
#[derive(Clone, Copy)]
pub(super) enum Part<'a> {
    Primary(&'a PublicKey),
    Subkey(&'a PublicSubkey),
}

/// What a certificate says about itself as of now.
pub(super) struct View<'a> {
    pub cert: &'a SignedPublicKey,
    /// The signature that carries capabilities and preferences of the primary key.
    pub main: Option<&'a Signature>,
    /// The signature on the key itself instead of a user id, if there is one.
    pub direct: Option<&'a Signature>,
    pub expires: Option<i64>,
    pub revoked: Option<Revocation>,
    /// Primary user id first, then newest first. Includes revoked ones.
    pub users: Vec<User<'a>>,
    pub subkeys: Vec<Subkey<'a>>,
}

struct Checker<'a> {
    primary: &'a PublicKey,
    now: i64,
    budget: Budget,
}

impl<'a> Checker<'a> {
    fn plausible(&self, sig: &Signature) -> bool {
        let Some(made) = created(sig) else {
            return false;
        };
        is_by(sig, self.primary)
            && sig
                .hash_alg()
                .is_some_and(|h| hash_is_acceptable(h, made, Over::Key))
            && signature_expiry(sig).is_none_or(|end| end > self.now)
            && !has_unknown_demands(sig)
    }

    /// The newest valid signature of the wanted kind.
    ///
    /// Signatures from the future are only considered if there is nothing else, because then it is
    /// more likely that our clock is wrong.
    fn newest<'s>(
        &self,
        sigs: &'s [Signature],
        wanted: impl Fn(SignatureType) -> bool,
        verify: impl Fn(&Signature) -> pgp::errors::Result<()>,
    ) -> Option<&'s Signature> {
        let mut found: Vec<&Signature> = sigs
            .iter()
            .filter(|s| s.typ().is_some_and(&wanted) && self.plausible(s))
            .collect();
        let limit = self.now + CLOCK_SKEW;
        found.sort_by_key(|s| {
            let made = created(s).unwrap_or(0);
            (made > limit, Reverse(made))
        });
        found
            .into_iter()
            .find(|s| self.budget.verify(self.primary, s, &verify))
    }

    /// What the revocations made at `since` or later amount to.
    fn revocation(
        &self,
        sigs: &[Signature],
        kind: SignatureType,
        since: i64,
        verify: impl Fn(&Signature) -> pgp::errors::Result<()>,
    ) -> Option<Revocation> {
        // A hard revocation counts even next to a newer soft one, so look at all of them. Dates and
        // hash algorithms are no excuse here: when in doubt, the key is revoked.
        let mut result: Option<Revocation> = None;
        for sig in sigs.iter().filter(|s| s.typ() == Some(kind)) {
            let revocation = Revocation::from(sig);
            let matters = revocation.at >= since
                && result.is_none_or(|r| (!r.hard && revocation.hard) || revocation.at < r.at);
            if matters && self.budget.verify(self.primary, sig, &verify) {
                result = Some(match result {
                    Some(r) => Revocation {
                        at: r.at.min(revocation.at),
                        hard: r.hard || revocation.hard,
                    },
                    None => revocation,
                });
            }
        }
        result
    }
}

impl<'a> View<'a> {
    pub fn new(cert: &'a SignedPublicKey, now: Timestamp) -> Self {
        let primary = &cert.primary_key;
        let check = Checker {
            primary,
            now,
            budget: Budget::new(MAX_CHECKS),
        };

        // Revocations first, so that a flood of other signatures cannot use up the budget.
        let revoked = check.revocation(
            &cert.details.revocation_signatures,
            SignatureType::KeyRevocation,
            i64::MIN,
            |s| s.verify_key(primary),
        );

        let direct = check.newest(
            &cert.details.direct_signatures,
            |t| t == SignatureType::Key,
            |s| s.verify_key(primary),
        );

        let mut users: Vec<User<'a>> = Vec::new();
        for (index, user) in cert.details.users.iter().enumerate() {
            let verify = |s: &Signature| s.verify_certification(primary, Tag::UserId, &user.id);
            let Some(binding) = check.newest(&user.signatures, is_certification, verify) else {
                continue;
            };
            let raw = String::from_utf8_lossy(user.id.id());
            let (_, email) = text::split_mailbox(&raw);
            // Unlike a key, a user id can come back: the newer of certification and revocation wins.
            let since = created(binding).unwrap_or(i64::MIN);
            let kind = SignatureType::CertRevocation;
            let revoked = check.revocation(&user.signatures, kind, since, verify);
            if check.budget.is_overdrawn() {
                // It may have been withdrawn, and nobody looked.
                break;
            }
            users.push(User {
                text: text::display(&raw),
                email,
                revoked,
                binding,
                index,
            });
        }
        users.sort_by_key(|u| {
            (
                u.revoked.is_some(),
                !u.binding.is_primary(),
                Reverse(created(u.binding)),
            )
        });

        // The date in a signature on the key itself goes first, and with version 6 there is no other
        // place for it. GnuPG and RNP read it the same way. Sequoia wants both to agree.
        let expiry = |s| key_expiry(s, primary);
        let newest_user = users
            .iter()
            .filter(|u| u.revoked.is_none())
            .map(|u| u.binding)
            .max_by_key(|s| created(s))
            .filter(|_| primary.version() != KeyVersion::V6);
        let expires = direct
            .and_then(expiry)
            .or_else(|| newest_user.and_then(expiry));
        let main = if primary.version() == KeyVersion::V6 {
            direct
        } else {
            users
                .first()
                .filter(|u| u.revoked.is_none())
                .map(|u| u.binding)
                .or(direct)
        };

        let mut view = Self {
            cert,
            main,
            direct,
            expires,
            revoked,
            users,
            subkeys: Vec::new(),
        };
        for sub in &cert.public_subkeys {
            view.subkeys.extend(Self::subkey(&check, sub));
        }
        view
    }

    fn subkey(check: &Checker<'_>, sub: &'a SignedPublicSubKey) -> Option<Subkey<'a>> {
        let primary = check.primary;
        let verify = |s: &Signature| s.verify_subkey_binding(primary, &sub.key);
        let kind = SignatureType::SubkeyRevocation;
        let revoked = check.revocation(&sub.signatures, kind, i64::MIN, verify);
        let binding = check.newest(
            &sub.signatures,
            |t| t == SignatureType::SubkeyBinding,
            verify,
        )?;
        let (sign, encrypt) = capabilities(binding, &sub.key);
        // A signing subkey must agree to belong to this primary key. Otherwise anyone could adopt
        // the signing key of someone else and claim to have written their messages.
        let can_sign = sign
            && binding.embedded_signature().is_some_and(|back| {
                let made = created(back);
                back.hash_alg()
                    .is_some_and(|h| hash_is_acceptable(h, made.unwrap_or(i64::MAX), Over::Key))
                    && check.budget.verify(&sub.key, back, |back| {
                        back.verify_primary_key_binding(&sub.key, primary)
                    })
            });
        let expires = key_expiry(binding, &sub.key);
        Some(Subkey {
            key: &sub.key,
            binding,
            can_sign,
            can_encrypt: encrypt,
            expires,
            revoked,
        })
    }

    /// User ids to show: valid ones, or all if the key has only revoked ones left.
    pub fn shown_users(&self) -> impl Iterator<Item = &User<'a>> {
        let all = self.users.iter().all(|u| u.revoked.is_some());
        self.users
            .iter()
            .filter(move |u| all || u.revoked.is_none())
    }

    /// Whether the key belongs to `email`. Any withdrawal counts, even one that seems to come from
    /// the future because clocks disagree.
    pub fn has_email(&self, email: &str) -> bool {
        self.users
            .iter()
            .any(|u| u.revoked.is_none() && u.email.as_deref() == Some(email))
    }

    /// Whether the key belonged to `email` at `time`.
    pub fn had_email(&self, email: &str, time: i64) -> bool {
        self.users
            .iter()
            .filter(|u| u.revoked.is_none_or(|r| !r.covers(time)))
            .any(|u| u.email.as_deref() == Some(email))
    }

    /// Whether the primary key may sign, and whether it may encrypt.
    pub fn primary_capabilities(&self) -> (bool, bool) {
        let key = &self.cert.primary_key;
        self.main.map_or((false, false), |s| capabilities(s, key))
    }

    /// The key to encrypt to, or why there is none.
    pub fn encryption_key(&self, now: i64) -> Result<Part<'a>, String> {
        if let Some(r) = self.revoked {
            return Err(format!(
                "the key was revoked by its owner on {}",
                text::date(r.at)
            ));
        }
        if let Some(end) = self.expires.filter(|e| *e <= now) {
            return Err(format!("the key expired on {}", text::date(end)));
        }
        let primary = &self.cert.primary_key;
        if let Some(weak) = weakness(primary.public_params()) {
            return Err(format!(
                "the key uses {weak}, which is too weak to protect a message"
            ));
        }
        let mut candidates: Vec<&Subkey<'a>> =
            self.subkeys.iter().filter(|s| s.can_encrypt).collect();
        // The newest, as GnuPG does: people add a subkey when they stop using the old one.
        candidates.sort_by_key(|s| Reverse(s.key.created_at().as_secs()));
        let mut problem = None;
        for s in &candidates {
            match usable(s, now) {
                Ok(()) => return Ok(Part::Subkey(s.key)),
                Err(e) => problem = problem.or(Some(e)),
            }
        }
        if self.primary_capabilities().1 {
            return Ok(Part::Primary(primary));
        }
        Err(problem.unwrap_or_else(|| {
            if self.main.is_none() && self.subkeys.is_empty() {
                "the key is not signed by its owner".into()
            } else {
                "the key can only be used to sign, not to encrypt".into()
            }
        }))
    }

    /// The part of the key that is called `id`, if it may sign messages at all.
    pub fn signer(&self, matches: impl Fn(&dyn KeyDetails) -> bool) -> Option<Signer<'a, '_>> {
        let primary = &self.cert.primary_key;
        if matches(primary) && self.primary_capabilities().0 {
            return Some(Signer {
                part: Part::Primary(primary),
                subkey: None,
            });
        }
        self.subkeys
            .iter()
            .find(|s| s.can_sign && matches(s.key))
            .map(|s| Signer {
                part: Part::Subkey(s.key),
                subkey: Some(s),
            })
    }

    /// Why a signature made at `time` by `signer` does not count, if so.
    pub fn objection(&self, signer: &Signer<'a, '_>, time: i64) -> Option<String> {
        let revoked = [self.revoked, signer.subkey.and_then(|s| s.revoked)];
        if let Some(r) = revoked.into_iter().flatten().find(|r| r.covers(time)) {
            return Some(if r.hard {
                format!(
                    "The key was revoked by its owner on {} and may have been stolen.",
                    text::date(r.at)
                )
            } else {
                format!(
                    "The key was already withdrawn on {} when this was signed.",
                    text::date(r.at)
                )
            });
        }
        let ends = [self.expires, signer.subkey.and_then(|s| s.expires)];
        if let Some(end) = ends.into_iter().flatten().min().filter(|end| *end <= time) {
            return Some(format!(
                "The key had expired on {} when this was signed.",
                text::date(end)
            ));
        }
        let key: &dyn KeyDetails = match signer.part {
            Part::Primary(k) => k,
            Part::Subkey(k) => k,
        };
        if time + CLOCK_SKEW < i64::from(key.created_at().as_secs()) {
            return Some("The signature claims to be older than the key it was made with.".into());
        }
        None
    }

    /// When the key stops being useful: the end of the primary key or of the last part that can
    /// encrypt, whichever is first.
    pub fn useful_until(&self) -> Option<i64> {
        let encrypting = || {
            self.subkeys
                .iter()
                .filter(|s| s.can_encrypt && s.revoked.is_none())
        };
        // `None` sorts before every date but means "never".
        let last = encrypting()
            .map(|s| s.expires.unwrap_or(i64::MAX))
            .max()
            .filter(|e| *e != i64::MAX);
        [self.expires, last].into_iter().flatten().min()
    }

    /// Short description such as `Ed25519, Curve25519`.
    pub fn algorithm(&self) -> String {
        let primary = algorithm_name(self.cert.primary_key.public_params());
        let sub = self
            .subkeys
            .iter()
            .filter(|s| s.can_encrypt && s.revoked.is_none())
            .max_by_key(|s| s.key.created_at().as_secs());
        match sub.map(|s| algorithm_name(s.key.public_params())) {
            Some(sub) if sub != primary => format!("{primary}, {sub}"),
            _ => primary,
        }
    }
}

/// A key that made a signature.
pub(super) struct Signer<'a, 'v> {
    pub part: Part<'a>,
    pub subkey: Option<&'v Subkey<'a>>,
}

fn usable(s: &Subkey<'_>, now: i64) -> Result<(), String> {
    if let Some(r) = s.revoked {
        return Err(format!(
            "the encryption key was revoked by its owner on {}",
            text::date(r.at)
        ));
    }
    if let Some(end) = s.expires.filter(|e| *e <= now) {
        return Err(format!("the encryption key expired on {}", text::date(end)));
    }
    if let Some(weak) = weakness(s.key.public_params()) {
        return Err(format!(
            "the key uses {weak}, which is too weak to protect a message"
        ));
    }
    if !is_implemented(s.key.public_params()) {
        return Err(format!(
            "the key uses {}, which Postrider cannot encrypt to",
            algorithm_name(s.key.public_params())
        ));
    }
    Ok(())
}

fn is_certification(t: SignatureType) -> bool {
    matches!(
        t,
        SignatureType::CertGeneric
            | SignatureType::CertPersona
            | SignatureType::CertCasual
            | SignatureType::CertPositive
    )
}

/// What a self-signature allows the key to do: sign messages, encrypt messages.
fn capabilities(sig: &Signature, key: &impl KeyDetails) -> (bool, bool) {
    let algorithm = key.algorithm();
    let stated = sig.config().and_then(|c| {
        c.hashed_subpackets().find_map(|p| {
            if let SubpacketData::KeyFlags(f) = &p.data {
                Some(f)
            } else {
                None
            }
        })
    });
    match stated {
        Some(f) => (
            f.sign() && algorithm.can_sign(),
            (f.encrypt_comms() || f.encrypt_storage()) && algorithm.can_encrypt(),
        ),
        // Keys from before 2007 say nothing, which allows whatever the algorithm can do.
        None => (algorithm.can_sign(), algorithm.can_encrypt()),
    }
}

/// Names the reason if a key is too weak to protect new messages.
pub(super) fn weakness(params: &PublicParams) -> Option<String> {
    match params {
        PublicParams::RSA(p) if p.key.n().bit_width() < 2048 => Some(algorithm_name(params)),
        PublicParams::DSA(p) if p.key.components().p().bit_width() < 2048 => {
            Some(algorithm_name(params))
        }
        PublicParams::Elgamal(_) => Some(algorithm_name(params)),
        _ => None,
    }
}

/// Whether signatures by such a key can be checked here. rPGP reads more kinds of keys than it can compute with.
pub(super) fn is_checkable(params: &PublicParams) -> bool {
    !matches!(
        params,
        PublicParams::ECDSA(EcdsaPublicParams::Unsupported { .. })
            | PublicParams::EdDSALegacy(EddsaLegacyPublicParams::Unsupported { .. })
            | PublicParams::Unknown { .. }
    )
}

/// Whether something can be signed or decrypted with the private part of such a key.
pub(super) fn is_private_use_possible(params: &PublicParams) -> bool {
    match params {
        PublicParams::ECDH(p) => p.is_supported(),
        _ => is_checkable(params),
    }
}

fn is_implemented(params: &PublicParams) -> bool {
    match params {
        PublicParams::RSA(_) | PublicParams::X25519(_) | PublicParams::X448(_) => true,
        PublicParams::ECDH(p) => p.is_supported(),
        _ => false,
    }
}

pub(super) fn algorithm_name(params: &PublicParams) -> String {
    match params {
        PublicParams::RSA(p) => format!("RSA {}", p.key.n().bit_width()),
        PublicParams::DSA(p) => format!("DSA {}", p.key.components().p().bit_width()),
        PublicParams::Elgamal(_) => "ElGamal".into(),
        PublicParams::ECDSA(p) => format!("ECDSA {}", curve_name(&p.curve())),
        PublicParams::ECDH(p) => match p.curve_params.curve() {
            pgp::crypto::ecc_curve::ECCCurve::Curve25519Legacy => "Curve25519".into(),
            curve => format!("ECDH {}", curve_name(&curve)),
        },
        PublicParams::EdDSALegacy(_) | PublicParams::Ed25519(_) => "Ed25519".into(),
        PublicParams::X25519(_) => "X25519".into(),
        PublicParams::X448(_) => "X448".into(),
        PublicParams::Ed448(_) => "Ed448".into(),
        PublicParams::Unknown { .. } => "an unknown algorithm".into(),
    }
}

fn curve_name(curve: &pgp::crypto::ecc_curve::ECCCurve) -> String {
    curve.name().trim_start_matches("NIST ").to_owned()
}
