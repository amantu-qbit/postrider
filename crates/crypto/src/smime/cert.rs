//! Certificates: what they say, and how they are stored.

use super::asn1::{self, Malformed, Reader, Res, context, context_constructed};
use super::keys::{self, PrivatePart, PublicPart};
use super::roots::{Doubt, Roots, vouched};
use crate::text;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use pr_types::api::{CryptoScheme, Key, KeySource, KeyTrust};
use pr_types::{Error, Result, Timestamp};
use sha1::{Digest as _, Sha1};
use sha2::Sha256;
use x509_cert::certificate::{CertificateInner, Raw};
use x509_cert::der::asn1::{ObjectIdentifier, Utf8StringRef};
use x509_cert::der::{Decode as _, Encode as _};
use x509_cert::ext::pkix::name::GeneralName;
use x509_cert::ext::pkix::{
    BasicConstraints, ExtendedKeyUsage, KeyUsage, SubjectAltName, SubjectKeyIdentifier,
};
use x509_cert::name::Name;
use zeroize::Zeroizing;

/// Longest certificate. Real ones have one to three kilobytes.
pub(super) const MAX_CERTIFICATE: usize = 64 << 10;
/// Most authorities between a certificate and the root.
const MAX_CHAIN: usize = 8;
/// Most addresses read from one certificate.
const MAX_EMAILS: usize = 100;

const EMAIL_PROTECTION: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.6.1.5.5.7.3.4");
const ANY_USAGE: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.5.29.37.0");
const SMTP_UTF8_MAILBOX: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.6.1.5.5.7.8.9");
const EMAIL_ADDRESS: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.1");

/// Marks what follows the certificates in the stored form.
const PRIVATE_KEY: u8 = context_constructed(1);
const MODERN: u8 = context(0);

/// What a certificate says, read once.
#[derive(Clone)]
pub(super) struct Facts {
    /// Names in DER.
    pub issuer: Vec<u8>,
    pub subject: Vec<u8>,
    pub serial: Vec<u8>,
    pub key_id: Vec<u8>,
    pub key: PublicPart,
    pub authority: bool,
    name: Option<String>,
    emails: Vec<String>,
    /// An address stands where the restrictions of an authority are not compared with it: in the subject, where
    /// they were long ago, or in the newer form for other letters than ASCII.
    elsewhere: bool,
    issued_by: Option<String>,
    starts: Timestamp,
    ends: Timestamp,
    signs: bool,
    /// The key may be used to encrypt another key, or to agree on one.
    encrypts: bool,
    for_mail: bool,
}

