//! Protection of local data: the master key, the keys derived from it, and small sealed secrets.
//!
//! One random [`MasterKey`] protects everything on disk. It lives in the keychain of the operating
//! system, either as it is or, when the user sets a passphrase, as a [`WrappedKey`]. Nothing is
//! ever encrypted with the master key itself: [`MasterKey::derive`] gives each purpose its own key,
//! so a weakness in one place does not reach the others.

use argon2::{Algorithm, Argon2, Block, Params, Version};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use pr_types::{Error, Result};
use rand::RngExt;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use zeroize::{Zeroize, Zeroizing};

/// Purposes for [`MasterKey::derive`]. Changing one of these strings makes existing data
/// unreadable.
pub mod purpose {
    /// The raw SQLCipher key.
    pub const DB: &str = "db";
    /// Attachments and raw messages in `files/`.
    pub const FILES: &str = "files";
    /// Passwords, tokens and private keys stored in the database.
    pub const SECRETS: &str = "secrets";
    /// Capability URLs handed to the webview.
    pub const URLS: &str = "urls";
}

const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const SALT_LEN: usize = 16;
const HKDF_SALT: &[u8] = b"postrider/vault/v1";

/// The random key everything else hangs from.
pub struct MasterKey(Zeroizing<[u8; KEY_LEN]>);

impl MasterKey {
    /// A new random key.
    pub fn generate() -> Self {
        let mut bytes = Zeroizing::new([0u8; KEY_LEN]);
        rand::rng().fill(&mut bytes[..]);
        Self(bytes)
    }

    /// Restores a key from the keychain.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        if bytes.len() != KEY_LEN {
            return Err(Error::storage(
                "The stored master key has the wrong length.",
            ));
        }
        key.copy_from_slice(bytes);
        Ok(Self(key))
    }

    /// The raw key, for the keychain only.
    pub fn expose(&self) -> &[u8; KEY_LEN] {
        &self.0
    }

    /// Derives an independent key for one purpose with HKDF-SHA256. The same purpose always gives
    /// the same key. See [`purpose`] for the names in use.
    pub fn derive(&self, purpose: &str) -> SubKey {
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        Hkdf::<Sha256>::new(Some(HKDF_SALT), &self.0[..])
            .expand(purpose.as_bytes(), &mut key[..])
            .expect("HKDF-SHA256 yields up to 255 blocks and this is one");
        SubKey(key)
    }

    /// The sealer for secrets that go into the database.
    pub fn sealer(&self) -> Sealer {
        Sealer::new(&self.derive(purpose::SECRETS))
    }

    /// Encrypts this key with a passphrase.
    ///
    /// Takes a fraction of a second and 64 MiB of memory by design, so call it off the UI thread.
    pub fn wrap(&self, passphrase: &SecretString) -> Result<WrappedKey> {
        self.wrap_with(passphrase, KdfParams::DEFAULT)
    }

    fn wrap_with(&self, passphrase: &SecretString, kdf: KdfParams) -> Result<WrappedKey> {
        if passphrase.expose_secret().is_empty() {
            return Err(Error::invalid("The passphrase must not be empty."));
        }
        let mut wrapped = WrappedKey {
            kdf,
            salt: rand::random(),
            nonce: rand::random(),
            sealed: [0u8; KEY_LEN + TAG_LEN],
        };
        let kek = wrapped.key_encryption_key(passphrase)?;
        let sealed = encrypt(&kek, &wrapped.nonce, &wrapped.header(), &self.0[..])?;
        wrapped.sealed = sealed
            .try_into()
            .map_err(|_| Error::internal("The master key could not be encrypted."))?;
        Ok(wrapped)
    }
}

impl fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MasterKey(..)")
    }
}

/// A key derived for one purpose.
pub struct SubKey(Zeroizing<[u8; KEY_LEN]>);

impl SubKey {
    /// The raw key.
    pub fn expose(&self) -> &[u8; KEY_LEN] {
        &self.0
    }
}

impl fmt::Debug for SubKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SubKey(..)")
    }
}

/// How hard it is to guess a passphrase. Stored with the wrapped key, so the defaults can grow
/// without breaking existing installations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct KdfParams {
    /// Memory in KiB.
    memory: u32,
    passes: u32,
    lanes: u32,
}

impl KdfParams {
    /// 64 MiB and 3 passes: the second recommended choice of RFC 9106, with a single lane because
    /// this implementation computes lanes one after the other.
    const DEFAULT: Self = Self {
        memory: 64 * 1024,
        passes: 3,
        lanes: 1,
    };

