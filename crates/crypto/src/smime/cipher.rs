//! The ciphers that protect content, in messages and in PKCS #12 files.

use super::asn1::{self, OCTET_STRING, Reader, Res};
use aes::cipher::block_padding::Pkcs7;
use aes::cipher::consts::{U12, U16};
use aes::cipher::{
    BlockModeDecrypt as _, BlockModeEncrypt as _, InnerIvInit as _, KeyInit as _, KeyIvInit as _,
};
use aes::{Aes128, Aes192, Aes256};
use aes_gcm::AesGcm;
use aes_gcm::aead::{AeadInOut as _, Tag};
use des::TdesEde3;
use rand::Rng as _;
use rc2::Rc2;
use x509_cert::der::asn1::ObjectIdentifier;

const fn id(text: &str) -> ObjectIdentifier {
    ObjectIdentifier::new_unwrap(text)
}

pub(super) const AES256_CBC: ObjectIdentifier = id("2.16.840.1.101.3.4.1.42");
pub(super) const AES128_CBC: ObjectIdentifier = id("2.16.840.1.101.3.4.1.2");
pub(super) const AES256_GCM: ObjectIdentifier = id("2.16.840.1.101.3.4.1.46");
pub(super) const AES128_GCM: ObjectIdentifier = id("2.16.840.1.101.3.4.1.6");
const TRIPLE_DES_CBC: ObjectIdentifier = id("1.2.840.113549.3.7");
const RC2_CBC: ObjectIdentifier = id("1.2.840.113549.3.2");

/// Longest authentication tag. Shorter ones exist, but make forging easier.
pub(super) const TAG_LEN: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// With the length of the key in bytes.
    AesCbc(usize),
    AesGcm(usize),
    TripleDes,
    /// With the strength in bits, which is not the length of the key.
    Rc2(usize),
}

/// A cipher with everything it needs besides the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Cipher {
    kind: Kind,
    iv: Vec<u8>,
}

impl Cipher {
    /// `None` if the initialisation vector has the wrong length, or a parameter makes no sense.
    pub fn new(kind: Kind, iv: &[u8]) -> Option<Self> {
        let fits = match kind {
            Kind::AesCbc(_) => iv.len() == 16,
            Kind::AesGcm(_) => iv.len() == 12,
            Kind::TripleDes => iv.len() == 8,
            Kind::Rc2(bits) => iv.len() == 8 && (1..=1024).contains(&bits),
        };
        fits.then(|| Self {
            kind,
            iv: iv.to_vec(),
        })
    }

    /// AES with 256-bit keys and a fresh initialisation vector.
    pub fn aes256(authenticated: bool) -> Self {
        let mut iv = vec![0; if authenticated { 12 } else { 16 }];
        rand::rng().fill_bytes(&mut iv);
        Self {
            kind: if authenticated {
                Kind::AesGcm(32)
            } else {
                Kind::AesCbc(32)
            },
            iv,
        }
    }

    /// Reads an algorithm identifier. `None` if the cipher is not known.
    pub fn read(mut algorithm: Reader<'_>) -> Res<Option<Self>> {
        const KNOWN: [(ObjectIdentifier, Kind); 7] = [
            (AES128_CBC, Kind::AesCbc(16)),
            (id("2.16.840.1.101.3.4.1.22"), Kind::AesCbc(24)),
            (AES256_CBC, Kind::AesCbc(32)),
            (AES128_GCM, Kind::AesGcm(16)),
            (id("2.16.840.1.101.3.4.1.26"), Kind::AesGcm(24)),
            (AES256_GCM, Kind::AesGcm(32)),
            (TRIPLE_DES_CBC, Kind::TripleDes),
        ];
        let id = algorithm.oid()?;
        if id == RC2_CBC {
            let mut parameters = algorithm.sequence()?;
            // The numbers for the usual strengths come from a table in RFC 2268.
            let bits = match parameters.number()? {
                160 => 40,
                120 => 64,
                58 => 128,
                n @ 256.. => n as usize,
                _ => return Ok(None),
            };
            return Ok(Self::new(
                Kind::Rc2(bits),
                parameters.take(OCTET_STRING)?.content,
            ));
        }
        let Some((_, kind)) = KNOWN.iter().find(|(known, _)| *known == id) else {
            return Ok(None);
        };
        let iv = match kind {
            // The length of the tag that follows here is the length of the tag itself.
            Kind::AesGcm(_) => algorithm.sequence()?.take(OCTET_STRING)?,
            _ => algorithm.take(OCTET_STRING)?,
        };
        Ok(Self::new(*kind, iv.content))
    }

