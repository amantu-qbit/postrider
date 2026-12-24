//! The provider: one Exchange mailbox.

use crate::apply::{Apply, Created};
use crate::client::Client;
use crate::folders::Folders;
use crate::http::Lane;
use crate::labels::Labels;
use crate::soap::Soap;
use crate::sync::{self, Folder, Stretches};
use crate::{content, fetch, search, settings, submit, watch};
use async_trait::async_trait;
use pr_net::NetContext;
use pr_types::{
    Address, BackfillReport, ContentRequest, ContentSink, CredentialSource, Envelope, Error,
    MailProvider, MailSubmitter, MailboxKind, MailboxRole, MessageSource, OpOutcome, Priority,
    ProviderCaps, RemoteMailbox, RemoteMessage, RemoteOp, RemotePart, RemoteQuery, RemoteRef,
    RemoteSignal, Result, SubmitCaps, SubmitReceipt, SyncContext, SyncReport, SyncScope, SyncState,
    Vacation,
};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncWrite;
use tokio::sync::mpsc;

/// In case a notification gets lost, or `watch` does not notice that nothing arrives any more.
const POLL: Duration = Duration::from_secs(15 * 60);

/// See the [crate documentation](crate).
pub struct EwsProvider {
    pub(crate) soap: Soap,
    pub(crate) folders: Folders,
    pub(crate) labels: Labels,
    pub(crate) stretches: Stretches,
    created: Created,
    needs_keys: AtomicBool,
    owner: settings::Owner,
}

impl EwsProvider {
    /// `url` is that of the web services, usually `https://<server>/EWS/Exchange.asmx`; the path can
    /// be left out. `username` as the administrator gave it out: `name@example.org`, `DOMAIN\name`
    /// or just the name. Nothing is sent before the first call.
    pub fn new(
        net: NetContext,
        url: String,
        username: String,
        credentials: Arc<dyn CredentialSource>,
    ) -> Self {
        Self {
            soap: Soap::new(Client::new(net, &url, username, credentials)),
            folders: Folders::default(),
            labels: Labels::default(),
            stretches: Stretches::default(),
            created: Created::default(),
            needs_keys: AtomicBool::new(false),
            owner: settings::Owner::default(),
        }
    }

    fn folder<'a>(&'a self, scope: &'a SyncScope, ctx: &'a dyn SyncContext) -> Folder<'a> {
        Folder {
            soap: &self.soap,
            folders: &self.folders,
            labels: &self.labels,
            stretches: &self.stretches,
            id: &scope.id,
            ctx,
            fetch_when_read: Mutex::default(),
        }
    }
}

/// The id behind a reference. Those of IMAP have nothing to look for here.
pub(crate) fn id(r: &RemoteRef) -> Result<&str> {
    match r {
        RemoteRef::Id(id) => Ok(id),
        RemoteRef::Uid { .. } => Err(Error::invalid(
            "This is the address of a message on another server",
        )),
    }
}

#[async_trait]
impl MailProvider for EwsProvider {
    async fn verify(&self) -> Result<ProviderCaps> {
        self.soap.ping(Lane::Interactive).await?;
        let mut features = Vec::new();
        if let Some(server) = self.soap.server() {
            let name = server.product().unwrap_or("Exchange");
            features.push(format!(
                "{name} ({}.{}.{}.{})",
                server.major, server.minor, server.build, server.revision
            ));
        }
        features.extend(self.soap.client.sign_in().map(str::to_owned));
        Ok(ProviderCaps {
            multi_mailbox: false,
            keywords: true,
            push: true,
            server_search: true,
            server_threads: true,
            // There is no operation that tells how much space is used, or how much there is.
            quota: false,
            submission: true,
            auto_saves_sent: true,
            vacation: true,
            create_mailboxes: true,
            drop_box: false,
            features,
        })
    }

    async fn list_mailboxes(&self) -> Result<Vec<RemoteMailbox>> {
        Ok(self
            .folders
            .list(&self.soap, Lane::Interactive)
            .await?
            .to_vec())
    }

