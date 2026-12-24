//! A store in memory that keeps to the rules of the real one, and complains when a provider does
//! not.

use async_trait::async_trait;
use bytes::Bytes;
use pr_types::{
    Error, Flags, HeaderData, RemoteChange, RemoteMailbox, RemoteMessage, RemotePart, RemoteRef,
    Result, SyncBatch, SyncContext, SyncState, UidSet,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    sync::{Mutex, MutexGuard, PoisonError},
};

/// Mailbox, UIDVALIDITY, UID.
pub type Address = (String, u32, u32);

#[derive(Debug, Clone)]
pub struct Row {
    /// `None`: the message has lost its place and waits for a new one.
    pub at: Option<Address>,
    pub message_id: Option<String>,
    pub global_id: Option<String>,
    pub thread_key: Option<String>,
    pub known: Flags,
    pub flags: Flags,
    pub mailboxes: BTreeSet<String>,
    pub size: u64,
    pub received_at: i64,
    pub parts: Vec<RemotePart>,
    pub preview: Option<String>,
    pub headers: Bytes,
    /// Number of the commit that made it.
    pub born: usize,
}

#[derive(Default)]
pub struct Store(Mutex<Inner>);

#[derive(Default)]
pub struct Inner {
    pub rows: BTreeMap<u64, Row>,
    pub places: BTreeMap<Address, u64>,
    pub states: HashMap<String, SyncState>,
    pub mailboxes: Vec<RemoteMailbox>,
    /// Labels announced by `RemoteChange::Mailbox`.
    pub labels: BTreeMap<String, RemoteMailbox>,
    /// By which scope which label.
    pub announced: BTreeSet<(String, String)>,
    /// Google: a message can be in several mailboxes.
    pub multi: bool,
    pub oldest: Option<i64>,
    pub commits: usize,
    pub changes: usize,
    pub largest_batch: usize,
    pub created: usize,
    /// The commit after so many others fails.
    pub fail_after: Option<usize>,
    pub cancelled: bool,
    pub progress: Vec<(u64, Option<u64>)>,
    /// How many commits there were when the last complete sync of a scope began.
    pub seen: HashMap<String, usize>,
}

impl Store {
    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn context<'a>(&'a self, scope: &str) -> Context<'a> {
        Context {
            store: self,
            scope: scope.to_owned(),
        }
    }

    /// The rows that have an address in this mailbox, by UID.
    pub fn rows_in(&self, mailbox: &str) -> BTreeMap<u32, Row> {
        let inner = self.lock();
        inner
            .places
            .iter()
            .filter(|((m, ..), _)| m == mailbox)
            .map(|((_, _, uid), id)| (*uid, inner.rows[id].clone()))
            .collect()
    }

    /// The ids of all rows with this Message-ID, and where they are.
    pub fn find(&self, message_id: &str) -> Vec<(u64, Row)> {
        let inner = self.lock();
        let found = inner
            .rows
            .iter()
            .filter(|(_, r)| r.message_id.as_deref() == Some(message_id));
        found.map(|(id, r)| (*id, r.clone())).collect()
    }

    /// Takes over the list of mailboxes, as the real store does: what has the same `stable_id` is
    /// the same, then what has the same name. Anything else that was known is gone, and labels that
    /// are gone are gone from the messages, too.
    pub fn set_mailboxes(&self, list: Vec<RemoteMailbox>) {
        let mut inner = self.lock();
        assert!(
            list.iter()
                .any(|m| m.role == Some(pr_types::MailboxRole::Inbox)),
            "there is always an inbox"
        );
        for m in &list {
            assert!(!m.remote_id.starts_with("kw:"), "keywords are not listed");
            assert!(
                !m.path.is_empty() && m.path.iter().all(|p| !p.is_empty()),
                "{m:?}"
            );
        }
        let mut free = inner.known_mailboxes();
        let mut same: Vec<(String, String)> = Vec::new();
        let mut left: Vec<&RemoteMailbox> = Vec::new();
        for m in &list {
            let is_same = |o: &&RemoteMailbox| o.stable_id.is_some() && o.stable_id == m.stable_id;
            let unique = |all: &[RemoteMailbox]| all.iter().filter(is_same).count() == 1;
            if unique(&free) && unique(&list) {
                let at = free.iter().position(|o| is_same(&o)).unwrap();
                same.push((free.remove(at).remote_id, m.remote_id.clone()));
            } else {
                left.push(m);
            }
        }
        free.retain(|o| !left.iter().any(|m| m.remote_id == o.remote_id));
        // A folder that has gone takes the addresses of its messages with it.
        for gone in &free {
            inner.lose_where(|a| a.0 == gone.remote_id);
            inner.states.remove(&gone.remote_id);
            inner.forget_label(&gone.remote_id);
        }
        // Names can have been exchanged.
        same.retain(|(old, new)| old != new);
        for (old, new) in &same {
            inner.rename(old, &format!("\u{1}{new}"));
        }
        for (_, new) in &same {
            inner.rename(&format!("\u{1}{new}"), new);
        }
        inner.labels.retain(|id, _| id.starts_with("kw:"));
        inner.announced.retain(|(_, id)| id.starts_with("kw:"));
        inner.mailboxes = list;
    }

    /// An operation has moved this message. Its row goes with it.
    pub fn moved(&self, old: &RemoteRef, new: Option<&RemoteRef>, to: &str) {
        let mut inner = self.lock();
        let old = address(old);
        let Some(new) = new.map(address) else {
            return inner.lose(&old);
        };
        let Some(id) = inner.places.remove(&old) else {
            return;
        };
        let row = inner.rows.get_mut(&id).unwrap();
        row.at = Some(new.clone());
        row.mailboxes.retain(|m| *m != old.0);
        row.mailboxes.insert(to.to_owned());
        if let Some(twin) = inner.places.insert(new, id).filter(|twin| *twin != id) {
            inner.rows.remove(&twin);
        }
    }

    /// An operation has deleted this message, or it is not where it was.
    pub fn gone(&self, r: &RemoteRef) {
        self.lock().lose(&address(r));
    }

    pub fn reset(&self, scope: &str) {
        self.lock().states.remove(scope);
    }
}