    /// The algorithm identifier for the ciphers that [`aes256`](Self::aes256) makes.
    pub fn algorithm(&self) -> Vec<u8> {
        let iv = asn1::octets(&self.iv);
        match self.kind {
            Kind::AesGcm(_) => asn1::algorithm(
                AES256_GCM,
                &asn1::sequence(&[&iv, &asn1::number(TAG_LEN as u32)]),
            ),
            _ => asn1::algorithm(AES256_CBC, &iv),
        }
    }

    pub fn is_authenticated(&self) -> bool {
        matches!(self.kind, Kind::AesGcm(_))
    }

    /// No longer considered safe.
    pub fn is_outdated(&self) -> bool {
        matches!(self.kind, Kind::TripleDes | Kind::Rc2(_))
    }

    /// Length of the key in bytes, if the cipher only takes one.
    pub fn key_len(&self) -> Option<usize> {
        match self.kind {
            Kind::AesCbc(len) | Kind::AesGcm(len) => Some(len),
            Kind::TripleDes => Some(24),
            Kind::Rc2(_) => None,
        }
    }

    /// Decrypts in place. `None` if the key or the data is wrong, as far as that can be told: only
    /// authenticated ciphers notice every change.
    pub fn decrypt(&self, key: &[u8], data: &mut Vec<u8>, header: &[u8], tag: &[u8]) -> Option<()> {
        macro_rules! cbc {
            ($cipher:expr) => {{
                let cipher = cbc::Decryptor::inner_iv_slice_init($cipher, &self.iv).ok()?;
                let len = cipher.decrypt_padded::<Pkcs7>(data).ok()?.len();
                data.truncate(len);
                Some(())
            }};
        }
        macro_rules! gcm {
            ($aes:ty, $tag:ty) => {{
                let cipher = AesGcm::<$aes, U12, $tag>::new_from_slice(key).ok()?;
                let tag = Tag::<AesGcm<$aes, U12, $tag>>::try_from(tag).ok()?;
                let nonce = self.iv.as_slice().try_into().ok()?;
                cipher
                    .decrypt_inout_detached(nonce, header, data.as_mut_slice().into(), &tag)
                    .ok()
            }};
        }
        if !self
            .key_len()
            .map_or((1..=128).contains(&key.len()), |len| key.len() == len)
        {
            return None;
        }
        match (self.kind, tag.len()) {
            (Kind::AesCbc(16), _) => cbc!(Aes128::new_from_slice(key).ok()?),
            (Kind::AesCbc(24), _) => cbc!(Aes192::new_from_slice(key).ok()?),
            (Kind::AesCbc(_), _) => cbc!(Aes256::new_from_slice(key).ok()?),
            (Kind::TripleDes, _) => cbc!(TdesEde3::new_from_slice(key).ok()?),
            (Kind::Rc2(bits), _) => cbc!(Rc2::new_with_eff_key_len(key, bits)),
            (Kind::AesGcm(16), 16) => gcm!(Aes128, U16),
            (Kind::AesGcm(16), 12) => gcm!(Aes128, U12),
            (Kind::AesGcm(24), 16) => gcm!(Aes192, U16),
            (Kind::AesGcm(24), 12) => gcm!(Aes192, U12),
            (Kind::AesGcm(32), 16) => gcm!(Aes256, U16),
            (Kind::AesGcm(32), 12) => gcm!(Aes256, U12),
            (Kind::AesGcm(_), _) => None,
        }
    }

    /// Length of the encrypted form of `len` bytes.
    pub fn encrypted_len(&self, len: usize) -> usize {
        if self.is_authenticated() {
            len
        } else {
            (len / 16 + 1) * 16
        }
    }

