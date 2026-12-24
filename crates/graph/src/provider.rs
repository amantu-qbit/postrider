//! The provider itself: what the other modules share, and the contract.

use crate::api::{Base, Call, Client, Lane, Path};
use crate::append::Created;
use crate::folders::Folders;
use crate::labels::Labels;
use crate::message::Shape;
use crate::ops::Refused;
use crate::sync::{self, FIRST_PAGE, Kept, Seen};
use crate::trouble::Trouble;
use async_trait::async_trait;
use pr_net::NetContext;
use pr_types::{
    Address, BackfillReport, ContentRequest, ContentSink, CredentialSource, Envelope, Error,
    MailProvider, MailSubmitter, MailboxKind, MessageSource, OpOutcome, Priority, ProviderCaps,
    RemoteMailbox, RemoteMessage, RemoteOp, RemotePart, RemoteQuery, RemoteRef, RemoteSignal,
    Result, SubmitCaps, SubmitReceipt, SyncContext, SyncReport, SyncScope, SyncState, Vacation,
};
use std::collections::HashSet;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::io::AsyncWrite;
use tokio::sync::mpsc;
use tokio::time::timeout;

/// For the last requests of an account.
const GOODBYE: Duration = Duration::from_secs(3);

/// A mailbox in Microsoft 365 or Outlook.com.
///
/// Both [`MailProvider`] and [`MailSubmitter`] have a method `verify`, so callers that see both
/// traits have to say which one they mean.
pub struct GraphProvider {
    pub(crate) api: Client,
    pub(crate) folders: Folders,
    pub(crate) labels: Labels,
    pub(crate) shape: Shape,
    pub(crate) refused: Refused,
    pub(crate) seen: Mutex<Seen>,
    pub(crate) kept: Mutex<Kept>,
    pub(crate) created: Created,
    /// Drafts on their way out, see [`GraphProvider::delete_unchanged`].
    pub(crate) leaving: Mutex<HashSet<String>>,
    pub(crate) trouble: Mutex<Trouble>,
    /// Messages to ask for at a time.
    pub(crate) page: AtomicUsize,
    /// What interrupted operations have left behind on the server.
    pub(crate) litter: Mutex<Vec<String>>,
}

impl GraphProvider {
    /// For the account that the tokens of `credentials` belong to. Does not connect yet.
    ///
    /// The tokens need the permissions `Mail.ReadWrite` and `Mail.Send`, and for automatic replies,
    /// colours of categories and the user's addresses also `MailboxSettings.ReadWrite` and
    /// `User.Read`.
    pub fn new(net: NetContext, credentials: Arc<dyn CredentialSource>) -> Self {
        Self::at(net, credentials, Base::microsoft())
    }

    fn at(net: NetContext, credentials: Arc<dyn CredentialSource>, base: Base) -> Self {
        Self {
            api: Client::new(net, credentials, base),
            folders: Folders::default(),
            labels: Labels::default(),
            shape: Shape::default(),
            refused: Refused::default(),
            seen: Mutex::default(),
            kept: Mutex::default(),
            created: Created::default(),
            leaving: Mutex::default(),
            trouble: Mutex::default(),
            page: AtomicUsize::new(FIRST_PAGE),
            litter: Mutex::default(),
        }
    }

    pub(crate) fn trouble(&self) -> MutexGuard<'_, Trouble> {
        self.trouble.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Talks to another server on this computer instead, for tests. Any other address is refused,
    /// because the token goes there.
    pub fn with_base(self, url: &str) -> Result<Self> {
        Ok(Self {
            api: self.api.with_base(Base::local(url)?),
            ..self
        })
    }
}

#[async_trait]
impl MailProvider for GraphProvider {
    async fn verify(&self) -> Result<ProviderCaps> {
        let inbox = Path::new("/me/mailFolders/inbox").query("$select", "id");
        self.api.call(&Call::get(inbox, Lane::Interactive)).await?;
        Ok(ProviderCaps {
            multi_mailbox: false,
            keywords: true,
            push: false,
            server_search: true,
            server_threads: true,
            quota: false,
            submission: true,
            auto_saves_sent: true,
            vacation: true,
            create_mailboxes: true,
            drop_box: false,
            features: vec![
                "Microsoft Graph 1.0".into(),
                "No push: Microsoft offers it to web services only, so the inbox is asked every 15 seconds".into(),
            ],
        })
    }

    async fn list_mailboxes(&self) -> Result<Vec<RemoteMailbox>> {
        self.folders.list_anew(&self.api, Lane::Interactive).await
    }

    fn scopes(&self, mailboxes: &[RemoteMailbox]) -> Vec<SyncScope> {
        let folders = mailboxes
            .iter()
            .filter(|m| m.kind == MailboxKind::Folder && m.selectable);
        folders.map(|m| sync::scope(&m.remote_id, m.role)).collect()
    }

    async fn changed(&self, scopes: &[(SyncScope, Option<SyncState>)]) -> Result<Vec<String>> {
        self.changed_scopes(scopes).await
    }

    async fn sync(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<SyncReport> {
        self.sync_folder(scope, ctx).await
    }

    async fn backfill(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<BackfillReport> {
        self.backfill_folder(scope, ctx).await
    }

    /// `concepts/change-notifications-delivery-*.md`: notifications go to a web address, or to one of
    /// Azure's services. Neither exists on somebody's desk.
    async fn watch(
        &self,
        _scopes: &[SyncScope],
        _signals: mpsc::Sender<RemoteSignal>,
    ) -> Result<()> {
        Err(Error::unsupported(
            "Microsoft tells web services about new mail, but not programs on a computer",
        ))
    }

    async fn fetch_messages(&self, refs: &[RemoteRef]) -> Result<Vec<RemoteMessage>> {
        self.describe_messages(refs).await
    }

    async fn fetch_content(
        &self,
        requests: Vec<ContentRequest>,
        priority: Priority,
        sink: &dyn ContentSink,
    ) -> Result<()> {
        self.contents(requests, priority, sink).await
    }

    async fn fetch_raw(
        &self,
        r: &RemoteRef,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        self.stream_message(r, priority, out).await
    }

    async fn fetch_part(
        &self,
        r: &RemoteRef,
        part: &RemotePart,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        self.stream_part(r, part, priority, out).await
    }

    async fn apply(&self, op: RemoteOp<'_>, retry: bool) -> Result<OpOutcome> {
        self.sweep().await;
        self.carry_out(op, retry).await
    }

    async fn search(&self, query: &RemoteQuery, limit: u32) -> Result<Vec<RemoteRef>> {
        self.find_messages(query, limit).await
    }

    async fn vacation(&self) -> Result<Vacation> {
        self.read_vacation().await
    }

    async fn set_vacation(&self, v: &Vacation) -> Result<()> {
        self.write_vacation(v).await
    }

    async fn identities(&self) -> Result<Vec<Address>> {
        self.own_addresses().await
    }

    fn security(&self) -> Option<String> {
        self.api.security()
    }

    async fn trim(&self) {
        self.with_seen(|seen| *seen = Seen::default());
        self.forget_kept();
    }

    async fn close(&self) {
        let _ = timeout(GOODBYE, self.sweep()).await;
    }
}

#[async_trait]
impl MailSubmitter for GraphProvider {
    async fn verify(&self) -> Result<SubmitCaps> {
        self.check_submission().await
    }

    async fn submit(&self, env: &Envelope, message: &dyn MessageSource) -> Result<SubmitReceipt> {
        self.submit_message(env, message).await
    }
}
