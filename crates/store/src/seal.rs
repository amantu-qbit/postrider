//! Secrets inside the database get a second layer of encryption, with a key of their own.

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use pr_types::{Error, Result};
use zeroize::Zeroizing;

const NONCE: usize = 24;

/// Seals and opens small values. The `context` names the place a value belongs to; a value copied
/// to another place does not open there.
pub(crate) struct SealKey(XChaCha20Poly1305);

impl SealKey {
    pub fn new(key: &[u8; 32]) -> Self {
        Self(XChaCha20Poly1305::new(key.into()))
    }

    pub fn seal(&self, context: &str, value: &[u8]) -> Result<Vec<u8>> {
        let mut n = [0u8; NONCE];
        rand::fill(&mut n);
        let sealed = self
            .0
            .encrypt(
                &XNonce::from(n),
                Payload {
                    msg: value,
                    aad: context.as_bytes(),
                },
            )
            .map_err(|_| Error::crypto("A secret could not be encrypted"))?;
        Ok([&n[..], &sealed].concat())
    }

    pub fn open(&self, context: &str, sealed: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        let bad = || Error::crypto("A stored secret could not be decrypted");
        let (n, sealed) = sealed.split_at_checked(NONCE).ok_or_else(bad)?;
        let n = XNonce::try_from(n).map_err(|_| bad())?;
        let plain = self
            .0
            .decrypt(
                &n,
                Payload {
                    msg: sealed,
                    aad: context.as_bytes(),
                },
            )
            .map_err(|_| bad())?;
        Ok(Zeroizing::new(plain))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opens_only_in_its_own_place_and_unchanged() {
        let k = SealKey::new(&[1; 32]);
        let s = k.seal("account 1 password", b"hunter2").unwrap();
        assert_eq!(&k.open("account 1 password", &s).unwrap()[..], b"hunter2");
        assert!(k.open("account 2 password", &s).is_err());
        assert!(
            SealKey::new(&[2; 32])
                .open("account 1 password", &s)
                .is_err()
        );
        for i in 0..s.len() {
            let mut bad = s.clone();
            bad[i] ^= 0x80;
            assert!(k.open("account 1 password", &bad).is_err(), "byte {i}");
            assert!(k.open("account 1 password", &s[..i]).is_err(), "length {i}");
        }
        assert_ne!(
            s,
            k.seal("account 1 password", b"hunter2").unwrap(),
            "nonces must differ"
        );
    }
}
