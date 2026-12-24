//! What the engine asks of the system, answered for tests: nothing leaves the data folder, and what
//! would have been opened can be read afterwards.

use async_trait::async_trait;
use pr_engine::Host;
use pr_types::{Error, ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use zeroize::Zeroizing;

/// The name says what it is worth.
const FILE: &str = "INSECURE-TEST-KEY";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keychain {
    /// Works, and survives a restart.
    File,
    /// This system has none.
    Missing,
    /// There is one, but it stays locked.
    Broken,
}

impl Keychain {
    pub fn named(name: &str) -> Option<Self> {
        match name {
            "file" => Some(Self::File),
            "missing" => Some(Self::Missing),
            "broken" => Some(Self::Broken),
            _ => None,
        }
    }
}

/// What the engine wanted to show to the user.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Opened {
    Url(String),
    File(PathBuf),
}

pub struct TestHost {
    file: PathBuf,
    keychain: Mutex<Keychain>,
    opened: Mutex<Vec<Opened>>,
}

impl TestHost {
    pub fn new(data: &Path, keychain: Keychain) -> Self {
        Self {
            file: data.join(FILE),
            keychain: Mutex::new(keychain),
            opened: Mutex::default(),
        }
    }

    pub fn set_keychain(&self, kind: Keychain) {
        *self.keychain.lock().unwrap_or_else(PoisonError::into_inner) = kind;
    }

    /// Since the last time.
    pub fn take_opened(&self) -> Vec<Opened> {
        std::mem::take(&mut *self.opened.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn check(&self) -> Result<()> {
        match *self.keychain.lock().unwrap_or_else(PoisonError::into_inner) {
            Keychain::File => Ok(()),
            Keychain::Missing => Err(Error::unsupported("There is no keychain")),
            Keychain::Broken => Err(Error::new(
                ErrorKind::Locked,
                "The keychain was not unlocked",
            )),
        }
    }

    fn note(&self, what: Opened) {
        self.opened
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(what);
    }
}

#[async_trait]
impl Host for TestHost {
    async fn read_key(&self) -> Result<Option<Zeroizing<Vec<u8>>>> {
        self.check()?;
        match std::fs::read(&self.file) {
            Ok(key) => Ok(Some(Zeroizing::new(key))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(failed(&e)),
        }
    }
    async fn write_key(&self, key: &[u8]) -> Result<()> {
        self.check()?;
        std::fs::write(&self.file, key).map_err(|e| failed(&e))
    }
    async fn delete_key(&self) -> Result<()> {
        self.check()?;
        match std::fs::remove_file(&self.file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(failed(&e)),
            _ => Ok(()),
        }
    }
    async fn open_url(&self, url: &str) -> Result<()> {
        self.note(Opened::Url(url.to_owned()));
        Ok(())
    }
    async fn open_file(&self, path: &Path) -> Result<()> {
        self.note(Opened::File(path.to_owned()));
        Ok(())
    }
}

fn failed(e: &std::io::Error) -> Error {
    Error::storage("The test keychain cannot be used").with_detail(e.to_string())
}
