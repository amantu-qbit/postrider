//! Signatures: `multipart/signed` and `application/pkcs7-mime; smime-type=signed-data`.

use super::asn1::{
    self, Element, Malformed, OCTET_STRING, Reader, Res, SEQUENCE, SET, context,
    context_constructed,
};
use super::cert::{Certificate, Facts, Id, OwnCertificate};
use super::cipher::{AES128_CBC, AES128_GCM, AES256_CBC, AES256_GCM};
use super::keys::{Hash, PublicPart, Scheme};
use super::pkcs12::DATA;
use super::roots::Doubt;
use super::{Context, Opened};
use crate::{CLOCK_SKEW, SHA1_MESSAGES_UNTIL, UNCHECKABLE, Verdict, text};
use pr_types::api::{CryptoScheme, KeyTrust, Security, SignatureState};
use pr_types::{Error, Result, Timestamp};
use std::borrow::Cow;
use std::time::Duration;
use x509_cert::der::asn1::{GeneralizedTime, ObjectIdentifier, UtcTime};
use x509_cert::der::{Decode as _, Encode as _};
use x509_cert::time::Time;

/// Most signatures looked at on one message.
const MAX_SIGNERS: usize = 8;
/// Most certificates looked at in one message.
const MAX_CERTIFICATES: usize = 100;

const fn id(text: &str) -> ObjectIdentifier {
    ObjectIdentifier::new_unwrap(text)
}

pub(super) const SIGNED_DATA: ObjectIdentifier = id("1.2.840.113549.1.7.2");
const CONTENT_TYPE: ObjectIdentifier = id("1.2.840.113549.1.9.3");
const MESSAGE_DIGEST: ObjectIdentifier = id("1.2.840.113549.1.9.4");
const SIGNING_TIME: ObjectIdentifier = id("1.2.840.113549.1.9.5");
const CAPABILITIES: ObjectIdentifier = id("1.2.840.113549.1.9.15");
const ENCRYPTION_KEY: ObjectIdentifier = id("1.2.840.113549.1.9.16.2.11");
const ENCRYPTION_KEY_MICROSOFT: ObjectIdentifier = id("1.3.6.1.4.1.311.16.4");
const SIGNING_CERTIFICATE: ObjectIdentifier = id("1.2.840.113549.1.9.16.2.12");
const SIGNING_CERTIFICATE_V2: ObjectIdentifier = id("1.2.840.113549.1.9.16.2.47");

const DAMAGED: &str = "The signature is damaged and cannot be checked.";
const UNKNOWN: &str = "The signature has an unknown format.";
const BROKEN: &str = "The message was changed after it was signed, or the signature is forged.";

/// A signature to send next to the data it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detached {
    /// Body of the `application/pkcs7-signature` part, before it is encoded.
    pub der: Vec<u8>,
    /// Value of the `micalg` parameter of `multipart/signed`.
    pub micalg: &'static str,
}

/// What checking a signature showed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Checked {
    /// What is known about the signature and its author.
    pub verdict: Verdict,
    /// The certificate for encrypting answers, if the signature is good and the certificate belongs
    /// to the address of the sender. Remember it as unverified; [`Certificate::check`] tells
    /// whether an authority vouches for it.
    pub certificate: Option<Certificate>,
}

/// Signs `data`, the first part of a `multipart/signed` message (RFC 8551) exactly as it will be
/// transmitted: headers included, CRLF at the end of each line, 7-bit.
pub fn sign_detached(data: &[u8], key: &OwnCertificate, now: Timestamp) -> Result<Detached> {
    let micalg = match key.key.hash() {
        Hash::Sha384 => "sha-384",
        Hash::Sha512 => "sha-512",
        _ => "sha-256",
    };
    let (head, tail) = envelope(data, false, key, now)?;
    Ok(Detached {
        der: [head, tail].concat(),
        micalg,
    })
}

/// Puts `data`, a complete MIME entity, into a signed message. Returns the body of an
/// `application/pkcs7-mime; smime-type=signed-data` message, before it is encoded.
///
/// Mail lists and gateways cannot damage it, but only programs with S/MIME can read it. Meant for
/// what is encrypted next; otherwise [`sign_detached`] is the better choice.
pub fn sign_opaque(data: &[u8], key: &OwnCertificate, now: Timestamp) -> Result<Vec<u8>> {
    let (head, tail) = envelope(data, true, key, now)?;
    let mut out = Vec::with_capacity(head.len() + data.len() + tail.len());
    out.extend_from_slice(&head);
    out.extend_from_slice(data);
    out.extend_from_slice(&tail);
    Ok(out)
}

/// What comes before and after the content of a `SignedData` structure.
fn envelope(
    data: &[u8],
    include: bool,
    key: &OwnCertificate,
    now: Timestamp,
) -> Result<(Vec<u8>, Vec<u8>)> {
    if let Some(problem) = key.signing_problem(now) {
        return Err(Error::crypto(problem));
    }
    let hash = key.key.hash();
    let ciphers =
        [AES256_GCM, AES128_GCM, AES256_CBC, AES128_CBC].map(|id| asn1::algorithm(id, &[]));
    let ciphers: Vec<&[u8]> = ciphers.iter().map(Vec::as_slice).collect();
    let this = asn1::sequence(&[&asn1::octets(&Hash::Sha256.of(&key.cert.der))]);
    let attributes = asn1::set(vec![
        attribute(CONTENT_TYPE, asn1::oid(DATA)),
        attribute(MESSAGE_DIGEST, asn1::octets(&hash.of(data))),
        attribute(SIGNING_TIME, time(now)?),
        attribute(CAPABILITIES, asn1::sequence(&ciphers)),
        attribute(
            SIGNING_CERTIFICATE_V2,
            asn1::sequence(&[&asn1::sequence(&[&this])]),
        ),
    ]);
    let signature = key
        .key
        .sign(&hash.of(&attributes))
        .map_err(|_| Error::internal("Signing failed unexpectedly."))?;
    let signer = signer_info(
        1,
        &key.cert.id(),
        hash,
        Some(attributes),
        &key.key.signature_algorithm(),
        &signature,
    );
    let certificates: Vec<&[u8]> = std::iter::once(&key.cert.der)
        .chain(&key.cert.chain)
        .map(Vec::as_slice)
        .collect();
    Ok(surroundings(
        include.then_some(data.len()),
        hash,
        &certificates,
        vec![signer],
    ))
}

