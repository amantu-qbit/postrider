//! macOS Keychain and Windows Credential Manager.

use super::LABEL;
use pr_types::{Error, ErrorKind, Result};
use std::collections::HashMap;
use zeroize::Zeroizing;

#[cfg(target_os = "macos")]
use apple_native_keyring_store::keychain::Store;
#[cfg(windows)]
use windows_native_keyring_store::Store;

pub async fn check() -> Result<()> {
    Ok(())
}

pub async fn read(id: &str) -> Result<Option<Zeroizing<Vec<u8>>>> {
    with(id, |entry| match entry.get_secret() {
        Ok(secret) => Ok(Some(Zeroizing::new(secret))),
        Err(keyring_core::Error::NoEntry) => Ok(None),
        Err(e) => Err(e),
    })
    .await
}

pub async fn write(id: &str, text: &str) -> Result<()> {
    let text = Zeroizing::new(text.to_owned());
    with(id, move |entry| entry.set_secret(text.as_bytes())).await
}

pub async fn delete(id: &str) -> Result<()> {
    with(id, |entry| match entry.delete_credential() {
        Err(keyring_core::Error::NoEntry) => Ok(()),
        other => other,
    })
    .await
}

/// These calls block, and on macOS they wait while the system asks the user.
async fn with<T: Send + 'static>(
    id: &str,
    work: impl FnOnce(keyring_core::Entry) -> keyring_core::Result<T> + Send + 'static,
) -> Result<T> {
    use keyring_core::api::CredentialStoreApi as _;
    let id = id.to_owned();
    // The key is of no use on the other computers of a Windows domain, to which entries travel
    // unless told not to.
    let options = cfg!(windows).then(|| HashMap::from([("persistence", "local")]));
    let done = tokio::task::spawn_blocking(move || {
        Store::new()?
            .build(LABEL, &id, options.as_ref())
            .and_then(work)
    });
    done.await
        .map_err(|_| Error::internal("The keychain cannot be used"))?
        .map_err(failed)
}

fn failed(e: keyring_core::Error) -> Error {
    let kind = match &e {
        keyring_core::Error::NoStorageAccess(_) => ErrorKind::Locked,
        _ => ErrorKind::Internal,
    };
    // `BadEncoding` and others carry the secret itself. Their text does not show it, their debug
    // output would.
    Error::new(kind, "The keychain cannot be used").with_detail(e.to_string())
}
