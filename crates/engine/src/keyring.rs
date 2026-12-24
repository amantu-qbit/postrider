//! Where the master key is kept, and how it gets from there into memory.
//!
//! There are two places: the operating system's keychain, which holds the key as it is, and the file
//! `key` next to the database, which holds it encrypted with the user's passphrase. While the file
//! exists the passphrase is needed, whatever the keychain says.
//!
//! Losing the key means losing everything that is stored only here. So a change always writes the
//! new place first, reads it back, and clears the old one last: a crash at any moment leaves at
//! least one that works. A new file is read back before it takes the place of the old one.

use crate::host::Host;
use pr_crypto::vault::{MasterKey, WrappedKey};
use pr_types::api::StoreState;
use pr_types::{Error, ErrorKind, Result};
use secrecy::{ExposeSecret, SecretString};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const FILE: &str = "key";
const NEW_FILE: &str = "key.new";
/// The interface asks for more; this only stops what protects nothing.
const SHORTEST_PASSPHRASE: usize = 8;

pub(crate) struct Keyring {
    dir: PathBuf,
    host: Arc<dyn Host>,
    /// What the disk does wrong.
    #[cfg(test)]
    disk: tests::Disk,
}

/// What can be done without asking the user.
#[derive(Debug)]
pub(crate) enum Found {
    Key(MasterKey),
    /// The user has to help. Never `Open`.
    Needs(StoreState),
}

impl Keyring {
    pub fn new(dir: &Path, host: Arc<dyn Host>) -> Self {
        Self {
            dir: dir.to_owned(),
            host,
            #[cfg(test)]
            disk: tests::Disk::default(),
        }
    }

    pub fn passphrase_set(&self) -> bool {
        self.dir.join(FILE).exists()
    }

    /// Find the key, or make one if there is nothing yet that it would have to fit.
    pub async fn find(&self, has_data: bool) -> Result<Found> {
        if self.passphrase_set() {
            return Ok(Found::Needs(StoreState::Locked));
        }
        match self.host.read_key().await {
            // An entry without data is what remains when somebody deletes the folder by hand. It is as
            // good as a new one, and taking it cannot harm another installation that uses it.
            Ok(Some(key)) => match MasterKey::from_bytes(&key) {
                Ok(key) => Ok(Found::Key(key)),
                Err(_) if !has_data => self.create().await,
                Err(_) => Ok(Found::Needs(StoreState::KeyMissing)),
            },
            Ok(None) if !has_data => self.create().await,
            Ok(None) => Ok(Found::Needs(StoreState::KeyMissing)),
            Err(e) => {
                tracing::warn!(kind = ?e.kind, "the keychain cannot be read");
                Ok(Found::Needs(if has_data {
                    StoreState::KeyMissing
                } else {
                    StoreState::NeedsPassphrase
                }))
            }
        }
    }

    async fn create(&self) -> Result<Found> {
        let key = MasterKey::generate();
        match self.keep_in_keychain(&key).await {
            Ok(()) => Ok(Found::Key(key)),
            Err(e) => {
                tracing::warn!(kind = ?e.kind, "the keychain does not keep the key");
                Ok(Found::Needs(StoreState::NeedsPassphrase))
            }
        }
    }

    /// Some keychains accept an entry and forget it, for example when no desktop session is running.
    async fn keep_in_keychain(&self, key: &MasterKey) -> Result<()> {
        self.host.write_key(key.expose()).await?;
        match self.host.read_key().await? {
            Some(back) if back[..] == key.expose()[..] => Ok(()),
            _ => {
                let _ = self.host.delete_key().await;
                Err(Error::unsupported(
                    "The keychain of this system does not keep what is stored in it",
                ))
            }
        }
    }

    /// `Auth` if the passphrase is wrong.
    pub async fn unlock(&self, passphrase: SecretString) -> Result<MasterKey> {
        let wrapped = self.read_file().await?;
        blocking(move || wrapped.unwrap(&passphrase)).await
    }

    /// For the first start on a system without a keychain.
    pub async fn create_with_passphrase(&self, passphrase: SecretString) -> Result<MasterKey> {
        if self.passphrase_set() {
            return Err(Error::invalid("There is a passphrase already"));
        }
        let key = MasterKey::generate();
        self.wrap(&key, passphrase).await.map(|(key, _)| key)
    }

