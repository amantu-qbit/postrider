//! A mail server that knows more than mail: how full it is, an automatic reply, and how it is connected.

use crate::account::{Connect, Link};
use crate::host::Host;
use crate::session::{Parts, Session};
use crate::testing::Bench;
use crate::testing::server::FakeServer;
use async_trait::async_trait;
use pr_crypto::vault::MasterKey;
use pr_store::{Store, StoreKeys};
use pr_types::*;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::io::AsyncWrite;
use tokio::sync::{Notify, mpsc};

/// What it answers to questions that are not about mail.
pub struct Answers {
    pub caps: ProviderCaps,
    pub quota: Result<Option<Quota>>,
    pub vacation: Result<Vacation>,
    pub set_vacation: Result<()>,
    /// No answer before this.
    pub hold: Option<Arc<Notify>>,
}

/// Mail is handled by the server that it is built around.
pub struct Rich {
    mail: FakeServer,
    answers: Mutex<Answers>,
    asked: AtomicUsize,
}

impl Rich {
    pub fn around(mail: &FakeServer) -> Arc<Self> {
        let quota = Quota {
            used: 1 << 30,
            limit: 15 << 30,
        };
        let answers = Answers {
            caps: ProviderCaps {
                quota: true,
                vacation: true,
                push: true,
                ..ProviderCaps::default()
            },
            quota: Ok(Some(quota)),
            vacation: Ok(Vacation::default()),
            set_vacation: Ok(()),
            hold: None,
        };
        Arc::new(Self {
            mail: mail.clone(),
            answers: Mutex::new(answers),
            asked: AtomicUsize::new(0),
        })
    }

    pub fn answers(&self) -> MutexGuard<'_, Answers> {
        self.answers.lock().unwrap()
    }

    /// How many questions have been asked that are not about mail.
    pub fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }

    async fn answer<T>(&self, f: impl FnOnce(&mut Answers) -> Result<T>) -> Result<T> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let hold = self.answers().hold.clone();
        if let Some(hold) = hold {
            hold.notified().await;
        }
        // Without a connection, this fails, too.
        MailProvider::verify(&self.mail).await?;
        f(&mut self.answers())
    }
}

/// Every account is on this server.
pub struct Only(pub Arc<Rich>);
impl Connect for Only {
    fn link(&self, _: &Arc<Session>, _: &api::Account) -> Result<Link> {
        Ok(Link {
            provider: self.0.clone(),
            submitter: Arc::new(self.0.mail.clone()),
            filters: None,
        })
    }
}

/// Every account is out of order.
pub struct Nobody;
impl Connect for Nobody {
    fn link(&self, _: &Arc<Session>, _: &api::Account) -> Result<Link> {
        Err(Error::invalid("nobody is there"))
    }
}

/// One sentence has no full stop, so that the interface can go on after it. Several are written as usual.
pub fn is_punctuated(message: &str) -> bool {
    message.contains(". ") == message.ends_with('.')
}

/// End the session and open its data again, with other connections. Nothing has begun yet.
pub async fn reopen(b: &mut Bench, connect: impl Connect + 'static, hurry: u32) {
    let host = b.session.host.clone();
    reopen_on(b, host, connect, hurry).await;
}

/// The same, on another desktop.
pub async fn reopen_on(
    b: &mut Bench,
    host: Arc<dyn Host>,
    connect: impl Connect + 'static,
    hurry: u32,
) {
    reopen_after(b, host, connect, hurry, async |_| ()).await;
}

/// The same, after something has happened to the store, which is in this folder.
pub async fn reopen_after(
    b: &mut Bench,
    host: Arc<dyn Host>,
    connect: impl Connect + 'static,
    hurry: u32,
    meanwhile: impl AsyncFnOnce(&Path),
) {
    let old = &b.session;
    old.end().await.unwrap();
    let path = old.options.data_dir.with_file_name("store");
    meanwhile(&path).await;
    let new = Session::new(Parts {
        options: old.options.clone(),
        host,
        paths: old.paths.clone(),
        bus: old.bus.clone(),
        store: open_again(&path).await.unwrap(),
        master: MasterKey::from_bytes(&[7; 32]).unwrap(),
        connect: Arc::new(connect),
        settings: b.settings.clone(),
        hurry,
    });
    b.session = new.unwrap();
}

/// A program that another test starts at this moment shares the lock of the store that has just been closed,
/// until it runs.
pub async fn open_again(path: &Path) -> Result<Store> {
    for _ in 0..100 {
        let keys = StoreKeys {
            db: [1; 32],
            files: [2; 32],
            secrets: [3; 32],
        };
        match Store::open(path, keys).await {
            Err(e) if e.kind == ErrorKind::Conflict => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            store => return store,
        }
    }
    panic!("somebody else uses the store");
}

#[async_trait]
impl MailProvider for Rich {
    async fn verify(&self) -> Result<ProviderCaps> {
        let mail = MailProvider::verify(&self.mail).await?;
        let ProviderCaps {
            quota,
            vacation,
            push,
            features,
            ..
        } = self.answers().caps.clone();
        Ok(ProviderCaps {
            quota,
            vacation,
            push,
            features,
            ..mail
        })
    }
    async fn quota(&self) -> Result<Option<Quota>> {
        self.answer(|a| a.quota.clone()).await
    }
    async fn vacation(&self) -> Result<Vacation> {
        self.answer(|a| a.vacation.clone()).await
    }
    async fn set_vacation(&self, v: &Vacation) -> Result<()> {
        self.answer(|a| {
            a.set_vacation.clone()?;
            a.vacation = Ok(v.clone());
            Ok(())
        })
        .await
    }
    fn security(&self) -> Option<String> {
        Some("TLS 1.3, X25519MLKEM768, AES-256-GCM".into())
    }

    // The rest is mail.
    async fn list_mailboxes(&self) -> Result<Vec<RemoteMailbox>> {
        self.mail.list_mailboxes().await
    }
    fn scopes(&self, mailboxes: &[RemoteMailbox]) -> Vec<SyncScope> {
        self.mail.scopes(mailboxes)
    }
    async fn changed(&self, scopes: &[(SyncScope, Option<SyncState>)]) -> Result<Vec<String>> {
        self.mail.changed(scopes).await
    }
    async fn sync(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<SyncReport> {
        self.mail.sync(scope, ctx).await
    }
    async fn backfill(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<BackfillReport> {
        self.mail.backfill(scope, ctx).await
    }
    async fn watch(&self, scopes: &[SyncScope], signals: mpsc::Sender<RemoteSignal>) -> Result<()> {
        self.mail.watch(scopes, signals).await
    }
    async fn fetch_messages(&self, refs: &[RemoteRef]) -> Result<Vec<RemoteMessage>> {
        self.mail.fetch_messages(refs).await
    }
    async fn fetch_content(
        &self,
        r: Vec<ContentRequest>,
        priority: Priority,
        sink: &dyn ContentSink,
    ) -> Result<()> {
        self.mail.fetch_content(r, priority, sink).await
    }
    async fn fetch_raw(
        &self,
        r: &RemoteRef,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        self.mail.fetch_raw(r, priority, out).await
    }
    async fn fetch_part(
        &self,
        r: &RemoteRef,
        part: &RemotePart,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        self.mail.fetch_part(r, part, priority, out).await
    }
    async fn apply(&self, op: RemoteOp<'_>, retry: bool) -> Result<OpOutcome> {
        self.mail.apply(op, retry).await
    }
    async fn search(&self, query: &RemoteQuery, limit: u32) -> Result<Vec<RemoteRef>> {
        self.mail.search(query, limit).await
    }
}
