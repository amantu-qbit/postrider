//! The provider itself: what it keeps between calls, and which module does what.

use crate::append::Append;
use crate::client::Client;
use crate::fleeting::Fleeting;
use crate::mailboxes::Mailboxes;
use crate::ops::Patch;
use crate::settings::Identity;
use crate::stamina::Stamina;
use crate::watch::Experience;
use async_trait::async_trait;
use pr_net::NetContext;
use pr_types::{
    Address, BackfillReport, ContentRequest, ContentSink, CredentialSource, Envelope, Error,
    MailProvider, MailSubmitter, MessageSource, OpOutcome, Priority, ProviderCaps, Quota,
    RemoteMailbox, RemoteMessage, RemoteOp, RemotePart, RemoteQuery, RemoteRef, RemoteSignal,
    Result, SubmitCaps, SubmitReceipt, SyncContext, SyncReport, SyncScope, SyncState, Vacation,
};
use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::AsyncWrite;
use tokio::sync::mpsc;

/// There is one scope, for the whole account.
const SCOPE: &str = "account";
/// How often to look for changes although the server announces them. If all is well, this finds
/// nothing.
const WITH_PUSH: Duration = Duration::from_secs(15 * 60);
const WITHOUT_PUSH: Duration = Duration::from_secs(60);

/// A value that is replaced as a whole.
pub(crate) struct Slot<T>(Mutex<Option<Arc<T>>>);

impl<T> Default for Slot<T> {
    fn default() -> Self {
        Self(Mutex::new(None))
    }
}

impl<T> Slot<T> {
    pub fn get(&self) -> Option<Arc<T>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
    pub fn set(&self, value: Option<Arc<T>>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = value;
    }
}

/// An account on a JMAP server.
///
/// Cheap to create: nothing is connected before the first question. One per account is enough, and
/// more would not know of each other when they count what is under way.
pub struct JmapProvider {
    pub(crate) client: Client,
    /// As they were when last seen.
    pub(crate) mailboxes: Slot<Mailboxes>,
    pub(crate) identities: Slot<Vec<Identity>>,
    /// The state of the mailboxes up to which the engine knows all there is to know about them,
    /// apart from numbers.
    pub(crate) listed: Slot<String>,
    /// The mailboxes in the last list the engine was given.
    pub(crate) told: Slot<BTreeSet<String>>,
    pub(crate) fleeting: Fleeting,
    /// A sync has succeeded since the program was started.
    pub(crate) has_synced: AtomicBool,
    pub(crate) experience: Experience,
    pub(crate) stamina: Stamina,
}

impl JmapProvider {
    /// `session_url` is the address of the session object, for example
    /// `https://api.fastmail.com/jmap/session`, or one that leads there, such as
    /// `https://mail.example.org/.well-known/jmap`. An address that cannot be used is reported by
    /// the first call. A [`Password`](pr_types::Credential::Password) is sent together with
    /// `username`, a [`Bearer`](pr_types::Credential::Bearer) token alone.
    pub fn new(
        net: NetContext,
        session_url: String,
        username: String,
        credentials: Arc<dyn CredentialSource>,
    ) -> Self {
        Self {
            client: Client::new(net, &session_url, username, credentials),
            mailboxes: Slot::default(),
            identities: Slot::default(),
            listed: Slot::default(),
            told: Slot::default(),
            fleeting: Fleeting::default(),
            has_synced: AtomicBool::new(false),
            experience: Experience::default(),
            stamina: Stamina::default(),
        }
    }
}

#[async_trait]
impl MailProvider for JmapProvider {
    async fn verify(&self) -> Result<ProviderCaps> {
        let session = self.client.refresh().await?;
        Ok(ProviderCaps {
            multi_mailbox: true,
            keywords: true,
            push: session.push(),
            server_search: true,
            server_threads: true,
            quota: session.quota,
            submission: session.submission.is_some(),
            auto_saves_sent: session.submission.is_some(),
            vacation: session.vacation,
            create_mailboxes: session.top_level && !session.read_only,
            drop_box: false,
            features: session.features(),
        })
    }

    async fn list_mailboxes(&self) -> Result<Vec<RemoteMailbox>> {
        let mailboxes = self.fetch_mailboxes().await?;
        self.listed.set(Some(Arc::new(mailboxes.state.clone())));
        let read_only = self.client.session().await?.read_only;
        let list = mailboxes.describe_all(read_only);
        self.told.set(Some(Arc::new(
            list.iter().map(|m| m.remote_id.clone()).collect(),
        )));
        Ok(list)
    }

