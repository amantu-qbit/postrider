//! A client as the engine would run it: a provider, a store and the scopes.

use super::store::{Row, Store};
use super::{LONG, User, role, scope};
use pr_ews::EwsProvider;
use pr_types::{MailProvider, MailboxRole, RemoteMailbox, RemoteOp, RemoteRef, SyncScope};
use std::time::{Duration, Instant};

pub struct Client {
    pub provider: EwsProvider,
    pub store: Store,
    pub mailboxes: Vec<RemoteMailbox>,
    pub scopes: Vec<SyncScope>,
}

impl Client {
    /// Signs in and synchronises everything.
    pub async fn new(user: &User) -> Self {
        Self::with(user.provider()).await
    }

    pub async fn with(provider: EwsProvider) -> Self {
        let mut client = Self {
            provider,
            store: Store::default(),
            mailboxes: Vec::new(),
            scopes: Vec::new(),
        };
        client.sync().await;
        client
    }

    pub async fn sync(&mut self) {
        self.scopes = self.store.sync_all(&self.provider).await.unwrap();
        let known = self.store.lock();
        self.mailboxes = known
            .mailboxes
            .values()
            .filter(|m| !m.remote_id.starts_with("kw:"))
            .cloned()
            .collect();
    }

    pub fn folder(&self, wanted: MailboxRole) -> String {
        role(&self.mailboxes, wanted)
    }

    pub fn scope(&self, id: &str) -> &SyncScope {
        scope(&self.scopes, id)
    }

    /// Synchronises one folder until something is true, because servers do things in their own time.
    pub async fn until(&self, folder: &str, what: &str, mut is: impl FnMut(&Store) -> bool) {
        let begun = Instant::now();
        loop {
            self.store
                .sync(&self.provider, self.scope(folder))
                .await
                .unwrap();
            if is(&self.store) {
                return;
            }
            assert!(
                begun.elapsed() < LONG,
                "it never came true that {what}: {:#?}",
                self.store.subjects(folder)
            );
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    pub async fn until_there(&self, folder: &str, subjects: &[&str]) {
        let mut wanted: Vec<&str> = subjects.to_vec();
        wanted.sort_unstable();
        self.until(folder, &format!("there is {wanted:?}"), |store| {
            store.subjects(folder) == wanted
        })
        .await;
    }

    pub fn row(&self, subject: &str) -> Row {
        self.store
            .row(subject)
            .unwrap_or_else(|| panic!("no message {subject:?}"))
    }

    pub fn r(&self, subject: &str) -> RemoteRef {
        RemoteRef::Id(self.row(subject).id)
    }

    pub async fn apply(&self, op: RemoteOp<'_>) -> pr_types::OpOutcome {
        let outcome = self.provider.apply(op, false).await.unwrap();
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        outcome
    }
}
