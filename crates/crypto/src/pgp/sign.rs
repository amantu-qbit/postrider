//! Making signatures, and finding out what a signature proves.

use super::armor::{self, CrlfWriter};
use super::ecdsa::fitting;
use super::key::{SecretKey, internal, is_present, key_id, signature_by};
use super::packets::{Body, Header, tag};
use super::policy::{self, Over, Part, View};
use super::{Context, PublicKey};
use crate::{CLOCK_SKEW, UNCHECKABLE, Verdict, text};
use pgp::composed::{ArmorOptions, DetachedSignature};
use pgp::crypto::hash::HashAlgorithm;
use pgp::packet::{
    Signature, SignatureConfig, SignatureType, SignatureVersion, SignatureVersionSpecific,
    SubpacketData,
};
use pgp::types::{Fingerprint, KeyDetails, KeyVersion, Password, SigningKey, VerifyingKey as _};
use pr_types::api::{CryptoScheme, KeyTrust, Security, SignatureState};
use pr_types::{Error, Result, Timestamp};
use std::borrow::Cow;
use std::io::{Read as _, Write as _};

/// Most signatures looked at on one message.
pub(super) const MAX_SIGNATURES: usize = 8;
/// Longest single signature packet. Real ones have a few hundred bytes, or some kilobytes if they
/// carry the signer's key along as GnuPG can.
pub(super) const MAX_SIGNATURE_LEN: usize = 256 << 10;

/// A signature to send next to the data it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detached {
    /// ASCII armor with CRLF, the body of the `application/pgp-signature` part.
    pub armored: String,
    /// Value of the `micalg` parameter of `multipart/signed`.
    pub micalg: &'static str,
}

/// Signs `data`, the first part of a `multipart/signed` message (RFC 3156) exactly as it will be
/// transmitted: headers included, CRLF at the end of each line, 7-bit, no trailing white space.
pub fn sign_detached(data: &[u8], key: &SecretKey, now: Timestamp) -> Result<Detached> {
    let signer = key.signer(now).map_err(Error::crypto)?;
    let micalg = match super::key::hash_for(signer) {
        HashAlgorithm::Sha256 => "pgp-sha256",
        HashAlgorithm::Sha384 => "pgp-sha384",
        _ => "pgp-sha512",
    };
    Ok(Detached {
        armored: sign(data, SignatureType::Binary, signer, now)?,
        micalg,
    })
}

/// The armored signature over `data`.
pub(super) fn sign(
    data: &[u8],
    typ: SignatureType,
    signer: &dyn SigningKey,
    now: Timestamp,
) -> Result<String> {
    let mut hasher = signature_by(signer, typ, now, [])?
        .into_hasher()
        .map_err(internal)?;
    hasher.write_all(data).map_err(internal)?;
    let signature = hasher.sign(signer, &Password::empty()).map_err(internal)?;
    let mut out = Vec::new();
    DetachedSignature::new(signature)
        .to_armored_writer(&mut CrlfWriter(&mut out), ArmorOptions::default())
        .map_err(internal)?;
    String::from_utf8(out).map_err(internal)
}

/// Checks a `multipart/signed` message.
///
/// `data` is the first part as it was received, headers included; `signature` is the decoded body
/// of the second part, armored or binary. If line ends were changed to LF by a program in between,
/// the original is tried as well.
pub fn verify_detached(data: &[u8], signature: &[u8], ctx: &Context<'_>) -> Verdict {
    let signatures = match read_signatures(signature) {
        Ok(s) if !s.is_empty() => s,
        _ => return invalid("The signature is damaged and cannot be checked."),
    };
    let check = |sig: &Signature, data: &[u8]| {
        let mut hashing = Hashing::for_signature(sig);
        if let Some(h) = &mut hashing {
            h.update(data);
        }
        judge(sig, hashing, ctx, None)
    };
    let verdicts = signatures.iter().map(|sig| {
        let verdict = check(sig, data);
        if verdict.security.signature != SignatureState::Invalid {
            return verdict;
        }
        match crlf(data) {
            Cow::Borrowed(_) => verdict,
            Cow::Owned(data) => Some(check(sig, &data))
                .filter(|v| v.security.signature != SignatureState::Invalid)
                .unwrap_or(verdict),
        }
    });
    best(verdicts)
}

/// `data` with every line end as CRLF.
pub(crate) fn crlf(data: &[u8]) -> Cow<'_, [u8]> {
    let mut previous = 0;
    let bare = data.iter().any(|&b| {
        let found = b == b'\n' && previous != b'\r';
        previous = b;
        found
    });
    if !bare {
        return Cow::Borrowed(data);
    }
    let mut out = Vec::with_capacity(data.len() + data.len() / 32);
    LineEnds::default().feed(data, |piece| out.extend_from_slice(piece));
    Cow::Owned(out)
}