impl Inner {
    /// What was listed, and the labels that a sync has mentioned since.
    pub fn known_mailboxes(&self) -> Vec<RemoteMailbox> {
        let is_new = |m: &&RemoteMailbox| {
            m.remote_id.starts_with("gl:")
                && !self.mailboxes.iter().any(|o| o.remote_id == m.remote_id)
        };
        let mentioned = self.labels.values().filter(is_new);
        self.mailboxes.iter().chain(mentioned).cloned().collect()
    }

    fn forget_label(&mut self, id: &str) {
        for row in self.rows.values_mut().filter(|_| id.starts_with("gl:")) {
            row.mailboxes.remove(id);
        }
    }

    fn rename(&mut self, from: &str, to: &str) {
        if let Some(state) = self.states.remove(from) {
            self.states.insert(to.to_owned(), state);
        }
        let moved: Vec<(Address, u64)> = self
            .places
            .iter()
            .filter(|((m, ..), _)| m == from)
            .map(|(a, id)| (a.clone(), *id))
            .collect();
        for ((mailbox, uidvalidity, uid), id) in moved {
            self.places.remove(&(mailbox, uidvalidity, uid));
            let at = (to.to_owned(), uidvalidity, uid);
            self.places.insert(at.clone(), id);
            let row = self.rows.get_mut(&id).unwrap();
            row.at = Some(at);
        }
        for row in self.rows.values_mut() {
            if row.mailboxes.remove(from) {
                row.mailboxes.insert(to.to_owned());
            }
        }
    }

    fn lose(&mut self, address: &Address) {
        let Some(id) = self.places.remove(address) else {
            return;
        };
        let row = self.rows.get_mut(&id).unwrap();
        row.at = None;
        let row = row.clone();
        // It may have been seen at its new place before.
        let since = self.seen.get(&address.0).copied().unwrap_or(0);
        let twin = self.rows.iter().find(|(_, r)| {
            r.at.is_some()
                && r.born > since
                && r.message_id.is_some()
                && r.message_id == row.message_id
                && r.size == row.size
        });
        if let Some(twin) = twin.map(|(id, _)| *id).filter(|t| *t > id) {
            let new = self.rows.remove(&twin).unwrap();
            self.places.insert(new.at.clone().unwrap(), id);
            self.rows.insert(id, new);
            self.created -= 1;
        }
    }

    fn lose_where(&mut self, gone: impl Fn(&Address) -> bool) {
        let gone: Vec<Address> = self.places.keys().filter(|a| gone(a)).cloned().collect();
        for a in gone {
            self.lose(&a);
        }
    }

