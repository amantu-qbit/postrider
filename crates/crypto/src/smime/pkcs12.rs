//! Files with certificates and private keys: PKCS #12, PEM, bare certificates and bundles.

use super::asn1::{
    self, Element, INTEGER, Malformed, OCTET_STRING, Reader, SEQUENCE, context, context_constructed,
};
use super::cert::{Certificate, Facts, OwnCertificate};
use super::cipher::{Cipher, Kind};
use super::keys::{EC, Hash, PrivatePart, RSA, with_hash};
use super::signed;
use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use hmac::{Hmac, KeyInit as _, Mac as _};
use pr_types::{Error, Result};
use rand::Rng as _;
use secrecy::{ExposeSecret as _, SecretString};
use x509_cert::der::asn1::ObjectIdentifier;
use zeroize::Zeroizing;

/// Largest file. Real ones have some kilobytes.
const MAX_FILE: usize = 4 << 20;
/// Most entries in a file.
const MAX_ENTRIES: usize = 1000;
/// Hash operations spent on passwords per file. A file can ask for any number, so there has to be a
/// limit. The files that NSS writes, the library of Firefox and Thunderbird, need a tenth of it.
const MAX_WORK: u32 = 30_000_000;

/// Rounds for exported files. Not more, because some programs refuse files that ask for many.
const KEY_ROUNDS: u32 = 150_000;
const MAC_ROUNDS: u32 = 250_000;

const fn id(text: &str) -> ObjectIdentifier {
    ObjectIdentifier::new_unwrap(text)
}

pub(super) const DATA: ObjectIdentifier = id("1.2.840.113549.1.7.1");
const ENCRYPTED_DATA: ObjectIdentifier = id("1.2.840.113549.1.7.6");
const KEY_BAG: ObjectIdentifier = id("1.2.840.113549.1.12.10.1.1");
const PROTECTED_KEY_BAG: ObjectIdentifier = id("1.2.840.113549.1.12.10.1.2");
const CERTIFICATE_BAG: ObjectIdentifier = id("1.2.840.113549.1.12.10.1.3");
const NESTED_BAG: ObjectIdentifier = id("1.2.840.113549.1.12.10.1.6");
const X509: ObjectIdentifier = id("1.2.840.113549.1.9.22.1");
const PBES2: ObjectIdentifier = id("1.2.840.113549.1.5.13");
const PBKDF2: ObjectIdentifier = id("1.2.840.113549.1.5.12");
const PBMAC1: ObjectIdentifier = id("1.2.840.113549.1.5.14");
const LOCAL_KEY_ID: ObjectIdentifier = id("1.2.840.113549.1.9.21");
const HMAC_SHA256: ObjectIdentifier = id("1.2.840.113549.2.9");

/// What a file contained.
#[derive(Debug, Default)]
pub struct Import {
    /// Certificates of other people, or of the user if the file had no private key.
    pub certificates: Vec<Certificate>,
    /// Certificates with their private keys.
    pub own: Vec<OwnCertificate>,
    /// Number of keys and certificates left out because they are damaged or of a kind that
    /// Postrider cannot use. Authorities do not count: they are part of the certificates above.
    pub skipped: usize,
}

/// Why reading a file failed.
enum Failure {
    Damaged,
    /// The password is wrong, or damage looks like it.
    Password,
    /// Protected in a way that is not known.
    Unknown,
}

impl From<Malformed> for Failure {
    fn from(_: Malformed) -> Self {
        Self::Damaged
    }
}

/// Reads a PKCS #12 file, certificates (DER, PEM or PKCS #7) or private keys in PEM together with
/// their certificates.
///
/// A missing or wrong password is an [`ErrorKind::Auth`](pr_types::ErrorKind::Auth) error.
pub fn import(data: &[u8], password: Option<&SecretString>) -> Result<Import> {
    if data.len() > MAX_FILE {
        return Err(Error::invalid("The file is too large for a certificate."));
    }
    let password = password.map(|p| p.expose_secret()).unwrap_or_default();
    let mut found = Found {
        password,
        work: MAX_WORK,
        keys: Vec::new(),
        certificates: Vec::new(),
        odd_keys: 0,
        odd_certificates: 0,
    };
    let blocks = pem_blocks(data);
    let result = if blocks.is_empty() {
        found.binary(data)
    } else {
        blocks
            .into_iter()
            .try_for_each(|(label, der)| found.pem(&label, &der))
    };
    match result {
        Ok(()) => found.finish(),
        Err(Failure::Damaged) => Err(Error::invalid(
            "The file is damaged, or it is not a certificate.",
        )),
        Err(Failure::Unknown) => Err(Error::unsupported(
            "The file is protected in a way that Postrider cannot open.",
        )),
        Err(Failure::Password) if password.is_empty() => {
            Err(Error::auth("The file is protected by a password."))
        }
        Err(Failure::Password) => Err(Error::auth("The password of the file is wrong.")),
    }
}

