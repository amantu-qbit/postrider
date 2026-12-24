//! The context of a write: caches that live as long as the writer, and what one transaction has
//! touched so far.

use crate::fault::{Res, damaged};
use crate::files::Files;
use crate::overlay::Shape;
use crate::roles::{category_from, role_from, role_number, tab_of};
use crate::schema;
use crate::summary::tab_count;
use crate::text::Zip;
use pr_types::api::{AppEvent, MailboxCount, OutboxItem, TabCount};
use pr_types::{
    AccountId, Category, DraftId, Flags, MailboxId, MailboxKind, MailboxRole, OutboxId,
    ProviderCaps, ThreadId, Timestamp,
};
use rusqlite::{Connection, params};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use std::time::Instant;

/// What stays in memory between writes.
pub(crate) struct WriterCx {
    pub files: Files,
    pub zip: Zip,
    /// Messages are grouped into conversations. When off, each has one of its own.
    pub conversations: bool,
    /// When attachments of a draft were added or removed last. Only since the start: files that were
    /// made from it before that do not exist any more.
    pub attached: HashMap<i64, Instant>,
    hash_key: [u8; 32],
    clock: i64,
    boxes: Option<Arc<Boxes>>,
}

impl WriterCx {
    pub fn new(conn: &Connection, files: Files) -> Res<Self> {
        let key: Option<Vec<u8>> = schema::meta(conn, "hash_key")?;
        let hash_key = key.and_then(|k| k.try_into().ok()).ok_or_else(damaged)?;
        let conversations = schema::meta(conn, "conversations")? != Some(0i64);
        let clock = schema::new_epoch(conn)?;
        crate::search::watch(conn)?;
        Ok(Self {
            files,
            zip: Zip::new()?,
            conversations,
            attached: HashMap::new(),
            hash_key,
            clock,
            boxes: None,
        })
    }

    /// Forget what was cached, because it may describe a transaction that was rolled back.
    pub fn reset(&mut self, conn: &Connection) {
        self.boxes = None;
        self.conversations = schema::meta(conn, "conversations").ok().flatten() != Some(0i64);
    }
}

/// A mailbox, as far as message handling needs to know it.
#[derive(Debug, Clone)]
pub(crate) struct Mbox {
    pub id: i64,
    pub account: i64,
    pub remote_id: String,
    pub role: Option<MailboxRole>,
    pub kind: MailboxKind,
    pub home: Home,
    pub uidvalidity: Option<u32>,
    /// Its messages are kept on this device. See [`Boxes::keeps`].
    pub synced: bool,
    /// The user does not want to see it.
    pub hidden: bool,
    /// It can hold messages.
    pub selectable: bool,
    /// It is being removed. Its messages are still in it, but nothing new goes there.
    pub gone: bool,
}

/// Where a mailbox exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Home {
    Server,
    /// Here, and soon on the server: created by an action that needed it.
    Planned,
    /// Only here, because the account is a drop box.
    Here,
    /// On a server that the account does not use any more. Waits to be recognised in the first list
    /// of the new one.
    Former,
}

impl Home {
    pub fn number(self) -> i64 {
        match self {
            Self::Server => 0,
            Self::Planned => 1,
            Self::Here => 2,
            Self::Former => 3,
        }
    }
    pub fn from(n: i64) -> Self {
        match n {
            0 => Self::Server,
            1 => Self::Planned,
            2 => Self::Here,
            _ => Self::Former,
        }
    }
}

impl Mbox {
    pub fn is_folder(&self) -> bool {
        self.kind == MailboxKind::Folder
    }
    pub fn is_on_server(&self) -> bool {
        self.home == Home::Server && !self.gone
    }
    /// Messages in here are thrown away: they show up nowhere else.
    pub fn is_bin(&self) -> bool {
        matches!(self.role, Some(MailboxRole::Trash | MailboxRole::Junk))
    }
}

#[derive(Debug, Default)]
pub(crate) struct AccountInfo {
    pub caps: ProviderCaps,
    /// If not, its mail is not in what covers all accounts.
    enabled: bool,
    /// Lower-case addresses of the user.
    pub own: Vec<String>,
    by_remote: HashMap<String, i64>,
    roles: Vec<(MailboxRole, i64)>,
}