/// Reads one or more signature packets, armored or binary.
pub(super) fn read_signatures(data: &[u8]) -> std::io::Result<Vec<Signature>> {
    let mut binary = Vec::new();
    let mut src: &[u8] = match armor::form(data) {
        armor::Form::Binary => data,
        armor::Form::Armored(block) => {
            armor::Decoder::new(block.body)
                .take((MAX_SIGNATURES * MAX_SIGNATURE_LEN) as u64)
                .read_to_end(&mut binary)?;
            &binary
        }
        armor::Form::Truncated | armor::Form::Unknown => return Ok(Vec::new()),
    };
    let mut found = Vec::new();
    while let Some(header) = Header::read(&mut src)? {
        if header.is_ignorable() {
            Body::new(&mut src, header).skip()?;
        } else if header.tag == tag::SIGNATURE && found.len() < MAX_SIGNATURES {
            found.push(read_signature(&mut src, header)?);
        } else {
            return Ok(Vec::new());
        }
    }
    Ok(found)
}

/// Reads the signature packet that `header` belongs to.
pub(super) fn read_signature(
    src: &mut dyn std::io::BufRead,
    header: Header,
) -> std::io::Result<Signature> {
    let body = Body::new(src, header).collect(MAX_SIGNATURE_LEN)?;
    Signature::try_from_reader(header.for_rpgp()?, &body[..])
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "malformed signature"))
}

/// Converts line ends to CRLF piece by piece.
#[derive(Default)]
struct LineEnds {
    after_cr: bool,
}

impl LineEnds {
    fn feed(&mut self, data: &[u8], mut emit: impl FnMut(&[u8])) {
        for piece in data.split_inclusive(|&b| b == b'\n') {
            match piece.strip_suffix(b"\n") {
                Some([]) if self.after_cr => emit(b"\n"),
                Some(line) if !line.ends_with(b"\r") => {
                    emit(line);
                    emit(b"\r\n");
                }
                _ => emit(piece),
            }
            self.after_cr = piece.ends_with(b"\r");
        }
    }
}

/// The running hash over the data that one signature covers.
pub(super) struct Hashing {
    hasher: Box<dyn digest::DynDigest + Send>,
    /// Signatures over text ignore how lines end.
    text: Option<LineEnds>,
}

impl Hashing {
    /// `None` if the algorithm is unknown.
    pub fn new(hash: HashAlgorithm, salt: Option<&[u8]>, typ: SignatureType) -> Option<Self> {
        let mut hasher = hash.new_hasher().ok()?;
        if let Some(salt) = salt {
            // Version 6 signatures demand exactly this length, and none for broken algorithms.
            if hash.salt_len() != Some(salt.len()) {
                return None;
            }
            hasher.update(salt);
        }
        Some(Self {
            hasher,
            text: (typ == SignatureType::Text).then(LineEnds::default),
        })
    }

    pub fn for_signature(sig: &Signature) -> Option<Self> {
        let config = sig.config()?;
        Self::new(config.hash_alg, salt(config), config.typ)
    }

    pub fn update(&mut self, data: &[u8]) {
        match &mut self.text {
            Some(ends) => ends.feed(data, |piece| self.hasher.update(piece)),
            None => self.hasher.update(data),
        }
    }

    /// Adds what the signature says about itself and returns the value that was signed.
    fn finish(mut self, config: &SignatureConfig) -> Option<Box<[u8]>> {
        let len = config.hash_signature_data(&mut self.hasher).ok()?;
        self.hasher.update(&config.trailer(len).ok()?);
        Some(self.hasher.finalize())
    }
}

pub(super) fn salt(config: &SignatureConfig) -> Option<&[u8]> {
    match &config.version_specific {
        SignatureVersionSpecific::V6 { salt } => Some(salt),
        _ => None,
    }
}