fn attribute(id: ObjectIdentifier, value: Vec<u8>) -> Vec<u8> {
    asn1::sequence(&[&asn1::oid(id), &asn1::set(vec![value])])
}

fn signer_info(
    version: u32,
    certificate: &[u8],
    hash: Hash,
    attributes: Option<Vec<u8>>,
    algorithm: &[u8],
    signature: &[u8],
) -> Vec<u8> {
    // The attributes are signed as a set, but stored as a field.
    let mut attributes = attributes.unwrap_or_default();
    if let Some(tag) = attributes.first_mut() {
        *tag = context_constructed(0);
    }
    let signature = asn1::octets(signature);
    asn1::sequence(&[
        &asn1::number(version),
        certificate,
        &hash.algorithm(),
        &attributes,
        algorithm,
        &signature,
    ])
}

/// `content` is the length of the content, if it is included.
fn surroundings(
    content: Option<usize>,
    hash: Hash,
    certificates: &[&[u8]],
    signers: Vec<Vec<u8>>,
) -> (Vec<u8>, Vec<u8>) {
    let before = [asn1::number(1), asn1::set(vec![hash.algorithm()])].concat();
    let certificates = match certificates {
        [] => Vec::new(),
        _ => asn1::element(context_constructed(0), certificates),
    };
    let after = [certificates, asn1::set(signers)].concat();
    let (data_id, signed_id) = (asn1::oid(DATA), asn1::oid(SIGNED_DATA));
    let layers: &[(u8, &[u8], &[u8])] = &[
        (SEQUENCE, &signed_id, &[]),
        (context_constructed(0), &[], &[]),
        (SEQUENCE, &before, &after),
        (SEQUENCE, &data_id, &[]),
        (context_constructed(0), &[], &[]),
        (OCTET_STRING, &[], &[]),
    ];
    match content {
        Some(len) => asn1::around(len, layers),
        None => asn1::around(0, layers.get(..4).unwrap_or_default()),
    }
}

fn time(at: Timestamp) -> Result<Vec<u8>> {
    let since_epoch = Duration::from_secs(at.max(0).unsigned_abs());
    // The short form is demanded for the years it can express.
    UtcTime::from_unix_duration(since_epoch)
        .and_then(|t| t.to_der())
        .or_else(|_| GeneralizedTime::from_unix_duration(since_epoch).and_then(|t| t.to_der()))
        .map_err(|_| Error::internal("The date cannot be expressed."))
}

/// Checks a `multipart/signed` message.
///
/// `data` is the first part as it was received, headers included; `signature` is the decoded body
/// of the second part. If line ends were changed to LF by a program in between, the original is
/// tried as well.
pub fn verify_detached(data: &[u8], signature: &[u8], ctx: &Context<'_>) -> Checked {
    let Ok(signed) = SignedData::read(signature) else {
        return invalid(DAMAGED);
    };
    let checked = signed.check(&|each| each(data), ctx);
    if checked.verdict.security.signature == SignatureState::Invalid
        && let Cow::Owned(data) = crate::pgp::crlf(data)
    {
        let again = signed.check(&|each| each(&data), ctx);
        if again.verdict.security.signature != SignatureState::Invalid {
            return again;
        }
    }
    checked
}

/// Opens a `SignedData` structure that contains what it signs.
pub(super) fn open(message: &[u8], ctx: &Context<'_>) -> Result<Opened> {
    let damaged = |_| Error::crypto("The message is damaged and cannot be opened.");
    let signed = SignedData::read(message).map_err(damaged)?;
    let Some(content) = signed.content else {
        return Err(Error::invalid(if signed.signers.is_empty() {
            "This part has certificates only, no message. Import it to use them."
        } else {
            "This is a signature without the message it belongs to."
        }));
    };
    let mut data = Vec::with_capacity(content.content.len());
    content
        .pieces(&mut |piece| data.extend_from_slice(piece))
        .map_err(damaged)?;
    let checked = signed.check(&|each| each(&data), ctx);
    Ok(Opened {
        data,
        verdict: checked.verdict,
        certificate: checked.certificate,
    })
}

/// The certificates in a `SignedData` structure, which also serves as a bundle of them.
pub(super) fn certificates(data: &[u8]) -> Res<Vec<&[u8]>> {
    SignedData::read(data).map(|signed| signed.certificates)
}

/// Passes on what was signed, which can be in many pieces. Called once for each kind of hash.
type Content<'a> = &'a dyn Fn(&mut dyn FnMut(&[u8]));

struct SignedData<'a> {
    content_type: ObjectIdentifier,
    content: Option<Element<'a>>,
    certificates: Vec<&'a [u8]>,
    /// One that makes no sense does not keep the content from being read.
    signers: Vec<Res<Signer<'a>>>,
}

struct Signer<'a> {
    id: Id,
    /// `None` if the method is not known.
    scheme: Option<Scheme>,
    hash: ObjectIdentifier,
    attributes: Option<Element<'a>>,
    signature: Cow<'a, [u8]>,
}