impl AccountInfo {
    pub fn remote(&self, remote_id: &str) -> Option<i64> {
        self.by_remote.get(remote_id).copied()
    }
    /// The mailbox with this role.
    pub fn role(&self, role: MailboxRole) -> Option<i64> {
        self.roles
            .iter()
            .find(|(r, _)| *r == role)
            .map(|(_, id)| *id)
    }
    pub fn is_own(&self, email: &str) -> bool {
        self.own.iter().any(|o| o.eq_ignore_ascii_case(email))
    }
}

/// All accounts and mailboxes. A few hundred rows at most, needed by almost every write.
#[derive(Debug, Default)]
pub(crate) struct Boxes {
    by_id: HashMap<i64, Mbox>,
    accounts: HashMap<i64, AccountInfo>,
    /// Accounts that have been removed, as long as their mail is still being deleted.
    leaving: HashMap<i64, AccountInfo>,
}

impl Boxes {
    pub fn load(conn: &Connection) -> Res<Self> {
        let mut out = Self::default();
        let mut s = conn.prepare_cached("SELECT id, email, caps, enabled, removed FROM account")?;
        let mut rows = s.query([])?;
        while let Some(r) = rows.next()? {
            if r.get(4)? {
                out.leaving.insert(r.get(0)?, AccountInfo::default());
                continue;
            }
            let caps = serde_json::from_str(r.get_ref(2)?.as_str().map_err(|_| damaged())?)?;
            let own = vec![r.get::<_, String>(1)?.to_lowercase()];
            let enabled = r.get(3)?;
            out.accounts.insert(
                r.get(0)?,
                AccountInfo {
                    caps,
                    enabled,
                    own,
                    ..AccountInfo::default()
                },
            );
        }
        let mut s = conn.prepare_cached("SELECT account_id, email FROM identity")?;
        let mut rows = s.query([])?;
        while let Some(r) = rows.next()? {
            if let Some(a) = out.accounts.get_mut(&r.get(0)?) {
                a.own.push(r.get::<_, String>(1)?.to_lowercase());
            }
        }
        let mut s = conn.prepare_cached(
            "SELECT id, account_id, remote_id, role, kind, home, uidvalidity, synced, hidden, selectable, gone FROM mailbox",
        )?;
        let mut rows = s.query([])?;
        while let Some(r) = rows.next()? {
            let m = Mbox {
                id: r.get(0)?,
                account: r.get(1)?,
                remote_id: r.get(2)?,
                role: r.get::<_, Option<i64>>(3)?.and_then(role_from),
                kind: if r.get::<_, i64>(4)? == 0 {
                    MailboxKind::Folder
                } else {
                    MailboxKind::Label
                },
                home: Home::from(r.get(5)?),
                uidvalidity: r.get(6)?,
                synced: r.get(7)?,
                hidden: r.get(8)?,
                selectable: r.get(9)?,
                gone: r.get(10)?,
            };
            let role = m.role.filter(|_| !m.gone);
            let Some(a) = out.accounts.get_mut(&m.account) else {
                if let Some(a) = out.leaving.get_mut(&m.account) {
                    a.roles.extend(role.map(|r| (r, m.id)));
                }
                continue;
            };
            a.by_remote.insert(m.remote_id.clone(), m.id);
            a.roles.extend(role.map(|r| (r, m.id)));
            out.by_id.insert(m.id, m);
        }
        Ok(out)
    }