/// Finds out what a signature proves, given the hash over the data.
///
/// `recipients` are the keys that could decrypt the message, if it was encrypted.
pub(super) fn judge(
    sig: &Signature,
    hashing: Option<Hashing>,
    ctx: &Context<'_>,
    recipients: Option<&[Fingerprint]>,
) -> Verdict {
    let made = policy::created(sig);
    let (Some(config), Some(bytes), Some(made)) = (sig.config(), sig.signature(), made) else {
        return invalid("The signature has an unknown format.");
    };
    let dated = |mut verdict: Verdict| {
        verdict.signed_at = Some(made);
        verdict
    };
    if !matches!(config.typ, SignatureType::Binary | SignatureType::Text) {
        return dated(invalid("The signature was not made for a message."));
    }
    if !policy::hash_is_acceptable(config.hash_alg, made, Over::Message) {
        return dated(invalid(
            "The signature uses an outdated method that can be forged.",
        ));
    }
    if policy::has_unknown_demands(sig) {
        return dated(invalid(
            "The signature has conditions that Postrider does not understand.",
        ));
    }
    if made > ctx.now.saturating_add(CLOCK_SKEW) {
        return dated(invalid("The signature is dated in the future."));
    }
    if let Some(end) = policy::signature_expiry(sig).filter(|end| *end <= ctx.now) {
        return dated(invalid(&format!(
            "The signature was only valid until {}.",
            text::date(end)
        )));
    }
    let Some(digest) = hashing.and_then(|h| h.finish(config)) else {
        return dated(invalid("The signature has an unknown format."));
    };

    let issuers = issuers(sig);
    let (mut broken, mut uncheckable) = (None, false);
    for (key, trust) in candidates(&issuers, ctx) {
        let view = key.view(ctx.now);
        let named = |k: &dyn KeyDetails| policy::is_by(sig, k) && versions_agree(sig, k);
        let mut parts = key.cert.public_subkeys.iter().map(|s| &s.key);
        if parts.any(|k| named(k) && !policy::is_checkable(k.public_params())) {
            uncheckable = true;
            continue;
        }
        let Some(signer) = view.signer(named) else {
            broken = broken.or(Some(
                "The key that made this signature may not be used for messages.",
            ));
            continue;
        };
        let genuine = match signer.part {
            Part::Primary(k) => k.verify(config.hash_alg, &digest, &fitting(bytes, k)),
            Part::Subkey(k) => k.verify(config.hash_alg, &digest, &fitting(bytes, k)),
        };
        if genuine.is_err() {
            broken =
                Some("The message was changed after it was signed, or the signature is forged.");
            continue;
        }
        let mut verdict = match view.objection(&signer, made) {
            Some(objection) => invalid(&objection),
            None => valid(&view, &signer, trust, made, sig, ctx, recipients),
        };
        verdict.security.signer = name(&view, ctx.from);
        verdict.security.fingerprint = Some(key.fingerprint());
        return dated(verdict);
    }
    let mut verdict = match broken {
        Some(problem) => invalid(problem),
        None if uncheckable => Verdict::unknown(CryptoScheme::OpenPgp, UNCHECKABLE),
        None => Verdict::unknown(CryptoScheme::OpenPgp, "The key of the signer is not known."),
    };
    verdict.security.fingerprint = issuers
        .into_iter()
        .next()
        .map(|(full, id)| full.unwrap_or(id));
    dated(verdict)
}

/// The verdict on a signature that is mathematically correct and made while the key was good.
fn valid(
    view: &View<'_>,
    signer: &policy::Signer<'_, '_>,
    trust: KeyTrust,
    made: i64,
    sig: &Signature,
    ctx: &Context<'_>,
    recipients: Option<&[Fingerprint]>,
) -> Verdict {
    let params = match signer.part {
        Part::Primary(k) => k.public_params(),
        Part::Subkey(k) => k.public_params(),
    };
    let from = ctx.from.map(text::canonical_email);
    let stranger = from.is_some_and(|from| from.is_none_or(|email| !view.had_email(&email, made)));
    let mismatch = if stranger {
        Some("The signature is genuine, but the key does not belong to the address of the sender.")
    } else if !meant_for(sig, recipients) {
        Some("The signature was made for a message to someone else, who may have passed it on.")
    } else if trust == KeyTrust::Rejected {
        Some("You decided not to trust this key.")
    } else {
        None
    };
    let weak = policy::weakness(params);
    let signature = match (mismatch, trust) {
        (Some(_), _) => SignatureState::Mismatch,
        (None, KeyTrust::Verified) if weak.is_none() => SignatureState::Trusted,
        (None, _) => SignatureState::Valid,
    };
    let weak = weak
        .map(|weak| format!("The signature was made with {weak}, which is too weak to rely on."));
    let security = Security {
        scheme: Some(CryptoScheme::OpenPgp),
        signature,
        problem: mismatch.map(Into::into).or(weak),
        ..Default::default()
    };
    Verdict {
        security,
        signed_at: None,
    }
}

/// If the signer listed who the encrypted message is for, one of our keys must be among them.
/// Otherwise a recipient could encrypt the signed content again and send it to us as if it had been
/// meant for us.
fn meant_for(sig: &Signature, recipients: Option<&[Fingerprint]>) -> bool {
    let Some(ours) = recipients else { return true };
    let mut listed = sig
        .config()
        .into_iter()
        .flat_map(|c| c.hashed_subpackets())
        .filter_map(|p| {
            if let SubpacketData::IntendedRecipientFingerprint(f) = &p.data {
                Some(f)
            } else {
                None
            }
        })
        .peekable();
    listed.peek().is_none() || listed.any(|f| ours.contains(f))
}