    /// Encrypts `data` from `start` on in place with a cipher made by [`aes256`](Self::aes256), and
    /// returns the authentication tag if there is one.
    pub fn encrypt(&self, key: &[u8; 32], data: &mut Vec<u8>, start: usize) -> Option<Vec<u8>> {
        let len = data.len().checked_sub(start)?;
        if self.is_authenticated() {
            let nonce = self.iv.as_slice().try_into().ok()?;
            let cipher = AesGcm::<Aes256, U12, U16>::new(key.into());
            let tag = cipher
                .encrypt_inout_detached(nonce, &[], data.get_mut(start..)?.into())
                .ok()?;
            return Some(tag.to_vec());
        }
        data.resize(start + self.encrypted_len(len), 0);
        let cipher = cbc::Encryptor::<Aes256>::new_from_slices(key, &self.iv).ok()?;
        cipher
            .encrypt_padded::<Pkcs7>(data.get_mut(start..)?, len)
            .ok()?;
        Some(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_parameters() {
        let rc2 = |version: u32, iv: &[u8]| {
            asn1::algorithm(
                RC2_CBC,
                &asn1::sequence(&[&asn1::number(version), &asn1::octets(iv)]),
            )
        };
        let read = |der: &[u8]| Cipher::read(Reader::new(der).sequence().unwrap()).unwrap();
        for version in [0, 1, 40, 57, 255, 1025, u32::MAX] {
            assert_eq!(read(&rc2(version, &[0; 8])), None, "version {version}");
        }
        for (version, bits) in [(160, 40), (120, 64), (58, 128), (256, 256), (1024, 1024)] {
            let cipher = read(&rc2(version, &[0; 8])).unwrap();
            assert_eq!(cipher.kind, Kind::Rc2(bits));
            for len in [0, 1, 5, 16, 128, 129, 1000] {
                // Must not panic, whatever the length of the key.
                let mut data = vec![7; 64];
                let result = cipher.decrypt(&vec![9; len], &mut data, &[], &[]);
                assert!((1..=128).contains(&len) || result.is_none());
            }
        }
        for len in [0, 1, 7, 9, 15, 17, 1000] {
            assert_eq!(read(&rc2(58, &vec![0; len])), None);
            for id in [AES128_CBC, AES256_CBC, TRIPLE_DES_CBC] {
                assert_eq!(
                    read(&asn1::algorithm(id, &asn1::octets(&vec![0; len]))),
                    None
                );
            }
            let gcm = asn1::algorithm(AES256_GCM, &asn1::sequence(&[&asn1::octets(&vec![0; len])]));
            assert_eq!(read(&gcm), None);
        }
    }

    #[test]
    fn data_of_any_length() {
        let key = [3; 32];
        for authenticated in [false, true] {
            for len in [0, 1, 15, 16, 17, 31, 32, 100] {
                let cipher = Cipher::aes256(authenticated);
                let mut data = [&[1; 5][..], &vec![42; len]].concat();
                let tag = cipher.encrypt(&key, &mut data, 5).unwrap();
                assert_eq!(data.len() - 5, cipher.encrypted_len(len));
                assert_eq!(data[..5], [1; 5]);
                let read = Cipher::read(Reader::new(&cipher.algorithm()).sequence().unwrap())
                    .unwrap()
                    .unwrap();
                assert_eq!(read, cipher);
                let mut data = data.split_off(5);
                read.decrypt(&key, &mut data, &[], &tag).unwrap();
                assert_eq!(data, vec![42; len]);
            }
            // Not a whole number of blocks, and nothing at all.
            for len in [0, 1, 15, 17] {
                let mut data = vec![0; len];
                assert!(
                    Cipher::aes256(authenticated)
                        .decrypt(&key, &mut data, &[], &[0; 16])
                        .is_none()
                );
            }
        }
        let cipher = Cipher::aes256(true);
        for len in [0, 1, 11, 13, 15, 17] {
            assert!(
                cipher
                    .decrypt(&key, &mut vec![0; 16], &[], &vec![0; len])
                    .is_none(),
                "tag of {len} bytes"
            );
        }
    }
}