/// Finds blocks between BEGIN and END lines. What cannot be decoded is left out.
fn pem_blocks(data: &[u8]) -> Vec<(String, Zeroizing<Vec<u8>>)> {
    // Files are edited by hand, so be generous about how the base64 ends.
    const LENIENT: GeneralPurpose = GeneralPurpose::new(
        &alphabet::STANDARD,
        GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    // Bytes, because the notes between the blocks can be in any encoding.
    fn split<'a>(data: &'a [u8], mark: &[u8]) -> Option<(&'a [u8], &'a [u8])> {
        let at = data.windows(mark.len()).position(|w| w == mark)?;
        Some((data.get(..at)?, data.get(at + mark.len()..)?))
    }
    let mut blocks = Vec::new();
    let mut rest = data;
    while let Some((_, after)) = split(rest, b"-----BEGIN ") {
        let Some((label, body)) = split(after, b"-----") else {
            break;
        };
        let end = [b"-----END ", label, b"-----"].concat();
        let Some((body, after)) = split(body, &end) else {
            break;
        };
        rest = after;
        // Lines such as "Proc-Type: 4,ENCRYPTED" come before the content.
        let lines = body
            .split(|b| *b == b'\n')
            .map(<[u8]>::trim_ascii)
            .filter(|line| !line.contains(&b':'));
        // Enough room from the start, because growing would leave copies of private keys behind.
        let mut encoded = Zeroizing::new(Vec::with_capacity(body.len()));
        lines.for_each(|line| encoded.extend_from_slice(line));
        if let Ok(der) = LENIENT.decode(&*encoded)
            && blocks.len() < MAX_ENTRIES
        {
            let label = String::from_utf8_lossy(label).into_owned();
            blocks.push((label, Zeroizing::new(der)));
        }
    }
    blocks
}

struct Found<'a> {
    password: &'a str,
    /// Hash operations left.
    work: u32,
    keys: Vec<PrivatePart>,
    certificates: Vec<(Vec<u8>, Facts)>,
    /// Private keys of a kind that is not supported.
    odd_keys: usize,
    /// Certificates that cannot be read.
    odd_certificates: usize,
}

