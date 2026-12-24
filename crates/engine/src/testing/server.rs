//! A mail server in memory, for tests of the engine.
//!
//! It keeps to the provider contract, so the engine cannot tell it from a real one, and it can do
//! what real servers do only when nobody is looking: lose an answer after the work is done, refuse
//! one message out of many, or stand still in the middle of a call until the test goes on.
//!
//! What the server believes is read and changed through methods that stand for another device of the
//! same user ([`FakeServer::deliver`], [`FakeServer::flag`], …). They are not subject to faults.

mod poison;
mod promises;

use async_trait::async_trait;
use bytes::Bytes;
pub use poison::Poison;
use pr_types::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, mpsc, watch};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// One copy per folder, addressed by UID, like IMAP.
    Folders,
    /// One message in any number of mailboxes, like JMAP.
    Labels,
}

/// What can be made to fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Call {
    Verify,
    List,
    Changed,
    Sync,
    /// What a sync or a backfill hands over after its first batch, if it is [`Options::piecemeal`].
    Rest,
    Backfill,
    Watch,
    Fetch,
    Raw,
    Part,
    /// One message of an answer to `Fetch`, or the second half of one that is streamed.
    Content,
    Apply,
    Search,
    /// `verify` of the part that takes mail.
    Ready,
    Submit,
}

#[derive(Debug, Clone)]
pub enum Fault {
    /// The call fails and nothing has happened.
    Before(ErrorKind),
    /// The work is done, but the answer is lost.
    After(ErrorKind),
    /// The call waits until the test calls `notify_one`, then goes on as usual.
    Hold(Arc<Notify>),
    /// Nothing has happened, and there is no point in trying again before this time is over.
    Later(Duration),
    /// There is a mistake in our own program.
    Panic,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submitted {
    pub envelope: Envelope,
    pub raw: Bytes,
}

/// A message as another client would see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub id: u32,
    pub subject: String,
    pub message_id: Option<String>,
    pub mailboxes: Vec<String>,
    pub flags: Flags,
    pub keywords: Vec<String>,
}

#[derive(Clone)]
pub struct FakeServer(Arc<Shared>);

struct Shared {
    style: Style,
    world: Mutex<World>,
    /// Number of the last change.
    seq: watch::Sender<u64>,
    /// The only connection, if there is only one.
    line: tokio::sync::Mutex<()>,
}

struct World {
    seq: u64,
    boxes: BTreeMap<String, Box_>,
    /// By number. For folders the number is also the UID, which leaves gaps, as in reality.
    messages: BTreeMap<u32, Msg>,
    /// What left which mailbox, and when.
    gone: Vec<(u64, String, u32)>,
    next: u32,
    boxes_changed: u64,
    faults: HashMap<Call, VecDeque<Fault>>,
    sores: Vec<poison::Sore>,
    /// A list of mailboxes was given out, and nobody has said yet what is kept of it.
    untold: bool,
    broken_promise: Option<String>,
    has_client: bool,
    /// Somebody wanted to listen, and that was not possible.
    is_silent: bool,
    /// The connection for everything but listening.
    connected: bool,
    sign_ins: usize,
    /// How often it was given back because nobody needed it.
    given_back: usize,
    /// Nobody is let in any more, and this is what they hear.
    locked_out: Option<ErrorKind>,
    /// What listeners are to be told before they are cut off.
    hang_up: Option<ErrorKind>,
    offline: bool,
    calls: Vec<Call>,
    /// What has happened, for whoever has to find out why a test fails.
    journal: Vec<String>,
    since: std::time::Instant,
    submitted: Vec<Submitted>,
    refused: BTreeSet<String>,
    /// Recipients for whom it takes mail only after so long, and says so.
    put_off: HashMap<String, Duration>,
    /// Message-IDs of what cannot be deleted.
    kept: BTreeSet<String>,
    /// Mailboxes that the engine knows because it has asked for them. If they are not in a scope, they are
    /// not wanted.
    told: BTreeSet<String>,
    /// Old names and new ones, and when.
    renamed: Vec<(u64, String, String)>,
    options: Options,
}

/// Properties that differ between servers.
#[derive(Debug, Clone)]
pub struct Options {
    pub saves_sent: bool,
    /// It does so without saying it anywhere.
    pub saves_silently: bool,
    pub push: bool,
    /// How often scopes without push are to be asked, but not less than every five minutes as long as
    /// there is no push at all.
    pub poll: Duration,
    /// Messages in the first `sync` and in each `backfill`.
    pub page: usize,
    /// `apply` does not say where messages went.
    pub silent_moves: bool,
    /// Of a message that is sent.
    pub max_size: u64,
    /// Like POP3: an inbox, and nothing can be put anywhere. For servers with labels.
    pub drop_box: bool,
    /// While one call has the connection, all others wait.
    pub one_line: bool,
    /// What a sync finds comes in several batches, and the state that covers all of them at the end.
    pub piecemeal: bool,
    /// Several devices use it, and nobody can tell which of them has kept its promises.
    pub shared: bool,
    /// Files and complete messages are so long, and made up on their way: a large one needs no memory in here.
    pub made_up: Option<u64>,
}

#[derive(Debug, Clone)]
struct Box_ {
    name: String,
    role: Option<MailboxRole>,
    validity: u32,
    created: u64,
}

#[derive(Debug, Clone)]
struct Msg {
    raw: Bytes,
    boxes: BTreeSet<String>,
    flags: Flags,
    keywords: BTreeSet<String>,
    received_at: Timestamp,
    created: u64,
    changed: u64,
}

#[derive(Serialize, Deserialize)]
struct State {
    seq: u64,
    validity: u32,
    /// Messages from this number on are covered.
    low: u32,
    /// The same as a time, for `RetainIds`.
    since: Timestamp,
    /// With labels: mailboxes that have been read. Others in the scope are read by `backfill`.
    covered: BTreeSet<String>,
    /// Those of them that the engine has heard of from us alone.
    announced: BTreeSet<String>,
    /// When both were called that.
    named_at: u64,
}

impl State {
    /// The user can rename a mailbox. The ids that a real server gives them do not change with that.
    fn follow(&mut self, w: &World) {
        for (_, old, new) in w.renamed.iter().filter(|r| r.0 > self.named_at) {
            for names in [&mut self.covered, &mut self.announced] {
                if names.remove(old) {
                    names.insert(new.clone());
                }
            }
        }
        self.named_at = w.seq;
    }
}

const KNOWN: Flags = Flags::SEEN
    .union(Flags::ANSWERED)
    .union(Flags::FLAGGED)
    .union(Flags::DRAFT)
    .union(Flags::FORWARDED)
    .union(Flags::JUNK)
    .union(Flags::NOT_JUNK)
    .union(Flags::MDN_SENT);
const ACCOUNT: &str = "account";
/// Changes in a batch of a server that is [`Options::piecemeal`].
const PIECE: usize = 3;

/// A small message.
pub fn mail(from: &str, subject: &str, text: &str) -> Bytes {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(1);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let raw = format!(
        "From: {from}\r\nTo: me@example.com\r\nSubject: {subject}\r\nMessage-ID: <{n}@fake.example>\r\n\
         Date: Wed, 23 Dec 2026 09:00:00 +0000\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{text}\r\n"
    );
    raw.into()
}

impl FakeServer {
    /// With the usual mailboxes, all empty.
    pub fn new(style: Style) -> Self {
        let boxes = [
            ("INBOX", Some(MailboxRole::Inbox)),
            ("Archive", Some(MailboxRole::Archive)),
            ("Drafts", Some(MailboxRole::Drafts)),
            ("Sent", Some(MailboxRole::Sent)),
            ("Trash", Some(MailboxRole::Trash)),
            ("Junk", Some(MailboxRole::Junk)),
            ("Work", None),
        ];
        let boxes = boxes.into_iter().enumerate().map(|(i, (name, role))| {
            (
                name.to_owned(),
                Box_ {
                    name: name.into(),
                    role,
                    validity: 100 + i as u32,
                    created: 0,
                },
            )
        });
        let options = Options {
            saves_sent: false,
            saves_silently: false,
            push: true,
            poll: Duration::from_secs(60),
            page: 50,
            silent_moves: false,
            max_size: 20 << 20,
            drop_box: false,
            one_line: false,
            piecemeal: false,
            shared: false,
            made_up: None,
        };
        let world = World {
            seq: 1,
            boxes: boxes.collect(),
            messages: BTreeMap::new(),
            gone: Vec::new(),
            next: 1,
            boxes_changed: 0,
            faults: HashMap::new(),
            sores: Vec::new(),
            untold: false,
            broken_promise: None,
            has_client: false,
            is_silent: false,
            connected: false,
            sign_ins: 0,
            given_back: 0,
            locked_out: None,
            hang_up: None,
            offline: false,
            calls: Vec::new(),
            journal: Vec::new(),
            since: std::time::Instant::now(),
            submitted: Vec::new(),
            refused: BTreeSet::new(),
            put_off: HashMap::new(),
            kept: BTreeSet::new(),
            told: BTreeSet::new(),
            renamed: Vec::new(),
            options,
        };
        let line = tokio::sync::Mutex::default();
        Self(Arc::new(Shared {
            style,
            world: Mutex::new(world),
            seq: watch::channel(1).0,
            line,
        }))
    }