    /// Set, change or remove the passphrase of a store that is open with `key`.
    pub async fn change(
        &self,
        key: MasterKey,
        current: Option<SecretString>,
        new: Option<SecretString>,
    ) -> Result<MasterKey> {
        if self.passphrase_set() {
            // Whoever finds the computer unlocked must not be able to lock its owner out.
            let current = current.ok_or_else(|| Error::auth("The current passphrase is needed"))?;
            let kept = self.unlock(current).await?;
            if kept.expose() != key.expose() {
                return Err(Error::internal("The stored key is not the one in use"));
            }
        }
        match new {
            Some(new) => {
                let (key, lasts) = self.wrap(&key, new).await?;
                // Otherwise, or if it fails, the entry goes when the store is unlocked the next time.
                if lasts {
                    self.forget_keychain().await;
                }
                Ok(key)
            }
            None => {
                self.keep_in_keychain(&key).await?;
                remove(&self.dir.join(FILE))?;
                Ok(key)
            }
        }
    }

    /// A key left in the keychain would make the passphrase worthless. Called after each unlock.
    pub async fn forget_keychain(&self) {
        if let Err(e) = self.host.delete_key().await
            && e.kind != ErrorKind::Unsupported
        {
            tracing::warn!(kind = ?e.kind, "the key is still in the keychain");
        }
    }

    /// Both places, for good.
    pub async fn erase(&self) -> Result<()> {
        remove(&self.dir.join(NEW_FILE))?;
        remove(&self.dir.join(FILE))?;
        match self.host.delete_key().await {
            Err(e) if e.kind != ErrorKind::Unsupported => Err(e),
            _ => Ok(()),
        }
    }

    async fn read_file(&self) -> Result<WrappedKey> {
        let path = self.dir.join(FILE);
        let text = blocking(move || {
            std::fs::read_to_string(&path)
                .map_err(|e| Error::storage(format!("The key file cannot be read: {}", e.kind())))
        })
        .await?;
        WrappedKey::from_text(&text)
    }

    /// Hands the key back, because it cannot be copied, and says whether the file is sure to survive a
    /// power failure.
    async fn wrap(&self, key: &MasterKey, passphrase: SecretString) -> Result<(MasterKey, bool)> {
        if passphrase.expose_secret().chars().count() < SHORTEST_PASSPHRASE {
            return Err(Error::invalid("The passphrase is too short"));
        }
        let key = MasterKey::from_bytes(key.expose())?;
        let dir = self.dir.clone();
        #[cfg(test)]
        let disk = self.disk.clone();
        blocking(move || {
            let text = key.wrap(&passphrase)?.to_text();
            let new = write_new(&dir, text.as_bytes())?;
            #[cfg(test)]
            disk.spoil(&new);
            // Nothing else holds the key once the keychain entry is gone, so make sure of it.
            let back = std::fs::read_to_string(&new).map_err(|e| broken(&e))?;
            let kept = WrappedKey::from_text(&back).and_then(|w| w.unwrap(&passphrase));
            if !kept.is_ok_and(|kept| kept.expose() == key.expose()) {
                let _ = remove(&new);
                return Err(Error::storage("The key file was not written correctly"));
            }
            std::fs::rename(&new, dir.join(FILE)).map_err(|e| broken(&e))?;
            // From here on the new passphrase counts, whatever happens.
            let lasts = sync_dir(&dir);
            #[cfg(test)]
            let lasts = lasts.and_then(|()| disk.sync());
            if let Err(error) = &lasts {
                tracing::warn!(%error, "the new key file may not survive a power failure");
            }
            Ok((key, lasts.is_ok()))
        })
        .await
    }
}

/// Argon2 takes a fraction of a second, and files block.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| Error::internal("the key could not be processed"))?
}

fn broken(e: &std::io::Error) -> Error {
    Error::storage(format!("The key file cannot be written: {}", e.kind()))
}

/// Next to the old one, which stays until this one has proved to be good.
fn write_new(dir: &Path, content: &[u8]) -> Result<PathBuf> {
    let new = dir.join(NEW_FILE);
    remove(&new)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut f = options.open(&new).map_err(|e| broken(&e))?;
    f.write_all(content)
        .and_then(|()| f.sync_all())
        .map_err(|e| broken(&e))?;
    Ok(new)
}

fn remove(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => path.parent().map_or(Ok(()), sync_dir),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::storage(format!(
            "The key file cannot be removed: {}",
            e.kind()
        ))),
    }
}