impl Found<'_> {
    fn pem(&mut self, label: &str, der: &[u8]) -> Result<(), Failure> {
        match label {
            "CERTIFICATE" | "X509 CERTIFICATE" | "TRUSTED CERTIFICATE" => {
                self.certificate(Reader::new(der).take(SEQUENCE)?.raw);
            }
            "PKCS7" | "CMS" | "PKCS #7 SIGNED DATA" => self.bundle(der)?,
            "PRIVATE KEY" => self.key(der),
            "ENCRYPTED PRIVATE KEY" => self.protected_key(Reader::new(der))?,
            "RSA PRIVATE KEY" => {
                Reader::single(der, SEQUENCE).map_err(|_| Failure::Unknown)?;
                self.key(&private_key_info(
                    &asn1::algorithm(RSA, &[asn1::NULL, 0]),
                    der,
                ));
            }
            "EC PRIVATE KEY" => {
                let mut fields = Reader::single(der, SEQUENCE)
                    .map_err(|_| Failure::Unknown)?
                    .reader();
                // Version and the number that is the key.
                fields.take(INTEGER)?;
                fields.take(OCTET_STRING)?;
                let curve = fields.take(context_constructed(0))?.content;
                self.key(&private_key_info(&asn1::algorithm(EC, curve), der));
            }
            _ => {}
        }
        Ok(())
    }

    fn binary(&mut self, data: &[u8]) -> Result<(), Failure> {
        // A PKCS #12 file starts with a version, a bundle with an identifier, a certificate with
        // its content.
        let fields = Reader::new(data).sequence()?;
        match fields.peek() {
            Some(INTEGER) => self.pkcs12(fields),
            Some(asn1::OID) => self.bundle(data),
            _ => {
                self.certificate(Reader::new(data).take(SEQUENCE)?.raw);
                Ok(())
            }
        }
    }

    fn certificate(&mut self, der: &[u8]) {
        if self.certificates.iter().any(|(known, _)| known == der) {
            return;
        }
        match Facts::read(der) {
            Some(facts) if self.certificates.len() < MAX_ENTRIES => {
                self.certificates.push((der.to_vec(), facts));
            }
            _ => self.odd_certificates += 1,
        }
    }

    fn bundle(&mut self, der: &[u8]) -> Result<(), Failure> {
        signed::certificates(der)?
            .into_iter()
            .for_each(|der| self.certificate(der));
        Ok(())
    }

    fn key(&mut self, der: &[u8]) {
        match PrivatePart::read(der) {
            Ok(key) if self.keys.len() < MAX_ENTRIES => self.keys.push(key),
            _ => self.odd_keys += 1,
        }
    }

    /// `EncryptedPrivateKeyInfo`
    fn protected_key(&mut self, mut reader: Reader<'_>) -> Result<(), Failure> {
        let mut fields = reader.sequence()?;
        let algorithm = fields.sequence()?;
        let content = fields.string(OCTET_STRING)?;
        let der = self.decrypt(algorithm, content)?;
        self.key(&der);
        Ok(())
    }

    fn pkcs12(&mut self, mut file: Reader<'_>) -> Result<(), Failure> {
        file.number()?;
        let mut content = file.sequence()?;
        if content.oid()? != DATA {
            // Signed instead of protected by a password, which nobody uses.
            return Err(Failure::Unknown);
        }
        let safe = content
            .take(context_constructed(0))?
            .reader()
            .string(OCTET_STRING)?
            .octets()?;
        if let Some(mac) = file.optional(SEQUENCE)? {
            self.check_mac(mac.reader(), &safe)?;
        }
        let mut parts = Reader::new(&safe).sequence()?;
        while !parts.is_empty() {
            let mut part = parts.sequence()?;
            let kind = part.oid()?;
            let mut content = part.take(context_constructed(0))?.reader();
            if kind == DATA {
                self.bags(&content.string(OCTET_STRING)?.octets()?)?;
            } else if kind == ENCRYPTED_DATA {
                let mut fields = content.sequence()?;
                fields.number()?;
                let mut content = fields.sequence()?;
                content.oid()?;
                let algorithm = content.sequence()?;
                let content = content.string(context(0))?;
                let plain = self.decrypt(algorithm, content)?;
                self.bags(&plain)?;
            } else {
                return Err(Failure::Unknown);
            }
        }
        Ok(())
    }

    /// `SafeContents`
    fn bags(&mut self, data: &[u8]) -> Result<(), Failure> {
        let mut open = vec![Reader::new(data).sequence()?];
        let mut count = 0;
        while let Some(bags) = open.last_mut() {
            if bags.is_empty() {
                open.pop();
                continue;
            }
            count += 1;
            if count > MAX_ENTRIES {
                return Err(Failure::Damaged);
            }
            let mut bag = bags.sequence()?;
            let kind = bag.oid()?;
            let mut value = bag.take(context_constructed(0))?.reader();
            match kind {
                KEY_BAG => self.key(&Zeroizing::new(value.take(SEQUENCE)?.to_der()?)),
                PROTECTED_KEY_BAG => self.protected_key(value)?,
                CERTIFICATE_BAG => {
                    let mut fields = value.sequence()?;
                    if fields.oid()? == X509 {
                        let der = fields
                            .take(context_constructed(0))?
                            .reader()
                            .string(OCTET_STRING)?
                            .octets()?;
                        self.certificate(&der);
                    }
                }
                NESTED_BAG => open.push(value.sequence()?),
                // Revocation lists and other secrets.
                _ => {}
            }
        }
        Ok(())
    }

    fn check_mac(&mut self, mut mac: Reader<'_>, safe: &[u8]) -> Result<(), Failure> {
        let mut info = mac.sequence()?;
        let mut algorithm = info.sequence()?;
        let expected = info.take(OCTET_STRING)?.content;
        let salt = mac.take(OCTET_STRING)?.content;
        let rounds = if mac.is_empty() { 1 } else { mac.number()? };
        let id = algorithm.oid()?;
        if id == PBMAC1 {
            let mut parameters = algorithm.sequence()?;
            let derivation = Derivation::read(parameters.sequence()?)?;
            let hash = hmac_hash(parameters.sequence()?.oid()?).ok_or(Failure::Unknown)?;
            let key = derivation.key(self.password, None, &mut self.work)?;
            return if hmac_is(hash, &key, safe, expected) {
                Ok(())
            } else {
                Err(Failure::Password)
            };
        }
        let hash = Hash::from_id(id).ok_or(Failure::Unknown)?;
        for password in passwords(self.password) {
            let key = derive(hash, &password, salt, 3, rounds, hash.len(), &mut self.work)?;
            if hmac_is(hash, &key, safe, expected) {
                return Ok(());
            }
        }
        Err(Failure::Password)
    }

    /// Decrypts something that is protected by the password.
    fn decrypt(
        &mut self,
        mut algorithm: Reader<'_>,
        content: Element<'_>,
    ) -> Result<Zeroizing<Vec<u8>>, Failure> {
        let id = algorithm.oid()?;
        let try_key = |cipher: &Cipher, key: &[u8]| -> Result<Zeroizing<Vec<u8>>, Failure> {
            let mut data = Zeroizing::new(content.octets()?.into_owned());
            cipher
                .decrypt(key, &mut data, &[], &[])
                .ok_or(Failure::Password)?;
            // One wrong key in 256 yields something, but not something sensible.
            Reader::new(&data)
                .take(SEQUENCE)
                .map_err(|_| Failure::Password)?;
            Ok(data)
        };
        if id == PBES2 {
            let mut parameters = algorithm.sequence()?;
            let derivation = Derivation::read(parameters.sequence()?)?;
            let cipher = Cipher::read(parameters.sequence()?)?.filter(|c| !c.is_authenticated());
            let cipher = cipher.ok_or(Failure::Unknown)?;
            let key = derivation.key(self.password, cipher.key_len(), &mut self.work)?;
            return try_key(&cipher, &key);
        }
        const OLD: [(ObjectIdentifier, Kind, usize); 4] = [
            (self::id("1.2.840.113549.1.12.1.3"), Kind::TripleDes, 24),
            (self::id("1.2.840.113549.1.12.1.4"), Kind::TripleDes, 16),
            (self::id("1.2.840.113549.1.12.1.5"), Kind::Rc2(128), 16),
            (self::id("1.2.840.113549.1.12.1.6"), Kind::Rc2(40), 5),
        ];
        let (_, kind, len) = OLD
            .iter()
            .find(|(known, ..)| *known == id)
            .ok_or(Failure::Unknown)?;
        let mut parameters = algorithm.sequence()?;
        let salt = parameters.take(OCTET_STRING)?.content;
        let rounds = parameters.number()?;
        for password in passwords(self.password) {
            let mut key = derive(Hash::Sha1, &password, salt, 1, rounds, *len, &mut self.work)?;
            if *kind == Kind::TripleDes && key.len() == 16 {
                key.extend_from_within(..8);
            }
            let iv = derive(Hash::Sha1, &password, salt, 2, rounds, 8, &mut self.work)?;
            let cipher = Cipher::new(*kind, &iv).ok_or(Failure::Unknown)?;
            if let Ok(plain) = try_key(&cipher, &key) {
                return Ok(plain);
            }
        }
        Err(Failure::Password)
    }

    /// Puts together what belongs together.
    fn finish(self) -> Result<Import> {
        let mut import = Import {
            skipped: self.odd_keys + self.odd_certificates,
            ..Default::default()
        };
        let mut alone = 0;
        for key in self.keys {
            let public = key.public();
            // After a renewal both certificates can be for the same key.
            for (cert, _) in self
                .certificates
                .iter()
                .filter(|(_, facts)| facts.key == public)
            {
                if import.own.iter().all(|own| own.cert.der != *cert)
                    && let Some(cert) = Certificate::new(cert, &self.certificates)
                {
                    import.own.extend(OwnCertificate::new(cert, key.clone()));
                }
            }
            // Such as the one from before a renewal. It must not keep the others from being imported.
            if !self
                .certificates
                .iter()
                .any(|(_, facts)| facts.key == public)
            {
                alone += 1;
            }
        }
        if alone > 0 && import.own.is_empty() {
            return Err(Error::invalid(
                "The file has a private key, but not the certificate that belongs to it.",
            ));
        }
        import.skipped += alone;
        // The rest are authorities, or people if they did not issue any of the others.
        for (der, facts) in &self.certificates {
            let issued = self
                .certificates
                .iter()
                .any(|(other, f)| other != der && f.issuer == facts.subject);
            let person = !issued && !(facts.authority && !facts.has_emails());
            if person && import.own.iter().all(|own| own.cert.der != *der) {
                import
                    .certificates
                    .extend(Certificate::new(der, &self.certificates));
            }
        }
        if self.odd_keys > 0 && import.own.is_empty() {
            return Err(Error::unsupported(
                "The private key is of a kind that Postrider cannot use.",
            ));
        }
        if import.own.is_empty() && import.certificates.is_empty() {
            return Err(Error::invalid(if self.certificates.is_empty() {
                "No certificate was found."
            } else {
                "The file only has certificates of authorities, not of a person."
            }));
        }
        Ok(import)
    }
}