    /// Like POP3: one mailbox, one connection, and nobody says when there is something new.
    pub fn drop_box() -> Self {
        let server = Self::new(Style::Labels)
            .with(|o| (o.push, o.drop_box, o.one_line) = (false, true, true));
        server.world().boxes.retain(|name, _| name == "INBOX");
        server
    }

    pub fn with(self, change: impl FnOnce(&mut Options)) -> Self {
        change(&mut self.world().options);
        self
    }

    fn world(&self) -> MutexGuard<'_, World> {
        self.0.world.lock().unwrap()
    }

    /// Change something as another client would, and tell whoever listens.
    fn edit<T>(&self, f: impl FnOnce(&mut World) -> T) -> T {
        let (out, seq) = {
            let mut w = self.world();
            w.seq += 1;
            (f(&mut w), w.seq)
        };
        self.0.seq.send_replace(seq);
        out
    }

    // ── What another device can do ──

    /// Put a message into a mailbox. Its time is the current one.
    pub fn deliver(&self, mailbox: &str, raw: impl Into<Bytes>) -> u32 {
        self.deliver_at(mailbox, raw, now())
    }
    pub fn deliver_at(&self, mailbox: &str, raw: impl Into<Bytes>, at: Timestamp) -> u32 {
        let raw = raw.into();
        self.edit(|w| {
            let id = w.add(raw, mailbox, Flags::empty(), at);
            w.note(format!("another device: {id} arrives in {mailbox}"));
            id
        })
    }
    /// The server has applied filters to a message: nobody ever sees it without these flags and keywords.
    pub fn deliver_filtered(
        &self,
        mailbox: &str,
        raw: impl Into<Bytes>,
        words: &[String],
        at: Timestamp,
    ) -> u32 {
        let raw = raw.into();
        self.edit(|w| {
            let id = w.add(raw, mailbox, Flags::empty(), at);
            if let Some(m) = w.messages.get_mut(&id) {
                for word in words {
                    match word.as_str() {
                        "\\Seen" => m.flags |= Flags::SEEN,
                        "\\Flagged" => m.flags |= Flags::FLAGGED,
                        "$Forwarded" => m.flags |= Flags::FORWARDED,
                        "$Important" => m.flags |= Flags::IMPORTANT,
                        keyword => drop(m.keywords.insert(keyword.to_owned())),
                    }
                }
            }
            w.note(format!("a filter puts {id} into {mailbox} with {words:?}"));
            id
        })
    }
    /// The same, unless the mailbox has just been deleted or got another name.
    pub fn try_deliver(&self, mailbox: &str, raw: impl Into<Bytes>) -> Option<u32> {
        let raw = raw.into();
        self.edit(|w| {
            let id = w
                .boxes
                .contains_key(mailbox)
                .then(|| w.add(raw, mailbox, Flags::empty(), now()))?;
            w.note(format!("another device: {id} arrives in {mailbox}"));
            Some(id)
        })
    }
    /// Returns the new number, which differs only between folders. Nothing happens if there is no such mailbox.
    pub fn move_to(&self, id: u32, mailbox: &str) -> u32 {
        let style = self.0.style;
        self.edit(|w| {
            if !w.boxes.contains_key(mailbox) {
                return id;
            }
            let new = w.relocate(style, id, None, mailbox);
            w.note(format!("another device: {id} moves to {mailbox} as {new}"));
            new
        })
    }
    pub fn flag(&self, id: u32, add: Flags, remove: Flags) {
        self.edit(|w| {
            let seq = w.seq;
            if let Some(m) = w.messages.get_mut(&id) {
                m.flags = (m.flags | add) - remove;
                m.changed = seq;
            }
        });
    }
    pub fn delete(&self, id: u32) {
        self.edit(|w| {
            w.note(format!("another device: {id} is deleted"));
            w.remove(id);
        });
    }
    pub fn create(&self, name: &str) {
        self.edit(|w| {
            w.note(format!("another device: {name} is created"));
            w.create(name, None);
        });
    }
    pub fn rename_mailbox(&self, old: &str, new: &str) {
        self.edit(|w| {
            w.note(format!("another device: {old} is renamed to {new}"));
            w.rename(old, new);
        });
    }
    pub fn drop_mailbox(&self, name: &str) {
        self.edit(|w| {
            w.note(format!("another device: {name} is dropped"));
            let inside: Vec<u32> = w.within(name).map(|(id, _)| id).collect();
            for id in inside {
                w.leave(id, name);
            }
            w.boxes.remove(name);
            w.boxes_changed = w.seq;
        });
    }
    /// The server renumbers a folder, as after a repair of its index. Servers with labels never do:
    /// there the id of a message is its identity.
    pub fn renumber(&self, name: &str) {
        assert_eq!(self.0.style, Style::Folders);
        self.edit(|w| {
            w.note(format!("{name} is renumbered"));
            let inside: Vec<u32> = w.within(name).map(|(id, _)| id).collect();
            for old in inside {
                if let Some(mut m) = w.messages.remove(&old) {
                    (m.created, m.changed) = (w.seq, w.seq);
                    let id = w.number();
                    w.messages.insert(id, m);
                }
            }
            if let Some(b) = w.boxes.get_mut(name) {
                b.validity += 1000;
            }
        });
    }

    // ── What the server believes ──

    /// Oldest first.
    pub fn messages(&self, mailbox: &str) -> Vec<Seen> {
        self.world()
            .within(mailbox)
            .map(|(id, m)| m.seen(id))
            .collect()
    }
    pub fn subjects(&self, mailbox: &str) -> Vec<String> {
        self.messages(mailbox)
            .into_iter()
            .map(|m| m.subject)
            .collect()
    }
    pub fn raw(&self, id: u32) -> Option<Bytes> {
        self.world().messages.get(&id).map(|m| m.raw.clone())
    }
    pub fn mailboxes(&self) -> Vec<String> {
        self.world().listed().map(|(id, _)| id.clone()).collect()
    }
    pub fn submitted(&self) -> Vec<Submitted> {
        self.world().submitted.clone()
    }
    /// The last things that have happened.
    pub fn journal(&self) -> String {
        let w = self.world();
        w.journal[w.journal.len().saturating_sub(120)..].join("\n")
    }
    /// How often a call was made, failed ones included.
    pub fn count(&self, call: Call) -> usize {
        self.world().calls.iter().filter(|c| **c == call).count()
    }

    // ── Trouble ──

    /// The next such call without a fault of its own meets this one.
    pub fn fault(&self, call: Call, fault: Fault) {
        self.world()
            .faults
            .entry(call)
            .or_default()
            .push_back(fault);
    }
    /// Nothing gets through, and listeners are cut off.
    pub fn offline(&self, offline: bool) {
        self.edit(|w| w.offline = offline);
    }
    /// The line is fine from now on. What is wrong with the server itself stays.
    pub fn calm(&self) {
        self.edit(|w| {
            w.faults.clear();
            w.offline = false;
        });
    }
    /// End of all trouble.
    pub fn heal(&self) {
        self.calm();
        self.edit(|w| {
            w.sores.clear();
            w.put_off.clear();
        });
    }
    /// Refuse this recipient from now on.
    pub fn refuse(&self, recipient: &str) {
        self.world().refused.insert(recipient.into());
    }
    /// The server turns mail for this recipient away for now, and says when to come back. So do those with
    /// greylisting.
    pub fn put_off(&self, recipient: &str, wait: Duration) {
        self.world().put_off.insert(recipient.into(), wait);
    }
    /// Refuse to discard this message from now on.
    pub fn keep(&self, id: u32) {
        let mut w = self.world();
        let id = w.messages.get(&id).and_then(Msg::message_id);
        w.kept.extend(id);
    }

    /// The connection, if others have to wait for it.
    async fn line(&self) -> Option<tokio::sync::MutexGuard<'_, ()>> {
        let is_only_one = self.world().options.one_line;
        if is_only_one {
            Some(self.0.line.lock().await)
        } else {
            None
        }
    }

    /// Run a call with whatever fault is due.
    async fn call<T>(&self, call: Call, f: impl FnOnce(&mut World) -> Result<T>) -> Result<T> {
        let result = self.answer(call, f).await;
        if let Err(e) = &result {
            let mut w = self.world();
            w.note(format!("{call:?} has failed: {:?}", e.kind));
            w.fails(call, e.kind);
        }
        result
    }

    async fn answer<T>(&self, call: Call, f: impl FnOnce(&mut World) -> Result<T>) -> Result<T> {
        // Every real call gives other tasks a turn.
        tokio::task::yield_now().await;
        let fault = {
            let mut w = self.world();
            w.calls.push(call);
            if w.offline {
                return Err(broken(ErrorKind::Network));
            }
            w.connects(call)?;
            w.faults.get_mut(&call).and_then(VecDeque::pop_front)
        };
        if let Some(f) = &fault {
            self.world().note(format!("{call:?} meets {f:?}"));
        }
        match fault {
            None => self.edit(f),
            Some(Fault::Before(kind)) => Err(broken(kind)),
            Some(Fault::After(kind)) => {
                self.edit(f)?;
                Err(broken(kind))
            }
            Some(Fault::Hold(gate)) => {
                gate.notified().await;
                self.edit(f)
            }
            Some(Fault::Later(pause)) => {
                Err(broken(ErrorKind::RateLimited).with_retry_after(pause))
            }
            Some(Fault::Panic) => panic!("on purpose"),
        }
    }

    fn address(&self, w: &World, id: u32, mailbox: &str) -> RemoteRef {
        match self.0.style {
            Style::Folders => RemoteRef::Uid {
                mailbox: mailbox.into(),
                uidvalidity: w.boxes.get(mailbox).map_or(0, |b| b.validity),
                uid: id,
            },
            Style::Labels => RemoteRef::Id(format!("M{id}")),
        }
    }

    /// `StateExpired` for the numbering of another time, `None` if there is no such message.
    fn find(&self, w: &World, r: &RemoteRef) -> Result<Option<u32>> {
        match r {
            RemoteRef::Uid {
                mailbox,
                uidvalidity,
                uid,
            } => {
                let b = w
                    .boxes
                    .get(mailbox)
                    .ok_or_else(|| broken(ErrorKind::NotFound))?;
                if b.validity != *uidvalidity {
                    return Err(broken(ErrorKind::StateExpired));
                }
                Ok(w.messages
                    .get(uid)
                    .filter(|m| m.boxes.contains(mailbox))
                    .map(|_| *uid))
            }
            RemoteRef::Id(id) => Ok(id
                .strip_prefix('M')
                .and_then(|n| n.parse().ok())
                .filter(|n| w.messages.contains_key(n))),
        }
    }

    fn describe(&self, w: &World, id: u32, m: &Msg) -> RemoteMessage {
        let mailbox = m.boxes.first().map(String::as_str).unwrap_or_default();
        let end = m
            .raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map_or(m.raw.len(), |p| p + 4);
        let mut parts = pr_mime::parse_message(&m.raw).parts;
        if let Some(size) = w.options.made_up {
            parts
                .iter_mut()
                .filter(|p| p.role == PartRole::Attachment)
                .for_each(|p| p.size = size);
        }
        RemoteMessage {
            r#ref: self.address(w, id, mailbox),
            global_id: (self.0.style == Style::Labels).then(|| format!("M{id}")),
            thread_key: None,
            mailboxes: m.places(),
            flags: RemoteFlags {
                known: KNOWN,
                set: m.flags,
            },
            revision: None,
            received_at: m.received_at,
            size: w.options.made_up.unwrap_or(m.raw.len() as u64),
            headers: HeaderData::Raw(m.raw.slice(..end)),
            parts,
            preview: None,
            content: None,
        }
    }

    /// Everything from number `low` up, as if seen for the first time.
    fn page(
        &self,
        w: &World,
        scope: &SyncScope,
        mailboxes: &BTreeSet<String>,
        // Where the last page ended, as a number and as a time: the message may be gone by now.
        below: Option<(u32, Timestamp)>,
    ) -> (Vec<RemoteChange>, u32, bool) {
        let all: Vec<u32> = w
            .messages
            .iter()
            .filter(|(id, m)| below.is_none_or(|b| **id < b.0) && !mailboxes.is_disjoint(&m.boxes))
            .map(|(id, _)| *id)
            .collect();
        let mut from = all.len().saturating_sub(w.options.page);
        // Ranges of time cannot be cut within a second.
        let time = |id: u32| w.messages.get(&id).map_or(0, |m| m.received_at);
        while from > 0 && time(all[from - 1]) == time(all[from]) {
            from -= 1;
        }
        let page = &all[from..];
        let low = if from == 0 { 1 } else { page[0] };
        let mut changes = vec![match self.0.style {
            Style::Folders => {
                let (mailbox, uidvalidity) = (
                    scope.id.clone(),
                    w.boxes.get(&scope.id).map_or(0, |b| b.validity),
                );
                let mut present = UidSet::new();
                page.iter().for_each(|id| present.insert(*id));
                let last = below.map_or(u32::MAX, |b| b.0 - 1);
                RemoteChange::RetainUids {
                    mailbox,
                    uidvalidity,
                    range: UidRange { first: low, last },
                    present,
                }
            }
            Style::Labels => RemoteChange::RetainIds {
                from: if from == 0 { 0 } else { time(page[0]) },
                until: below.map_or(i64::MAX, |b| b.1),
                present: page.iter().map(|id| format!("M{id}")).collect(),
            },
        }];
        changes.extend(page.iter().rev().filter_map(|id| {
            Some(RemoteChange::Upsert(Box::new(self.describe(
                w,
                *id,
                w.messages.get(id)?,
            ))))
        }));
        (changes, low, from == 0)
    }

    /// What a sync has found, in one batch or in several. If it ends early, all of it comes again.
    async fn hand_over(
        &self,
        ctx: &dyn SyncContext,
        mut changes: Vec<RemoteChange>,
        state: &State,
    ) -> Result<()> {
        let state = Some(SyncState::encode(state)?);
        let is_piecemeal = self.world().options.piecemeal;
        while is_piecemeal && !changes.is_empty() {
            let rest = changes.split_off(changes.len().min(PIECE));
            ctx.commit(SyncBatch {
                changes,
                state: None,
            })
            .await?;
            self.call(Call::Rest, |_| Ok(())).await?;
            changes = rest;
        }
        ctx.commit(SyncBatch { changes, state }).await
    }

    /// Mailboxes the engine does not know, before anything that is in them.
    fn introduce(&self, w: &World, scope: &SyncScope, state: &mut State) -> Vec<RemoteChange> {
        let mut out = Vec::new();
        for (id, b) in w.listed().filter(|_| self.0.style == Style::Labels) {
            if scope.mailboxes.contains(id) {
                // Whatever is in a new one has got there since the last sync.
                if b.created > state.seq {
                    state.covered.insert(id.clone());
                }
            } else if !w.told.contains(id) && state.covered.insert(id.clone()) {
                state.announced.insert(id.clone());
                out.push(RemoteChange::Mailbox(Box::new(self.remote_box(w, id, b))));
            }
        }
        out
    }

    fn remote_box(&self, w: &World, id: &str, b: &Box_) -> RemoteMailbox {
        let kind = match self.0.style {
            Style::Labels if !w.options.drop_box => MailboxKind::Label,
            _ => MailboxKind::Folder,
        };
        RemoteMailbox {
            remote_id: id.into(),
            path: b.name.split('/').map(str::to_owned).collect(),
            parent: id.rsplit_once('/').map(|(p, _)| p.to_owned()),
            // Names are ids here, so whoever has not heard the answer to a rename needs something to go by.
            stable_id: Some(b.validity.to_string()),
            role: b.role,
            kind,
            selectable: true,
            subscribed: true,
            can_rename: b.role.is_none(),
            can_delete: b.role.is_none(),
            // As JMAP and Google do it.
            total: (kind == MailboxKind::Label).then(|| w.within(id).count() as u32),
            unread: None,
            color: None,
        }
    }

    fn change(
        &self,
        w: &mut World,
        op: &RemoteOp<'_>,
        body: Option<Bytes>,
        retry: bool,
    ) -> Result<OpOutcome> {
        let mut out = OpOutcome::default();
        let style = self.0.style;
        // Nothing may happen if one address is from another time.
        let mut on = |w: &World, refs: &[RemoteRef]| -> Result<Vec<(RemoteRef, u32)>> {
            let mut found = Vec::new();
            for r in refs {
                match self.find(w, r)? {
                    Some(id) => found.push((r.clone(), id)),
                    None => out.missing.push(r.clone()),
                }
            }
            Ok(found)
        };
        match op {
            RemoteOp::SetFlags { refs, add, remove } => {
                for (_, id) in on(w, refs)? {
                    let seq = w.seq;
                    if let Some(m) = w.messages.get_mut(&id) {
                        m.flags = (m.flags | *add) - *remove;
                        m.changed = seq;
                    }
                }
            }
            RemoteOp::SetLabels { refs, add, remove } => {
                // Nobody puts mail where nothing is, for example under a name that has changed in the meantime.
                if add
                    .iter()
                    .any(|l| !l.starts_with("kw:") && !w.boxes.contains_key(l))
                {
                    return Err(broken(ErrorKind::NotFound));
                }
                for (_, id) in on(w, refs)? {
                    let seq = w.seq;
                    if let Some(m) = w.messages.get_mut(&id) {
                        for l in add {
                            match l.strip_prefix("kw:") {
                                Some(k) => m.keywords.insert(k.into()),
                                None => m.boxes.insert(l.clone()),
                            };
                        }
                        for l in remove {
                            match l.strip_prefix("kw:") {
                                Some(k) => m.keywords.remove(k),
                                None => m.boxes.remove(l),
                            };
                        }
                        m.changed = seq;
                    }
                }
            }
            RemoteOp::Move { refs, from, to } => {
                w.boxes.get(to).ok_or_else(|| broken(ErrorKind::NotFound))?;
                let silent = w.options.silent_moves;
                for (r, id) in on(w, refs)? {
                    let new = w.relocate(style, id, Some(from), to);
                    let at = self.address(w, new, to);
                    out.moved.push((r, (!silent).then_some(at)));
                }
            }
            RemoteOp::Copy { refs, to } => {
                w.boxes.get(to).ok_or_else(|| broken(ErrorKind::NotFound))?;
                for (r, id) in on(w, refs)? {
                    let new = w.copy(style, id, to, retry);
                    out.moved.push((r, Some(self.address(w, new, to))));
                }
            }
            RemoteOp::Delete { refs } => {
                for (_, id) in on(w, refs)? {
                    w.remove(id);
                }
            }
            RemoteOp::DeleteDrafts { mailbox, drafts } => {
                let refs: Vec<_> = drafts.iter().map(|(r, _)| r.clone()).collect();
                for (r, id) in on(w, &refs)? {
                    let is_draft = w
                        .within(mailbox)
                        .any(|(i, m)| i == id && m.flags.contains(Flags::DRAFT));
                    if is_draft {
                        w.remove(id);
                    } else {
                        out.failed.push((r, broken(ErrorKind::Conflict)));
                    }
                }
            }
            RemoteOp::Discard { refs } => {
                for (r, id) in on(w, refs)? {
                    let name = w.messages.get(&id).and_then(Msg::message_id);
                    if name.is_some_and(|n| w.kept.contains(&n)) {
                        out.failed.push((r, broken(ErrorKind::Permission)));
                    } else {
                        w.remove(id);
                    }
                }
            }
            RemoteOp::Append {
                mailbox,
                flags,
                received_at,
                message_id,
                replace,
                ..
            } => {
                w.boxes
                    .get(mailbox)
                    .ok_or_else(|| broken(ErrorKind::NotFound))?;
                // The one to be replaced can have the same Message-ID, if the server has filed it.
                let old = replace
                    .as_ref()
                    .and_then(|(old, _)| self.find(w, old).ok().flatten());
                let is_it = |id: u32, m: &Msg| {
                    Some(id) != old && m.message_id().as_deref() == Some(message_id)
                };
                let there = w.within(mailbox).find(|(id, m)| is_it(*id, m));
                let id = match there.map(|(id, _)| id).filter(|_| retry) {
                    Some(id) => id,
                    None => w.add(
                        body.unwrap_or_default(),
                        mailbox,
                        *flags,
                        received_at.unwrap_or_else(now),
                    ),
                };
                if let Some((old, _)) = replace
                    && let Some(old) = self.find(w, old)?
                {
                    w.remove(old);
                }
                out.created = (!w.options.silent_moves).then(|| self.address(w, id, mailbox));
            }
            RemoteOp::CreateMailbox {
                name,
                kind: MailboxKind::Label,
                ..
            } if style == Style::Folders => {
                // Nothing to create: a keyword exists as soon as a message has it.
                out.mailbox = Some(keyword_box(name));
            }
            RemoteOp::CreateMailbox { name, .. } | RemoteOp::RenameMailbox { name, .. }
                if name.contains('/') =>
            {
                return Err(broken(ErrorKind::Invalid));
            }
            RemoteOp::CreateMailbox { name, parent, .. } => {
                let id = parent
                    .as_ref()
                    .map_or_else(|| name.clone(), |p| format!("{p}/{name}"));
                if !w.boxes.contains_key(&id) {
                    w.create(&id, None);
                }
                out.mailbox = w.boxes.get(&id).map(|b| self.remote_box(w, &id, b));
            }
            RemoteOp::RenameMailbox { mailbox, name, .. } if mailbox.starts_with("kw:") => {
                let label = keyword_box(name);
                let (seq, old, new) = (w.seq, &mailbox[3..], &label.remote_id[3..]);
                for m in w.messages.values_mut().filter(|m| m.keywords.contains(old)) {
                    m.keywords.remove(old);
                    m.keywords.insert(new.to_owned());
                    m.changed = seq;
                }
                out.renamed.push((mailbox.clone(), label.remote_id.clone()));
                out.mailbox = Some(label);
            }
            RemoteOp::RenameMailbox {
                mailbox,
                name,
                parent,
            } => {
                let old_parent = mailbox.rsplit_once('/').map(|(p, _)| p.to_owned());
                let parent = parent.clone().unwrap_or(old_parent);
                let new = parent.map_or_else(|| name.clone(), |p| format!("{p}/{name}"));
                if new != *mailbox && w.boxes.contains_key(&new) {
                    return Err(broken(ErrorKind::Conflict));
                }
                for id in w.boxes.keys().cloned().collect::<Vec<_>>() {
                    let Some(rest) = id
                        .strip_prefix(mailbox.as_str())
                        .filter(|r| r.is_empty() || r.starts_with('/'))
                    else {
                        continue;
                    };
                    let to = format!("{new}{rest}");
                    w.rename(&id, &to);
                    out.renamed.push((id, to));
                }
                out.mailbox = w.boxes.get(&new).map(|b| self.remote_box(w, &new, b));
            }
            RemoteOp::DeleteMailbox { mailbox } if mailbox.starts_with("kw:") => {
                let (seq, keyword) = (w.seq, &mailbox[3..]);
                for m in w
                    .messages
                    .values_mut()
                    .filter(|m| m.keywords.contains(keyword))
                {
                    m.keywords.remove(keyword);
                    m.changed = seq;
                }
            }
            RemoteOp::DeleteMailbox { mailbox } => {
                let inside = format!("{mailbox}/");
                if w.within(mailbox).next().is_some()
                    || w.boxes.keys().any(|b| b.starts_with(&inside))
                {
                    return Err(broken(ErrorKind::Invalid));
                }
                w.boxes.remove(mailbox);
                w.boxes_changed = w.seq;
            }
            RemoteOp::EmptyMailbox {
                mailbox,
                received_until,
                last_uid,
            } => {
                let due: Vec<u32> = w
                    .within(mailbox)
                    .filter(|(id, m)| {
                        last_uid.map_or(m.received_at <= *received_until, |(_, last)| *id <= last)
                    })
                    .map(|(id, _)| id)
                    .collect();
                for id in due {
                    w.leave(id, mailbox);
                }
            }
        }
        Ok(out)
    }
}