/// The name of a file is part of its folder, and only this puts it on disk.
fn sync_dir(dir: &Path) -> Result<()> {
    if cfg!(unix) {
        std::fs::File::open(dir)
            .and_then(|d| d.sync_all())
            .map_err(|e| broken(&e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::fake::FakeHost;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Writes something else than it was given, or does not promise that a file is still there after a
    /// power failure.
    #[derive(Clone, Default)]
    pub struct Disk {
        spoils: Arc<AtomicBool>,
        promises_nothing: Arc<AtomicBool>,
    }

    impl Disk {
        pub fn spoil(&self, file: &Path) {
            if self.spoils.load(Ordering::SeqCst) {
                let half = std::fs::metadata(file).unwrap().len() / 2;
                std::fs::OpenOptions::new()
                    .write(true)
                    .open(file)
                    .unwrap()
                    .set_len(half)
                    .unwrap();
            }
        }
        pub fn sync(&self) -> Result<()> {
            let fails = self.promises_nothing.load(Ordering::SeqCst);
            if fails {
                Err(Error::storage("no"))
            } else {
                Ok(())
            }
        }
    }

    fn phrase(s: &str) -> SecretString {
        s.into()
    }
    fn state(f: Found) -> StoreState {
        match f {
            Found::Needs(s) => s,
            Found::Key(_) => StoreState::Open,
        }
    }
    fn key(f: Found) -> MasterKey {
        match f {
            Found::Key(k) => k,
            Found::Needs(s) => panic!("{s:?}"),
        }
    }
    struct Place(tempfile::TempDir, Arc<FakeHost>);
    impl Place {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap(), Arc::new(FakeHost::default()))
        }
        /// As after a restart.
        fn ring(&self) -> Keyring {
            Keyring::new(self.0.path(), self.1.clone())
        }
    }

    #[tokio::test]
    async fn the_first_start_makes_a_key_and_later_ones_find_it() {
        let p = Place::new();
        let first = key(p.ring().find(false).await.unwrap());
        assert_eq!(
            key(p.ring().find(true).await.unwrap()).expose(),
            first.expose()
        );
        // The folder was deleted by hand, the entry was not.
        assert_eq!(
            key(p.ring().find(false).await.unwrap()).expose(),
            first.expose()
        );
    }

    #[tokio::test]
    async fn never_makes_a_new_key_when_there_is_data_already() {
        let p = Place::new();
        assert_eq!(
            state(p.ring().find(true).await.unwrap()),
            StoreState::KeyMissing
        );
        assert!(p.1.entry().is_none(), "nothing may be written");
        p.1.set(Some(b"damaged".to_vec()));
        assert_eq!(
            state(p.ring().find(true).await.unwrap()),
            StoreState::KeyMissing
        );
        assert_eq!(p.1.entry().unwrap(), b"damaged");
        p.1.fail(Some(ErrorKind::Permission));
        assert_eq!(
            state(p.ring().find(true).await.unwrap()),
            StoreState::KeyMissing
        );
    }

    #[tokio::test]
    async fn without_a_keychain_that_keeps_it_a_passphrase_is_needed() {
        let p = Place::new();
        p.1.fail(Some(ErrorKind::Unsupported));
        assert_eq!(
            state(p.ring().find(false).await.unwrap()),
            StoreState::NeedsPassphrase
        );
        p.1.fail(None);
        p.1.forgets();
        assert_eq!(
            state(p.ring().find(false).await.unwrap()),
            StoreState::NeedsPassphrase
        );
        let made = p
            .ring()
            .create_with_passphrase(phrase("four random words"))
            .await
            .unwrap();
        assert_eq!(
            state(p.ring().find(true).await.unwrap()),
            StoreState::Locked
        );
        assert_eq!(
            p.ring()
                .unlock(phrase("four random words"))
                .await
                .unwrap()
                .expose(),
            made.expose()
        );
        assert_eq!(
            p.ring()
                .unlock(phrase("four random word"))
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Auth
        );
        assert!(
            p.ring()
                .create_with_passphrase(phrase("another passphrase"))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_passphrase_takes_the_key_out_of_the_keychain_and_removing_it_puts_it_back() {
        let p = Place::new();
        let k = key(p.ring().find(false).await.unwrap());
        let raw = *k.expose();
        let k = p
            .ring()
            .change(k, None, Some(phrase("first passphrase")))
            .await
            .unwrap();
        assert!(p.1.entry().is_none());
        assert_eq!(
            state(p.ring().find(true).await.unwrap()),
            StoreState::Locked
        );

        let again = MasterKey::from_bytes(&raw).unwrap();
        assert_eq!(
            p.ring()
                .change(again, None, Some(phrase("second one here")))
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Auth
        );
        let again = MasterKey::from_bytes(&raw).unwrap();
        assert_eq!(
            p.ring()
                .change(again, Some(phrase("wrong")), None)
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Auth
        );
        let k = p
            .ring()
            .change(
                k,
                Some(phrase("first passphrase")),
                Some(phrase("second one here")),
            )
            .await
            .unwrap();
        assert!(p.ring().unlock(phrase("first passphrase")).await.is_err());

        p.ring()
            .change(k, Some(phrase("second one here")), None)
            .await
            .unwrap();
        assert!(!p.ring().passphrase_set());
        assert_eq!(key(p.ring().find(true).await.unwrap()).expose(), &raw);
    }

    #[tokio::test]
    async fn the_passphrase_stays_if_the_keychain_cannot_take_over() {
        let p = Place::new();
        let k = key(p.ring().find(false).await.unwrap());
        let k = p
            .ring()
            .change(k, None, Some(phrase("first passphrase")))
            .await
            .unwrap();
        p.1.forgets();
        assert!(
            p.ring()
                .change(k, Some(phrase("first passphrase")), None)
                .await
                .is_err()
        );
        assert_eq!(
            state(p.ring().find(true).await.unwrap()),
            StoreState::Locked
        );
        assert!(p.ring().unlock(phrase("first passphrase")).await.is_ok());
    }

    #[tokio::test]
    async fn a_key_left_behind_by_a_crash_does_not_open_the_door() {
        let p = Place::new();
        let k = key(p.ring().find(false).await.unwrap());
        let raw = k.expose().to_vec();
        p.ring()
            .change(k, None, Some(phrase("first passphrase")))
            .await
            .unwrap();
        // The crash came between writing the file and deleting the entry.
        p.1.set(Some(raw));
        assert_eq!(
            state(p.ring().find(true).await.unwrap()),
            StoreState::Locked
        );
        p.ring().forget_keychain().await;
        assert!(p.1.entry().is_none());
    }

    #[tokio::test]
    async fn a_file_that_was_not_written_correctly_does_not_replace_a_good_one() {
        let p = Place::new();
        let ring = p.ring();
        let k = key(ring.find(false).await.unwrap());
        let raw = *k.expose();
        // The first passphrase: the keychain keeps the key.
        ring.disk.spoils.store(true, Ordering::SeqCst);
        let e = ring
            .change(k, None, Some(phrase("first passphrase")))
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Storage);
        assert!(!ring.passphrase_set() && p.1.entry().is_some());
        ring.disk.spoils.store(false, Ordering::SeqCst);
        let k = MasterKey::from_bytes(&raw).unwrap();
        let k = ring
            .change(k, None, Some(phrase("first passphrase")))
            .await
            .unwrap();

        // The second one: now there is only the file.
        ring.disk.spoils.store(true, Ordering::SeqCst);
        let change = ring.change(
            k,
            Some(phrase("first passphrase")),
            Some(phrase("second one here")),
        );
        assert_eq!(change.await.unwrap_err().kind, ErrorKind::Storage);
        assert_eq!(
            p.ring()
                .unlock(phrase("first passphrase"))
                .await
                .unwrap()
                .expose(),
            &raw
        );
        assert_eq!(
            p.ring()
                .unlock(phrase("second one here"))
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Auth
        );
        assert_eq!(
            std::fs::read_dir(p.0.path()).unwrap().count(),
            1,
            "nothing is left of the attempt"
        );
    }

    #[tokio::test]
    async fn the_keychain_keeps_the_key_as_long_as_the_file_could_vanish() {
        let p = Place::new();
        let ring = p.ring();
        let k = key(ring.find(false).await.unwrap());
        ring.disk.promises_nothing.store(true, Ordering::SeqCst);
        ring.change(k, None, Some(phrase("first passphrase")))
            .await
            .unwrap();
        assert!(ring.passphrase_set() && p.1.entry().is_some());
        // After a restart it is there, so it has not vanished.
        assert_eq!(
            state(p.ring().find(true).await.unwrap()),
            StoreState::Locked
        );
        p.ring().unlock(phrase("first passphrase")).await.unwrap();
        p.ring().forget_keychain().await;
        assert!(p.1.entry().is_none());
    }

    #[tokio::test]
    async fn a_damaged_file_is_not_a_wrong_passphrase() {
        let p = Place::new();
        std::fs::write(p.0.path().join(FILE), "{").unwrap();
        assert_eq!(
            p.ring()
                .unlock(phrase("whatever it was"))
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Storage
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_file_is_private_and_nothing_else_is_left() {
        use std::os::unix::fs::PermissionsExt;
        let p = Place::new();
        p.ring()
            .create_with_passphrase(phrase("four random words"))
            .await
            .unwrap();
        let mode = std::fs::metadata(p.0.path().join(FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let names: Vec<_> = std::fs::read_dir(p.0.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [FILE]);
        p.ring().erase().await.unwrap();
        assert_eq!(std::fs::read_dir(p.0.path()).unwrap().count(), 0);
    }
}
