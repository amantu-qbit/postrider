//! Hashes, keys and signatures as certificates and messages name them.

use super::asn1::{self, Malformed, Reader, Res, context_constructed};
use digest::Digest;
use p256::elliptic_curve::ecdh::diffie_hellman;
use rsa::pkcs1::DecodeRsaPublicKey as _;
use rsa::pkcs8::{DecodePrivateKey as _, EncodePrivateKey as _};
use rsa::traits::PublicKeyParts as _;
use rsa::{Pkcs1v15Sign, Pss};
use signature_traits::{PrehashSigner as _, PrehashVerifier as _};
use x509_cert::der::Decode as _;
use x509_cert::der::asn1::ObjectIdentifier;
use x509_cert::spki::SubjectPublicKeyInfoOwned;
use zeroize::Zeroizing;

use p256::ecdsa::signature::hazmat as signature_traits;

const fn id(text: &str) -> ObjectIdentifier {
    ObjectIdentifier::new_unwrap(text)
}

pub(super) const RSA: ObjectIdentifier = id("1.2.840.113549.1.1.1");
const RSA_PSS: ObjectIdentifier = id("1.2.840.113549.1.1.10");
const MGF1: ObjectIdentifier = id("1.2.840.113549.1.1.8");
pub(super) const EC: ObjectIdentifier = id("1.2.840.10045.2.1");
const P256: ObjectIdentifier = id("1.2.840.10045.3.1.7");
const P384: ObjectIdentifier = id("1.3.132.0.34");
const P521: ObjectIdentifier = id("1.3.132.0.35");
const BRAINPOOL_P256: ObjectIdentifier = id("1.3.36.3.3.2.8.1.1.7");
const BRAINPOOL_P384: ObjectIdentifier = id("1.3.36.3.3.2.8.1.1.11");