/// `PrivateKeyInfo` around a key in an older format.
fn private_key_info(algorithm: &[u8], key: &[u8]) -> Zeroizing<Vec<u8>> {
    let key = Zeroizing::new(asn1::octets(key));
    Zeroizing::new(asn1::sequence(&[&asn1::number(0), algorithm, &key]))
}

/// The forms in which a password goes into the old derivation: UTF-16 with a zero at the end.
/// Programs disagree about what no password is.
fn passwords(password: &str) -> Vec<Zeroizing<Vec<u8>>> {
    let mut wide = Zeroizing::new(Vec::with_capacity(password.len() * 2 + 2));
    for unit in password.encode_utf16().chain([0]) {
        wide.extend_from_slice(&unit.to_be_bytes());
    }
    let mut all = vec![wide];
    if password.is_empty() {
        all.push(Zeroizing::default());
    }
    all
}

/// The derivation of PKCS #12 (RFC 7292, appendix B). `purpose` is 1 for keys, 2 for
/// initialisation vectors and 3 for checksums.
fn derive(
    hash: Hash,
    password: &[u8],
    salt: &[u8],
    purpose: u8,
    rounds: u32,
    len: usize,
    work: &mut u32,
) -> Result<Zeroizing<Vec<u8>>, Failure> {
    let blocks = len.div_ceil(hash.len());
    spend(work, rounds, blocks)?;
    let v = hash.block_len();
    let fill = |bytes: &[u8]| -> Vec<u8> {
        let len = bytes.len().div_ceil(v) * v;
        bytes.iter().copied().cycle().take(len).collect()
    };
    let mut input = Zeroizing::new([fill(salt), fill(password)].concat());
    // The caller may add eight bytes.
    let mut out = Zeroizing::new(Vec::with_capacity(blocks * hash.len() + 8));
    with_hash!(hash, D => {
        use digest::Digest as _;
        for block in 1..=blocks {
            let mut a = D::new().chain_update(vec![purpose; v]).chain_update(&*input).finalize();
            for _ in 1..rounds {
                a = D::digest(a);
            }
            out.extend_from_slice(&a);
            if block < blocks {
                // Every block of the input grows by the result plus one, as large numbers.
                for part in input.chunks_exact_mut(v) {
                    let mut carry = 1;
                    for (i, byte) in part.iter_mut().enumerate().rev() {
                        let sum = u16::from(*byte) + u16::from(a[i % a.len()]) + carry;
                        *byte = sum as u8;
                        carry = sum >> 8;
                    }
                }
            }
        }
    });
    out.truncate(len);
    Ok(out)
}