    /// Whoever can write to the keychain entry must not be able to make us allocate without limit
    /// or compute for hours.
    fn check(self) -> Result<Self> {
        let sane = (8 * 1024..=1024 * 1024).contains(&self.memory)
            && (1..=16).contains(&self.passes)
            && (1..=16).contains(&self.lanes);
        if sane { Ok(self) } else { Err(damaged()) }
    }
}

/// A [`MasterKey`] encrypted with a passphrase: Argon2id, then XChaCha20-Poly1305.
///
/// Holds no secret by itself and is what the keychain keeps. The parameters travel with it and are
/// authenticated together with the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Stored", into = "Stored")]
pub struct WrappedKey {
    kdf: KdfParams,
    salt: [u8; SALT_LEN],
    nonce: [u8; NONCE_LEN],
    sealed: [u8; KEY_LEN + TAG_LEN],
}

impl WrappedKey {
    const VERSION: u8 = 1;
    const KDF: &str = "argon2id";

    /// Decrypts the master key.
    ///
    /// A wrong passphrase is an [`ErrorKind::Auth`](pr_types::ErrorKind::Auth) error. Right and
    /// wrong passphrases take the same time, because everything but the final comparison of the
    /// authentication tag is done either way.
    pub fn unwrap(&self, passphrase: &SecretString) -> Result<MasterKey> {
        let kek = self.key_encryption_key(passphrase)?;
        let key = decrypt(&kek, &self.nonce, &self.header(), &self.sealed)
            .ok_or_else(|| Error::auth("The passphrase is wrong."))?;
        MasterKey::from_bytes(&key)
    }

    /// Replaces the passphrase. The master key, and with it all data, stays the same.
    pub fn change_passphrase(&self, current: &SecretString, new: &SecretString) -> Result<Self> {
        self.unwrap(current)?.wrap(new)
    }

    /// Text for the keychain.
    pub fn to_text(&self) -> String {
        serde_json::to_string(self).expect("strings and numbers always serialise")
    }

    /// Reads what [`WrappedKey::to_text`] wrote. Damage is reported here, so that it is not
    /// mistaken for a wrong passphrase later.
    pub fn from_text(text: &str) -> Result<Self> {
        // serde would turn our own errors into strings, so this takes the two steps separately.
        serde_json::from_str::<Stored>(text)
            .map_err(|_| damaged())?
            .try_into()
    }

    /// Everything but the encrypted key, in one unambiguous byte string.
    fn header(&self) -> Vec<u8> {
        let mut out = b"postrider/wrapped-key/".to_vec();
        out.push(Self::VERSION);
        for n in [self.kdf.memory, self.kdf.passes, self.kdf.lanes] {
            out.extend_from_slice(&n.to_le_bytes());
        }
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&self.nonce);
        out
    }

    /// Covers only what is stored in the clear anyway, so it tells nothing about the passphrase.
    fn checksum(&self) -> [u8; 8] {
        let digest = Sha256::new()
            .chain_update(self.header())
            .chain_update(self.sealed)
            .finalize();
        digest.first_chunk().copied().expect("SHA-256 has 32 bytes")
    }

    fn key_encryption_key(&self, passphrase: &SecretString) -> Result<Zeroizing<[u8; KEY_LEN]>> {
        let kdf = self.kdf.check()?;
        let params =
            Params::new(kdf.memory, kdf.passes, kdf.lanes, Some(KEY_LEN)).map_err(|_| damaged())?;

        // Allocated here instead of inside `argon2` to fail cleanly when memory is short, and to
        // wipe it: the last blocks are all it takes to compute the key. Freeing an allocation of
        // this size returns it to the operating system at once.
        let mut memory: Vec<Block> = Vec::new();
        memory
            .try_reserve_exact(params.block_count())
            .map_err(|_| {
                Error::internal("There is not enough free memory to check the passphrase.")
            })?;
        memory.resize(params.block_count(), Block::new());

        let mut kek = Zeroizing::new([0u8; KEY_LEN]);
        let done = Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into_with_memory(
                passphrase.expose_secret().as_bytes(),
                &self.salt,
                &mut kek[..],
                &mut memory,
            );
        memory.iter_mut().for_each(Zeroize::zeroize);
        done.map_err(|_| Error::internal("The passphrase could not be processed."))?;
        Ok(kek)
    }
}

/// The JSON form of a [`WrappedKey`].
#[derive(Clone, Serialize, Deserialize)]
struct Stored {
    v: u8,
    kdf: String,
    m: u32,
    t: u32,
    p: u32,
    salt: String,
    nonce: String,
    key: String,
    check: String,
}

impl From<WrappedKey> for Stored {
    fn from(w: WrappedKey) -> Self {
        Self {
            v: WrappedKey::VERSION,
            kdf: WrappedKey::KDF.to_owned(),
            m: w.kdf.memory,
            t: w.kdf.passes,
            p: w.kdf.lanes,
            salt: BASE64.encode(w.salt),
            nonce: BASE64.encode(w.nonce),
            key: BASE64.encode(w.sealed),
            check: BASE64.encode(w.checksum()),
        }
    }
}

