//! What the engine puts around the provider and the submitter of a protocol, the same for all of them.

use super::keys::Keys;
use crate::filters::FilterServer;
use crate::session::Session;
use crate::setup::certificates;
use crate::setup::servers::Endpoint;
use async_trait::async_trait;
use pr_net::NetContext;
use pr_sieve::{AutoReply, Filters, Installed, Rule};
use pr_types::*;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::io::AsyncWrite;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

/// To say goodbye to a server, and then for a refresh token that is on its way. The program may be
/// about to end, and nobody waits longer than this for it.
const GOODBYE: Duration = Duration::from_secs(3);
const SETTLING: Duration = Duration::from_secs(5);

/// One direction of a link.
///
/// * Errors tell which server they are about, and those about certificates whether an exception can be
///   made.
/// * The key of a server that has proved who it is is remembered.
/// * Once the link is closed nothing connects any more. Somebody may still hold it when its account has
///   got other settings or another proxy.
pub(super) struct Side<T: ?Sized> {
    pub inner: Arc<T>,
    pub about: Arc<About>,
    pub part: ServerPart,
    /// `None` where no exceptions can be made.
    pub server: Option<Endpoint>,
    /// The key that is known to be in the store.
    pub key: Mutex<Option<String>>,
}

/// What both directions have in common.
pub(super) struct About {
    pub session: Weak<Session>,
    pub net: NetContext,
    pub keys: Keys,
    pub closed: CancellationToken,
}

fn closed() -> Error {
    Error::network("The connection was closed")
}

impl<T: ?Sized> Side<T> {
    pub fn new(
        inner: Arc<T>,
        about: &Arc<About>,
        part: ServerPart,
        server: Option<Endpoint>,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner,
            about: about.clone(),
            part,
            server,
            key: Mutex::default(),
        })
    }

    /// A call that ends when the link is closed.
    async fn call<R>(&self, work: impl Future<Output = Result<R>> + Send) -> Result<R> {
        match self.about.closed.run_until_cancelled(work).await {
            None => Err(closed()),
            Some(Ok(answer)) => Ok(answer),
            Some(Err(e)) => Err(self.explain(e).await),
        }
    }

    async fn explain(&self, error: Error) -> Error {
        use ErrorKind::*;
        // What went wrong on this device is no fault of the server.
        let ours = matches!(error.kind, Storage | Internal | Cancelled | Locked | Crypto);
        let error = if ours || error.server.is_some() {
            error
        } else {
            error.at(self.part)
        };
        match self.about.session.upgrade() {
            Some(s) if error.certificate.is_some() => {
                certificates::judge(&s, &self.about.net, self.server.as_ref(), error).await
            }
            _ => error,
        }
    }

    /// The connection has just worked.
    async fn worked(&self) {
        if let (Some(server), Some(s)) = (&self.server, self.about.session.upgrade()) {
            certificates::remember_key(&s, &self.about.net, server, &self.key).await;
        }
    }
}

/// Every method has to be passed on here, also those that the trait has an answer for.
#[async_trait]
impl MailProvider for Side<dyn MailProvider> {
    async fn verify(&self) -> Result<ProviderCaps> {
        let caps = self.call(self.inner.verify()).await?;
        self.worked().await;
        Ok(caps)
    }
    async fn list_mailboxes(&self) -> Result<Vec<RemoteMailbox>> {
        self.call(self.inner.list_mailboxes()).await
    }
    fn scopes(&self, mailboxes: &[RemoteMailbox]) -> Vec<SyncScope> {
        self.inner.scopes(mailboxes)
    }
    async fn changed(&self, scopes: &[(SyncScope, Option<SyncState>)]) -> Result<Vec<String>> {
        self.call(self.inner.changed(scopes)).await
    }
    async fn sync(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<SyncReport> {
        self.call(self.inner.sync(scope, ctx)).await
    }
    async fn backfill(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<BackfillReport> {
        self.call(self.inner.backfill(scope, ctx)).await
    }
    async fn watch(&self, scopes: &[SyncScope], signals: mpsc::Sender<RemoteSignal>) -> Result<()> {
        self.call(self.inner.watch(scopes, signals)).await
    }
    async fn fetch_messages(&self, refs: &[RemoteRef]) -> Result<Vec<RemoteMessage>> {
        self.call(self.inner.fetch_messages(refs)).await
    }
    async fn fetch_content(
        &self,
        requests: Vec<ContentRequest>,
        priority: Priority,
        sink: &dyn ContentSink,
    ) -> Result<()> {
        self.call(self.inner.fetch_content(requests, priority, sink))
            .await
    }
    async fn fetch_raw(
        &self,
        r: &RemoteRef,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        self.call(self.inner.fetch_raw(r, priority, out)).await
    }
    async fn fetch_part(
        &self,
        r: &RemoteRef,
        part: &RemotePart,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        self.call(self.inner.fetch_part(r, part, priority, out))
            .await
    }
    async fn apply(&self, op: RemoteOp<'_>, retry: bool) -> Result<OpOutcome> {
        self.call(self.inner.apply(op, retry)).await
    }
    async fn search(&self, query: &RemoteQuery, limit: u32) -> Result<Vec<RemoteRef>> {
        self.call(self.inner.search(query, limit)).await
    }
    async fn quota(&self) -> Result<Option<Quota>> {
        self.call(self.inner.quota()).await
    }
    async fn vacation(&self) -> Result<Vacation> {
        self.call(self.inner.vacation()).await
    }
    async fn set_vacation(&self, v: &Vacation) -> Result<()> {
        self.call(self.inner.set_vacation(v)).await
    }
    async fn identities(&self) -> Result<Vec<Address>> {
        self.call(self.inner.identities()).await
    }
    fn security(&self) -> Option<String> {
        self.inner.security()
    }
    async fn trim(&self) {
        self.inner.trim().await;
    }
    async fn close(&self) {
        self.about.closed.cancel();
        // A server that does not answer must not hold up the end of the program.
        let _ = tokio::time::timeout(GOODBYE, self.inner.close()).await;
        if tokio::time::timeout(SETTLING, self.about.keys.settle())
            .await
            .is_err()
        {
            tracing::warn!("a sign-in is still being renewed");
        }
    }
}

#[async_trait]
impl MailSubmitter for Side<dyn MailSubmitter> {
    async fn verify(&self) -> Result<SubmitCaps> {
        let caps = self.call(self.inner.verify()).await?;
        self.worked().await;
        Ok(caps)
    }
    /// Goes on when the link is closed meanwhile: if it stopped now, nobody would know whether the message
    /// was sent.
    async fn submit(&self, env: &Envelope, message: &dyn MessageSource) -> Result<SubmitReceipt> {
        if self.about.closed.is_cancelled() {
            return Err(closed());
        }
        match self.inner.submit(env, message).await {
            Ok(receipt) => {
                self.worked().await;
                Ok(receipt)
            }
            Err(e) => Err(self.explain(e).await),
        }
    }
}

#[async_trait]
impl FilterServer for Side<dyn FilterServer> {
    async fn filters(&self) -> Result<Filters> {
        let filters = self.call(self.inner.filters()).await?;
        self.worked().await;
        Ok(filters)
    }
    async fn set_rules(&self, rules: &[Rule], version: Option<&str>) -> Result<Installed> {
        self.call(self.inner.set_rules(rules, version)).await
    }
    async fn vacation(&self) -> Result<AutoReply> {
        self.call(self.inner.vacation()).await
    }
    async fn set_vacation(&self, vacation: &Vacation, addresses: &[String]) -> Result<()> {
        self.call(self.inner.set_vacation(vacation, addresses))
            .await
    }
}