fn spend(work: &mut u32, rounds: u32, blocks: usize) -> Result<(), Failure> {
    let cost = u32::try_from(blocks)
        .ok()
        .and_then(|blocks| rounds.checked_mul(blocks))
        .ok_or(Failure::Unknown)?;
    *work = work.checked_sub(cost).ok_or(Failure::Unknown)?;
    Ok(())
}

/// How PBKDF2 is to be used.
struct Derivation<'a> {
    salt: &'a [u8],
    rounds: u32,
    len: Option<usize>,
    hash: Hash,
}

impl<'a> Derivation<'a> {
    fn read(mut algorithm: Reader<'a>) -> Result<Self, Failure> {
        if algorithm.oid()? != PBKDF2 {
            return Err(Failure::Unknown);
        }
        let mut parameters = algorithm.sequence()?;
        let salt = parameters.take(OCTET_STRING)?.content;
        let rounds = parameters.number()?;
        let len = parameters
            .optional(INTEGER)?
            .map(|n| n.number())
            .transpose()?
            .map(|n| n as usize);
        let hash = match parameters.optional(SEQUENCE)? {
            Some(function) => hmac_hash(function.reader().oid()?).ok_or(Failure::Unknown)?,
            None => Hash::Sha1,
        };
        Ok(Self {
            salt,
            rounds,
            len,
            hash,
        })
    }