    fn scopes(&self, mailboxes: &[RemoteMailbox]) -> Vec<SyncScope> {
        let has_push = self.client.current().is_none_or(|session| session.push());
        vec![SyncScope {
            id: SCOPE.into(),
            // Labels that are keywords as well, once the engine has heard of them: a message that is
            // deleted has to leave them, too.
            mailboxes: mailboxes
                .iter()
                .filter(|m| m.selectable)
                .map(|m| m.remote_id.clone())
                .collect(),
            rank: 0,
            poll: Some(if has_push { WITH_PUSH } else { WITHOUT_PUSH }),
        }]
    }

    async fn changed(&self, scopes: &[(SyncScope, Option<SyncState>)]) -> Result<Vec<String>> {
        let mut changed = Vec::new();
        for (scope, state) in scopes {
            if self.has_changed(scope, state.as_ref()).await? {
                changed.push(scope.id.clone());
            }
        }
        Ok(changed)
    }

    async fn sync(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<SyncReport> {
        self.sync_account(scope, ctx).await
    }

    async fn backfill(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<BackfillReport> {
        self.backfill_account(scope, ctx).await
    }

    async fn watch(&self, scopes: &[SyncScope], signals: mpsc::Sender<RemoteSignal>) -> Result<()> {
        self.listen(scopes, signals).await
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
        self.read_contents(requests, priority, sink).await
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
        _: &RemoteRef,
        part: &RemotePart,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        self.stream_part(part, priority, out).await
    }

    async fn apply(&self, op: RemoteOp<'_>, retry: bool) -> Result<OpOutcome> {
        match op {
            RemoteOp::SetFlags { refs, add, remove } => {
                self.update_messages(&refs, Patch::flags(add, remove)).await
            }
            RemoteOp::SetLabels { refs, add, remove } => {
                self.update_messages(&refs, Patch::places(&add, &remove))
                    .await
            }
            // To where it is already: taking it out of there again would lose it.
            RemoteOp::Move { from, to, .. } if from == to => Ok(OpOutcome::default()),
            RemoteOp::Move { refs, from, to } => {
                self.update_messages(&refs, Patch::places(&[to], &[from]))
                    .await
            }
            RemoteOp::Copy { refs, to } => {
                self.update_messages(&refs, Patch::places(&[to], &[])).await
            }
            RemoteOp::Delete { refs } => self.delete_messages(&refs).await,
            RemoteOp::DeleteDrafts { mailbox, drafts } => {
                // What is in a message cannot change under its id, so there are no revisions.
                let refs: Vec<_> = drafts.into_iter().map(|(r, _)| r).collect();
                self.delete_unchanged(&refs, &mailbox, true).await
            }
            RemoteOp::Discard { .. } => {
                Err(Error::unsupported("Mail on this server is not discarded"))
            }
            RemoteOp::Append {
                mailbox,
                message,
                flags,
                received_at,
                message_id,
                replace,
            } => {
                let append = Append {
                    mailbox: &mailbox,
                    message,
                    flags,
                    received_at,
                    message_id: &message_id,
                    replace: replace.as_ref().map(|(old, _)| old),
                };
                self.append(append, retry).await
            }
            RemoteOp::CreateMailbox { name, parent, .. } => {
                self.create_mailbox(&name, parent.as_deref()).await
            }
            RemoteOp::RenameMailbox {
                mailbox,
                name,
                parent,
            } => {
                self.rename_mailbox(&mailbox, &name, parent.as_ref().map(|p| p.as_deref()))
                    .await
            }
            RemoteOp::DeleteMailbox { mailbox } => self.delete_mailbox(&mailbox).await,
            RemoteOp::EmptyMailbox {
                mailbox,
                received_until,
                ..
            } => self.empty_mailbox(&mailbox, received_until).await,
        }
    }

    async fn search(&self, query: &RemoteQuery, limit: u32) -> Result<Vec<RemoteRef>> {
        self.find_messages(query, limit).await
    }

    async fn quota(&self) -> Result<Option<Quota>> {
        self.read_quota().await
    }
    async fn vacation(&self) -> Result<Vacation> {
        self.read_vacation().await
    }
    async fn set_vacation(&self, v: &Vacation) -> Result<()> {
        self.write_vacation(v).await
    }
    async fn identities(&self) -> Result<Vec<Address>> {
        self.list_identities().await
    }

    fn security(&self) -> Option<String> {
        self.client.current()?;
        self.client.net.http_security(self.client.host()?)
    }

    async fn trim(&self) {
        self.mailboxes.set(None);
        self.identities.set(None);
    }
}

#[async_trait]
impl MailSubmitter for JmapProvider {
    async fn verify(&self) -> Result<SubmitCaps> {
        self.check_submission().await
    }

    async fn submit(&self, env: &Envelope, message: &dyn MessageSource) -> Result<SubmitReceipt> {
        self.submit_message(env, message).await
    }
}