/// Gives a curve the names that the crates of the others have.
macro_rules! curve {
    ($name:ident, $curve:ty) => {
        mod $name {
            use p256::elliptic_curve;

            pub type PublicKey = elliptic_curve::PublicKey<$curve>;
            pub type SecretKey = elliptic_curve::SecretKey<$curve>;

            pub mod ecdsa {
                pub type DerSignature = ::ecdsa::der::Signature<$curve>;
                pub type SigningKey = ::ecdsa::SigningKey<$curve>;
                pub type VerifyingKey = ::ecdsa::VerifyingKey<$curve>;
            }

            pub mod ecdh {
                pub type EphemeralSecret = super::elliptic_curve::ecdh::EphemeralSecret<$curve>;
            }
        }
    };
}
// Common in Germany, above all with public authorities.
curve!(brainpool256, ::bp256::BrainpoolP256r1);
curve!(brainpool384, ::bp384::BrainpoolP384r1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Hash {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

/// Runs a piece of code with the type of the hash.
macro_rules! with_hash {
    ($hash:expr, $d:ident => $run:expr) => {
        match $hash {
            $crate::smime::keys::Hash::Sha1 => {
                type $d = sha1::Sha1;
                $run
            }
            $crate::smime::keys::Hash::Sha256 => {
                type $d = sha2::Sha256;
                $run
            }
            $crate::smime::keys::Hash::Sha384 => {
                type $d = sha2::Sha384;
                $run
            }
            $crate::smime::keys::Hash::Sha512 => {
                type $d = sha2::Sha512;
                $run
            }
        }
    };
}
pub(super) use with_hash;

impl Hash {
    const ALL: [(Self, ObjectIdentifier); 4] = [
        (Self::Sha1, id("1.3.14.3.2.26")),
        (Self::Sha256, id("2.16.840.1.101.3.4.2.1")),
        (Self::Sha384, id("2.16.840.1.101.3.4.2.2")),
        (Self::Sha512, id("2.16.840.1.101.3.4.2.3")),
    ];

    pub fn from_id(id: ObjectIdentifier) -> Option<Self> {
        Self::ALL
            .iter()
            .find(|(_, known)| *known == id)
            .map(|(hash, _)| *hash)
    }

    pub fn id(self) -> ObjectIdentifier {
        Self::ALL[self as usize].1
    }

    /// As an algorithm identifier. Without parameters, as RFC 5754 wants it.
    pub fn algorithm(self) -> Vec<u8> {
        asn1::algorithm(self.id(), &[])
    }

    /// Length of the result in bytes.
    pub fn len(self) -> usize {
        with_hash!(self, D => <D as Digest>::output_size())
    }

    /// Size of the blocks it works on, in bytes.
    pub fn block_len(self) -> usize {
        match self {
            Self::Sha1 | Self::Sha256 => 64,
            Self::Sha384 | Self::Sha512 => 128,
        }
    }

    pub fn hasher(self) -> Box<dyn digest::DynDigest + Send> {
        with_hash!(self, D => Box::new(D::new()))
    }

    pub fn of(self, data: &[u8]) -> Vec<u8> {
        with_hash!(self, D => D::digest(data).to_vec())
    }
}

/// A way to sign.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Scheme {
    RsaPkcs1(Hash),
    RsaPss(Hash, usize),
    Ecdsa(Hash),
}

impl Scheme {
    /// Reads an algorithm identifier. `digest` is the hash that the message names elsewhere, for
    /// identifiers that only say what kind of key it is.
    pub fn read(algorithm: Reader<'_>, digest: Hash) -> Res<Option<Self>> {
        let mut algorithm = algorithm;
        let id = algorithm.oid()?;
        let known = [
            (RSA, Self::RsaPkcs1(digest)),
            (self::id("1.2.840.113549.1.1.5"), Self::RsaPkcs1(Hash::Sha1)),
            (
                self::id("1.2.840.113549.1.1.11"),
                Self::RsaPkcs1(Hash::Sha256),
            ),
            (
                self::id("1.2.840.113549.1.1.12"),
                Self::RsaPkcs1(Hash::Sha384),
            ),
            (
                self::id("1.2.840.113549.1.1.13"),
                Self::RsaPkcs1(Hash::Sha512),
            ),
            (EC, Self::Ecdsa(digest)),
            (self::id("1.2.840.10045.4.1"), Self::Ecdsa(Hash::Sha1)),
            (self::id("1.2.840.10045.4.3.2"), Self::Ecdsa(Hash::Sha256)),
            (self::id("1.2.840.10045.4.3.3"), Self::Ecdsa(Hash::Sha384)),
            (self::id("1.2.840.10045.4.3.4"), Self::Ecdsa(Hash::Sha512)),
        ];
        if id == RSA_PSS {
            let (hash, mask_hash, salt) = pss_parameters(algorithm)?;
            // The parameters allow two different hashes, which nobody uses.
            return Ok(hash
                .filter(|h| mask_hash == Some(*h))
                .map(|h| Self::RsaPss(h, salt)));
        }
        Ok(known
            .iter()
            .find(|(known, _)| *known == id)
            .map(|(_, scheme)| *scheme))
    }

    pub fn hash(self) -> Hash {
        match self {
            Self::RsaPkcs1(h) | Self::RsaPss(h, _) | Self::Ecdsa(h) => h,
        }
    }
}

/// Hash, hash of the mask, and length of the salt.
fn pss_parameters(algorithm: Reader<'_>) -> Res<(Option<Hash>, Option<Hash>, usize)> {
    let (mut hash, mut mask, mut salt) = (Some(Hash::Sha1), Some(Hash::Sha1), 20);
    let mut algorithm = algorithm;
    if algorithm.is_empty() {
        return Ok((hash, mask, salt));
    }
    let mut parameters = algorithm.sequence()?;
    if let Some(field) = parameters.optional(context_constructed(0))? {
        hash = Hash::from_id(field.reader().sequence()?.oid()?);
    }
    if let Some(field) = parameters.optional(context_constructed(1))? {
        mask = read_mask(field.reader())?;
    }
    if let Some(field) = parameters.optional(context_constructed(2))? {
        salt = field.reader().number()? as usize;
    }
    Ok((hash, mask, salt))
}

/// The hash of the mask generation function, of which there is only one.
pub(super) fn read_mask(field: Reader<'_>) -> Res<Option<Hash>> {
    let mut field = field;
    let mut function = field.sequence()?;
    if function.oid()? != MGF1 {
        return Ok(None);
    }
    Ok(Hash::from_id(function.sequence()?.oid()?))
}

/// The public key in a certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PublicPart {
    Rsa(rsa::PublicKey),
    P256(p256::PublicKey),
    P384(p384::PublicKey),
    P521(p521::PublicKey),
    Brainpool256(brainpool256::PublicKey),
    Brainpool384(brainpool384::PublicKey),
    /// Something else, or damaged.
    Unknown,
}