    fn key(
        &self,
        password: &str,
        len: Option<usize>,
        work: &mut u32,
    ) -> Result<Zeroizing<Vec<u8>>, Failure> {
        let len = len
            .or(self.len)
            .filter(|len| (1..=128).contains(len))
            .ok_or(Failure::Unknown)?;
        // Every round hashes twice.
        spend(work, self.rounds, 2 * len.div_ceil(self.hash.len()))?;
        let mut key = Zeroizing::new(vec![0; len]);
        let password = password.as_bytes();
        with_hash!(self.hash, D => pbkdf2::pbkdf2_hmac::<D>(password, self.salt, self.rounds.max(1), &mut key));
        Ok(key)
    }
}

fn hmac_hash(id: ObjectIdentifier) -> Option<Hash> {
    const HMAC_SHA1: ObjectIdentifier = self::id("1.2.840.113549.2.7");
    const HMAC_SHA384: ObjectIdentifier = self::id("1.2.840.113549.2.10");
    const HMAC_SHA512: ObjectIdentifier = self::id("1.2.840.113549.2.11");
    match id {
        HMAC_SHA1 => Some(Hash::Sha1),
        HMAC_SHA256 => Some(Hash::Sha256),
        HMAC_SHA384 => Some(Hash::Sha384),
        HMAC_SHA512 => Some(Hash::Sha512),
        _ => None,
    }
}

fn hmac_is(hash: Hash, key: &[u8], data: &[u8], expected: &[u8]) -> bool {
    with_hash!(hash, D => {
        Hmac::<D>::new_from_slice(key).is_ok_and(|mac| mac.chain_update(data).verify_slice(expected).is_ok())
    })
}

impl OwnCertificate {
    /// The certificate with its private key and the authorities as a PKCS #12 file, for a backup or
    /// another program.
    ///
    /// Protected with AES-256 and PBKDF2, as OpenSSL 3 does it. Old versions of Windows and macOS do
    /// not read that, but what they do read is no longer safe.
    pub fn to_pkcs12(&self, password: &SecretString) -> Result<Zeroizing<Vec<u8>>> {
        let password = password.expose_secret();
        if password.is_empty() {
            return Err(Error::invalid(
                "Choose a password to protect the exported private key.",
            ));
        }
        let attributes = {
            use sha1::Digest as _;
            let key_id = asn1::octets(&sha1::Sha1::digest(&self.cert.der));
            asn1::set(vec![asn1::sequence(&[
                &asn1::oid(LOCAL_KEY_ID),
                &asn1::set(vec![key_id]),
            ])])
        };
        let bag = |kind, value: &[u8], attributes: &[u8]| {
            asn1::sequence(&[
                &asn1::oid(kind),
                &asn1::element(context_constructed(0), &[value]),
                attributes,
            ])
        };
        let mut certificates = Vec::new();
        for der in std::iter::once(&self.cert.der).chain(&self.cert.chain) {
            let der = asn1::element(context_constructed(0), &[&asn1::octets(der)]);
            let value = asn1::sequence(&[&asn1::oid(X509), &der]);
            let own = if certificates.is_empty() {
                attributes.as_slice()
            } else {
                &[]
            };
            certificates.push(bag(CERTIFICATE_BAG, &value, own));
        }
        let certificates =
            asn1::sequence(&certificates.iter().map(Vec::as_slice).collect::<Vec<_>>());

        let (algorithm, content) = protect(password, &certificates)?;
        let content = asn1::sequence(&[
            &asn1::oid(DATA),
            &algorithm,
            &asn1::element(context(0), &[&content]),
        ]);
        let content = asn1::sequence(&[&asn1::number(0), &content]);
        let first = asn1::sequence(&[
            &asn1::oid(ENCRYPTED_DATA),
            &asn1::element(context_constructed(0), &[&content]),
        ]);

        let (algorithm, content) = protect(password, &self.key_der()?)?;
        let key = asn1::sequence(&[&algorithm, &asn1::octets(&content)]);
        let second = plain_content(&asn1::sequence(&[&bag(
            PROTECTED_KEY_BAG,
            &key,
            &attributes,
        )]));

        let safe = asn1::sequence(&[&first, &second]);
        let mut salt = [0; 16];
        rand::rng().fill_bytes(&mut salt);
        let hash = Hash::Sha256;
        let failed = |_| Error::internal("The file could not be protected.");
        let wide = passwords(password).swap_remove(0);
        let key = derive(
            hash,
            &wide,
            &salt,
            3,
            MAC_ROUNDS,
            hash.len(),
            &mut MAX_WORK.clone(),
        )
        .map_err(failed)?;
        let mac =
            Hmac::<sha2::Sha256>::new_from_slice(&key).map_err(|_| failed(Failure::Damaged))?;
        let mac = mac.chain_update(&safe).finalize().into_bytes();
        let digest = asn1::algorithm(hash.id(), &[asn1::NULL, 0]);
        let mac = asn1::sequence(&[
            &asn1::sequence(&[&digest, &asn1::octets(&mac)]),
            &asn1::octets(&salt),
            &asn1::number(MAC_ROUNDS),
        ]);
        Ok(Zeroizing::new(asn1::sequence(&[
            &asn1::number(3),
            &plain_content(&safe),
            &mac,
        ])))
    }
}