/// A label on a server with folders. The real encoding of names is up to the provider.
fn keyword_box(name: &str) -> RemoteMailbox {
    RemoteMailbox {
        remote_id: format!("kw:{}", name.replace(' ', "_").to_lowercase()),
        path: vec![name.to_owned()],
        parent: None,
        stable_id: None,
        role: None,
        kind: MailboxKind::Label,
        selectable: true,
        subscribed: true,
        can_rename: true,
        can_delete: true,
        total: None,
        unread: None,
        color: None,
    }
}

/// An operation in short, for the journal.
fn brief(op: &RemoteOp<'_>) -> String {
    match op {
        RemoteOp::SetFlags { refs, add, remove } => format!("flags {refs:?} +{add:?} -{remove:?}"),
        RemoteOp::SetLabels { refs, add, remove } => {
            format!("labels {refs:?} +{add:?} -{remove:?}")
        }
        RemoteOp::Move { refs, from, to } => format!("move {refs:?} from {from} to {to}"),
        RemoteOp::Copy { refs, to } => format!("copy {refs:?} to {to}"),
        RemoteOp::Delete { refs } => format!("delete {refs:?}"),
        RemoteOp::DeleteDrafts { mailbox, drafts } => {
            format!("delete drafts {drafts:?} in {mailbox}")
        }
        RemoteOp::Discard { refs } => format!("discard {refs:?}"),
        RemoteOp::Append {
            mailbox,
            message_id,
            ..
        } => format!("append {message_id} to {mailbox}"),
        RemoteOp::CreateMailbox { name, parent, .. } => format!("create {name} in {parent:?}"),
        RemoteOp::RenameMailbox {
            mailbox,
            name,
            parent,
        } => format!("rename {mailbox} to {name} in {parent:?}"),
        RemoteOp::DeleteMailbox { mailbox } => format!("delete mailbox {mailbox}"),
        RemoteOp::EmptyMailbox {
            mailbox,
            received_until,
            ..
        } => format!("empty {mailbox} until {received_until}"),
    }
}

