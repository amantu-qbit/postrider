//! A store in memory that follows the rules of the contract and complains when the provider breaks
//! them.

use async_trait::async_trait;
use pr_types::{
    Error, Flags, HeaderData, MailProvider, MailboxKind, MessageHeaders, RemoteChange,
    RemoteMailbox, RemoteMessage, RemotePart, RemoteRef, Result, SyncBatch, SyncContext, SyncScope,
    SyncState, Timestamp, UidSet,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

#[derive(Debug, Clone)]
pub struct Row {
    pub id: String,
    pub global_id: Option<String>,
    pub thread: Option<String>,
    pub mailboxes: BTreeSet<String>,
    pub known: Flags,
    pub flags: Flags,
    pub revision: Option<String>,
    pub received_at: Timestamp,
    pub size: u64,
    pub headers: MessageHeaders,
    pub parts: Vec<RemotePart>,
    pub preview: Option<String>,
}

impl Row {
    pub fn labels(&self) -> Vec<&str> {
        self.mailboxes
            .iter()
            .filter_map(|m| m.strip_prefix("kw:"))
            .collect()
    }
}

#[derive(Default)]
pub struct Inner {
    pub rows: BTreeMap<String, Row>,
    pub mailboxes: HashMap<String, RemoteMailbox>,
    pub states: HashMap<String, SyncState>,
    pub commits: usize,
    pub upserts: usize,
    pub updates: usize,
    pub removals: usize,
    /// Fails this commit and all that follow, counted from now.
    pub fail_after: Option<usize>,
    pub progress: Vec<(u64, Option<u64>)>,
    /// How many changes the largest batch had.
    pub largest: usize,
}

#[derive(Default)]
pub struct Store {
    inner: Mutex<Inner>,
    pub cancelled: AtomicBool,
    pub oldest_wanted: Mutex<Option<Timestamp>>,
    /// Keep only ids and not the messages, for measurements.
    pub forgetful: AtomicBool,
}

pub struct Context<'a> {
    store: &'a Store,
    scope: &'a SyncScope,
}