impl TryFrom<Stored> for WrappedKey {
    type Error = Error;

    fn try_from(s: Stored) -> Result<Self> {
        if s.v != Self::VERSION || s.kdf != Self::KDF {
            return Err(Error::unsupported(
                "The local data was protected by a newer version of Postrider.",
            ));
        }
        let wrapped = Self {
            kdf: KdfParams {
                memory: s.m,
                passes: s.t,
                lanes: s.p,
            }
            .check()?,
            salt: fixed(&s.salt)?,
            nonce: fixed(&s.nonce)?,
            sealed: fixed(&s.key)?,
        };
        if fixed::<8>(&s.check)? != wrapped.checksum() {
            return Err(damaged());
        }
        Ok(wrapped)
    }
}

fn damaged() -> Error {
    Error::storage("The protected master key in the keychain is damaged.")
}

fn fixed<const N: usize>(text: &str) -> Result<[u8; N]> {
    BASE64
        .decode(text)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(damaged)
}

/// Names a secret. It is authenticated along with the secret, so that a sealed value copied to
/// another place in the database does not open there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecretId<'a> {
    /// Whose secret it is, e.g. `account:17` or `key:<fingerprint>`.
    pub owner: &'a str,
    /// What it is for, e.g. `imap-password`.
    pub name: &'a str,
}

impl SecretId<'_> {
    fn associated_data(self) -> Vec<u8> {
        let mut out = b"postrider/sealed/".to_vec();
        out.push(Sealer::VERSION);
        for part in [self.owner, self.name] {
            // The length prefix keeps ("ab", "c") apart from ("a", "bc").
            out.extend_from_slice(&(part.len() as u64).to_le_bytes());
            out.extend_from_slice(part.as_bytes());
        }
        out
    }
}

/// Encrypts small secrets – passwords, tokens, private keys – for storage in the database.
pub struct Sealer(Zeroizing<[u8; KEY_LEN]>);

impl Sealer {
    const VERSION: u8 = 1;
    /// Secrets are small. Anything beyond this is a mistake, or a damaged database.
    const MAX_LEN: usize = 16 * 1024 * 1024;

    /// A sealer that uses `key`. Usually obtained from [`MasterKey::sealer`].
    pub fn new(key: &SubKey) -> Self {
        Self(key.0.clone())
    }

    /// Encrypts `secret` under a fresh random nonce and binds it to `id`.
    pub fn seal(&self, id: SecretId<'_>, secret: &[u8]) -> Result<Vec<u8>> {
        if secret.len() > Self::MAX_LEN {
            return Err(Error::invalid("The secret is too large."));
        }
        let nonce: [u8; NONCE_LEN] = rand::random();
        let mut out = Vec::with_capacity(1 + NONCE_LEN + secret.len() + TAG_LEN);
        out.push(Self::VERSION);
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&encrypt(&self.0, &nonce, &id.associated_data(), secret)?);
        Ok(out)
    }

    /// Decrypts what [`Sealer::seal`] made for the same `id` with the same key.
    pub fn open(&self, id: SecretId<'_>, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        let broken = || Error::storage("A stored secret is damaged or does not belong here.");
        let (&version, rest) = sealed.split_first().ok_or_else(broken)?;
        if version != Self::VERSION {
            return Err(Error::unsupported(
                "A stored secret was written by a newer version of Postrider.",
            ));
        }
        let (nonce, ciphertext) = rest.split_first_chunk::<NONCE_LEN>().ok_or_else(broken)?;
        if ciphertext.len() > Self::MAX_LEN + TAG_LEN {
            return Err(broken());
        }
        decrypt(&self.0, nonce, &id.associated_data(), ciphertext).ok_or_else(broken)
    }
}

impl fmt::Debug for Sealer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Sealer(..)")
    }
}

fn encrypt(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    msg: &[u8],
) -> Result<Vec<u8>> {
    XChaCha20Poly1305::new(key.into())
        .encrypt(&XNonce::from(*nonce), Payload { msg, aad })
        .map_err(|_| Error::internal("A secret could not be encrypted."))
}

fn decrypt(
    key: &[u8; KEY_LEN],
    nonce: &[u8; NONCE_LEN],
    aad: &[u8],
    msg: &[u8],
) -> Option<Zeroizing<Vec<u8>>> {
    XChaCha20Poly1305::new(key.into())
        .decrypt(&XNonce::from(*nonce), Payload { msg, aad })
        .ok()
        .map(Zeroizing::new)
}
