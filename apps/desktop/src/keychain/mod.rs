//! The keychain of the system, which holds the key of the mail store.
//!
//! One entry per data folder. Its name is a random number that lies in the folder, not the path:
//! a folder that has been moved or renamed must still find its key, because without it all mail in
//! there is lost.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(target_os = "linux"))]
mod native;

#[cfg(target_os = "linux")]
use linux as os;
#[cfg(not(target_os = "linux"))]
use native as os;

#[cfg(target_os = "linux")]
use crate::NAME;
use pr_types::{Error, Result};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use zeroize::Zeroizing;

/// What the user sees when they look into their keychain.
const LABEL: &str = "Postrider mail store";
/// Keys are 32 bytes. This only stops nonsense.
const LONGEST: usize = 1024;

pub struct Keychain {
    file: PathBuf,
    id: Mutex<Option<String>>,
}

impl Keychain {
    pub fn new(data: &Path) -> Self {
        Self {
            file: data.join("keychain-id"),
            id: Mutex::new(None),
        }
    }

    /// Waits for as long as the user needs to unlock the keychain, but not for one that hangs.
    pub async fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>> {
        let Some(id) = self.id() else {
            // Nothing was ever stored. Still find out whether something could be.
            os::check().await?;
            return Ok(None);
        };
        let Some(text) = os::read(&id).await? else {
            return Ok(None);
        };
        decode(&text)
            .map(Some)
            .ok_or_else(|| Error::crypto("The entry in the keychain is damaged"))
    }

    pub async fn write(&self, key: &[u8]) -> Result<()> {
        let id = match self.id() {
            Some(id) => id,
            None => self.make_id()?,
        };
        os::write(&id, &encode(key)).await
    }

    pub async fn delete(&self) -> Result<()> {
        match self.id() {
            Some(id) => os::delete(&id).await,
            None => Ok(()),
        }
    }

    fn id(&self) -> Option<String> {
        let mut known = self.id.lock().unwrap_or_else(PoisonError::into_inner);
        if known.is_none() {
            let text = match std::fs::read_to_string(&self.file) {
                Ok(text) => text,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
                Err(e) => {
                    tracing::warn!(kind = ?e.kind(), "the name of the entry in the keychain cannot be read");
                    return None;
                }
            };
            let id = text.trim();
            *known = (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                .then(|| id.to_owned());
        }
        known.clone()
    }

    /// The name must be on the disk before the key is in the keychain and mail is written with it.
    fn make_id(&self) -> Result<String> {
        let id = format!("{:032x}", rand::random::<u128>());
        durably(&self.file, id.as_bytes()).map_err(|e| {
            Error::storage("The data folder cannot be written").with_detail(e.to_string())
        })?;
        *self.id.lock().unwrap_or_else(PoisonError::into_inner) = Some(id.clone());
        Ok(id)
    }
}

fn durably(file: &Path, content: &[u8]) -> io::Result<()> {
    let mut f = std::fs::File::create(file)?;
    f.write_all(content)?;
    f.sync_all()?;
    #[cfg(unix)]
    if let Some(folder) = file.parent() {
        std::fs::File::open(folder)?.sync_all()?;
    }
    Ok(())
}

/// Keychain programs show entries as text and some keep nothing else.
fn encode(key: &[u8]) -> Zeroizing<String> {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let digits = key.iter().flat_map(|b| [b >> 4, b & 15]);
    let mut text = Zeroizing::new(String::with_capacity(key.len() * 2));
    text.extend(digits.map(|d| char::from(DIGITS[usize::from(d)])));
    text
}

fn decode(text: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let text = text.trim_ascii();
    if text.is_empty() || !text.len().is_multiple_of(2) || text.len() > 2 * LONGEST {
        return None;
    }
    let digit = |b: u8| {
        char::from(b)
            .to_digit(16)
            .and_then(|d| u8::try_from(d).ok())
    };
    let mut key = Zeroizing::new(Vec::with_capacity(text.len() / 2));
    for [high, low] in text.as_chunks().0 {
        key.push(digit(*high)? << 4 | digit(*low)?);
    }
    Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    #[test]
    fn a_key_survives_as_text() {
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(*decode(encode(&all).as_bytes()).unwrap(), all);
        assert_eq!(
            *decode(b" 00fF\n").unwrap(),
            [0, 255],
            "an entry somebody has touched"
        );
        for bad in [&b""[..], b"0", b"0g", b"\xff\xff", b"+1", &[b'0'; 4096]] {
            assert!(decode(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn the_name_of_the_entry_moves_with_the_folder() {
        let tmp = TempDir::new("keychain");
        let first = Keychain::new(tmp.path());
        assert_eq!(first.id(), None);
        let id = first.make_id().unwrap();
        assert_eq!(first.id().as_deref(), Some(id.as_str()));
        assert_eq!(Keychain::new(tmp.path()).id(), Some(id));
        for damage in [
            "",
            "0123",
            "../../../../../../etc/passwd/abc",
            "zz23456789abcdef0123456789abcdef",
        ] {
            std::fs::write(tmp.path().join("keychain-id"), damage).unwrap();
            assert_eq!(Keychain::new(tmp.path()).id(), None, "{damage}");
        }
    }
}
