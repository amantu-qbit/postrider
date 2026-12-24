//! For accounts that cannot connect, whatever the reason.

use crate::filters::FilterServer;
use async_trait::async_trait;
use pr_sieve::{AutoReply, Filters, Installed, Rule};
use pr_types::*;
use tokio::io::AsyncWrite;
use tokio::sync::mpsc;

/// Answers everything with the same error, so that the account can exist, say what is wrong, and be
/// repaired.
pub(super) struct Refusal(pub Error);

impl Refusal {
    fn error<T>(&self) -> Result<T> {
        Err(self.0.clone())
    }
}

#[async_trait]
impl MailProvider for Refusal {
    async fn verify(&self) -> Result<ProviderCaps> {
        self.error()
    }
    async fn list_mailboxes(&self) -> Result<Vec<RemoteMailbox>> {
        self.error()
    }
    fn scopes(&self, _: &[RemoteMailbox]) -> Vec<SyncScope> {
        Vec::new()
    }
    async fn changed(&self, _: &[(SyncScope, Option<SyncState>)]) -> Result<Vec<String>> {
        self.error()
    }
    async fn sync(&self, _: &SyncScope, _: &dyn SyncContext) -> Result<SyncReport> {
        self.error()
    }
    async fn backfill(&self, _: &SyncScope, _: &dyn SyncContext) -> Result<BackfillReport> {
        self.error()
    }
    async fn watch(&self, _: &[SyncScope], _: mpsc::Sender<RemoteSignal>) -> Result<()> {
        self.error()
    }
    async fn fetch_messages(&self, _: &[RemoteRef]) -> Result<Vec<RemoteMessage>> {
        self.error()
    }
    async fn fetch_content(
        &self,
        _: Vec<ContentRequest>,
        _: Priority,
        _: &dyn ContentSink,
    ) -> Result<()> {
        self.error()
    }
    async fn fetch_raw(
        &self,
        _: &RemoteRef,
        _: Priority,
        _: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        self.error()
    }
    async fn fetch_part(
        &self,
        _: &RemoteRef,
        _: &RemotePart,
        _: Priority,
        _: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        self.error()
    }
    async fn apply(&self, _: RemoteOp<'_>, _: bool) -> Result<OpOutcome> {
        self.error()
    }
    async fn search(&self, _: &RemoteQuery, _: u32) -> Result<Vec<RemoteRef>> {
        self.error()
    }
    async fn quota(&self) -> Result<Option<Quota>> {
        self.error()
    }
    async fn vacation(&self) -> Result<Vacation> {
        self.error()
    }
    async fn set_vacation(&self, _: &Vacation) -> Result<()> {
        self.error()
    }
    async fn identities(&self) -> Result<Vec<Address>> {
        self.error()
    }
}

#[async_trait]
impl MailSubmitter for Refusal {
    async fn verify(&self) -> Result<SubmitCaps> {
        self.error()
    }
    async fn submit(&self, _: &Envelope, _: &dyn MessageSource) -> Result<SubmitReceipt> {
        self.error()
    }
}

#[async_trait]
impl FilterServer for Refusal {
    async fn filters(&self) -> Result<Filters> {
        self.error()
    }
    async fn set_rules(&self, _: &[Rule], _: Option<&str>) -> Result<Installed> {
        self.error()
    }
    async fn vacation(&self) -> Result<AutoReply> {
        self.error()
    }
    async fn set_vacation(&self, _: &Vacation, _: &[String]) -> Result<()> {
        self.error()
    }
}