    pub fn get(&self, id: i64) -> Option<&Mbox> {
        self.by_id.get(&id)
    }
    pub fn account(&self, id: i64) -> Option<&AccountInfo> {
        self.accounts.get(&id)
    }
    pub fn all(&self) -> impl Iterator<Item = &Mbox> {
        self.by_id.values()
    }
    pub fn account_ids(&self) -> impl Iterator<Item = i64> {
        self.accounts.keys().copied()
    }
    /// Nothing of these is shown any more, though some of it may still be here.
    pub fn leaving(&self) -> impl Iterator<Item = (i64, &AccountInfo)> {
        self.leaving.iter().map(|(id, a)| (*id, a))
    }
    /// Whether mail of an account is shown in a view of one account or, without one, of all of them.
    pub fn covers(&self, view: Option<i64>, account: i64) -> bool {
        match view {
            Some(one) => one == account,
            None => self.account(account).is_some_and(|a| a.enabled),
        }
    }
    pub fn is_folder(&self, id: i64) -> bool {
        self.get(id).is_some_and(Mbox::is_folder)
    }
    /// A message can be in several mailboxes at once.
    pub fn is_multi(&self, account: i64) -> bool {
        self.account(account).is_some_and(|a| a.caps.multi_mailbox)
    }
    /// What is in this mailbox is kept on this device. A keyword holds nothing: where there are
    /// folders, a message is always in one of them.
    pub fn keeps(&self, id: i64) -> bool {
        self.get(id)
            .is_some_and(|b| b.synced && (b.is_folder() || self.is_multi(b.account)))
    }
    /// What is in this folder is not kept on this device, whatever labels it has: nobody tells what happens
    /// there. The folder with all mail is different, because the labels tell.
    pub fn ignores(&self, id: i64) -> bool {
        self.get(id)
            .is_some_and(|b| b.is_folder() && !b.synced && b.role != Some(MailboxRole::All))
    }
    /// A message that is in these mailboxes is kept on this device.
    pub fn keeps_message(&self, at: impl IntoIterator<Item = i64>) -> bool {
        let mut kept = false;
        for id in at {
            if self.ignores(id) {
                return false;
            }
            kept |= self.keeps(id);
        }
        kept
    }
    /// The server is a drop box: nothing but deleting concerns it.
    pub fn is_drop_box(&self, account: i64) -> bool {
        self.account(account).is_some_and(|a| a.caps.drop_box)
    }
    /// Call `f` with the way mailboxes of this account behave.
    pub fn with_shape<T>(&self, account: i64, f: impl FnOnce(Shape<'_>) -> T) -> T {
        let info = self.account(account);
        let multi = info.is_some_and(|a| a.caps.multi_mailbox);
        let all = info
            .filter(|_| multi)
            .and_then(|a| a.role(MailboxRole::All));
        f(Shape {
            multi,
            is_folder: &|m| self.is_folder(m),
            is_bin: &|m| self.is_bin(m),
            rest: all.filter(|m| self.is_folder(*m)),
        })
    }
    pub fn is_bin(&self, id: i64) -> bool {
        self.get(id).is_some_and(Mbox::is_bin)
    }
    pub fn role(&self, id: i64) -> Option<MailboxRole> {
        self.get(id).and_then(|m| m.role)
    }
}

/// What a write changed, for telling the UI.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Changes {
    /// Conversations that look different now, by account. Includes ones that disappeared, for
    /// example because they were merged into another.
    pub threads: BTreeMap<AccountId, BTreeSet<ThreadId>>,
    /// Mailboxes whose lists show or showed one of them.
    pub mailboxes: BTreeMap<AccountId, BTreeSet<MailboxId>>,
    /// New numbers of the mailboxes whose counters changed.
    pub counts: Vec<MailboxCount>,
    /// Inbox tabs that changed.
    pub tabs: Vec<TabCount>,
    /// The list of mailboxes itself changed: load it again.
    pub mailbox_list: bool,
    /// Drafts whose copy on the server somebody else has changed, moved or deleted (`false`): they are
    /// still here, and worth another look. `true`: the draft itself is gone, because it was in the trash
    /// and has been deleted from there.
    pub drafts: BTreeMap<DraftId, bool>,
    /// Messages in the outbox with which something has happened, as they are now. One that is not in
    /// [`Store::outbox`](crate::Store::outbox) any more is sent, or cancelled.
    pub outbox: Vec<OutboxItem>,
    /// Which of two numbers for one mailbox is the newer one. What was made up elsewhere has none, and counts as
    /// the newest.
    pub as_of: AsOf,
}

/// From which transactions the numbers, drafts and items in [`Changes`] are.
///
/// Two tasks that write at the same time can come back with the answers in the other order. Without this, the
/// interface would be told the older number last, and show it until something changes again.
#[derive(Debug, Clone, Default)]
pub struct AsOf(HashMap<Thing, i64>);

/// Something of which there is one state at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Thing {
    Mailbox(MailboxId),
    Tab(AccountId, Category),
    Draft(DraftId),
    Outbox(OutboxId),
}