impl Facts {
    pub fn read(der: &[u8]) -> Option<Self> {
        if der.len() > MAX_CERTIFICATE {
            return None;
        }
        let cert = CertificateInner::<Raw>::from_der(der).ok()?;
        let cert = cert.tbs_certificate();
        let key = PublicPart::read(cert.subject_public_key_info());

        let (mut emails, mut elsewhere) = (Vec::new(), false);
        if let Ok(Some((_, names))) = cert.get_extension::<SubjectAltName>() {
            for name in names.0.iter().take(4 * MAX_EMAILS) {
                let email = address(name);
                elsewhere |= email.is_some() && !matches!(name, GeneralName::Rfc822Name(_));
                emails.extend(email);
            }
        }
        if emails.is_empty() {
            elsewhere = true;
            let old = cert.subject().iter().filter(|a| a.oid == EMAIL_ADDRESS);
            emails.extend(
                old.take(MAX_EMAILS).filter_map(|a| {
                    text::canonical_email(std::str::from_utf8(a.value.value()).ok()?)
                }),
            );
        }
        emails.sort();
        emails.dedup();
        emails.truncate(MAX_EMAILS);

        // Without the extension everything is allowed. If it cannot be read, nothing is.
        let usage = cert
            .get_extension::<KeyUsage>()
            .map(|e| e.map(|(_, usage)| usage));
        let may = |allows: fn(&KeyUsage) -> bool| {
            usage.as_ref().is_ok_and(|u| u.as_ref().is_none_or(allows))
        };
        let for_mail = cert.get_extension::<ExtendedKeyUsage>().is_ok_and(|e| {
            e.is_none_or(|(_, usages)| {
                usages
                    .0
                    .iter()
                    .any(|u| *u == EMAIL_PROTECTION || *u == ANY_USAGE)
            })
        });
        let key_id = match cert.get_extension::<SubjectKeyIdentifier>() {
            Ok(Some((_, id))) => id.0.into_bytes(),
            _ => Sha1::digest(
                cert.subject_public_key_info()
                    .subject_public_key
                    .raw_bytes(),
            )
            .to_vec()
            .into(),
        };
        Some(Self {
            issuer: cert.issuer().to_der().ok()?,
            subject: cert.subject().to_der().ok()?,
            serial: asn1::unsigned(cert.serial_number().as_bytes()).to_vec(),
            key_id: key_id.into(),
            authority: matches!(cert.get_extension::<BasicConstraints>(), Ok(Some((_, b))) if b.ca),
            name: name(cert.subject()),
            issued_by: name(cert.issuer()),
            emails,
            elsewhere,
            starts: seconds(cert.validity().not_before.to_unix_duration()),
            ends: seconds(cert.validity().not_after.to_unix_duration()),
            signs: may(|u| u.digital_signature() || u.non_repudiation()),
            encrypts: match cert.subject_public_key_info().algorithm.oid {
                keys::RSA => may(KeyUsage::key_encipherment),
                keys::EC => may(KeyUsage::key_agreement),
                // Among others RSA keys that are for signatures only.
                _ => false,
            },
            for_mail,
            key,
        })
    }

    pub fn has_emails(&self) -> bool {
        !self.emails.is_empty()
    }

    /// Whether a message means this certificate.
    pub fn is(&self, id: &Id) -> bool {
        match id {
            Id::Issued { issuer, serial } => self.issuer == *issuer && self.serial == *serial,
            Id::Key(id) => self.key_id == *id,
        }
    }
}

fn seconds(since_epoch: std::time::Duration) -> Timestamp {
    Timestamp::try_from(since_epoch.as_secs()).unwrap_or(Timestamp::MAX)
}

/// The address in an alternative name.
fn address(name: &GeneralName) -> Option<String> {
    match name {
        GeneralName::Rfc822Name(email) => text::canonical_email(email.as_str()),
        // For addresses with other letters than ASCII before the @.
        GeneralName::OtherName(other) if other.type_id == SMTP_UTF8_MAILBOX => {
            text::canonical_email(other.value.decode_as::<Utf8StringRef<'_>>().ok()?.as_str())
        }
        _ => None,
    }
}

/// What to call the owner of a name.
fn name(name: &Name) -> Option<String> {
    let common = name.common_name().ok().flatten();
    let other = || name.organization().ok().flatten();
    let shown = text::display(&common.or_else(other)?.value());
    (!shown.is_empty()).then_some(shown)
}

/// How a message refers to a certificate.
#[derive(Debug)]
pub(super) enum Id {
    Issued { issuer: Vec<u8>, serial: Vec<u8> },
    Key(Vec<u8>),
}

impl Id {
    /// Reads `IssuerAndSerialNumber`.
    pub fn issued(mut fields: Reader<'_>) -> Res<Self> {
        let issuer = fields.take(asn1::SEQUENCE)?.to_der()?;
        let serial = asn1::unsigned(fields.take(asn1::INTEGER)?.content).to_vec();
        Ok(Self::Issued { issuer, serial })
    }
}

/// The certificate of a person, together with those of the authorities above it as far as they
/// are known.
#[derive(Clone)]
pub struct Certificate {
    pub(super) der: Vec<u8>,
    pub(super) chain: Vec<Vec<u8>>,
    pub(super) facts: Facts,
    /// The owner's program is known to read AES-GCM.
    pub(super) modern: bool,
}

impl PartialEq for Certificate {
    fn eq(&self, other: &Self) -> bool {
        self.der == other.der
    }
}
impl Eq for Certificate {}

impl std::fmt::Debug for Certificate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Certificate({})", self.fingerprint())
    }
}