/// `ContentInfo` around data as it is.
fn plain_content(data: &[u8]) -> Vec<u8> {
    asn1::sequence(&[
        &asn1::oid(DATA),
        &asn1::element(context_constructed(0), &[&asn1::octets(data)]),
    ])
}

/// Encrypts with a password. Returns the algorithm with its parameters and the result.
fn protect(password: &str, data: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut salt = [0; 16];
    rand::rng().fill_bytes(&mut salt);
    let mut key = Zeroizing::new([0; 32]);
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(password.as_bytes(), &salt, KEY_ROUNDS, &mut *key);
    let cipher = Cipher::aes256(false);
    let mut content = Vec::with_capacity(cipher.encrypted_len(data.len()));
    content.extend_from_slice(data);
    cipher
        .encrypt(&key, &mut content, 0)
        .ok_or_else(|| Error::internal("The file could not be protected."))?;
    let function = asn1::algorithm(HMAC_SHA256, &[asn1::NULL, 0]);
    let derivation = asn1::sequence(&[&asn1::octets(&salt), &asn1::number(KEY_ROUNDS), &function]);
    let parameters = asn1::sequence(&[&asn1::algorithm(PBKDF2, &derivation), &cipher.algorithm()]);
    Ok((asn1::algorithm(PBES2, &parameters), content))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test vectors that go around since the first implementations, for "smeg" and "queeg".
    #[test]
    fn old_derivation() {
        let salt = [0x0a, 0x58, 0xcf, 0x64, 0x53, 0x0d, 0x82, 0x3f];
        let check = |password: &str, salt: &[u8], purpose, rounds, expected: &str| {
            let password = passwords(password).swap_remove(0);
            let key = derive(
                Hash::Sha1,
                &password,
                salt,
                purpose,
                rounds,
                expected.len() / 2,
                &mut MAX_WORK.clone(),
            );
            assert_eq!(crate::text::hex(&key.ok().unwrap()), expected);
        };
        check(
            "smeg",
            &salt,
            1,
            1,
            "8AAAE6297B6CB04642AB5B077851284EB7128F1A2A7FBCA3",
        );
        check("smeg", &salt, 2, 1, "79993DFE048D3B76");
        let salt = [0x05, 0xde, 0xc9, 0x59, 0xac, 0xff, 0x72, 0xf7];
        check(
            "queeg",
            &salt,
            1,
            1000,
            "ED2034E36328830FF09DF1E1A07DD357185DAC0D4F9EB3D4",
        );
        check("queeg", &salt, 2, 1000, "11DEDAD7758D4860");
    }

    /// A file asks for any number of rounds before it can be told whether the password is right.
    #[test]
    fn files_that_ask_for_too_much() {
        let start = std::time::Instant::now();
        let salt = asn1::octets(b"salt");
        let old = |rounds| {
            asn1::algorithm(
                id("1.2.840.113549.1.12.1.3"),
                &asn1::sequence(&[&salt, &asn1::number(rounds)]),
            )
        };
        let new = |rounds| {
            let derivation =
                asn1::algorithm(PBKDF2, &asn1::sequence(&[&salt, &asn1::number(rounds)]));
            asn1::algorithm(
                PBES2,
                &asn1::sequence(&[&derivation, &Cipher::aes256(false).algorithm()]),
            )
        };
        let bag = |algorithm: &[u8]| {
            let key = asn1::sequence(&[algorithm, &asn1::octets(&[0; 32])]);
            asn1::sequence(&[
                &asn1::oid(PROTECTED_KEY_BAG),
                &asn1::element(context_constructed(0), &[&key]),
            ])
        };
        let file = |bags: &[u8], mac: &[u8]| {
            let safe = asn1::sequence(&[&plain_content(bags)]);
            asn1::sequence(&[&asn1::number(3), &plain_content(&safe), mac])
        };
        let mac = |rounds| {
            let digest = asn1::sequence(&[&Hash::Sha1.algorithm(), &asn1::octets(&[0; 20])]);
            asn1::sequence(&[&digest, &salt, &asn1::number(rounds)])
        };
        let nothing = asn1::sequence(&[]);
        let too_much = [
            file(&asn1::sequence(&[&bag(&old(u32::MAX))]), &[]),
            file(&asn1::sequence(&[&bag(&old(MAX_WORK / 2 + 1))]), &[]),
            file(&asn1::sequence(&[&bag(&new(u32::MAX))]), &[]),
            file(&nothing, &mac(u32::MAX)),
            file(&nothing, &mac(MAX_WORK + 1)),
        ];
        for file in too_much {
            assert_eq!(
                import(&file, Some(&"x".into())).unwrap_err().kind,
                pr_types::ErrorKind::Unsupported
            );
        }
        for file in [
            file(&asn1::sequence(&[&bag(&old(1))]), &[]),
            file(&nothing, &mac(1)),
        ] {
            assert_eq!(
                import(&file, Some(&"x".into())).unwrap_err().kind,
                pr_types::ErrorKind::Auth
            );
        }
        assert_eq!(
            import(&file(&nothing, &[]), None).unwrap_err().message,
            "No certificate was found."
        );
        // Bags inside bags inside bags.
        let nested = (0..5000).fold(nothing, |inner, _| {
            asn1::sequence(&[&asn1::sequence(&[
                &asn1::oid(NESTED_BAG),
                &asn1::element(context_constructed(0), &[&inner]),
            ])])
        });
        assert_eq!(
            import(&file(&nested, &[]), None).unwrap_err().kind,
            pr_types::ErrorKind::Invalid
        );
        assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
    }

    #[test]
    fn work_is_limited() {
        let mut work = 1000;
        assert!(derive(Hash::Sha1, b"", b"", 1, 400, 40, &mut work).is_ok());
        assert_eq!(work, 200);
        assert!(derive(Hash::Sha1, b"", b"", 1, u32::MAX, 40, &mut work).is_err());
        assert!(derive(Hash::Sha1, b"", b"", 1, 201, 20, &mut work).is_err());
        let derivation = Derivation {
            salt: &[],
            rounds: 51,
            len: None,
            hash: Hash::Sha256,
        };
        assert!(derivation.key("", Some(64), &mut work).is_err());
        assert!(derivation.key("", Some(32), &mut work).is_ok());
    }

    #[test]
    fn pem() {
        let text = "junk\n-----BEGIN A B-----\r\nProc-Type: 4,x\r\n\r\nAA E=\r\n-----END A B-----\n-----BEGIN C-----\nAQ\n-----END C-----";
        let blocks = pem_blocks(text.as_bytes());
        // A blank inside a line is not base64, so the first block is left out.
        assert_eq!(blocks.len(), 1);
        assert_eq!((blocks[0].0.as_str(), &blocks[0].1[..]), ("C", &[1][..]));
        assert!(pem_blocks(b"-----BEGIN C-----\nAQ==\n").is_empty());
        // Whatever encoding the notes around it are in.
        let latin1 = pem_blocks(b"Schl\xfcssel\n-----BEGIN C-----\nAQ==\n-----END C-----\n\xe4");
        assert_eq!(latin1.len(), 1);
    }
}
