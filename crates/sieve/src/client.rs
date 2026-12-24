//! The commands of ManageSieve, for whoever wants to work with scripts directly.

use crate::{capabilities::Capabilities, session::Session};
use pr_net::NetContext;
use pr_types::{CredentialSource, Result, ServerConfig};
use std::sync::Arc;
use tokio::sync::{Mutex, MutexGuard};

/// The filters of one account on a ManageSieve server.
///
/// Every call signs in, works and signs out again: filters change seldom, and servers do not like
/// connections that only wait. Calls of the same client wait for each other, because most of them
/// read something and write it again.
pub struct SieveClient {
    net: NetContext,
    server: ServerConfig,
    credentials: Arc<dyn CredentialSource>,
    turn: Mutex<()>,
}

/// A script on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    /// Its name.
    pub name: String,
    /// It is applied to new mail. There is no more than one that is.
    pub active: bool,
}

impl SieveClient {
    /// Does not connect yet.
    pub fn new(
        net: NetContext,
        server: ServerConfig,
        credentials: Arc<dyn CredentialSource>,
    ) -> Self {
        Self {
            net,
            server,
            credentials,
            turn: Mutex::default(),
        }
    }

    /// Signs in. The guard keeps others from changing what is read in this session.
    pub(crate) async fn open(&self) -> Result<(MutexGuard<'_, ()>, Session)> {
        let turn = self.turn.lock().await;
        let session = Session::open(&self.net, &self.server, &*self.credentials).await?;
        Ok((turn, session))
    }

    /// Signs in and says what the server can do.
    pub async fn verify(&self) -> Result<Capabilities> {
        let (_turn, session) = self.open().await?;
        let capabilities = session.caps.clone();
        session.log_out().await;
        Ok(capabilities)
    }

    /// The scripts of this account.
    pub async fn list(&self) -> Result<Vec<Script>> {
        let (_turn, mut session) = self.open().await?;
        let scripts = session.list().await;
        session.log_out().await;
        scripts
    }

    /// The text of a script.
    pub async fn get(&self, name: &str) -> Result<String> {
        let (_turn, mut session) = self.open().await?;
        let script = session.get(name).await;
        session.log_out().await;
        script
    }

    /// Has the server look for mistakes. An error of the kind `Invalid` has them in its `detail`, with
    /// the numbers of the lines. What is returned are warnings, mostly none.
    pub async fn check(&self, script: &str) -> Result<String> {
        let (_turn, mut session) = self.open().await?;
        let warnings = session.check(script).await;
        session.log_out().await;
        warnings
    }

    /// Stores a script, in place of the one that has this name. A script with mistakes is refused
    /// as by [`check`](Self::check), and the old one stays.
    pub async fn put(&self, name: &str, script: &str) -> Result<String> {
        let (_turn, mut session) = self.open().await?;
        let warnings = session.put(name, script).await;
        session.log_out().await;
        warnings
    }

    /// Makes this script the one that is applied to new mail, in place of the one that was.
    /// `None` for none at all.
    pub async fn activate(&self, name: Option<&str>) -> Result<()> {
        let (_turn, mut session) = self.open().await?;
        let outcome = session.activate(name).await;
        session.log_out().await;
        outcome
    }

    /// Deletes a script. The one that is active cannot be deleted.
    pub async fn delete(&self, name: &str) -> Result<()> {
        let (_turn, mut session) = self.open().await?;
        let outcome = session.delete(name).await;
        session.log_out().await;
        outcome
    }
}