impl<'a> SignedData<'a> {
    fn read(data: &'a [u8]) -> Res<Self> {
        let mut message = Reader::new(data).sequence()?;
        if message.oid()? != SIGNED_DATA {
            return Err(Malformed);
        }
        let mut fields = message.take(context_constructed(0))?.reader().sequence()?;
        fields.number()?;
        fields.take(SET)?;
        let mut content = fields.sequence()?;
        let content_type = content.oid()?;
        let content = match content.optional(context_constructed(0))? {
            Some(content) => Some(content.reader().string(OCTET_STRING)?),
            None => None,
        };
        let mut certificates = Vec::new();
        if let Some(field) = fields.optional(context_constructed(0))? {
            let mut field = field.reader();
            while !field.is_empty() && certificates.len() < MAX_CERTIFICATES {
                let certificate = field.next()?;
                // Others are of kinds that nobody uses.
                if certificate.tag == SEQUENCE {
                    certificates.push(certificate.raw);
                }
            }
        }
        fields.optional(context_constructed(1))?;
        let mut signers = Vec::new();
        let mut set = fields.take(SET)?.reader();
        while !set.is_empty() && signers.len() < MAX_SIGNERS {
            signers.push(set.sequence().and_then(Signer::read));
        }
        Ok(Self {
            content_type,
            content,
            certificates,
            signers,
        })
    }

    /// Finds out what the signatures prove about the content, which `content` passes on in pieces.
    fn check(&self, content: Content<'_>, ctx: &Context<'_>) -> Checked {
        let certificates: Vec<_> = self
            .certificates
            .iter()
            .filter_map(|der| Some((der.to_vec(), Facts::read(der)?)))
            .collect();
        let message = Message {
            content_type: self.content_type,
            certificates: &certificates,
            ctx,
        };
        let mut digests: Vec<(Hash, Vec<u8>)> = Vec::new();
        let mut digest = |hash: Hash| {
            if let Some((_, known)) = digests.iter().find(|(h, _)| *h == hash) {
                return known.clone();
            }
            let mut hasher = hash.hasher();
            content(&mut |piece| hasher.update(piece));
            let digest = hasher.finalize().into_vec();
            digests.push((hash, digest.clone()));
            digest
        };
        let checked = self.signers.iter().map(|signer| match signer {
            Ok(signer) if signer.attributes.is_none() && is_attributes(content) => invalid(UNKNOWN),
            Ok(signer) => signer.check(&message, &mut digest),
            Err(Malformed) => invalid(DAMAGED),
        });
        best(checked).unwrap_or_else(|| invalid(DAMAGED))
    }
}

/// The result that is worth most, the first one if there are several.
fn best(all: impl Iterator<Item = Checked>) -> Option<Checked> {
    all.reduce(|best, checked| {
        if checked.verdict.rank() > best.verdict.rank() {
            checked
        } else {
            best
        }
    })
}

/// What a signature is judged by, besides itself.
struct Message<'a> {
    content_type: ObjectIdentifier,
    /// Those that came with the message.
    certificates: &'a [(Vec<u8>, Facts)],
    ctx: &'a Context<'a>,
}

impl Message<'_> {
    /// The certificates that came with the message and may be part of a chain.
    fn authorities(&self) -> Vec<&[u8]> {
        self.certificates
            .iter()
            .filter(|(_, facts)| facts.authority)
            .map(|(der, _)| der.as_slice())
            .collect()
    }
}

/// Whether the content is what another signature covers instead of its content. A signature says
/// nothing about which of the two it was made for, so anybody could take a signed message, drop the
/// content and present this instead, with the signature still correct.
fn is_attributes(content: Content<'_>) -> bool {
    let (mut first, mut data) = (None, Vec::new());
    content(&mut |piece| {
        first = first.or(piece.first().copied());
        if first == Some(SET) {
            data.extend_from_slice(piece);
        }
    });
    let set = Reader::new(&data)
        .take(SET)
        .and_then(|set| Attributes::read(set.reader()));
    set.is_ok_and(|attributes| attributes.digest.is_some())
}

/// What the signer says about the signature, covered by it.
#[derive(Default)]
struct Attributes {
    content_type: Option<ObjectIdentifier>,
    digest: Option<Vec<u8>>,
    made: Option<Timestamp>,
    /// Ways to encrypt that the program of the signer understands.
    modern: bool,
    /// The certificate to use for encryption.
    encryption: Option<Id>,
    /// Hash of the certificate that the signature was made with.
    certificate: Option<(Hash, Vec<u8>)>,
}

impl Attributes {
    fn read(field: Reader<'_>) -> Res<Self> {
        let mut found = Self::default();
        let mut field = field;
        let mut seen = Vec::new();
        while !field.is_empty() {
            let mut attribute = field.sequence()?;
            let id = attribute.oid()?;
            let mut values = attribute.take(SET)?.reader();
            const KNOWN: [ObjectIdentifier; 8] = [
                CONTENT_TYPE,
                MESSAGE_DIGEST,
                SIGNING_TIME,
                CAPABILITIES,
                ENCRYPTION_KEY,
                ENCRYPTION_KEY_MICROSOFT,
                SIGNING_CERTIFICATE,
                SIGNING_CERTIFICATE_V2,
            ];
            if !KNOWN.contains(&id) {
                continue;
            }
            // Two different answers to the same question could mean something else to each reader.
            if seen.contains(&id) {
                return Err(Malformed);
            }
            seen.push(id);
            let value = values.next()?;
            values.end()?;
            match id {
                CONTENT_TYPE => found.content_type = Some(value.oid()?),
                MESSAGE_DIGEST => found.digest = Some(value.octets()?.into_owned()),
                SIGNING_TIME => {
                    let time = Time::from_der(value.raw).ok();
                    found.made =
                        time.and_then(|t| Timestamp::try_from(t.to_unix_duration().as_secs()).ok());
                }
                CAPABILITIES => found.modern = supports_gcm(value.reader()).unwrap_or(false),
                ENCRYPTION_KEY | ENCRYPTION_KEY_MICROSOFT => {
                    found.encryption = encryption_key(value).ok()
                }
                SIGNING_CERTIFICATE => {
                    found.certificate = Some((Hash::Sha1, certificate_hash(value)?.1))
                }
                _ => {
                    let (hash, digest) = certificate_hash(value)?;
                    found.certificate = Some((hash.unwrap_or(Hash::Sha256), digest));
                }
            }
        }
        Ok(found)
    }
}