    /// Any other UIDVALIDITY is void.
    fn check_validity(&mut self, mailbox: &str, uidvalidity: u32) {
        let range = (mailbox.to_owned(), 0, 0)..=(mailbox.to_owned(), u32::MAX, u32::MAX);
        if self
            .places
            .range(range)
            .any(|((_, v, _), _)| *v != uidvalidity)
        {
            self.lose_where(|(m, v, _)| m == mailbox && *v != uidvalidity);
        }
    }

    /// A label belongs to the scopes that have announced it.
    fn check_names(&self, scope: &str, names: &[String]) {
        for n in names
            .iter()
            .filter(|n| n.starts_with("kw:") || n.starts_with("gl:"))
        {
            let listed = self.mailboxes.iter().any(|m| m.remote_id == *n);
            let announced = self.announced.contains(&(scope.to_owned(), n.clone()));
            assert!(
                listed || announced,
                "the label {n} was not announced by {scope}"
            );
        }
    }

    /// `gone` are the messages this batch has removed.
    fn apply(&mut self, scope: &str, change: RemoteChange, gone: &mut BTreeSet<Address>) {
        match change {
            RemoteChange::Mailbox(m) => {
                self.announced
                    .insert((scope.to_owned(), m.remote_id.clone()));
                self.labels.insert(m.remote_id.clone(), *m);
            }
            RemoteChange::Upsert(m) => self.upsert(scope, *m),
            RemoteChange::Update {
                r#ref,
                flags,
                mailboxes,
            } => {
                let at = address(&r#ref);
                self.check_names(scope, mailboxes.as_deref().unwrap_or_default());
                self.check_validity(&at.0, at.1);
                // The real store ignores it, and the change is lost.
                assert!(
                    self.places.contains_key(&at) || gone.contains(&at),
                    "an update of {at:?}, which is not here"
                );
                if let Some(row) = self.places.get(&at).and_then(|id| self.rows.get_mut(id)) {
                    if let Some(f) = flags {
                        assert_eq!(f.set - f.known, Flags::empty());
                        (row.known, row.flags) = (f.known, f.set);
                    }
                    if let Some(m) = mailboxes {
                        row.mailboxes = m.into_iter().collect();
                    }
                }
            }
            RemoteChange::Remove(r) => {
                self.lose(&address(&r));
                gone.insert(address(&r));
            }
            RemoteChange::RetainUids {
                mailbox,
                uidvalidity,
                range,
                present,
            } => {
                assert!(range.first >= 1 && range.first <= range.last, "{range:?}");
                self.check_validity(&mailbox, uidvalidity);
                let all = (mailbox.clone(), uidvalidity, range.first)
                    ..=(mailbox, uidvalidity, range.last);
                let lost: Vec<Address> = self
                    .places
                    .range(all)
                    .filter(|((_, _, uid), _)| !present.contains(*uid))
                    .map(|(a, _)| a.clone())
                    .collect();
                for a in lost {
                    self.lose(&a);
                    gone.insert(a);
                }
            }
            RemoteChange::RetainIds { .. } => panic!("IMAP has UIDs"),
            RemoteChange::ResetMailbox {
                mailbox,
                uidvalidity,
            } => self.check_validity(&mailbox, uidvalidity),
        }
    }

    fn upsert(&mut self, scope: &str, m: RemoteMessage) {
        let at = address(&m.r#ref);
        self.check_names(scope, &m.mailboxes);
        self.check_validity(&at.0, at.1);
        let HeaderData::Raw(headers) = &m.headers else {
            panic!("IMAP headers are raw")
        };
        let message_id =
            header(headers, "message-id").map(|v| v.trim_matches(['<', '>']).to_owned());
        let mut id = self.places.get(&at).copied();
        if let Some(i) = id
            && let (Some(old), Some(new)) = (&self.rows[&i].global_id, &m.global_id)
            && old != new
        {
            self.lose(&at);
            id = None;
        }
        let id = id.or_else(|| {
            let same = |r: &Row| {
                let global = r.global_id.is_some() && r.global_id == m.global_id;
                let like = r.message_id.is_some() && r.message_id == message_id && r.size == m.size;
                (r.at.is_none() || self.multi) && global || r.at.is_none() && like
            };
            self.rows.iter().find(|(_, r)| same(r)).map(|(id, _)| *id)
        });
        let id = id.unwrap_or_else(|| {
            self.created += 1;
            self.rows.last_key_value().map_or(1, |(id, _)| id + 1)
        });
        if let Some(old) = self
            .rows
            .get(&id)
            .and_then(|r| r.at.clone())
            .filter(|old| *old != at)
        {
            self.places.remove(&old);
        }
        assert_eq!(m.flags.set - m.flags.known, Flags::empty());
        let old = self.rows.remove(&id);
        let old_born = old.as_ref().map(|o| o.born);
        let row = Row {
            at: Some(at.clone()),
            message_id,
            global_id: m
                .global_id
                .or(old.as_ref().and_then(|o| o.global_id.clone())),
            thread_key: m.thread_key,
            known: m.flags.known,
            flags: m.flags.set,
            mailboxes: m.mailboxes.into_iter().collect(),
            size: m.size,
            received_at: m.received_at,
            parts: if m.parts.is_empty() {
                old.as_ref().map(|o| o.parts.clone()).unwrap_or_default()
            } else {
                m.parts
            },
            preview: m.preview.or(old.and_then(|o| o.preview)),
            headers: headers.clone(),
            born: old_born.unwrap_or(self.commits),
        };
        self.rows.insert(id, row);
        self.places.insert(at, id);
    }

    fn commit(&mut self, scope: &str, batch: SyncBatch) -> Result<()> {
        if self.fail_after.is_some_and(|n| self.commits >= n) {
            self.fail_after = None;
            return Err(Error::storage("the test says so"));
        }
        self.commits += 1;
        self.changes += batch.changes.len();
        self.largest_batch = self.largest_batch.max(batch.changes.len());
        assert!(
            batch.changes.len() <= 1500,
            "{} changes in one batch",
            batch.changes.len()
        );
        let is_removal = |c: &RemoteChange| {
            matches!(
                c,
                RemoteChange::Remove(_)
                    | RemoteChange::RetainUids { .. }
                    | RemoteChange::RetainIds { .. }
                    | RemoteChange::ResetMailbox { .. }
            )
        };
        let mut added = false;
        let mut gone = BTreeSet::new();
        for c in batch.changes {
            added |= matches!(c, RemoteChange::Upsert(_));
            assert!(!(added && is_removal(&c)), "removals come before additions");
            self.apply(scope, c, &mut gone);
        }
        if let Some(state) = batch.state {
            assert!(state.0.len() < 20_000, "a state of {} bytes", state.0.len());
            self.states.insert(scope.to_owned(), state);
        }
        Ok(())
    }
}

pub fn address(r: &RemoteRef) -> Address {
    match r {
        RemoteRef::Uid {
            mailbox,
            uidvalidity,
            uid,
        } => (mailbox.clone(), *uidvalidity, *uid),
        RemoteRef::Id(id) => panic!("{id} is no address in IMAP"),
    }
}

/// The first field of this name, unfolded.
pub fn header(raw: &[u8], name: &str) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    let mut lines = text.split("\r\n").peekable();
    while let Some(line) = lines.next() {
        let Some((n, value)) = line.split_once(':') else {
            continue;
        };
        if n.trim().eq_ignore_ascii_case(name) {
            let mut value = value.to_owned();
            while let Some(more) = lines.next_if(|l| l.starts_with([' ', '\t'])) {
                value.push_str(more);
            }
            return Some(value.trim().to_owned()).filter(|v| !v.is_empty());
        }
    }
    None
}

pub struct Context<'a> {
    store: &'a Store,
    scope: String,
}

#[async_trait]
impl SyncContext for Context<'_> {
    fn state(&self) -> Option<SyncState> {
        self.store.lock().states.get(&self.scope).cloned()
    }
    async fn commit(&self, batch: SyncBatch) -> Result<()> {
        self.store.lock().commit(&self.scope, batch)
    }
    async fn known_uids(&self, mailbox: &str, uidvalidity: u32) -> Result<UidSet> {
        let inner = self.store.lock();
        let all =
            (mailbox.to_owned(), uidvalidity, 0)..=(mailbox.to_owned(), uidvalidity, u32::MAX);
        Ok(inner
            .places
            .range(all)
            .map(|((_, _, uid), _)| *uid)
            .collect())
    }
    async fn known_ids(&self) -> Result<Vec<String>> {
        panic!("IMAP has UIDs")
    }
    fn oldest_wanted(&self) -> Option<i64> {
        self.store.lock().oldest
    }
    fn progress(&self, done: u64, total: Option<u64>) {
        self.store.lock().progress.push((done, total));
    }
    fn is_cancelled(&self) -> bool {
        self.store.lock().cancelled
    }
}