/// Changes that say the same are the same.
impl PartialEq for AsOf {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl AsOf {
    /// Whether what `other` says about this is to replace what is known here. If so, it is known from now on.
    fn yields_to(&mut self, thing: Thing, other: &Self) -> bool {
        let Some(new) = other.0.get(&thing) else {
            return true;
        };
        let known = self.0.entry(thing).or_insert(*new);
        let yields = *new >= *known;
        *known = (*known).max(*new);
        yields
    }
}

impl Changes {
    /// Above this it is cheaper for the UI to reload than to compare ids.
    const MAX_LISTED: usize = 500;

    /// Whether there is nothing to tell.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Add what another write changed. Of two states of one thing the newer one stays.
    pub fn merge(&mut self, other: Changes) {
        let later = other.newer_than(&mut self.as_of);
        for (a, t) in later.threads {
            self.threads.entry(a).or_default().extend(t);
        }
        for (a, m) in later.mailboxes {
            self.mailboxes.entry(a).or_default().extend(m);
        }
        self.counts
            .retain(|c| later.counts.iter().all(|l| l.mailbox_id != c.mailbox_id));
        self.counts.extend(later.counts);
        self.tabs.retain(|t| {
            later
                .tabs
                .iter()
                .all(|l| (l.account_id, l.category) != (t.account_id, t.category))
        });
        self.tabs.extend(later.tabs);
        self.mailbox_list |= later.mailbox_list;
        self.drafts.extend(later.drafts);
        later.outbox.into_iter().for_each(|item| self.sending(item));
    }

    /// This without what is older than what is known already. The rest is known afterwards.
    #[must_use]
    pub fn newer_than(mut self, known: &mut AsOf) -> Self {
        let of = std::mem::take(&mut self.as_of);
        self.counts
            .retain(|c| known.yields_to(Thing::Mailbox(c.mailbox_id), &of));
        self.tabs
            .retain(|t| known.yields_to(Thing::Tab(t.account_id, t.category), &of));
        self.drafts
            .retain(|d, _| known.yields_to(Thing::Draft(*d), &of));
        self.outbox
            .retain(|i| known.yields_to(Thing::Outbox(i.id), &of));
        self
    }

    /// Everything in here was like that in this transaction.
    fn date(&mut self, tick: i64) {
        let counts = self.counts.iter().map(|c| Thing::Mailbox(c.mailbox_id));
        let tabs = self
            .tabs
            .iter()
            .map(|t| Thing::Tab(t.account_id, t.category));
        let drafts = self.drafts.keys().map(|d| Thing::Draft(*d));
        let outbox = self.outbox.iter().map(|i| Thing::Outbox(i.id));
        self.as_of = AsOf(
            counts
                .chain(tabs)
                .chain(drafts)
                .chain(outbox)
                .map(|t| (t, tick))
                .collect(),
        );
    }

    pub(crate) fn sending(&mut self, item: OutboxItem) {
        self.outbox.retain(|i| i.id != item.id);
        self.outbox.push(item);
    }

