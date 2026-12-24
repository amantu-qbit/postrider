//! A store in memory that follows the rules of the contract and complains when a provider breaks
//! them.

use async_trait::async_trait;
use pr_types::{
    Error, Flags, HeaderData, MessageHeaders, RemoteChange, RemoteMailbox, RemoteMessage,
    RemotePart, RemoteRef, Result, SyncBatch, SyncContext, SyncScope, SyncState, Timestamp, UidSet,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};

#[derive(Debug, Clone)]
pub struct Row {
    pub id: String,
    pub thread: Option<String>,
    pub mailboxes: BTreeSet<String>,
    pub flags: Flags,
    pub received_at: Timestamp,
    pub size: u64,
    pub headers: MessageHeaders,
    pub parts: Vec<RemotePart>,
    pub preview: Option<String>,
}

#[derive(Default)]
pub struct Inner {
    pub rows: BTreeMap<String, Row>,
    pub mailboxes: HashMap<String, RemoteMailbox>,
    /// Mailboxes and labels that a sync has introduced, and no list has named since.
    announced: BTreeSet<String>,
    pub state: Option<SyncState>,
    pub commits: usize,
    pub upserts: usize,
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
    /// Milliseconds each commit takes.
    pub delay: AtomicU64,
    /// Keep only ids and not the messages, for measurements.
    pub forgetful: AtomicBool,
}

pub struct Context<'a> {
    store: &'a Store,
    /// Those of the scope.
    mailboxes: Mutex<HashSet<String>>,
}

impl Store {
    /// Twice within one expression would wait for ever, so it does not.
    #[track_caller]
    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        for _ in 0..2000 {
            match self.inner.try_lock() {
                Ok(guard) => return guard,
                Err(TryLockError::WouldBlock) => {
                    std::thread::sleep(std::time::Duration::from_millis(1))
                }
                Err(TryLockError::Poisoned(guard)) => return guard.into_inner(),
            }
        }
        panic!("the store is locked already");
    }
    pub fn context(&self, scope: &SyncScope) -> Context<'_> {
        Context {
            store: self,
            mailboxes: Mutex::new(scope.mailboxes.iter().cloned().collect()),
        }
    }
    /// The scope as it is by now: what a sync introduces belongs to it from then on.
    pub fn current(&self, scope: &SyncScope) -> SyncScope {
        let mut scope = scope.clone();
        let inner = self.lock();
        let new: Vec<_> = inner
            .announced
            .iter()
            .filter(|m| !scope.mailboxes.contains(m))
            .cloned()
            .collect();
        scope.mailboxes.extend(new);
        scope
    }
    /// Takes over the list of mailboxes, in which there are no labels that are keywords. With a
    /// mailbox goes the mail that is nowhere else.
    pub fn learn(&self, mailboxes: &[RemoteMailbox]) {
        let mut inner = self.lock();
        let inner = &mut *inner;
        let listed: HashSet<&str> = mailboxes.iter().map(|m| m.remote_id.as_str()).collect();
        let is_gone = |id: &&String| !id.starts_with("kw:") && !listed.contains(id.as_str());
        let gone: HashSet<String> = inner.mailboxes.keys().filter(is_gone).cloned().collect();
        inner.mailboxes.retain(|id, _| !gone.contains(id));
        inner
            .mailboxes
            .extend(mailboxes.iter().map(|m| (m.remote_id.clone(), m.clone())));
        inner.announced.retain(|id| id.starts_with("kw:"));
        inner.rows.retain(|_, r| {
            r.mailboxes.retain(|m| !gone.contains(m));
            !r.mailboxes.is_empty()
        });
    }
    /// All that are known, labels included.
    pub fn mailboxes(&self) -> Vec<RemoteMailbox> {
        self.lock().mailboxes.values().cloned().collect()
    }
    pub fn len(&self) -> usize {
        self.lock().rows.len()
    }
    pub fn row(&self, message_id: &str) -> Option<Row> {
        self.lock()
            .rows
            .values()
            .find(|r| r.headers.message_id.as_deref() == Some(message_id))
            .cloned()
    }
    pub fn subjects(&self) -> BTreeSet<String> {
        self.lock()
            .rows
            .values()
            .map(|r| r.headers.subject.clone())
            .collect()
    }
    pub fn refs(&self) -> Vec<RemoteRef> {
        self.lock()
            .rows
            .keys()
            .map(|id| RemoteRef::Id(id.clone()))
            .collect()
    }
    /// What the engine does when a state has expired.
    pub fn forget_state(&self) {
        self.lock().state = None;
    }
}