fn versions_agree(sig: &Signature, key: &dyn KeyDetails) -> bool {
    match sig.version() {
        SignatureVersion::V3 | SignatureVersion::V4 => key.version() == KeyVersion::V4,
        SignatureVersion::V6 => key.version() == KeyVersion::V6,
        _ => false,
    }
}

/// Who made the signature according to itself: full fingerprint if given, and key id.
fn issuers(sig: &Signature) -> Vec<(Option<String>, String)> {
    let mut found: Vec<(Option<String>, String)> = Vec::new();
    for f in sig.issuer_fingerprint().into_iter().take(4) {
        let bytes = f.as_bytes();
        let id = match f.version() {
            Some(KeyVersion::V6) => bytes.get(..8),
            _ => bytes.len().checked_sub(8).and_then(|n| bytes.get(n..)),
        };
        found.extend(id.map(|id| (Some(text::hex(bytes)), text::hex(id))));
    }
    for id in sig.issuer_key_id().into_iter().take(4) {
        let id = text::hex(id.as_ref());
        if !found.iter().any(|(_, known)| *known == id) {
            found.push((None, id));
        }
    }
    found
}

fn candidates(
    issuers: &[(Option<String>, String)],
    ctx: &Context<'_>,
) -> Vec<(PublicKey, KeyTrust)> {
    let mut found: Vec<(PublicKey, KeyTrust)> = Vec::new();
    for (_, id) in issuers {
        let own = ctx
            .secret
            .iter()
            .map(SecretKey::public)
            .filter(|k| k.key_ids().contains(id));
        let own = own.map(|k| (k.clone(), KeyTrust::Verified));
        for (key, trust) in own.chain((ctx.public)(id)) {
            if !found
                .iter()
                .any(|(k, _)| k.fingerprint() == key.fingerprint())
            {
                found.push((key, trust));
            }
        }
    }
    found
}

/// The user id to show: the one with the address of the sender, else the main one.
fn name(view: &View<'_>, from: Option<&str>) -> Option<String> {
    let from = from.and_then(text::canonical_email);
    let sender = view
        .shown_users()
        .find(|u| from.is_some() && u.email == from);
    sender
        .or_else(|| view.shown_users().next())
        .map(|u| u.text.clone())
}

pub(super) fn invalid(problem: &str) -> Verdict {
    Verdict::invalid(CryptoScheme::OpenPgp, problem)
}

/// The verdict that is worth most, the first one if there are several.
pub(super) fn best(verdicts: impl IntoIterator<Item = Verdict>) -> Verdict {
    let best = verdicts
        .into_iter()
        .reduce(|best, v| if v.rank() > best.rank() { v } else { best });
    best.unwrap_or_default()
}

impl SecretKey {
    /// The part of the key to sign with, or a sentence for the user why there is none.
    pub(super) fn signer(&self, now: Timestamp) -> Result<&dyn SigningKey, String> {
        let view = self.public().view(now);
        if let Some(r) = view.revoked {
            return Err(format!("Your key was revoked on {}.", text::date(r.at)));
        }
        if let Some(end) = view.expires.filter(|e| *e <= now) {
            return Err(format!(
                "Your key expired on {}. Extend it to keep using it.",
                text::date(end)
            ));
        }
        let mut subkeys: Vec<_> = view
            .subkeys
            .iter()
            .filter(|s| s.can_sign && s.revoked.is_none() && s.expires.is_none_or(|e| e > now))
            .collect();
        subkeys.sort_by_key(|s| std::cmp::Reverse(s.key.created_at().as_secs()));
        let here = subkeys.into_iter().find_map(|s| {
            self.key.secret_subkeys.iter().find(|k| {
                k.key.fingerprint() == s.key.fingerprint() && is_present(k.key.secret_params())
            })
        });
        let primary = &self.key.primary_key;
        let signer: &dyn SigningKey = match here {
            Some(sub) => &sub.key,
            None if view.signer(|k| key_id(k) == key_id(primary)).is_some()
                && is_present(primary.secret_params()) =>
            {
                primary
            }
            None => {
                return Err("Your key has no part on this computer that can sign messages.".into());
            }
        };
        match policy::weakness(signer.public_params()) {
            Some(weak) => Err(format!(
                "Your key uses {weak}, which is too weak. Create a new key."
            )),
            None => Ok(signer),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_ends_across_pieces() {
        let text = b"a\nb\r\nc\r\rd\n\n\r\n\re";
        let expected = b"a\r\nb\r\nc\r\rd\r\n\r\n\r\n\re";
        for cut in 0..text.len() {
            let (mut ends, mut out) = (LineEnds::default(), Vec::new());
            for piece in [&text[..cut], &text[cut..]] {
                ends.feed(piece, |p| out.extend_from_slice(p));
            }
            assert_eq!(out, expected, "cut at {cut}");
        }
        assert_eq!(crlf(text), &expected[..]);
        assert!(matches!(crlf(expected), Cow::Borrowed(_)));
    }
}