impl PublicPart {
    pub fn read(info: &SubjectPublicKeyInfoOwned) -> Self {
        let bits = info.subject_public_key.raw_bytes();
        let curve = || {
            info.algorithm
                .parameters
                .as_ref()?
                .decode_as::<ObjectIdentifier>()
                .ok()
        };
        macro_rules! point {
            ($curve:ident, $kind:ident) => {
                $curve::PublicKey::from_sec1_bytes(bits)
                    .ok()
                    .map(Self::$kind)
            };
        }
        let key = match info.algorithm.oid {
            RSA | RSA_PSS => rsa::PublicKey::from_pkcs1_der(bits).ok().map(Self::Rsa),
            EC => match curve() {
                Some(P256) => point!(p256, P256),
                Some(P384) => point!(p384, P384),
                Some(P521) => point!(p521, P521),
                Some(BRAINPOOL_P256) => point!(brainpool256, Brainpool256),
                Some(BRAINPOOL_P384) => point!(brainpool384, Brainpool384),
                _ => None,
            },
            _ => None,
        };
        key.unwrap_or(Self::Unknown)
    }

    pub fn name(&self) -> String {
        match self {
            Self::Rsa(k) => format!("RSA {}", rsa_bits(k)),
            Self::P256(_) => "ECDSA P-256".into(),
            Self::P384(_) => "ECDSA P-384".into(),
            Self::P521(_) => "ECDSA P-521".into(),
            Self::Brainpool256(_) => "ECDSA brainpoolP256r1".into(),
            Self::Brainpool384(_) => "ECDSA brainpoolP384r1".into(),
            Self::Unknown => "Unknown".into(),
        }
    }

    /// Why the key is not safe to use.
    pub fn weakness(&self) -> Option<String> {
        match self {
            Self::Rsa(k) if rsa_bits(k) < 2048 => {
                Some(format!("RSA with only {} bits", rsa_bits(k)))
            }
            _ => None,
        }
    }

    /// Whether `signature` is by this key over data with the given hash.
    pub fn verify(&self, scheme: Scheme, digest: &[u8], signature: &[u8]) -> bool {
        macro_rules! ecdsa {
            ($curve:ident, $key:expr) => {
                $curve::ecdsa::DerSignature::from_bytes(signature).is_ok_and(|s| {
                    $curve::ecdsa::VerifyingKey::from($key)
                        .verify_prehash(digest, &s)
                        .is_ok()
                })
            };
        }
        match (self, scheme) {
            (Self::Rsa(k), Scheme::RsaPkcs1(hash)) => {
                with_hash!(hash, D => k.verify(Pkcs1v15Sign::new::<D>(), digest, signature).is_ok())
            }
            (Self::Rsa(k), Scheme::RsaPss(hash, salt)) => {
                with_hash!(hash, D => k.verify(Pss::<D>::new_with_salt(salt), digest, signature).is_ok())
            }
            (Self::P256(k), Scheme::Ecdsa(_)) => ecdsa!(p256, k),
            (Self::P384(k), Scheme::Ecdsa(_)) => ecdsa!(p384, k),
            (Self::P521(k), Scheme::Ecdsa(_)) => ecdsa!(p521, k),
            (Self::Brainpool256(k), Scheme::Ecdsa(_)) => ecdsa!(brainpool256, k),
            (Self::Brainpool384(k), Scheme::Ecdsa(_)) => ecdsa!(brainpool384, k),
            _ => false,
        }
    }