impl Certificate {
    /// Reads what [`to_bytes`](Self::to_bytes) returned, or a certificate in DER.
    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        Self::read(data)
            .map_err(|_| Error::invalid("The certificate is damaged or of an unknown kind."))
    }

    fn read(data: &[u8]) -> Res<Self> {
        let mut data = Reader::new(data);
        let der = data.take(asn1::SEQUENCE)?.raw;
        let mut cert = Self::new(der, []).ok_or(Malformed)?;
        while let Some(authority) = data.optional(asn1::SEQUENCE)? {
            cert.chain.push(authority.raw.to_vec());
        }
        cert.chain.truncate(MAX_CHAIN);
        cert.modern = data.optional(MODERN)?.is_some();
        Ok(cert)
    }

    /// `pool` are other certificates found with it, of which the ones above it are kept.
    pub(super) fn new<'a>(
        der: &[u8],
        pool: impl IntoIterator<Item = &'a (Vec<u8>, Facts)>,
    ) -> Option<Self> {
        let facts = Facts::read(der)?;
        let pool: Vec<_> = pool
            .into_iter()
            .filter(|(_, f)| f.authority && f.issuer != f.subject)
            .collect();
        // An authority can have several certificates, issued by different ones above it. Which of
        // them leads to a trusted root is not known here, so take them all.
        let mut chain: Vec<&(Vec<u8>, Facts)> = Vec::new();
        let mut issuers = vec![&facts.issuer];
        let mut next = 0;
        while let Some(issuer) = issuers.get(next).copied() {
            next += 1;
            for authority in pool.iter().filter(|(_, f)| f.subject == *issuer) {
                if chain.len() < MAX_CHAIN
                    && authority.0 != der
                    && !chain.iter().any(|known| known.0 == authority.0)
                {
                    chain.push(authority);
                    issuers.push(&authority.1.issuer);
                }
            }
        }
        let chain = chain.into_iter().map(|(der, _)| der.clone()).collect();
        Some(Self {
            der: der.to_vec(),
            chain,
            facts,
            modern: false,
        })
    }

    /// The certificate for storing, with those of the authorities and what is known about the
    /// program of its owner.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.der.clone();
        self.chain.iter().for_each(|der| out.extend_from_slice(der));
        if self.modern {
            out.extend(asn1::element(MODERN, &[]));
        }
        out
    }

    /// The certificate as text to give to others, followed by those of the authorities.
    pub fn to_pem(&self) -> String {
        std::iter::once(&self.der)
            .chain(&self.chain)
            .map(|der| pem("CERTIFICATE", der))
            .collect()
    }

    /// SHA-256 of the certificate in upper-case hexadecimal, without spaces.
    pub fn fingerprint(&self) -> String {
        text::hex(&Sha256::digest(&self.der))
    }

    /// Describes the certificate for the user.
    ///
    /// `trust` is what the user decided. Pass [`KeyTrust::Verified`] as well if
    /// [`check`](Self::check) finds that an authority vouches for it, unless the user rejected it.
    /// The caller fills in `private`, `issuer_trusted` and `in_use`.
    pub fn describe(&self, trust: KeyTrust, source: KeySource) -> Key {
        let facts = &self.facts;
        let user_ids = match (&facts.name, &facts.emails[..]) {
            (Some(name), []) => vec![name.clone()],
            (name, emails) => emails
                .iter()
                .map(|email| mailbox(name.as_deref(), email))
                .collect(),
        };
        Key {
            scheme: CryptoScheme::Smime,
            fingerprint: self.fingerprint(),
            user_ids,
            emails: facts.emails.clone(),
            private: false,
            created: facts.starts,
            expires: Some(facts.ends),
            revoked: false,
            algorithm: facts.key.name(),
            trust,
            source,
            issuer: facts.issued_by.clone(),
            issuer_trusted: None,
            in_use: false,
        }
    }

    /// Whether the certificate was issued for this address.
    pub fn has_email(&self, email: &str) -> bool {
        text::canonical_email(email).is_some_and(|email| self.facts.emails.contains(&email))
    }

    /// Why nothing can be encrypted to this certificate now, as a sentence for the user.
    pub fn encryption_problem(&self, now: Timestamp) -> Option<String> {
        self.unfit_to_encrypt(now)
            .map(|problem| format!("The certificate {problem}."))
    }

    /// Completes the sentence "The certificate …".
    pub(super) fn unfit_to_encrypt(&self, now: Timestamp) -> Option<String> {
        if let Some(problem) = self.validity_problem(now) {
            return Some(problem);
        }
        if self.facts.key == PublicPart::Unknown {
            return Some("has a kind of key that Postrider does not know".into());
        }
        if !self.may_encrypt() {
            return Some("may not be used to encrypt mail".into());
        }
        let weak = self.facts.key.weakness()?;
        Some(format!(
            "uses {weak}, which is too weak to protect a message"
        ))
    }

    /// Whether one of the authorities in `roots` vouches for the certificate now, or a sentence for
    /// the user why not. Nothing is looked up, so a certificate that was withdrawn is not noticed.
    pub fn check(&self, roots: &Roots, now: Timestamp) -> Result<(), String> {
        if let Some(problem) = self.validity_problem(now) {
            return Err(format!("The certificate {problem}."));
        }
        self.vouched(&[], roots, now).map_err(|doubt| match doubt {
            Doubt::Stranger => {
                "No authority that this computer trusts vouches for the certificate.".into()
            }
            Doubt::Because(why) => why.into(),
        })
    }

    /// `more` are certificates of authorities from elsewhere.
    pub(super) fn vouched(
        &self,
        more: &[&[u8]],
        roots: &Roots,
        at: Timestamp,
    ) -> Result<(), Doubt> {
        let others: Vec<&[u8]> = self
            .chain
            .iter()
            .map(Vec::as_slice)
            .chain(more.iter().copied())
            .collect();
        vouched(&self.der, &others, roots, at, self.facts.elsewhere)
    }

    /// Completes the sentence "The certificate …".
    pub(super) fn validity_problem(&self, at: Timestamp) -> Option<String> {
        if at > self.facts.ends {
            Some(format!("expired on {}", text::date(self.facts.ends)))
        } else if at < self.facts.starts {
            Some(format!(
                "is not valid before {}",
                text::date(self.facts.starts)
            ))
        } else {
            None
        }
    }

    /// First and last second of the time the certificate is good for.
    pub(super) fn validity(&self) -> (Timestamp, Timestamp) {
        (self.facts.starts, self.facts.ends)
    }

    pub(super) fn may_sign(&self) -> bool {
        self.facts.signs && self.facts.for_mail
    }

    pub(super) fn may_encrypt(&self) -> bool {
        self.facts.encrypts && self.facts.for_mail
    }

    /// The owner, preferably with the given address.
    pub(super) fn owner(&self, email: Option<&str>) -> Option<String> {
        let wanted = email.and_then(text::canonical_email);
        let email = self
            .facts
            .emails
            .iter()
            .find(|e| Some(*e) == wanted.as_ref())
            .or(self.facts.emails.first());
        match email {
            Some(email) => Some(mailbox(self.facts.name.as_deref(), email)),
            None => self.facts.name.clone(),
        }
    }

    /// `IssuerAndSerialNumber`, which names the certificate in messages.
    pub(super) fn id(&self) -> Vec<u8> {
        let serial = match &self.facts.serial[..] {
            [] => vec![0],
            [first, ..] if first & 0x80 != 0 => [&[0], &self.facts.serial[..]].concat(),
            _ => self.facts.serial.clone(),
        };
        asn1::sequence(&[
            &self.facts.issuer,
            &asn1::element(asn1::INTEGER, &[&serial]),
        ])
    }
}