    /// The same as events for the UI.
    pub fn events(&self) -> Vec<AppEvent> {
        let mut out = Vec::new();
        if self.mailbox_list {
            out.push(AppEvent::MailboxesChanged);
        }
        for (account, threads) in &self.threads {
            let ids =
                (threads.len() <= Self::MAX_LISTED).then(|| threads.iter().copied().collect());
            let mailbox_ids = self
                .mailboxes
                .get(account)
                .into_iter()
                .flatten()
                .copied()
                .collect();
            out.push(AppEvent::ThreadsChanged {
                account_id: *account,
                mailbox_ids,
                thread_ids: ids,
            });
        }
        if !self.counts.is_empty() || !self.tabs.is_empty() {
            out.push(AppEvent::Counts {
                counts: self.counts.clone(),
                tabs: self.tabs.clone(),
            });
        }
        out.extend(self.drafts.iter().map(|(id, gone)| AppEvent::DraftChanged {
            draft_id: *id,
            gone: *gone,
        }));
        out.extend(
            self.outbox
                .iter()
                .map(|item| AppEvent::Outbox { item: item.clone() }),
        );
        out
    }
}

/// One write transaction.
///
/// Code that changes messages calls [`Work::stale`] for them, or [`Work::touch`] for their
/// conversations if only their content changed. What the user sees of them, summaries, lists and
/// counters are brought up to date once at the end by [`Work::flush`], however often a message or
/// conversation was changed.
pub(crate) struct Work<'a> {
    pub conn: &'a Connection,
    pub cx: &'a mut WriterCx,
    pub now: Timestamp,
    /// Messages whose overlay has to be computed again.
    pub(crate) stale: BTreeSet<i64>,
    /// Drafts whose message is not where it was.
    pub(crate) drafts: BTreeSet<i64>,
    /// Conversations whose summary has to be computed again.
    pub(crate) dirty: BTreeSet<i64>,
    /// Changes to counters, by list: conversations and unread conversations.
    pub(crate) counters: HashMap<i64, Counter>,
    /// Inbox tabs in which something changed: account and category.
    pub(crate) tabs: BTreeSet<(i64, i64)>,
    pub(crate) changes: Changes,
    tick: Option<i64>,
    unlink: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Counter {
    pub account: i64,
    pub role: Option<i64>,
    pub total: i64,
    pub unread: i64,
}

impl<'a> Work<'a> {
    pub fn new(conn: &'a Connection, cx: &'a mut WriterCx, now: Timestamp) -> Self {
        Self {
            conn,
            cx,
            now,
            stale: BTreeSet::new(),
            drafts: BTreeSet::new(),
            dirty: BTreeSet::new(),
            counters: HashMap::new(),
            tabs: BTreeSet::new(),
            changes: Changes::default(),
            tick: None,
            unlink: Vec::new(),
        }
    }

    /// Files to delete if the transaction commits.
    pub fn finish(self) -> Vec<String> {
        self.unlink
    }

    pub fn unlink_later(&mut self, name: String) {
        self.unlink.push(name);
    }

    /// Accounts and mailboxes as this transaction sees them.
    pub fn boxes(&mut self) -> Res<Arc<Boxes>> {
        if let Some(b) = &self.cx.boxes {
            return Ok(b.clone());
        }
        let b = Arc::new(Boxes::load(self.conn)?);
        self.cx.boxes = Some(b.clone());
        Ok(b)
    }

    /// Accounts or mailboxes were changed; load them again when they are needed next.
    pub fn boxes_changed(&mut self) {
        self.cx.boxes = None;
        self.changes.mailbox_list = true;
    }

    /// As [`Work::boxes_changed`], for changes the UI does not care about.
    pub fn boxes_changed_silently(&mut self) {
        self.cx.boxes = None;
    }

    pub fn touch(&mut self, thread: i64) {
        self.dirty.insert(thread);
    }

    /// The number of this transaction, higher than that of any earlier one, also across restarts.
    /// Tells what came first where clocks would be too coarse or could be set back.
    pub fn tick(&mut self) -> i64 {
        let clock = &mut self.cx.clock;
        *self.tick.get_or_insert_with(|| {
            *clock += 1;
            *clock
        })
    }

    /// The hash under which a Message-ID is known in an account.
    pub fn id_hash(&self, account: i64, message_id: &str) -> i64 {
        id_hash(&self.cx.hash_key, account, message_id)
    }

    /// 64-bit keyed hash. The key is random per store, so nobody can construct messages whose
    /// hashes collide.
    pub fn hash(&self, purpose: &str, parts: &[&[u8]]) -> i64 {
        keyed_hash(&self.cx.hash_key, purpose, parts)
    }

    /// Record that a conversation joined (`+1`) or left (`-1`) a list, or became read or unread.
    pub fn count(&mut self, list: i64, account: i64, role: Option<i64>, total: i64, unread: i64) {
        let c = self.counters.entry(list).or_insert(Counter {
            account,
            role,
            ..Counter::default()
        });
        c.role = role;
        c.total += total;
        c.unread += unread;
    }

    /// Note for the UI that a conversation changed in this list.
    pub fn changed(&mut self, account: i64, thread: i64, list: Option<i64>) {
        self.changes
            .threads
            .entry(AccountId(account))
            .or_default()
            .insert(ThreadId(thread));
        match list {
            Some(l) if l > 0 => {
                self.changes
                    .mailboxes
                    .entry(AccountId(account))
                    .or_default()
                    .insert(MailboxId(l));
            }
            Some(l) => self.tabs.extend(tab_of(l).map(|c| (account, c))),
            None => {}
        }
    }