/// Changes in short, for the journal.
fn short(changes: &[RemoteChange]) -> String {
    let at = |r: &RemoteRef| match r {
        RemoteRef::Uid { mailbox, uid, .. } => format!("{mailbox}/{uid}"),
        RemoteRef::Id(id) => id.clone(),
    };
    let one = |c: &RemoteChange| match c {
        RemoteChange::Upsert(m) => format!("+{} {:?}", at(&m.r#ref), m.mailboxes),
        RemoteChange::Update {
            r#ref, mailboxes, ..
        } => format!("~{} {mailboxes:?}", at(r#ref)),
        RemoteChange::Remove(r) => format!("-{}", at(r)),
        RemoteChange::RetainIds {
            from,
            until,
            present,
        } => format!("only {from}..{until} {present:?}"),
        RemoteChange::RetainUids {
            mailbox,
            range,
            present,
            ..
        } => {
            format!("only {mailbox} {range:?} {}", present.len())
        }
        RemoteChange::ResetMailbox {
            mailbox,
            uidvalidity,
        } => format!("reset {mailbox} {uidvalidity}"),
        RemoteChange::Mailbox(m) => format!("mailbox {}", m.remote_id),
    };
    changes.iter().map(one).collect::<Vec<_>>().join(", ")
}

pub(super) fn now() -> Timestamp {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn broken(kind: ErrorKind) -> Error {
    Error::new(kind, "the fake server was told to fail")
}

impl Msg {
    fn headers(&self) -> MessageHeaders {
        pr_mime::parse_message(&self.raw).headers
    }
    fn message_id(&self) -> Option<String> {
        self.headers().message_id
    }
    fn places(&self) -> Vec<String> {
        self.boxes
            .iter()
            .cloned()
            .chain(self.keywords.iter().map(|k| format!("kw:{k}")))
            .collect()
    }
    fn is_in(&self, mailbox: &str) -> bool {
        self.boxes.contains(mailbox)
            || mailbox
                .strip_prefix("kw:")
                .is_some_and(|k| self.keywords.contains(k))
    }
    fn seen(&self, id: u32) -> Seen {
        let h = self.headers();
        Seen {
            id,
            subject: h.subject,
            message_id: h.message_id,
            mailboxes: self.boxes.iter().cloned().collect(),
            flags: self.flags,
            keywords: self.keywords.iter().cloned().collect(),
        }
    }
}

impl World {
    fn note(&mut self, what: String) {
        let ms = self.since.elapsed().as_millis();
        self.journal
            .push(format!("  {ms:>6} ms, {:>4} {what}", self.seq));
    }
    fn listed(&self) -> impl Iterator<Item = (&String, &Box_)> {
        self.boxes
            .iter()
            .filter(|(id, _)| !self.options.drop_box || *id == "INBOX")
    }
    fn within<'a>(&'a self, mailbox: &'a str) -> impl Iterator<Item = (u32, &'a Msg)> {
        self.messages
            .iter()
            .filter(move |(_, m)| m.is_in(mailbox))
            .map(|(id, m)| (*id, m))
    }
    fn number(&mut self) -> u32 {
        self.next += 1;
        self.next - 1
    }
    fn add(&mut self, raw: Bytes, mailbox: &str, flags: Flags, received_at: Timestamp) -> u32 {
        assert!(
            self.boxes.contains_key(mailbox),
            "there is no mailbox {mailbox}"
        );
        let id = self.number();
        let boxes = [mailbox.to_owned()].into();
        let (created, changed) = (self.seq, self.seq);
        self.messages.insert(
            id,
            Msg {
                raw,
                boxes,
                flags,
                keywords: BTreeSet::new(),
                received_at,
                created,
                changed,
            },
        );
        id
    }
    fn remove(&mut self, id: u32) {
        if let Some(m) = self.messages.remove(&id) {
            self.gone
                .extend(m.boxes.into_iter().map(|b| (self.seq, b, id)));
        }
    }
    /// Out of one mailbox; gone for good if that was the last.
    fn leave(&mut self, id: u32, mailbox: &str) {
        let Some(m) = self.messages.get_mut(&id) else {
            return;
        };
        if m.boxes.len() == 1 {
            return self.remove(id);
        }
        m.boxes.remove(mailbox);
        m.changed = self.seq;
    }
    fn relocate(&mut self, style: Style, id: u32, from: Option<&str>, to: &str) -> u32 {
        let Some(m) = self.messages.get_mut(&id) else {
            return id;
        };
        match style {
            Style::Labels => {
                match from {
                    Some(from) => drop(m.boxes.remove(from)),
                    None => m.boxes.clear(),
                }
                m.boxes.insert(to.into());
                m.changed = self.seq;
                id
            }
            Style::Folders if m.boxes.contains(to) => id,
            Style::Folders => {
                let mut m = m.clone();
                self.remove(id);
                m.boxes = [to.to_owned()].into();
                (m.created, m.changed) = (self.seq, self.seq);
                let new = self.number();
                self.messages.insert(new, m);
                new
            }
        }
    }
    fn copy(&mut self, style: Style, id: u32, to: &str, retry: bool) -> u32 {
        let Some(mut m) = self.messages.get(&id).cloned() else {
            return id;
        };
        if style == Style::Labels {
            m.boxes.insert(to.into());
            m.changed = self.seq;
            self.messages.insert(id, m);
            return id;
        }
        if retry && let Some((there, _)) = self.within(to).find(|(_, o)| o.raw == m.raw) {
            return there;
        }
        m.boxes = [to.to_owned()].into();
        (m.created, m.changed) = (self.seq, self.seq);
        let new = self.number();
        self.messages.insert(new, m);
        new
    }
    fn create(&mut self, name: &str, role: Option<MailboxRole>) {
        let (validity, created) = (5000 + self.seq as u32, self.seq);
        self.boxes.insert(
            name.into(),
            Box_ {
                name: name.into(),
                role,
                validity,
                created,
            },
        );
        self.told.remove(name);
        self.boxes_changed = self.seq;
    }
    fn rename(&mut self, old: &str, new: &str) {
        let Some(mut b) = self.boxes.remove(old) else {
            return;
        };
        b.name = new.into();
        self.boxes.insert(new.into(), b);
        for m in self.messages.values_mut() {
            if m.boxes.remove(old) {
                m.boxes.insert(new.into());
            }
        }
        self.gone
            .iter_mut()
            .filter(|g| g.1 == old)
            .for_each(|g| g.1 = new.into());
        if self.told.remove(old) {
            self.told.insert(new.into());
        }
        self.renamed.push((self.seq, old.into(), new.into()));
        self.boxes_changed = self.seq;
    }
    /// Which mailboxes changed after `seq`.
    fn touched(&self, seq: u64) -> BTreeSet<&str> {
        let changed = self
            .messages
            .values()
            .filter(|m| m.changed > seq)
            .flat_map(|m| m.boxes.iter());
        changed
            .chain(self.gone.iter().filter(|g| g.0 > seq).map(|g| &g.1))
            .map(String::as_str)
            .collect()
    }
}

#[async_trait]
impl MailProvider for FakeServer {
    async fn verify(&self) -> Result<ProviderCaps> {
        let labels = self.0.style == Style::Labels;
        self.call(Call::Verify, |w| {
            let drop_box = w.options.drop_box;
            Ok(ProviderCaps {
                multi_mailbox: labels && !drop_box,
                keywords: !drop_box,
                push: w.options.push,
                server_search: !drop_box,
                submission: true,
                auto_saves_sent: w.options.saves_sent,
                create_mailboxes: !drop_box,
                drop_box,
                ..ProviderCaps::default()
            })
        })
        .await
    }

    async fn trim(&self) {
        self.world().trimmed();
    }

    async fn list_mailboxes(&self) -> Result<Vec<RemoteMailbox>> {
        let list = self
            .call(Call::List, |w| {
                let mut list: Vec<_> = w
                    .listed()
                    .map(|(id, b)| self.remote_box(w, id, b))
                    .collect();
                for m in list.iter_mut().filter(|_| self.0.style == Style::Labels) {
                    m.total = Some(w.within(&m.remote_id).count() as u32);
                }
                w.told.extend(list.iter().map(|m| m.remote_id.clone()));
                Ok(list)
            })
            .await?;
        self.world().is_listed();
        Ok(list)
    }

    fn scopes(&self, mailboxes: &[RemoteMailbox]) -> Vec<SyncScope> {
        let (poll, is_silent) = {
            let mut w = self.world();
            w.is_told();
            (w.options.poll, w.is_silent || !w.options.push)
        };
        let minutes = |n: u64| Duration::from_secs(n * 60);
        let inbox = is_silent.then_some(minutes(2));
        let poll = if is_silent {
            poll.min(minutes(5))
        } else {
            poll
        };
        if self.0.style == Style::Labels {
            let mailboxes = mailboxes.iter().map(|m| m.remote_id.clone()).collect();
            return vec![SyncScope {
                id: ACCOUNT.into(),
                mailboxes,
                rank: 0,
                poll: inbox,
            }];
        }
        let scope = |m: &RemoteMailbox| SyncScope {
            id: m.remote_id.clone(),
            mailboxes: vec![m.remote_id.clone()],
            rank: match m.role {
                Some(MailboxRole::Inbox) => 0,
                Some(MailboxRole::Sent | MailboxRole::Drafts) => 1,
                Some(MailboxRole::Trash | MailboxRole::Junk) => 3,
                _ => 2,
            },
            poll: if m.role == Some(MailboxRole::Inbox) {
                inbox
            } else {
                Some(poll)
            },
        };
        mailboxes
            .iter()
            .filter(|m| m.selectable && m.kind == MailboxKind::Folder)
            .map(scope)
            .collect()
    }

    async fn changed(&self, scopes: &[(SyncScope, Option<SyncState>)]) -> Result<Vec<String>> {
        self.call(Call::Changed, |w| {
            let mut out = Vec::new();
            for (scope, state) in scopes {
                scope
                    .mailboxes
                    .iter()
                    .try_for_each(|m| w.is_sound(Call::Changed, m))?;
                let since = state
                    .as_ref()
                    .and_then(|s| s.decode::<State>().ok())
                    .map_or(0, |s| s.seq);
                let touched = w.touched(since);
                if since == 0 || scope.mailboxes.iter().any(|m| touched.contains(m.as_str())) {
                    out.push(scope.id.clone());
                }
            }
            Ok(out)
        })
        .await
    }

    async fn sync(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<SyncReport> {
        let _line = self.line().await;
        let old: Option<State> = ctx.state().map(|s| s.decode()).transpose()?;
        // What was outside of the scope so far has to be described when it comes in.
        let known: BTreeSet<String> = match self.0.style {
            Style::Labels => ctx.known_ids().await?.into_iter().collect(),
            Style::Folders => BTreeSet::new(),
        };
        let (changes, state) = self
            .call(Call::Sync, |w| {
                w.reads(Call::Sync);
                scope
                    .mailboxes
                    .iter()
                    .try_for_each(|m| w.is_sound(Call::Sync, m))?;
                let validity = match self.0.style {
                    Style::Folders => {
                        w.boxes
                            .get(&scope.id)
                            .ok_or_else(|| broken(ErrorKind::NotFound))?
                            .validity
                    }
                    Style::Labels => 0,
                };
                let labels = self.0.style == Style::Labels;
                let wanted: BTreeSet<String> = scope.mailboxes.iter().cloned().collect();
                let Some(mut old) = old.filter(|o| o.validity == validity) else {
                    let (seq, announced) = (w.seq, BTreeSet::new());
                    let mut state = State {
                        seq,
                        validity,
                        low: 0,
                        since: 0,
                        covered: wanted,
                        announced,
                        named_at: seq,
                    };
                    let mut changes = self.introduce(w, scope, &mut state);
                    let (page, low, _) = self.page(w, scope, &state.covered, None);
                    if self.0.style == Style::Folders {
                        let mailbox = scope.id.clone();
                        changes.push(RemoteChange::ResetMailbox {
                            mailbox,
                            uidvalidity: validity,
                        });
                    }
                    changes.extend(page);
                    (state.low, state.since) =
                        (low, w.messages.get(&low).map_or(0, |m| m.received_at));
                    w.note(format!(
                        "sync {} from scratch, low {low}: {}",
                        scope.id,
                        short(&changes)
                    ));
                    return Ok((changes, state));
                };
                old.follow(w);
                // What the user does not want any more.
                old.announced
                    .retain(|m| !wanted.contains(m) && !w.told.contains(m));
                old.covered
                    .retain(|m| wanted.contains(m) || old.announced.contains(m));
                let mut changes = self.introduce(w, scope, &mut old);
                for (_, mailbox, id) in w
                    .gone
                    .iter()
                    .filter(|g| g.0 > old.seq && (labels || g.1 == scope.id))
                {
                    // A label server only says that a message is gone if it is in no mailbox any more.
                    if !w.messages.contains_key(id) {
                        changes.push(RemoteChange::Remove(self.address(w, *id, mailbox)));
                    }
                }
                for (id, m) in w
                    .messages
                    .iter()
                    .filter(|(id, m)| **id >= old.low && m.changed > old.seq)
                {
                    if !labels && !m.boxes.contains(&scope.id) {
                        continue;
                    }
                    if labels && old.covered.is_disjoint(&m.boxes) {
                        // Out of what is kept, or in a mailbox that `backfill` is about to read.
                        if wanted.is_disjoint(&m.boxes) {
                            changes.push(RemoteChange::Remove(self.address(w, *id, &scope.id)));
                        } else if m.created <= old.seq {
                            let (r, mailboxes) =
                                (self.address(w, *id, &scope.id), Some(m.places()));
                            changes.push(RemoteChange::Update {
                                r#ref: r,
                                flags: None,
                                mailboxes,
                            });
                        }
                        continue;
                    }
                    let (r, flags) = (
                        self.address(w, *id, &scope.id),
                        RemoteFlags {
                            known: KNOWN,
                            set: m.flags,
                        },
                    );
                    let new = m.created > old.seq
                        || matches!(&r, RemoteRef::Id(id) if !known.contains(id));
                    changes.push(if new {
                        RemoteChange::Upsert(Box::new(self.describe(w, *id, m)))
                    } else {
                        RemoteChange::Update {
                            r#ref: r,
                            flags: Some(flags),
                            mailboxes: Some(m.places()),
                        }
                    });
                }
                w.note(format!(
                    "sync {} since {}, low {}: {}",
                    scope.id,
                    old.seq,
                    old.low,
                    short(&changes)
                ));
                Ok((changes, State { seq: w.seq, ..old }))
            })
            .await?;
        let added = changes
            .iter()
            .filter(|c| matches!(c, RemoteChange::Upsert(_)))
            .count() as u32;
        self.hand_over(ctx, changes, &state).await?;
        Ok(SyncReport {
            added,
            ..SyncReport::default()
        })
    }

    async fn backfill(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<BackfillReport> {
        let _line = self.line().await;
        let Some(state) = ctx.state() else {
            return Err(broken(ErrorKind::Internal));
        };
        let mut state: State = state.decode()?;
        state.follow(&self.world());
        let new: BTreeSet<String> = scope
            .mailboxes
            .iter()
            .filter(|m| !state.covered.contains(*m))
            .cloned()
            .collect();
        if self.0.style == Style::Labels && !new.is_empty() {
            // In one go; a real server would need several.
            let changes: Vec<_> = self
                .call(Call::Backfill, |w| {
                    w.reads(Call::Backfill);
                    let inside = w
                        .messages
                        .iter()
                        .filter(|(_, m)| !new.is_disjoint(&m.boxes));
                    let mut changes: Vec<_> = inside
                        .map(|(id, m)| RemoteChange::Upsert(Box::new(self.describe(w, *id, m))))
                        .collect();
                    // What was deleted there while nobody looked is found by saying what is left.
                    let from = if state.low <= 1 { 0 } else { state.since };
                    let kept = |m: &Msg| {
                        !new.is_disjoint(&m.boxes) || !state.covered.is_disjoint(&m.boxes)
                    };
                    let left = w
                        .messages
                        .iter()
                        .filter(|(_, m)| m.received_at >= from && kept(m));
                    let present = left.map(|(id, _)| format!("M{id}")).collect();
                    changes.push(RemoteChange::RetainIds {
                        from,
                        until: i64::MAX,
                        present,
                    });
                    w.note(format!("backfill of {new:?}: {}", short(&changes)));
                    Ok(changes)
                })
                .await?;
            state.covered.extend(new);
            let added = changes.len() as u32 - 1;
            self.hand_over(ctx, changes, &state).await?;
            return Ok(BackfillReport {
                added,
                done: state.low <= 1,
            });
        }
        if state.low <= 1 {
            return Ok(BackfillReport {
                added: 0,
                done: true,
            });
        }
        let (changes, low, done, since) = self
            .call(Call::Backfill, |w| {
                w.reads(Call::Backfill);
                scope
                    .mailboxes
                    .iter()
                    .try_for_each(|m| w.is_sound(Call::Backfill, m))?;
                if self.0.style == Style::Folders {
                    let now = w
                        .boxes
                        .get(&scope.id)
                        .ok_or_else(|| broken(ErrorKind::NotFound))?
                        .validity;
                    if now != state.validity {
                        // The numbers in the state mean nothing any more. The next sync starts over.
                        w.note(format!("backfill of {}: it was renumbered", scope.id));
                        return Err(broken(ErrorKind::StateExpired));
                    }
                }
                let (changes, low, done) =
                    self.page(w, scope, &state.covered, Some((state.low, state.since)));
                w.note(format!(
                    "backfill of {} below {}: {}",
                    scope.id,
                    state.low,
                    short(&changes)
                ));
                Ok((
                    changes,
                    low,
                    done,
                    w.messages.get(&low).map_or(0, |m| m.received_at),
                ))
            })
            .await?;
        (state.low, state.since) = (low, since);
        let added = changes.len() as u32 - 1;
        self.hand_over(ctx, changes, &state).await?;
        Ok(BackfillReport { added, done })
    }

    async fn watch(&self, scopes: &[SyncScope], signals: mpsc::Sender<RemoteSignal>) -> Result<()> {
        let mut changes = self.0.seq.subscribe();
        let is_possible = |w: &mut World| {
            if w.options.push {
                Ok(w.seq)
            } else {
                Err(broken(ErrorKind::Unsupported))
            }
        };
        let begun = self.call(Call::Watch, is_possible).await;
        self.world().listens(&begun);
        let mut seq = begun?;
        let gone = |_| broken(ErrorKind::Cancelled);
        signals.send(RemoteSignal::Listening).await.map_err(gone)?;
        loop {
            let _ = changes.changed().await;
            let (due, boxes) = {
                let mut w = self.world();
                if w.offline {
                    return Err(broken(ErrorKind::Network));
                }
                if let Some(kind) = w.hang_up.take() {
                    return Err(broken(kind));
                }
                let touched = w.touched(seq);
                // Like `IDLE`, only about one of them.
                let due = |s: &&SyncScope| {
                    s.rank == 0 && s.mailboxes.iter().any(|m| touched.contains(m.as_str()))
                };
                let due: Vec<_> = scopes.iter().filter(due).map(|s| s.id.clone()).collect();
                let boxes = w.boxes_changed > seq;
                seq = w.seq;
                (due, boxes)
            };
            if !due.is_empty() {
                signals
                    .send(RemoteSignal::Changed { scopes: due })
                    .await
                    .map_err(gone)?;
            }
            if boxes {
                signals
                    .send(RemoteSignal::MailboxesChanged)
                    .await
                    .map_err(gone)?;
            }
        }
    }

    async fn fetch_messages(&self, refs: &[RemoteRef]) -> Result<Vec<RemoteMessage>> {
        self.call(Call::Fetch, |w| {
            let mut out = Vec::new();
            for r in refs {
                if let Some(id) = self.find(w, r)? {
                    out.extend(w.messages.get(&id).map(|m| self.describe(w, id, m)));
                }
            }
            Ok(out)
        })
        .await
    }

    async fn fetch_content(
        &self,
        requests: Vec<ContentRequest>,
        _: Priority,
        sink: &dyn ContentSink,
    ) -> Result<()> {
        let _line = self.line().await;
        let mut answers = self
            .call(Call::Fetch, |w| {
                w.note(format!("fetch {}: {}", requests.len(), refs_of(&requests)));
                requests
                    .iter()
                    .try_for_each(|r| self.is_unreadable(w, &r.r#ref))?;
                let one = |r: &ContentRequest| -> Result<RemoteContent> {
                    let id = self
                        .find(w, &r.r#ref)?
                        .ok_or_else(|| broken(ErrorKind::NotFound))?;
                    let raw = w
                        .messages
                        .get(&id)
                        .ok_or_else(|| broken(ErrorKind::NotFound))?
                        .raw
                        .clone();
                    if r.want_raw {
                        return Ok(RemoteContent::Raw(raw));
                    }
                    let text = r
                        .parts
                        .iter()
                        .filter(|p| p.in_text || p.in_html || p.role == PartRole::Calendar);
                    Ok(RemoteContent::Encoded(
                        text.map(|p| encoded(&raw, p, r.max_part_bytes)).collect(),
                    ))
                };
                Ok(requests
                    .iter()
                    .map(|r| (r.token, one(r)))
                    .collect::<VecDeque<_>>())
            })
            .await?;
        while let Some((token, answer)) = answers.pop_front() {
            self.call(Call::Content, |_| Ok(())).await?;
            sink.content(token, answer).await?;
        }
        Ok(())
    }

    async fn fetch_raw(
        &self,
        r: &RemoteRef,
        _: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        let _line = self.line().await;
        let raw = self
            .call(Call::Raw, |w| {
                self.is_unreadable(w, r)?;
                let id = self
                    .find(w, r)?
                    .ok_or_else(|| broken(ErrorKind::NotFound))?;
                w.messages
                    .get(&id)
                    .map(|m| m.raw.clone())
                    .ok_or_else(|| broken(ErrorKind::NotFound))
            })
            .await?;
        let made_up = self.world().options.made_up;
        if let Some(len) = made_up {
            return make_up(len, out).await;
        }
        let (first, second) = raw.split_at(raw.len() / 2);
        out.write_all(first).await?;
        self.call(Call::Content, |_| Ok(())).await?;
        out.write_all(second).await?;
        Ok(raw.len() as u64)
    }

    async fn fetch_part(
        &self,
        r: &RemoteRef,
        part: &RemotePart,
        _: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        let data = self
            .call(Call::Part, |w| {
                let id = self
                    .find(w, r)?
                    .ok_or_else(|| broken(ErrorKind::NotFound))?;
                let m = w
                    .messages
                    .get(&id)
                    .ok_or_else(|| broken(ErrorKind::NotFound))?;
                pr_mime::part_bytes(&m.raw, &part.id).ok_or_else(|| broken(ErrorKind::NotFound))
            })
            .await?;
        let made_up = self.world().options.made_up;
        if let Some(len) = made_up {
            return make_up(len, out).await;
        }
        out.write_all(&data).await?;
        Ok(data.len() as u64)
    }

    async fn apply(&self, op: RemoteOp<'_>, retry: bool) -> Result<OpOutcome> {
        let body = match &op {
            RemoteOp::Append { message, .. } => Some(read(*message).await?),
            _ => None,
        };
        let _line = self.line().await;
        self.call(Call::Apply, |w| {
            self.is_sore(w, &op)?;
            let result = self.change(w, &op, body, retry);
            w.note(format!("apply {}, retry {retry}: {result:?}", brief(&op)));
            result
        })
        .await
    }

    async fn search(&self, query: &RemoteQuery, limit: u32) -> Result<Vec<RemoteRef>> {
        self.call(Call::Search, |w| {
            let matches = |m: &Msg| {
                let raw = String::from_utf8_lossy(&m.raw).to_lowercase();
                query
                    .text
                    .iter()
                    .chain(&query.from)
                    .chain(&query.subject)
                    .all(|t| raw.contains(&t.to_lowercase()))
                    && query.mailbox.as_ref().is_none_or(|b| m.is_in(b))
                    && query.since.is_none_or(|t| m.received_at >= t)
                    && query.before.is_none_or(|t| m.received_at < t)
            };
            let hits = w.messages.iter().rev().filter(|(_, m)| matches(m));
            let first = |m: &Msg| m.boxes.first().cloned().unwrap_or_default();
            Ok(hits
                .take(limit as usize)
                .map(|(id, m)| self.address(w, *id, &first(m)))
                .collect())
        })
        .await
    }

    fn security(&self) -> Option<String> {
        Some("none, this is a test".into())
    }
}

#[async_trait]
impl MailSubmitter for FakeServer {
    async fn verify(&self) -> Result<SubmitCaps> {
        self.call(Call::Ready, |w| {
            Ok(SubmitCaps {
                max_size: Some(w.options.max_size),
                require_tls: true,
            })
        })
        .await
    }

    async fn submit(&self, env: &Envelope, message: &dyn MessageSource) -> Result<SubmitReceipt> {
        let raw = read(message).await?;
        self.call(Call::Submit, |w| {
            if let Some(wait) = env.rcpt_to.iter().find_map(|r| w.put_off.get(r)) {
                return Err(broken(ErrorKind::RateLimited).with_retry_after(*wait));
            }
            let (refused, accepted): (Vec<_>, Vec<_>) = env
                .rcpt_to
                .iter()
                .cloned()
                .partition(|r| w.refused.contains(r));
            if accepted.is_empty() {
                return Err(broken(ErrorKind::Permission));
            }
            let envelope = Envelope {
                rcpt_to: accepted,
                ..env.clone()
            };
            w.submitted.push(Submitted {
                envelope,
                raw: raw.clone(),
            });
            let saved_to_sent = w.options.saves_sent;
            if w.options.saves_silently {
                w.add(raw.clone(), "Sent", Flags::SEEN, now());
            }
            let filed = saved_to_sent.then(|| w.add(raw, "Sent", Flags::SEEN, now()));
            let server_id = match filed.map(|id| self.address(w, id, "Sent")) {
                Some(RemoteRef::Id(id)) => Some(id),
                _ => None,
            };
            let rejected = refused
                .into_iter()
                .map(|email| RejectedRecipient {
                    email,
                    code: Some(550),
                    message: "No such user".into(),
                })
                .collect();
            Ok(SubmitReceipt {
                rejected,
                saved_to_sent,
                server_id,
            })
        })
        .await
    }
}

fn refs_of(requests: &[ContentRequest]) -> String {
    let name = |r: &ContentRequest| match &r.r#ref {
        RemoteRef::Uid { mailbox, uid, .. } => format!("{mailbox}/{uid}"),
        RemoteRef::Id(id) => id.clone(),
    };
    requests.iter().map(name).collect::<Vec<_>>().join(", ")
}

fn encoded(raw: &[u8], p: &RemotePart, max: u64) -> EncodedPart {
    // The part as it was sent: without its own headers, which the first empty line ends.
    let whole = pr_mime::part_raw(raw, &p.id).unwrap_or_default();
    let body = whole
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(whole, |i| &whole[i + 4..]);
    let cut = usize::try_from(max).unwrap_or(usize::MAX).min(body.len());
    EncodedPart {
        part: p.clone(),
        data: Bytes::copy_from_slice(&body[..cut]),
        truncated: cut < body.len(),
    }
}

async fn make_up(len: u64, out: &mut (dyn AsyncWrite + Send + Unpin)) -> Result<u64> {
    let (block, mut left) = ([b'x'; 16 << 10], len);
    while left > 0 {
        let n = block
            .len()
            .min(usize::try_from(left).unwrap_or(block.len()));
        out.write_all(&block[..n]).await?;
        left -= n as u64;
    }
    Ok(len)
}

async fn read(m: &dyn MessageSource) -> Result<Bytes> {
    let mut out = Vec::new();
    m.open().await?.read_to_end(&mut out).await?;
    assert_eq!(
        out.len() as u64,
        m.len(),
        "the source announced another length"
    );
    Ok(out.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Follows the reports of a provider literally.
    #[derive(Default)]
    struct Mirror {
        rows: Mutex<HashMap<RemoteRef, Row>>,
        state: Mutex<Option<SyncState>>,
    }

    /// Mailboxes, flags, and when it was received.
    type Row = (Vec<String>, Flags, Timestamp);

    #[async_trait]
    impl SyncContext for Mirror {
        fn state(&self) -> Option<SyncState> {
            self.state.lock().unwrap().clone()
        }
        async fn commit(&self, batch: SyncBatch) -> Result<()> {
            let mut rows = self.rows.lock().unwrap();
            for c in batch.changes {
                match c {
                    RemoteChange::Upsert(m) => {
                        rows.insert(m.r#ref, (m.mailboxes, m.flags.set, m.received_at));
                    }
                    RemoteChange::Update { r#ref, flags, mailboxes } => {
                        let row = rows.get_mut(&r#ref).expect("an update of something unknown");
                        row.0 = mailboxes.unwrap_or(row.0.clone());
                        row.1 = flags.map_or(row.1, |f| f.set);
                    }
                    RemoteChange::Remove(r) => drop(rows.remove(&r)),
                    RemoteChange::RetainUids { mailbox, uidvalidity, range, present } => rows.retain(|r, _| match r {
                        RemoteRef::Uid { mailbox: m, uidvalidity: v, uid } if *m == mailbox => {
                            *v == uidvalidity && (*uid < range.first || *uid > range.last || present.contains(*uid))
                        }
                        _ => true,
                    }),
                    RemoteChange::RetainIds { from, until, present } => rows.retain(|r, row| match r {
                        RemoteRef::Id(id) => row.2 < from || row.2 >= until || present.contains(id),
                        RemoteRef::Uid { .. } => true,
                    }),
                    RemoteChange::ResetMailbox { mailbox, uidvalidity } => rows.retain(|r, _| {
                        !matches!(r, RemoteRef::Uid { mailbox: m, uidvalidity: v, .. } if *m == mailbox && *v != uidvalidity)
                    }),
                    RemoteChange::Mailbox(_) => {}
                }
            }
            if batch.state.is_some() {
                *self.state.lock().unwrap() = batch.state;
            }
            Ok(())
        }
        async fn known_uids(&self, _: &str, _: u32) -> Result<UidSet> {
            Ok(UidSet::new())
        }
        async fn known_ids(&self) -> Result<Vec<String>> {
            let id = |r: &RemoteRef| match r {
                RemoteRef::Id(id) => Some(id.clone()),
                RemoteRef::Uid { .. } => None,
            };
            Ok(self.rows.lock().unwrap().keys().filter_map(id).collect())
        }
        fn oldest_wanted(&self) -> Option<Timestamp> {
            None
        }
        fn progress(&self, _: u64, _: Option<u64>) {}
        fn is_cancelled(&self) -> bool {
            false
        }
    }

    impl Mirror {
        fn numbers(&self) -> Vec<u32> {
            let rows = self.rows.lock().unwrap();
            let mut n: Vec<u32> = rows
                .keys()
                .map(|r| match r {
                    RemoteRef::Uid { uid, .. } => *uid,
                    RemoteRef::Id(id) => id[1..].parse().unwrap(),
                })
                .collect();
            n.sort_unstable();
            n
        }
    }

    #[tokio::test]
    async fn a_client_that_follows_the_reports_ends_up_with_the_same_mail() {
        for style in [Style::Folders, Style::Labels] {
            let s = FakeServer::new(style);
            let ids: Vec<u32> = (0..130)
                .map(|i| s.deliver_at("INBOX", mail("a@b.c", &format!("n{i}"), "x"), 1000 + i / 3))
                .collect();
            let scope = s
                .scopes(&s.list_mailboxes().await.unwrap())
                .into_iter()
                .find(|s| s.rank == 0)
                .unwrap();
            let m = Mirror::default();
            s.sync(&scope, &m).await.unwrap();
            assert!(
                (50..60).contains(&m.numbers().len()),
                "{style:?}: {}",
                m.numbers().len()
            );

            // In between, another client is busy.
            s.delete(ids[5]);
            s.delete(ids[125]);
            s.flag(ids[129], Flags::SEEN, Flags::empty());
            s.deliver("INBOX", mail("a@b.c", "new", "x"));
            while !s.backfill(&scope, &m).await.unwrap().done {}
            s.sync(&scope, &m).await.unwrap();
            let there =
                |s: &FakeServer| s.messages("INBOX").iter().map(|m| m.id).collect::<Vec<_>>();
            assert_eq!(m.numbers(), there(&s), "{style:?}");
            assert_eq!(
                m.rows
                    .lock()
                    .unwrap()
                    .values()
                    .filter(|r| r.1 == Flags::SEEN)
                    .count(),
                1
            );

            if style == Style::Labels {
                continue;
            }
            s.renumber("INBOX");
            s.sync(&scope, &m).await.unwrap();
            while !s.backfill(&scope, &m).await.unwrap().done {}
            assert_eq!(m.numbers(), there(&s), "{style:?} after renumbering");
        }
    }

    #[tokio::test]
    async fn an_upload_whose_answer_was_lost_is_found_by_its_repetition() {
        let s = FakeServer::new(Style::Folders);
        let raw = mail("me@example.com", "draft", "x");
        let message_id = pr_mime::parse_message(&raw).headers.message_id.unwrap();
        let op = || RemoteOp::Append {
            mailbox: "Drafts".into(),
            message: &raw,
            flags: Flags::DRAFT,
            received_at: None,
            message_id: message_id.clone(),
            replace: None,
        };
        s.fault(Call::Apply, Fault::After(ErrorKind::Network));
        assert_eq!(
            s.apply(op(), false).await.unwrap_err().kind,
            ErrorKind::Network
        );
        s.apply(op(), true).await.unwrap();
        assert_eq!(s.subjects("Drafts"), ["draft"]);
        s.apply(op(), false).await.unwrap();
        assert_eq!(
            s.subjects("Drafts"),
            ["draft", "draft"],
            "only a repetition looks first"
        );
    }

    #[tokio::test]
    async fn listeners_hear_of_new_mail_and_of_the_end() {
        let s = FakeServer::new(Style::Folders);
        let scopes = s.scopes(&s.list_mailboxes().await.unwrap());
        let (tx, mut rx) = mpsc::channel(8);
        let listening = {
            let s = s.clone();
            tokio::spawn(async move { s.watch(&scopes, tx).await })
        };
        assert_eq!(rx.recv().await, Some(RemoteSignal::Listening));
        s.deliver("INBOX", mail("a@b.c", "hi", "x"));
        assert_eq!(
            rx.recv().await,
            Some(RemoteSignal::Changed {
                scopes: vec!["INBOX".into()]
            })
        );
        s.offline(true);
        assert_eq!(
            listening.await.unwrap().unwrap_err().kind,
            ErrorKind::Network
        );
        assert_eq!(s.verify_fails().await, ErrorKind::Network);
    }

    impl FakeServer {
        async fn verify_fails(&self) -> ErrorKind {
            MailProvider::verify(self).await.unwrap_err().kind
        }
    }
}
