//! What the engine needs from the program around it.

use async_trait::async_trait;
use pr_types::Result;
use std::path::Path;
use zeroize::Zeroizing;

/// Implemented by the desktop shell, the test bridge and the tests.
#[async_trait]
pub trait Host: Send + Sync + 'static {
    /// The master key from the operating system's keychain, or `None` if there is no entry.
    ///
    /// Errors decide what the user is told. `Unsupported`: this system has no keychain at all.
    /// Anything else: there is one, but it is locked, broken, or the user said no.
    async fn read_key(&self) -> Result<Option<Zeroizing<Vec<u8>>>>;
    /// Create or replace the entry. One data folder, one entry: two installations must not
    /// overwrite each other's key.
    async fn write_key(&self, key: &[u8]) -> Result<()>;
    /// Fine if there is none.
    async fn delete_key(&self) -> Result<()>;

    /// Show a web page in the user's browser. The engine passes `http:` and `https:` only.
    async fn open_url(&self, url: &str) -> Result<()>;
    /// Open a file with the application the user has chosen for its type.
    async fn open_file(&self, path: &Path) -> Result<()>;
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use pr_types::{Error, ErrorKind};
    use std::sync::Mutex;

    /// A keychain in memory that can be told to misbehave.
    #[derive(Default)]
    pub struct FakeHost(Mutex<Fake>);
    #[derive(Default)]
    struct Fake {
        entry: Option<Vec<u8>>,
        fail: Option<ErrorKind>,
        forgets: bool,
    }

    impl FakeHost {
        pub fn entry(&self) -> Option<Vec<u8>> {
            self.0.lock().unwrap().entry.clone()
        }
        pub fn set(&self, entry: Option<Vec<u8>>) {
            self.0.lock().unwrap().entry = entry;
        }
        pub fn fail(&self, kind: Option<ErrorKind>) {
            self.0.lock().unwrap().fail = kind;
        }
        /// Accept entries and lose them.
        pub fn forgets(&self) {
            self.0.lock().unwrap().forgets = true;
        }
        fn check(&self) -> Result<()> {
            self.0
                .lock()
                .unwrap()
                .fail
                .map_or(Ok(()), |k| Err(Error::new(k, "the keychain says no")))
        }
    }

    #[async_trait]
    impl Host for FakeHost {
        async fn read_key(&self) -> Result<Option<Zeroizing<Vec<u8>>>> {
            self.check()?;
            Ok(self.entry().map(Zeroizing::new))
        }
        async fn write_key(&self, key: &[u8]) -> Result<()> {
            self.check()?;
            let mut f = self.0.lock().unwrap();
            f.entry = (!f.forgets).then(|| key.to_vec());
            Ok(())
        }
        async fn delete_key(&self) -> Result<()> {
            self.check()?;
            self.set(None);
            Ok(())
        }
        async fn open_url(&self, _: &str) -> Result<()> {
            Ok(())
        }
        async fn open_file(&self, _: &Path) -> Result<()> {
            Ok(())
        }
    }
}
