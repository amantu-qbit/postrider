//! What the engine asks of the system.

use crate::keychain::Keychain;
use crate::open;
use async_trait::async_trait;
use pr_engine::Host;
use pr_types::{Error, Result};
use std::path::Path;
use std::sync::OnceLock;
use tauri::AppHandle;
use zeroize::Zeroizing;

pub struct Desktop {
    /// Comes later than the engine, which needs only the keychain to start.
    app: OnceLock<AppHandle>,
    keychain: Keychain,
}

impl Desktop {
    pub fn new(data: &Path) -> Self {
        Self {
            app: OnceLock::new(),
            keychain: Keychain::new(data),
        }
    }

    pub fn set_app(&self, app: &AppHandle) {
        let _ = self.app.set(app.clone());
    }

    fn app(&self) -> Result<&AppHandle> {
        self.app
            .get()
            .ok_or_else(|| Error::internal("The program is still starting"))
    }
}

#[async_trait]
impl Host for Desktop {
    async fn read_key(&self) -> Result<Option<Zeroizing<Vec<u8>>>> {
        self.keychain.read().await
    }
    async fn write_key(&self, key: &[u8]) -> Result<()> {
        self.keychain.write(key).await
    }
    async fn delete_key(&self) -> Result<()> {
        self.keychain.delete().await
    }
    async fn open_url(&self, url: &str) -> Result<()> {
        open::url(self.app()?, url).await
    }
    async fn open_file(&self, path: &Path) -> Result<()> {
        open::file(self.app()?, path).await
    }
}