fn supports_gcm(mut capabilities: Reader<'_>) -> Res<bool> {
    while !capabilities.is_empty() {
        if capabilities.sequence()?.oid()? == AES256_GCM {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `SMIMEEncryptionKeyPreference`, or the plain form that Microsoft uses.
fn encryption_key(value: Element<'_>) -> Res<Id> {
    const ISSUED: u8 = context_constructed(0);
    const KEY: u8 = context_constructed(1);
    const PLAIN_KEY: u8 = context(2);
    match value.tag {
        SEQUENCE | ISSUED => Id::issued(value.reader()),
        KEY => Ok(Id::Key(value.reader().take(OCTET_STRING)?.content.to_vec())),
        PLAIN_KEY => Ok(Id::Key(value.content.to_vec())),
        _ => Err(Malformed),
    }
}

/// The first entry of `SigningCertificate` or `SigningCertificateV2`.
fn certificate_hash(value: Element<'_>) -> Res<(Option<Hash>, Vec<u8>)> {
    let mut first = value.reader().sequence()?.sequence()?;
    let hash = match first.optional(SEQUENCE)? {
        Some(algorithm) => Some(Hash::from_id(algorithm.reader().oid()?).ok_or(Malformed)?),
        None => None,
    };
    Ok((hash, first.take(OCTET_STRING)?.content.to_vec()))
}

impl<'a> Signer<'a> {
    fn read(mut fields: Reader<'a>) -> Res<Self> {
        fields.number()?;
        let id = match fields.optional(context(0))? {
            Some(key) => Id::Key(key.content.to_vec()),
            None => Id::issued(fields.sequence()?)?,
        };
        let hash = fields.sequence()?.oid()?;
        let attributes = fields.optional(context_constructed(0))?;
        let algorithm = fields.sequence()?;
        let scheme = match Hash::from_id(hash) {
            Some(hash) => Scheme::read(algorithm, hash)?,
            None => None,
        };
        let signature = fields.string(OCTET_STRING)?.octets()?;
        Ok(Self {
            id,
            scheme,
            hash,
            attributes,
            signature,
        })
    }

    fn check(&self, message: &Message<'_>, digest: &mut dyn FnMut(Hash) -> Vec<u8>) -> Checked {
        const MD5: ObjectIdentifier = id("1.2.840.113549.2.5");
        const OUTDATED: &str = "The signature uses an outdated method that can be forged.";
        let Some(scheme) = self.scheme else {
            // Not a word about forgery: nobody can tell.
            return if self.hash == MD5 {
                invalid(OUTDATED)
            } else {
                unknown(UNCHECKABLE)
            };
        };
        // Both name the hash. If they disagree, there is no telling what was signed.
        if Hash::from_id(self.hash) != Some(scheme.hash()) {
            return invalid(UNKNOWN);
        }
        let attributes = match self
            .attributes
            .map(|field| Attributes::read(field.reader()))
        {
            Some(Ok(attributes)) => attributes,
            Some(Err(_)) => return invalid(UNKNOWN),
            None => Attributes::default(),
        };
        let now = message.ctx.now;
        let made = attributes.made.unwrap_or(now);
        let mut checked = if scheme.hash() == Hash::Sha1 && made >= SHA1_MESSAGES_UNTIL {
            invalid(OUTDATED)
        } else if made > now.saturating_add(CLOCK_SKEW) {
            invalid("The signature is dated in the future.")
        } else {
            self.judge(scheme, &digest(scheme.hash()), &attributes, made, message)
        };
        checked.verdict.signed_at = attributes.made;
        checked
    }

    /// `digest` is the hash of the content.
    fn judge(
        &self,
        scheme: Scheme,
        digest: &[u8],
        attributes: &Attributes,
        made: Timestamp,
        message: &Message<'_>,
    ) -> Checked {
        // What was signed: the attributes, which name the content by its hash, or the content.
        let hash = scheme.hash();
        let mut signed = Vec::new();
        match self.attributes {
            Some(field) => {
                if attributes.content_type != Some(message.content_type) {
                    return invalid(UNKNOWN);
                }
                if attributes.digest.as_deref() != Some(digest) {
                    return invalid(BROKEN);
                }
                // They are signed as a set in DER, though not everybody sends them that way.
                let set = Element { tag: SET, ..field };
                let mut sent = field.raw.to_vec();
                if let Some(tag) = sent.first_mut() {
                    *tag = SET;
                }
                signed.push(hash.of(&sent));
                signed.extend(
                    set.to_der()
                        .ok()
                        .filter(|der| *der != sent)
                        .map(|der| hash.of(&der)),
                );
            }
            None => signed.push(digest.to_vec()),
        }
        let genuine = |facts: &Facts| {
            signed
                .iter()
                .any(|digest| facts.key.verify(scheme, digest, &self.signature))
        };

        let own = message
            .ctx
            .own
            .iter()
            .map(|own| (&own.cert.der, &own.cert.facts));
        let known = message
            .ctx
            .known
            .iter()
            .map(|(cert, _)| (&cert.der, &cert.facts));
        let sent = message.certificates.iter().map(|(der, facts)| (der, facts));
        // There can be several: after a renewal the old and the new one may have the same key.
        let named = own
            .chain(known)
            .chain(sent)
            .filter(|(_, facts)| facts.is(&self.id))
            .take(MAX_SIGNERS);
        let (mut problem, mut uncheckable) = (None, false);
        let checked = named.filter_map(|(der, facts)| {
            if facts.key == PublicPart::Unknown {
                uncheckable = true;
                return None;
            }
            if !genuine(facts) {
                problem.get_or_insert(BROKEN);
                return None;
            }
            if attributes.certificate.as_ref().is_some_and(|(hash, expected)| hash.of(der) != *expected) {
                problem = Some("The signature was made with another certificate than the one that is attached.");
                return None;
            }
            let cert = Certificate::new(der, message.certificates)?;
            let mut verdict = verdict(&cert, made, message);
            verdict.security.signer = cert.owner(message.ctx.from);
            verdict.security.fingerprint = Some(cert.fingerprint());
            let good = matches!(verdict.security.signature, SignatureState::Trusted | SignatureState::Valid);
            let certificate = if good { encryption_certificate(cert, attributes, made, message) } else { None };
            Some(Checked { verdict, certificate })
        });
        if let Some(checked) = best(checked) {
            return checked;
        }
        match problem {
            Some(problem) => invalid(problem),
            None if uncheckable => unknown(UNCHECKABLE),
            None => unknown("The certificate of the signer is not known."),
        }
    }
}

/// The verdict on a signature that is mathematically correct.
fn verdict(cert: &Certificate, made: Timestamp, message: &Message<'_>) -> Verdict {
    let ctx = message.ctx;
    if let Some(problem) = cert.unfit_to_sign(made) {
        return invalid(&problem).verdict;
    }
    let trust = if ctx.own.iter().any(|own| own.cert == *cert) {
        KeyTrust::Verified
    } else {
        ctx.known
            .iter()
            .find(|(known, _)| known == cert)
            .map(|(_, trust)| *trust)
            .unwrap_or_default()
    };
    let mismatch = if ctx.from.is_some_and(|from| !cert.has_email(from)) {
        Some(
            "The signature is genuine, but the certificate does not belong to the address of the sender.",
        )
    } else if trust == KeyTrust::Rejected {
        Some("You decided not to trust this certificate.")
    } else {
        None
    };
    let weak = cert.facts.key.weakness();
    let weak = weak
        .map(|weak| format!("The signature was made with {weak}, which is too weak to rely on."));
    let (signature, problem) = match (mismatch, weak, trust) {
        (Some(mismatch), ..) => (SignatureState::Mismatch, Some(mismatch.into())),
        (None, Some(weak), _) => (SignatureState::Valid, Some(weak)),
        (None, None, KeyTrust::Verified) => (SignatureState::Trusted, None),
        (None, None, _) => match cert.vouched(&message.authorities(), ctx.roots, made) {
            Ok(()) => (SignatureState::Trusted, None),
            Err(Doubt::Stranger) => (SignatureState::Valid, None),
            Err(Doubt::Because(why)) => (SignatureState::Valid, Some(why.into())),
        },
    };
    let security = Security {
        scheme: Some(CryptoScheme::Smime),
        signature,
        problem,
        ..Default::default()
    };
    Verdict {
        security,
        signed_at: None,
    }
}

/// The certificate for answers. Some people have one for signatures and one for encryption, and
/// send both along.
///
/// Such a second certificate is not protected by the signature: it is attached outside of it, and
/// what names it inside fits every certificate that claims the same number. If an authority
/// vouches for the signer, one has to vouch for this as well. Otherwise somebody on the way could
/// put his own in its place and read the answers.
fn encryption_certificate(
    signer: Certificate,
    attributes: &Attributes,
    made: Timestamp,
    message: &Message<'_>,
) -> Option<Certificate> {
    let sent = message.certificates;
    let vouched = |cert: &Certificate| {
        cert.vouched(&message.authorities(), message.ctx.roots, made)
            .is_ok()
    };
    let fits = |cert: &Certificate| {
        cert.may_encrypt() && message.ctx.from.is_none_or(|from| cert.has_email(from))
    };
    let attached = |wanted: &dyn Fn(&Facts) -> bool| {
        let mut found = sent
            .iter()
            .filter(|(_, facts)| wanted(facts))
            .filter_map(|(der, _)| Certificate::new(der, sent));
        let strict = vouched(&signer);
        found
            .by_ref()
            .filter(fits)
            .take(MAX_SIGNERS)
            .find(|cert| *cert == signer || !strict || vouched(cert))
    };
    let named = attributes
        .encryption
        .as_ref()
        .and_then(|id| attached(&|facts| facts.is(id)));
    let mut cert = match named {
        Some(cert) => cert,
        None if fits(&signer) => signer,
        None => attached(&|_| true)?,
    };
    cert.modern = attributes.modern;
    Some(cert)
}

fn unknown(problem: &str) -> Checked {
    Checked {
        verdict: Verdict::unknown(CryptoScheme::Smime, problem),
        certificate: None,
    }
}

fn invalid(problem: &str) -> Checked {
    Checked {
        verdict: Verdict::invalid(CryptoScheme::Smime, problem),
        certificate: None,
    }
}

impl Certificate {
    /// Why the certificate cannot have made a signature at the given time, as a sentence.
    fn unfit_to_sign(&self, made: Timestamp) -> Option<String> {
        let (starts, ends) = self.validity();
        if made > ends {
            return Some(format!(
                "The certificate had expired on {} when this was signed.",
                text::date(ends)
            ));
        }
        if made.saturating_add(CLOCK_SKEW) < starts {
            return Some(
                "The signature claims to be older than the certificate it was made with.".into(),
            );
        }
        (!self.may_sign())
            .then(|| "The certificate that made this signature may not be used for mail.".into())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Roots, import};
    use super::*;

    const NOW: Timestamp = 1_796_083_200;
    const MESSAGE: &[u8] = b"Content-Type: text/plain\r\n\r\nHello\r\n";

    struct Setup {
        ada: OwnCertificate,
        bob: OwnCertificate,
        /// Another certificate for the key of bob, with another address.
        other: Certificate,
        roots: Roots,
    }

    impl Setup {
        fn new() -> Self {
            let mut own = import(include_bytes!("../../tests/fixtures/smime.pem"), None)
                .unwrap()
                .own;
            let mut other = import(include_bytes!("../../tests/fixtures/smime-other.pem"), None)
                .unwrap()
                .certificates
                .remove(0);
            let root = import(include_bytes!("../../tests/fixtures/smime-root.pem"), None);
            assert!(root.is_err(), "an authority is not a person");
            let root = rustls_pki_types::pem::PemObject::from_pem_slice(include_bytes!(
                "../../tests/fixtures/smime-root.pem"
            ));
            let root: rustls_pki_types::CertificateDer<'_> = root.unwrap();
            let bob = own.remove(1);
            other.chain.clone_from(&bob.cert.chain);
            Self {
                ada: own.remove(0),
                bob,
                other,
                roots: Roots::new([root]),
            }
        }

        fn check(
            &self,
            message: &[u8],
            from: &str,
        ) -> (SignatureState, Option<String>, Option<Certificate>) {
            let ctx = Context {
                own: &[],
                known: &[],
                roots: &self.roots,
                from: Some(from),
                now: NOW,
            };
            let opened = open(message, &ctx).unwrap();
            (
                opened.verdict.security.signature,
                opened.verdict.security.problem,
                opened.certificate,
            )
        }

        /// The attributes that every signature needs.
        fn attributes(&self) -> Vec<Vec<u8>> {
            vec![
                attribute(CONTENT_TYPE, asn1::oid(DATA)),
                attribute(MESSAGE_DIGEST, asn1::octets(&Hash::Sha256.of(MESSAGE))),
            ]
        }

        /// A statement by bob, genuine whatever the attributes say.
        fn signer(&self, attributes: Vec<Vec<u8>>) -> Vec<u8> {
            let attributes = asn1::set(attributes);
            let signature = self.bob.key.sign(&Hash::Sha256.of(&attributes)).unwrap();
            let algorithm = self.bob.key.signature_algorithm();
            signer_info(
                1,
                &self.bob.cert.id(),
                Hash::Sha256,
                Some(attributes),
                &algorithm,
                &signature,
            )
        }
    }

    fn message(content: &[u8], certificates: &[&Certificate], signers: Vec<Vec<u8>>) -> Vec<u8> {
        let certificates: Vec<&[u8]> = certificates
            .iter()
            .flat_map(|cert| std::iter::once(&cert.der).chain(&cert.chain))
            .map(Vec::as_slice)
            .collect();
        let (head, tail) = surroundings(Some(content.len()), Hash::Sha256, &certificates, signers);
        [&head, content, &tail].concat()
    }

    const BOB: &str = "bob@example.org";

    #[test]
    fn what_signers_must_say() {
        let setup = Setup::new();
        let check = |attributes| {
            setup.check(
                &message(MESSAGE, &[&setup.bob.cert], vec![setup.signer(attributes)]),
                BOB,
            )
        };
        assert_eq!(check(setup.attributes()).0, SignatureState::Trusted);
        let mut missing = setup.attributes();
        missing.remove(0);
        let mut twice = setup.attributes();
        twice.push(attribute(MESSAGE_DIGEST, asn1::octets(&[1; 32])));
        let mut other_type = setup.attributes();
        other_type[0] = attribute(CONTENT_TYPE, asn1::oid(SIGNED_DATA));
        let mut two_values = setup.attributes();
        let digest = asn1::octets(&Hash::Sha256.of(MESSAGE));
        two_values[1] = asn1::sequence(&[
            &asn1::oid(MESSAGE_DIGEST),
            &asn1::set(vec![digest, asn1::octets(&[1; 32])]),
        ]);
        for attributes in [missing, twice, other_type, two_values, Vec::new()] {
            let (state, problem, certificate) = check(attributes);
            assert_eq!(
                (state, problem.as_deref(), certificate),
                (SignatureState::Invalid, Some(UNKNOWN), None)
            );
        }
        let (state, problem, _) = check(setup.attributes().drain(..1).collect());
        assert_eq!(
            (state, problem.as_deref()),
            (SignatureState::Invalid, Some(BROKEN))
        );
    }

    /// The attributes of a genuine message as the content of another, with the same signature.
    #[test]
    fn attributes_passed_off_as_content() {
        let setup = Setup::new();
        let attributes = asn1::set(setup.attributes());
        let signature = setup.bob.key.sign(&Hash::Sha256.of(&attributes)).unwrap();
        let algorithm = setup.bob.key.signature_algorithm();
        let signer = |attributes| {
            signer_info(
                1,
                &setup.bob.cert.id(),
                Hash::Sha256,
                attributes,
                &algorithm,
                &signature,
            )
        };
        let genuine = message(
            MESSAGE,
            &[&setup.bob.cert],
            vec![signer(Some(attributes.clone()))],
        );
        assert_eq!(setup.check(&genuine, BOB).0, SignatureState::Trusted);
        let forged = message(&attributes, &[&setup.bob.cert], vec![signer(None)]);
        assert_eq!(setup.check(&forged, BOB).0, SignatureState::Invalid);
        // While a text that only starts with the same byte is fine.
        let text = b"1. Hello\r\n";
        let signature = setup.bob.key.sign(&Hash::Sha256.of(text)).unwrap();
        let signer = signer_info(
            1,
            &setup.bob.cert.id(),
            Hash::Sha256,
            None,
            &algorithm,
            &signature,
        );
        assert_eq!(
            setup
                .check(&message(text, &[&setup.bob.cert], vec![signer]), BOB)
                .0,
            SignatureState::Trusted
        );
    }

    #[test]
    fn attributes_that_are_not_in_order() {
        let setup = Setup::new();
        let mut attributes = setup.attributes();
        attributes.sort();
        let sorted = asn1::element(
            SET,
            &attributes.iter().map(Vec::as_slice).collect::<Vec<_>>(),
        );
        attributes.reverse();
        let reversed = asn1::element(
            SET,
            &attributes.iter().map(Vec::as_slice).collect::<Vec<_>>(),
        );
        assert_ne!(sorted, reversed);
        // Signed in the right order or in the one that was sent: both exist.
        for signed in [&sorted, &reversed] {
            let signature = setup.bob.key.sign(&Hash::Sha256.of(signed)).unwrap();
            let algorithm = setup.bob.key.signature_algorithm();
            let signer = signer_info(
                1,
                &setup.bob.cert.id(),
                Hash::Sha256,
                Some(reversed.clone()),
                &algorithm,
                &signature,
            );
            assert_eq!(
                setup
                    .check(&message(MESSAGE, &[&setup.bob.cert], vec![signer]), BOB)
                    .0,
                SignatureState::Trusted
            );
        }
    }

    /// People keep their key when a certificate is renewed. A signature names the certificate it
    /// was made with, or the message could be passed off as coming from another address.
    #[test]
    fn exchanged_certificate() {
        let setup = Setup::new();
        assert_eq!(setup.other.facts.key, setup.bob.cert.facts.key);
        let this = |cert: &Certificate| {
            let hash = asn1::sequence(&[&asn1::octets(&Hash::Sha256.of(&cert.der))]);
            attribute(
                SIGNING_CERTIFICATE_V2,
                asn1::sequence(&[&asn1::sequence(&[&hash])]),
            )
        };
        let signer = |extra: Option<Vec<u8>>| {
            let attributes = asn1::set(setup.attributes().into_iter().chain(extra).collect());
            let signature = setup.bob.key.sign(&Hash::Sha256.of(&attributes)).unwrap();
            // By the identifier of the key, which both certificates share.
            let id = asn1::element(context(0), &[&setup.bob.cert.facts.key_id]);
            vec![signer_info(
                3,
                &id,
                Hash::Sha256,
                Some(attributes),
                &setup.bob.key.signature_algorithm(),
                &signature,
            )]
        };
        const OTHER: &str = "bob@old.example";
        assert_eq!(
            setup
                .check(&message(MESSAGE, &[&setup.other], signer(None)), OTHER)
                .0,
            SignatureState::Trusted
        );
        let named = signer(Some(this(&setup.bob.cert)));
        assert_eq!(
            setup
                .check(&message(MESSAGE, &[&setup.bob.cert], named.clone()), BOB)
                .0,
            SignatureState::Trusted
        );
        let (state, problem, _) = setup.check(&message(MESSAGE, &[&setup.other], named), OTHER);
        assert_eq!(state, SignatureState::Invalid);
        assert!(problem.unwrap().contains("another certificate"));
    }

    #[test]
    fn hashes_that_disagree() {
        let setup = Setup::new();
        let attributes = asn1::set(setup.attributes());
        let signature = setup.bob.key.sign(&Hash::Sha256.of(&attributes)).unwrap();
        let algorithm = setup.bob.key.signature_algorithm();
        let signer = signer_info(
            1,
            &setup.bob.cert.id(),
            Hash::Sha512,
            Some(attributes),
            &algorithm,
            &signature,
        );
        let (state, problem, _) =
            setup.check(&message(MESSAGE, &[&setup.bob.cert], vec![signer]), BOB);
        assert_eq!(
            (state, problem.as_deref()),
            (SignatureState::Invalid, Some(UNKNOWN))
        );
    }

    #[test]
    fn several_signers() {
        let setup = Setup::new();
        let good = setup.signer(setup.attributes());
        let mut broken = good.clone();
        *broken.last_mut().unwrap() ^= 1;
        let attributes = asn1::set(setup.attributes());
        let signature = setup.ada.key.sign(&Hash::Sha256.of(&attributes)).unwrap();
        let algorithm = setup.ada.key.signature_algorithm();
        let unknown = signer_info(
            1,
            &setup.ada.cert.id(),
            Hash::Sha256,
            Some(attributes),
            &algorithm,
            &signature,
        );
        for (signers, expected) in [
            (
                vec![good.clone(), broken.clone(), unknown.clone()],
                SignatureState::Trusted,
            ),
            (
                vec![broken.clone(), unknown.clone()],
                SignatureState::Invalid,
            ),
            (vec![unknown], SignatureState::UnknownKey),
        ] {
            assert_eq!(
                setup
                    .check(&message(MESSAGE, &[&setup.bob.cert], signers), BOB)
                    .0,
                expected
            );
        }
        // Too many to check them all, but no harm done.
        let many = message(MESSAGE, &[&setup.bob.cert], vec![broken; 1000]);
        assert_eq!(setup.check(&many, BOB).0, SignatureState::Invalid);
    }

    /// Some have one certificate for signing and one for encryption.
    #[test]
    fn certificate_for_answers() {
        let setup = Setup::new();
        let issued = |cert: &Certificate| {
            Reader::new(&cert.id())
                .take(SEQUENCE)
                .unwrap()
                .content
                .to_vec()
        };
        let wish = |cert: &Certificate| {
            attribute(
                ENCRYPTION_KEY,
                asn1::element(context_constructed(0), &[&issued(cert)]),
            )
        };
        let microsoft = |cert: &Certificate| attribute(ENCRYPTION_KEY_MICROSOFT, cert.id());
        let check = |from, extra: Option<Vec<u8>>| {
            let attributes = setup.attributes().into_iter().chain(extra).collect();
            let certificates = [&setup.bob.cert, &setup.ada.cert, &setup.other];
            setup.check(
                &message(MESSAGE, &certificates, vec![setup.signer(attributes)]),
                from,
            )
        };
        assert_eq!(check(BOB, None).2.as_ref(), Some(&setup.bob.cert));
        // Nobody can make us use the certificate of another address for theirs.
        for extra in [
            wish(&setup.ada.cert),
            microsoft(&setup.ada.cert),
            wish(&setup.other),
        ] {
            assert_eq!(check(BOB, Some(extra)).2.as_ref(), Some(&setup.bob.cert));
        }
        for extra in [wish(&setup.bob.cert), microsoft(&setup.bob.cert)] {
            assert_eq!(check(BOB, Some(extra)).2.as_ref(), Some(&setup.bob.cert));
        }
    }

    /// After a renewal two certificates have the same key, which is what a signature may name.
    #[test]
    fn renewed_certificate() {
        let setup = Setup::new();
        let attributes = asn1::set(setup.attributes());
        let signature = setup.bob.key.sign(&Hash::Sha256.of(&attributes)).unwrap();
        let id = asn1::element(context(0), &[&setup.bob.cert.facts.key_id]);
        let algorithm = setup.bob.key.signature_algorithm();
        let signer = vec![signer_info(
            3,
            &id,
            Hash::Sha256,
            Some(attributes),
            &algorithm,
            &signature,
        )];
        let message = message(MESSAGE, &[&setup.bob.cert], signer);
        // The one we know does not fit, but the one in the message does.
        let known = [(setup.other.clone(), KeyTrust::Rejected)];
        let ctx = Context {
            own: &[],
            known: &known,
            roots: &setup.roots,
            from: Some(BOB),
            now: NOW,
        };
        let opened = open(&message, &ctx).unwrap();
        assert_eq!(opened.verdict.security.signature, SignatureState::Trusted);
        assert_eq!(opened.certificate.as_ref(), Some(&setup.bob.cert));
    }

    /// Authorities that all confirm each other, so that there is no end to the ways to try.
    #[test]
    fn maze_of_authorities() {
        let setup = Setup::new();
        let authority = &setup.bob.cert.chain[0];
        let copy = |serial: u32, issuer: Option<&[u8]>| {
            let mut fields = Reader::new(authority).sequence().unwrap();
            let mut inner = fields.sequence().unwrap();
            let mut parts: Vec<Vec<u8>> = Vec::new();
            while !inner.is_empty() {
                parts.push(inner.next().unwrap().raw.to_vec());
            }
            // Version, serial number, algorithm, issuer, validity, subject
            parts[1] = asn1::number(serial);
            parts[3] = issuer.map_or_else(|| parts[5].clone(), <[u8]>::to_vec);
            let parts: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
            let rest = [fields.next().unwrap().raw, fields.next().unwrap().raw];
            asn1::sequence(&[&asn1::sequence(&parts), rest[0], rest[1]])
        };
        let root = Facts::read(authority).unwrap().issuer;
        for issuer in [None, Some(&root[..])] {
            let maze: Vec<Vec<u8>> = (0..99).map(|serial| copy(serial, issuer)).collect();
            assert!(
                maze.iter()
                    .all(|der| Facts::read(der).is_some_and(|facts| facts.authority))
            );
            let mut certificates = vec![&setup.bob.cert.der];
            certificates.extend(&maze);
            let certificates: Vec<&[u8]> = certificates.into_iter().map(Vec::as_slice).collect();
            let signers = vec![setup.signer(setup.attributes()); MAX_SIGNERS];
            let (head, tail) =
                surroundings(Some(MESSAGE.len()), Hash::Sha256, &certificates, signers);
            let ctx = Context {
                own: &[],
                known: &[],
                roots: &setup.roots,
                from: Some(BOB),
                now: NOW,
            };
            let start = std::time::Instant::now();
            let opened = open(&[&head, MESSAGE, &tail].concat(), &ctx).unwrap();
            assert_eq!(opened.verdict.security.signature, SignatureState::Valid);
            // A tenth of a second when nothing else is running.
            assert!(start.elapsed() < Duration::from_secs(10));
        }
    }

    /// The content can be read even if nothing can be said about the signature.
    #[test]
    fn unreadable_signer() {
        let setup = Setup::new();
        let nonsense = asn1::sequence(&[&asn1::number(1)]);
        for (signers, expected) in [
            (vec![nonsense.clone()], SignatureState::Invalid),
            (
                vec![nonsense, setup.signer(setup.attributes())],
                SignatureState::Trusted,
            ),
            (Vec::new(), SignatureState::Invalid),
        ] {
            let ctx = Context {
                own: &[],
                known: &[],
                roots: &setup.roots,
                from: Some(BOB),
                now: NOW,
            };
            let opened = open(&message(MESSAGE, &[&setup.bob.cert], signers), &ctx).unwrap();
            assert_eq!(
                (opened.data.as_slice(), opened.verdict.security.signature),
                (MESSAGE, expected)
            );
        }
    }

    /// The signature of one message next to another one.
    #[test]
    fn content_inside_a_detached_signature() {
        let setup = Setup::new();
        let ctx = Context {
            own: &[],
            known: &[],
            roots: &setup.roots,
            from: Some(BOB),
            now: NOW,
        };
        let complete = message(
            MESSAGE,
            &[&setup.bob.cert],
            vec![setup.signer(setup.attributes())],
        );
        let state = |data| {
            verify_detached(data, &complete, &ctx)
                .verdict
                .security
                .signature
        };
        assert_eq!(state(MESSAGE), SignatureState::Trusted);
        assert_eq!(state(b"Something else"), SignatureState::Invalid);
    }
}