fn read(m: &RemoteMessage) -> Row {
    let RemoteRef::Id(id) = &m.r#ref else {
        panic!("not an id: {:?}", m.r#ref)
    };
    let HeaderData::Raw(raw) = &m.headers else {
        panic!("headers were parsed")
    };
    Row {
        id: id.clone(),
        thread: m.thread_key.clone(),
        mailboxes: m.mailboxes.iter().cloned().collect(),
        flags: m.flags.set & m.flags.known,
        received_at: m.received_at,
        size: m.size,
        headers: pr_mime::parse_headers(raw),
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

    fn apply(&mut self, change: RemoteChange, scope: &mut HashSet<String>, forgetful: bool) {
        match change {
            RemoteChange::Mailbox(m) => {
                scope.insert(m.remote_id.clone());
                self.announced.insert(m.remote_id.clone());
                self.mailboxes.insert(m.remote_id.clone(), *m);
            }
            RemoteChange::Upsert(m) => {
                assert_eq!(
                    m.global_id
                        .as_ref()
                        .map(|id| RemoteRef::Id(id.clone()))
                        .as_ref(),
                    Some(&m.r#ref)
                );
                self.upserts += 1;
                let mut row = read(&m);
                self.check_known(&row.mailboxes, "a message");
                if forgetful {
                    row.headers = MessageHeaders::default();
                    row.parts.clear();
                    row.preview = None;
                }
                self.rows.insert(row.id.clone(), row);
            }
            RemoteChange::Update {
                r#ref: RemoteRef::Id(id),
                flags,
                mailboxes,
            } => {
                let mailboxes: Option<BTreeSet<String>> =
                    mailboxes.map(|m| m.into_iter().collect());
                if let Some(mailboxes) = &mailboxes {
                    self.check_known(mailboxes, "an update");
                }
                if let Some(row) = self.rows.get_mut(&id) {
                    if let Some(f) = flags {
                        row.flags = (row.flags - f.known) | (f.set & f.known);
                    }
                    if let Some(mailboxes) = mailboxes {
                        row.mailboxes = mailboxes;
                    }
                }
            }
            RemoteChange::Remove(RemoteRef::Id(id)) => self.leave(&id, scope),
            RemoteChange::RetainIds {
                from,
                until,
                present,
            } => {
                assert!(from < until, "an empty range");
                let present: HashSet<String> = present.into_iter().collect();
                let is_gone = |(id, r): &(&String, &Row)| {
                    (from..until).contains(&r.received_at) && !present.contains(*id)
                };
                let gone: Vec<String> = self
                    .rows
                    .iter()
                    .filter(is_gone)
                    .map(|(id, _)| id.clone())
                    .collect();
                gone.iter().for_each(|id| self.leave(id, scope));
            }
            other => panic!("not a change of JMAP: {other:?}"),
        }
    }

    /// A message has left the mailboxes of the scope, and no others. Labels are like mailboxes here:
    /// one that is not in the scope holds the message for ever.
    fn leave(&mut self, id: &str, scope: &HashSet<String>) {
        let Some(row) = self.rows.get_mut(id) else {
            return;
        };
        let before = row.mailboxes.len();
        row.mailboxes.retain(|m| !scope.contains(m));
        if row.mailboxes.is_empty() && before > 0 {
            self.rows.remove(id);
            self.removals += 1;
        }
    }
}

#[async_trait]
impl SyncContext for Context<'_> {
    fn state(&self) -> Option<SyncState> {
        self.store.lock().state.clone()
    }

    async fn commit(&self, batch: SyncBatch) -> Result<()> {
        let delay = self.store.delay.load(Ordering::Relaxed);
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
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
            batch.changes.len() <= 1100,
            "a batch of {} changes",
            batch.changes.len()
        );
        let forgetful = self.store.forgetful.load(Ordering::Relaxed);
        let mut scope = self.mailboxes.lock().unwrap();
        for change in batch.changes {
            inner.apply(change, &mut scope, forgetful);
        }
        if batch.state.is_some() {
            inner.state = batch.state;
        }
        Ok(())
    }

    async fn known_uids(&self, _: &str, _: u32) -> Result<UidSet> {
        panic!("there are no UIDs in JMAP")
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