    fn scopes(&self, mailboxes: &[RemoteMailbox]) -> Vec<SyncScope> {
        let folders = mailboxes
            .iter()
            .filter(|m| m.kind == MailboxKind::Folder && m.selectable);
        folders
            .map(|mailbox| SyncScope {
                id: mailbox.remote_id.clone(),
                mailboxes: vec![mailbox.remote_id.clone()],
                rank: match mailbox.role {
                    Some(MailboxRole::Inbox) => 0,
                    Some(MailboxRole::Drafts | MailboxRole::Sent) => 1,
                    Some(MailboxRole::Trash | MailboxRole::Junk) => 3,
                    _ => 2,
                },
                poll: Some(POLL),
            })
            .collect()
    }

    async fn changed(&self, scopes: &[(SyncScope, Option<SyncState>)]) -> Result<Vec<String>> {
        // Also those without a state: what is seen here is written down with their first sync.
        let ids: Vec<&str> = scopes.iter().map(|(scope, _)| scope.id.as_str()).collect();
        let prints = self
            .folders
            .look(&self.soap, Lane::Background, &ids)
            .await?;
        let changed = scopes.iter().zip(&prints).filter(|((_, state), print)| {
            !state
                .as_ref()
                .is_some_and(|state| sync::is_unchanged(state, print.as_ref()))
        });
        Ok(changed.map(|((scope, _), _)| scope.id.clone()).collect())
    }

    async fn sync(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<SyncReport> {
        self.folder(scope, ctx).sync().await
    }

    async fn backfill(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<BackfillReport> {
        self.folder(scope, ctx).backfill().await
    }

    async fn watch(&self, scopes: &[SyncScope], signals: mpsc::Sender<RemoteSignal>) -> Result<()> {
        watch::run(&self.soap, scopes, signals).await
    }

    async fn fetch_messages(&self, refs: &[RemoteRef]) -> Result<Vec<RemoteMessage>> {
        let ids = refs.iter().map(id).collect::<Result<Vec<_>>>()?;
        let found = fetch::messages(&self.soap, Lane::Interactive, &ids, None).await?;
        Ok(found.messages)
    }

    async fn fetch_content(
        &self,
        requests: Vec<ContentRequest>,
        priority: Priority,
        sink: &dyn ContentSink,
    ) -> Result<()> {
        content::deliver(&self.soap, requests, priority, sink).await
    }

    async fn fetch_raw(
        &self,
        r: &RemoteRef,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        content::raw(&self.soap, r, priority, out).await
    }

    async fn fetch_part(
        &self,
        r: &RemoteRef,
        part: &RemotePart,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        content::part(&self.soap, r, part, priority, out).await
    }

    async fn apply(&self, op: RemoteOp<'_>, retry: bool) -> Result<OpOutcome> {
        let apply = Apply {
            soap: &self.soap,
            folders: &self.folders,
            labels: &self.labels,
            created: &self.created,
            needs_keys: &self.needs_keys,
        };
        apply.run(op, retry).await
    }

    async fn search(&self, query: &RemoteQuery, limit: u32) -> Result<Vec<RemoteRef>> {
        search::run(&self.soap, &self.folders, query, limit).await
    }

    async fn vacation(&self) -> Result<Vacation> {
        settings::vacation(&self.soap, &self.owner).await
    }

    async fn set_vacation(&self, v: &Vacation) -> Result<()> {
        settings::set_vacation(&self.soap, &self.owner, v).await
    }

    /// The main address. Exchange replaces any other of the same user by that one when it sends.
    async fn identities(&self) -> Result<Vec<Address>> {
        Ok(self.owner.address(&self.soap).await?.into_iter().collect())
    }

    fn security(&self) -> Option<String> {
        self.soap.client.pool().security()
    }

    async fn trim(&self) {
        self.soap.client.pool().trim();
        self.stretches.clear();
    }

    async fn close(&self) {
        self.soap.client.pool().close();
    }
}

#[async_trait]
impl MailSubmitter for EwsProvider {
    async fn verify(&self) -> Result<SubmitCaps> {
        submit::capabilities(&self.soap).await
    }

    async fn submit(&self, env: &Envelope, message: &dyn MessageSource) -> Result<SubmitReceipt> {
        submit::send(&self.soap, env, message).await
    }
}
