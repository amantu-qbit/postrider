//! A server that applies filters.

use async_trait::async_trait;
use pr_sieve::{AutoReply, Filters, Installed, Rule, SieveClient};
use pr_types::{Result, Vacation};

/// What [`SieveClient`] can do. In tests, somebody else can.
#[async_trait]
pub(crate) trait FilterServer: Send + Sync {
    /// See [`SieveClient::filters`].
    async fn filters(&self) -> Result<Filters>;
    /// See [`SieveClient::set_rules`].
    async fn set_rules(&self, rules: &[Rule], version: Option<&str>) -> Result<Installed>;
    /// See [`SieveClient::vacation`].
    async fn vacation(&self) -> Result<AutoReply>;
    /// See [`SieveClient::set_vacation`].
    async fn set_vacation(&self, vacation: &Vacation, addresses: &[String]) -> Result<()>;
}

#[async_trait]
impl FilterServer for SieveClient {
    async fn filters(&self) -> Result<Filters> {
        Self::filters(self).await
    }
    async fn set_rules(&self, rules: &[Rule], version: Option<&str>) -> Result<Installed> {
        Self::set_rules(self, rules, version).await
    }
    async fn vacation(&self) -> Result<AutoReply> {
        Self::vacation(self).await
    }
    async fn set_vacation(&self, vacation: &Vacation, addresses: &[String]) -> Result<()> {
        // The version is asked for again before each change.
        Self::set_vacation(self, vacation, addresses)
            .await
            .map(drop)
    }
}