/// Name and address. Many certificates only have the address, and repeat it as the name.
fn mailbox(name: Option<&str>, email: &str) -> String {
    match name {
        Some(name) if !name.eq_ignore_ascii_case(email) => format!("{name} <{email}>"),
        _ => email.to_owned(),
    }
}

pub(super) fn pem(label: &str, der: &[u8]) -> String {
    let encoded = STANDARD.encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    let mut rest = encoded.as_str();
    while !rest.is_empty() {
        let (line, tail) = rest.split_at_checked(64).unwrap_or((rest, ""));
        out.push_str(line);
        out.push('\n');
        rest = tail;
    }
    out + "-----END " + label + "-----\n"
}

/// A certificate of the user, with the private key.
///
/// The key is wiped from memory when this is dropped, and `Debug` does not show it.
#[derive(Clone)]
pub struct OwnCertificate {
    pub(super) cert: Certificate,
    pub(super) key: PrivatePart,
}

impl std::fmt::Debug for OwnCertificate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "OwnCertificate({})", self.fingerprint())
    }
}

impl OwnCertificate {
    /// `None` if the key does not belong to the certificate.
    pub(super) fn new(cert: Certificate, key: PrivatePart) -> Option<Self> {
        (key.public() == cert.facts.key).then_some(Self { cert, key })
    }