impl Store {
    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap()
    }
    pub fn context<'a>(&'a self, scope: &'a SyncScope) -> Context<'a> {
        Context { store: self, scope }
    }
    pub fn learn(&self, mailboxes: &[RemoteMailbox]) {
        let mut inner = self.lock();
        inner.mailboxes.retain(|id, _| id.starts_with("kw:"));
        inner
            .mailboxes
            .extend(mailboxes.iter().map(|m| (m.remote_id.clone(), m.clone())));
        // What was in a folder that is gone is gone with it.
        let Inner {
            rows,
            mailboxes,
            states,
            ..
        } = &mut *inner;
        let there = |id: &String| !id.starts_with("kw:") && mailboxes.contains_key(id);
        rows.retain(|_, row| row.mailboxes.iter().any(there));
        states.retain(|id, _| there(id));
    }
    pub fn rows(&self) -> Vec<Row> {
        self.lock().rows.values().cloned().collect()
    }
    pub fn row(&self, subject: &str) -> Option<Row> {
        self.lock()
            .rows
            .values()
            .find(|r| r.headers.subject == subject)
            .cloned()
    }
    /// Subjects in one mailbox, sorted.
    pub fn subjects(&self, mailbox: &str) -> Vec<String> {
        let inner = self.lock();
        let rows = inner
            .rows
            .values()
            .filter(|r| r.mailboxes.contains(mailbox));
        let mut all: Vec<String> = rows.map(|r| r.headers.subject.clone()).collect();
        all.sort();
        all
    }

    /// Lists the mailboxes and syncs all of them until there is nothing left to do.
    pub async fn sync_all(&self, provider: &dyn MailProvider) -> Result<Vec<SyncScope>> {
        let mailboxes = provider.list_mailboxes().await?;
        self.learn(&mailboxes);
        let mut scopes = provider.scopes(&mailboxes);
        scopes.sort_by_key(|s| s.rank);
        for scope in &scopes {
            self.sync(provider, scope).await?;
        }
        for scope in &scopes {
            self.backfill(provider, scope).await?;
        }
        Ok(scopes)
    }

    pub async fn sync(&self, provider: &dyn MailProvider, scope: &SyncScope) -> Result<()> {
        for _ in 0..1000 {
            if !provider.sync(scope, &self.context(scope)).await?.more {
                return Ok(());
            }
        }
        panic!("the sync does not end");
    }

    /// Syncs until so many messages are in the folder, because servers deliver in their own time.
    pub async fn sync_until(&self, provider: &dyn MailProvider, scope: &SyncScope, n: usize) {
        for _ in 0..300 {
            self.sync(provider, scope).await.unwrap();
            if self.subjects(&scope.id).len() == n {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        panic!("{:?} instead of {n} messages", self.subjects(&scope.id));
    }

    pub async fn backfill(&self, provider: &dyn MailProvider, scope: &SyncScope) -> Result<()> {
        for _ in 0..10_000 {
            if provider.backfill(scope, &self.context(scope)).await?.done {
                return Ok(());
            }
        }
        panic!("the backfill does not end");
    }
}

pub fn headers(m: &RemoteMessage) -> MessageHeaders {
    match &m.headers {
        HeaderData::Raw(raw) => pr_mime::parse_headers(raw),
        HeaderData::Parsed(headers) => (**headers).clone(),
    }
}

fn read(m: &RemoteMessage) -> Row {
    let RemoteRef::Id(id) = &m.r#ref else {
        panic!("not an id: {:?}", m.r#ref)
    };
    Row {
        id: id.clone(),
        global_id: m.global_id.clone(),
        thread: m.thread_key.clone(),
        mailboxes: m.mailboxes.iter().cloned().collect(),
        known: m.flags.known,
        flags: m.flags.set & m.flags.known,
        revision: m.revision.clone(),
        received_at: m.received_at,
        size: m.size,
        headers: headers(m),
        parts: m.parts.clone(),
        preview: m.preview.clone(),
    }
}

impl Inner {
    fn check_known(&self, mailboxes: &BTreeSet<String>, what: &str) {
        for m in mailboxes {
            assert!(
                self.mailboxes.contains_key(m),
                "{what} names {m}, which nobody has introduced"
            );
        }
    }

    fn apply(&mut self, change: RemoteChange, scope: &SyncScope, forgetful: bool) {
        match change {
            RemoteChange::Mailbox(m) => {
                // A folder would belong to this scope from now on, and there is another for it.
                assert_eq!(m.kind, MailboxKind::Label, "{}", m.remote_id);
                self.mailboxes.insert(m.remote_id.clone(), *m);
            }
            RemoteChange::Upsert(m) => {
                self.upserts += 1;
                let mut row = read(&m);
                assert!(
                    row.mailboxes.contains(&scope.id),
                    "a message of another folder"
                );
                self.check_known(&row.mailboxes, "a message");
                if forgetful {
                    row.headers = MessageHeaders::default();
                    row.parts.clear();
                    row.preview = None;
                    row.global_id = None;
                }
                self.rows.insert(row.id.clone(), row);
            }
            RemoteChange::Update {
                r#ref: RemoteRef::Id(id),
                flags,
                mailboxes,
            } => {
                self.updates += 1;
                let mailboxes: Option<BTreeSet<String>> =
                    mailboxes.map(|m| m.into_iter().collect());
                if let Some(mailboxes) = &mailboxes {
                    self.check_known(mailboxes, "an update");
                }
                if let Some(row) = self.rows.get_mut(&id) {
                    if let Some(f) = flags {
                        row.known |= f.known;
                        row.flags = (row.flags - f.known) | (f.set & f.known);
                    }
                    if let Some(mailboxes) = mailboxes {
                        row.mailboxes = mailboxes;
                    }
                }
            }
            RemoteChange::Remove(RemoteRef::Id(id)) => {
                let ours = self
                    .rows
                    .get(&id)
                    .is_some_and(|r| r.mailboxes.contains(&scope.id));
                if ours {
                    self.rows.remove(&id);
                    self.removals += 1;
                }
            }
            RemoteChange::RetainIds {
                from,
                until,
                present,
            } => {
                assert!(from < until, "an empty range");
                let present: HashSet<String> = present.into_iter().collect();
                let before = self.rows.len();
                self.rows.retain(|id, r| {
                    let concerned =
                        (from..until).contains(&r.received_at) && r.mailboxes.contains(&scope.id);
                    !concerned || present.contains(id)
                });
                self.removals += before - self.rows.len();
            }
            other => panic!("not a change of Exchange: {other:?}"),
        }
    }
}

#[async_trait]
impl SyncContext for Context<'_> {
    fn state(&self) -> Option<SyncState> {
        self.store.lock().states.get(&self.scope.id).cloned()
    }

    async fn commit(&self, batch: SyncBatch) -> Result<()> {
        tokio::task::yield_now().await;
        let mut inner = self.store.lock();
        if let Some(left) = &mut inner.fail_after {
            if *left == 0 {
                return Err(Error::storage("the disk is full"));
            }
            *left -= 1;
        }
        inner.commits += 1;
        inner.largest = inner.largest.max(batch.changes.len());
        assert!(
            batch.changes.len() <= 700,
            "a batch of {} changes",
            batch.changes.len()
        );
        let forgetful = self.store.forgetful.load(Ordering::Relaxed);
        for change in batch.changes {
            inner.apply(change, self.scope, forgetful);
        }
        if let Some(state) = batch.state {
            inner.states.insert(self.scope.id.clone(), state);
        }
        Ok(())
    }

    async fn known_uids(&self, _: &str, _: u32) -> Result<UidSet> {
        panic!("there are no UIDs in Exchange")
    }
    async fn known_ids(&self) -> Result<Vec<String>> {
        panic!("for drop boxes only")
    }
    fn oldest_wanted(&self) -> Option<Timestamp> {
        *self.store.oldest_wanted.lock().unwrap()
    }
    fn progress(&self, done: u64, total: Option<u64>) {
        self.store.lock().progress.push((done, total));
    }
    fn is_cancelled(&self) -> bool {
        self.store.cancelled.load(Ordering::Relaxed)
    }
}