    /// Bring everything that is derived from messages up to date.
    pub fn flush(&mut self) -> Res<()> {
        loop {
            // Looking at one message can affect another one, but never the one it came from.
            while let Some(m) = self.stale.pop_first() {
                self.overlay(m)?;
            }
            let Some(d) = self.drafts.pop_first() else {
                break;
            };
            self.mend_draft(d)?;
        }
        while let Some(t) = self.dirty.pop_first() {
            self.summarise(t)?;
        }
        let mut upsert = self.conn.prepare_cached(
            "INSERT INTO list_count(mailbox_id, account_id, role, total, unread) VALUES(?1, ?2, ?3, ?4, ?5)
             ON CONFLICT DO UPDATE SET role = excluded.role, total = total + excluded.total,
               unread = unread + excluded.unread
             RETURNING total, unread",
        )?;
        let mut counters: Vec<_> = self
            .counters
            .drain()
            .filter(|(_, c)| c.total != 0 || c.unread != 0)
            .collect();
        counters.sort_unstable_by_key(|(l, _)| *l);
        let boxes = self.boxes()?;
        // Nothing is counted any more for an account that was removed. What was still waiting to be written
        // for it would leave numbers below zero, and they would be missing in the lists of all accounts.
        counters.retain(|(_, c)| boxes.account(c.account).is_some());
        self.tabs
            .retain(|(account, _)| boxes.account(*account).is_some());
        for (list, c) in counters {
            // What leaves a mailbox may do so under a role that the mailbox no longer has.
            let role = if list > 0 {
                boxes.role(list).map(role_number)
            } else {
                c.role
            };
            let (total, unread): (i64, i64) = upsert
                .query_row(params![list, c.account, role, c.total, c.unread], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
            debug_assert!(
                total >= 0 && unread >= 0 && unread <= total,
                "list {list}: {total}, {unread}"
            );
            // Where nothing is kept, a number would only say how much of it was looked at.
            if boxes.get(list).is_some_and(|b| b.synced) {
                let mailbox_id = MailboxId(list);
                self.changes.counts.retain(|c| c.mailbox_id != mailbox_id);
                self.changes.counts.push(MailboxCount {
                    mailbox_id,
                    total: clamp(total),
                    unread: clamp(unread),
                });
            }
        }
        while let Some((account, category)) = self.tabs.pop_first() {
            let tab = tab_count(self.conn, account, category_from(category))?;
            self.changes
                .tabs
                .retain(|t| (t.account_id, t.category) != (tab.account_id, tab.category));
            self.changes.tabs.push(tab);
        }
        Ok(())
    }

    /// Flush, and take what has changed so far.
    pub fn take_changes(&mut self) -> Res<Changes> {
        self.flush()?;
        let mut changes = std::mem::take(&mut self.changes);
        changes.date(self.tick());
        Ok(changes)
    }
}

/// [`Work::id_hash`] for readers, who find the key as `hash_key` in `meta`.
pub(crate) fn id_hash(key: &[u8; 32], account: i64, message_id: &str) -> i64 {
    keyed_hash(
        key,
        "message-id",
        &[&account.to_le_bytes(), message_id.as_bytes()],
    )
}

fn keyed_hash(key: &[u8; 32], purpose: &str, parts: &[&[u8]]) -> i64 {
    let mut h = blake3::Hasher::new_keyed(key);
    h.update(purpose.as_bytes());
    for p in parts {
        h.update(&(p.len() as u64).to_le_bytes());
        h.update(p);
    }
    let mut out = [0u8; 8];
    h.finalize_xof().fill(&mut out);
    i64::from_le_bytes(out)
}

/// Counters are never negative and never near the limit, but a damaged row must not panic.
pub(crate) fn clamp(n: i64) -> u32 {
    u32::try_from(n.max(0)).unwrap_or(u32::MAX)
}

/// Read flags from a column.
pub(crate) fn flags(bits: i64) -> Flags {
    Flags::from_bits_retain(bits as u32)
}