    /// Reads what [`to_bytes`](Self::to_bytes) returned.
    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        let damaged = || Error::invalid("The certificate is damaged or has no private key.");
        let mut reader = Reader::new(data);
        let key = reader.take(PRIVATE_KEY).map_err(|_| damaged())?;
        let cert = Certificate::from_bytes(data.get(key.raw.len()..).unwrap_or_default())?;
        let private = PrivatePart::read(key.content).map_err(|_| damaged())?;
        Self::new(cert, private).ok_or_else(damaged)
    }

    /// Certificate and private key for storing. The result is not encrypted.
    pub fn to_bytes(&self) -> Result<Zeroizing<Vec<u8>>> {
        let key = self.key_der()?;
        let head = asn1::header(PRIVATE_KEY, key.len());
        let cert = self.cert.to_bytes();
        // With the right size from the start no copies are left behind in memory.
        let mut out = Zeroizing::new(Vec::with_capacity(head.len() + key.len() + cert.len()));
        out.extend_from_slice(&head);
        out.extend_from_slice(&key);
        out.extend_from_slice(&cert);
        Ok(out)
    }

    pub(super) fn key_der(&self) -> Result<Zeroizing<Vec<u8>>> {
        self.key
            .to_der()
            .map_err(|_| Error::internal("The private key cannot be written."))
    }

    /// The certificate without the private key.
    pub fn certificate(&self) -> &Certificate {
        &self.cert
    }

    /// The fingerprint of the certificate, see [`Certificate::fingerprint`].
    pub fn fingerprint(&self) -> String {
        self.cert.fingerprint()
    }

    /// Describes the certificate for the user.
    pub fn describe(&self) -> Key {
        Key {
            private: true,
            ..self.cert.describe(KeyTrust::Verified, KeySource::Own)
        }
    }

    /// Why the certificate cannot sign now, as a sentence for the user.
    pub fn signing_problem(&self, now: Timestamp) -> Option<String> {
        if let Some(problem) = self.cert.validity_problem(now) {
            return Some(format!("Your certificate {problem}."));
        }
        if !self.cert.may_sign() {
            return Some("Your certificate may not be used to sign mail.".into());
        }
        let weak = self.cert.facts.key.weakness()?;
        Some(format!("Your certificate uses {weak}, which is too weak."))
    }
}