    /// Size of a coordinate of the curve in bytes.
    pub fn curve(&self) -> Option<(ObjectIdentifier, Hash)> {
        match self {
            Self::P256(_) => Some((P256, Hash::Sha256)),
            Self::P384(_) => Some((P384, Hash::Sha384)),
            Self::P521(_) => Some((P521, Hash::Sha512)),
            Self::Brainpool256(_) => Some((BRAINPOOL_P256, Hash::Sha256)),
            Self::Brainpool384(_) => Some((BRAINPOOL_P384, Hash::Sha384)),
            Self::Rsa(_) | Self::Unknown => None,
        }
    }
}

fn rsa_bits(key: &rsa::PublicKey) -> u32 {
    key.n().bit_width_vartime()
}

/// The private key that belongs to a certificate. Wiped from memory when dropped.
#[derive(Clone)]
pub(super) enum PrivatePart {
    Rsa(Box<rsa::PrivateKey>),
    P256(p256::SecretKey),
    P384(p384::SecretKey),
    P521(p521::SecretKey),
    Brainpool256(brainpool256::SecretKey),
    Brainpool384(brainpool384::SecretKey),
}

impl PrivatePart {
    /// Reads a `PrivateKeyInfo` (PKCS #8).
    pub fn read(der: &[u8]) -> Res<Self> {
        let info = rsa::pkcs8::PrivateKeyInfoRef::from_der(der).map_err(|_| Malformed)?;
        let curve = info
            .algorithm
            .parameters
            .and_then(|p| p.decode_as::<ObjectIdentifier>().ok());
        macro_rules! number {
            ($curve:ident, $kind:ident) => {
                $curve::SecretKey::from_pkcs8_der(der).ok().map(Self::$kind)
            };
        }
        let key = match (info.algorithm.oid, curve) {
            (RSA, _) => rsa::PrivateKey::from_pkcs8_der(der)
                .ok()
                .map(|k| Self::Rsa(Box::new(k))),
            (EC, Some(P256)) => number!(p256, P256),
            (EC, Some(P384)) => number!(p384, P384),
            (EC, Some(P521)) => number!(p521, P521),
            (EC, Some(BRAINPOOL_P256)) => number!(brainpool256, Brainpool256),
            (EC, Some(BRAINPOOL_P384)) => number!(brainpool384, Brainpool384),
            _ => None,
        };
        key.ok_or(Malformed)
    }

    /// The `PrivateKeyInfo` for this key, the same one for whatever file it came from.
    pub fn to_der(&self) -> Res<Zeroizing<Vec<u8>>> {
        let der = match self {
            Self::Rsa(k) => k.to_pkcs8_der(),
            Self::P256(k) => k.to_pkcs8_der(),
            Self::P384(k) => k.to_pkcs8_der(),
            Self::P521(k) => k.to_pkcs8_der(),
            Self::Brainpool256(k) => k.to_pkcs8_der(),
            Self::Brainpool384(k) => k.to_pkcs8_der(),
        };
        Ok(der.map_err(|_| Malformed)?.to_bytes())
    }

    pub fn public(&self) -> PublicPart {
        match self {
            Self::Rsa(k) => PublicPart::Rsa(k.to_public_key()),
            Self::P256(k) => PublicPart::P256(k.public_key()),
            Self::P384(k) => PublicPart::P384(k.public_key()),
            Self::P521(k) => PublicPart::P521(k.public_key()),
            Self::Brainpool256(k) => PublicPart::Brainpool256(k.public_key()),
            Self::Brainpool384(k) => PublicPart::Brainpool384(k.public_key()),
        }
    }

    /// The hash that goes with the key.
    pub fn hash(&self) -> Hash {
        self.public().curve().map_or(Hash::Sha256, |(_, hash)| hash)
    }

    /// The identifier for signatures by this key.
    pub fn signature_algorithm(&self) -> Vec<u8> {
        match self {
            // "RSA encryption" stands for a signature as well, and is what everybody understands.
            Self::Rsa(_) => asn1::algorithm(RSA, &[asn1::NULL, 0]),
            Self::P256(_) | Self::Brainpool256(_) => {
                asn1::algorithm(id("1.2.840.10045.4.3.2"), &[])
            }
            Self::P384(_) | Self::Brainpool384(_) => {
                asn1::algorithm(id("1.2.840.10045.4.3.3"), &[])
            }
            Self::P521(_) => asn1::algorithm(id("1.2.840.10045.4.3.4"), &[]),
        }
    }

    /// Signs a digest made with [`hash`](Self::hash).
    pub fn sign(&self, digest: &[u8]) -> Res<Vec<u8>> {
        macro_rules! ecdsa {
            ($curve:ident, $key:expr) => {{
                let signature: $curve::ecdsa::DerSignature = $curve::ecdsa::SigningKey::from($key)
                    .sign_prehash(digest)
                    .map_err(|_| Malformed)?;
                Ok(signature.as_bytes().to_vec())
            }};
        }
        match self {
            Self::Rsa(k) => k
                .sign_with_rng(
                    &mut rand::rng(),
                    Pkcs1v15Sign::new::<sha2::Sha256>(),
                    digest,
                )
                .map_err(|_| Malformed),
            Self::P256(k) => ecdsa!(p256, k),
            Self::P384(k) => ecdsa!(p384, k),
            Self::P521(k) => ecdsa!(p521, k),
            Self::Brainpool256(k) => ecdsa!(brainpool256, k),
            Self::Brainpool384(k) => ecdsa!(brainpool384, k),
        }
    }

    /// The secret shared with the owner of the point `theirs`. `None` if it is not on our curve.
    pub fn agree(&self, theirs: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
        macro_rules! ecdh {
            ($curve:ident, $key:expr) => {{
                let theirs = $curve::PublicKey::from_sec1_bytes(theirs).ok()?;
                let shared = diffie_hellman($key.to_nonzero_scalar(), theirs.as_affine());
                Some(Zeroizing::new(shared.raw_secret_bytes().to_vec()))
            }};
        }
        match self {
            Self::Rsa(_) => None,
            Self::P256(k) => ecdh!(p256, k),
            Self::P384(k) => ecdh!(p384, k),
            Self::P521(k) => ecdh!(p521, k),
            Self::Brainpool256(k) => ecdh!(brainpool256, k),
            Self::Brainpool384(k) => ecdh!(brainpool384, k),
        }
    }
}

/// A fresh key on the curve of `theirs`: its public point, and the secret shared with them.
pub(super) fn agree_once(theirs: &PublicPart) -> Option<(Vec<u8>, Zeroizing<Vec<u8>>)> {
    macro_rules! ephemeral {
        ($curve:ident, $key:expr) => {{
            use p256::elliptic_curve::Generate as _;
            let ours = $curve::ecdh::EphemeralSecret::generate_from_rng(&mut rand::rng());
            let shared = ours.diffie_hellman($key);
            let point = ours.public_key().to_sec1_bytes().to_vec();
            Some((point, Zeroizing::new(shared.raw_secret_bytes().to_vec())))
        }};
    }
    match theirs {
        PublicPart::P256(k) => ephemeral!(p256, k),
        PublicPart::P384(k) => ephemeral!(p384, k),
        PublicPart::P521(k) => ephemeral!(p521, k),
        PublicPart::Brainpool256(k) => ephemeral!(brainpool256, k),
        PublicPart::Brainpool384(k) => ephemeral!(brainpool384, k),
        PublicPart::Rsa(_) | PublicPart::Unknown => None,
    }
}

/// The key derivation of X9.63.
pub(super) fn derive(hash: Hash, secret: &[u8], info: &[u8], len: usize) -> Zeroizing<Vec<u8>> {
    let mut out = Zeroizing::new(Vec::with_capacity(len + 64));
    let mut counter = 1u32;
    while out.len() < len {
        let mut hasher = hash.hasher();
        hasher.update(secret);
        hasher.update(&counter.to_be_bytes());
        hasher.update(info);
        out.extend_from_slice(&Zeroizing::new(hasher.finalize().into_vec()));
        counter += 1;
    }
    out.truncate(len);
    out
}
