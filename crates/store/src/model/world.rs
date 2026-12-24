//! A user, other programs, and an engine that makes every mistake it is allowed to make, all working
//! on one account; and what the user may expect to see at any time.
//!
//! Every letter exists once on the server, which makes it possible to say exactly what is right. For
//! everything that can change about it, a [`Cell`] keeps which values are possible: what the user
//! wanted last as long as it is under way, else what the server has had since the store looked.
//!
//! In every fourth history there are copies, messages that nobody can tell apart, and some that
//! claim to be others. Then only what is true for all messages is checked, and what comes out in the
//! end.
//!
//! In [choosy](World::new) histories the user does not want the mail of all mailboxes on this device.
//! Nobody hears what happens in the others, and what is only there can disappear from here at any
//! time, unless something is queued for it. What is in the rest has to be right as always.

use super::server::{Dice, Kind, Letter, Mail, Server, Style, me, person};
use crate::db::{Commit, Lane};
use crate::roles::role_number;
use crate::testing::{TempDir, keys};
use crate::{
    Answer, Batch, MailboxSettings, NewAccount, Operation, OperationKind, Pass, Settled, Store,
};
use pr_types::api::{Action, Target, View};
use pr_types::{
    AccountConfig, AccountId, ActionId, Error, ErrorKind, Flags, Incoming, MailboxId, MailboxKind,
    MailboxRole, MessageHeaders, MessageId, OpOutcome, Outgoing, RemoteOp, RemoteRef, SignIn,
    SyncScope, ThreadId, Timestamp,
};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;

/// What is wrong, if something is.
pub type Check<T = ()> = Result<T, String>;

fn said(e: Error) -> String {
    format!("the store said {:?}: {}", e.kind, e.message)
}

macro_rules! ensure {
    ($cond:expr, $($arg:tt)*) => { if !$cond { return Err(format!($($arg)*)); } };
}

const DAY: Timestamp = 24 * 3600;

/// Flags that something can happen to.
const BITS: [Flags; 5] = [
    Flags::SEEN,
    Flags::FLAGGED,
    Flags::IMPORTANT,
    Flags::JUNK,
    Flags::NOT_JUNK,
];

/// A mailbox, whether the server knows it or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Where {
    Nowhere,
    /// For servers without folders: it exists.
    Somewhere,
    /// Index into [`Server::places`].
    At(usize),
    /// Local id of a mailbox that is to be created.
    Planned(i64),
}

/// How a letter looks.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Look {
    flags: Flags,
    folder: Where,
    labels: BTreeSet<Where>,
}

impl Look {
    fn is_there(&self) -> bool {
        self.folder != Where::Nowhere
    }
    fn is_in(&self, w: Where) -> bool {
        self.folder == w || self.labels.contains(&w)
    }
    fn places(&self) -> (Where, &BTreeSet<Where>) {
        (self.folder, &self.labels)
    }
}

/// Something about a letter that can change.
#[derive(Debug, Clone)]
struct Cell<V> {
    /// Values that the server has had since the store has last seen everything.
    server: BTreeSet<V>,
    wish: Option<Wish<V>>,
    /// Two rows of the letter were changed differently. Nothing can be said until things are settled.
    free: bool,
}

/// What the user wanted last.
#[derive(Debug, Clone)]
struct Wish<V> {
    value: V,
    /// The server has had it since.
    served: bool,
    /// The user was told that it does not work, or somebody else had a reason to want otherwise.
    refused: bool,
    /// What others have made of it after that.
    after: BTreeSet<V>,
}

impl<V: Ord + Copy + std::fmt::Debug> Cell<V> {
    fn new(value: V) -> Self {
        Self {
            server: BTreeSet::from([value]),
            wish: None,
            free: false,
        }
    }

    /// The server has another value now. `own`: because of an operation of ours.
    fn feed(&mut self, now: V, own: bool) {
        self.server.insert(now);
        if let Some(w) = &mut self.wish {
            if now == w.value {
                w.served = true;
                w.after.clear();
            } else if own {
                // An older operation. A newer one has to follow.
                w.served = false;
                w.after.clear();
            } else if w.served {
                w.after.insert(now);
            }
        }
    }

    fn allows(&self, v: V) -> bool {
        self.free
            || match &self.wish {
                None => self.server.contains(&v),
                Some(w) => {
                    w.value == v || w.after.contains(&v) || w.refused && self.server.contains(&v)
                }
            }
    }

    /// What the store may think the server has.
    fn belief(&self) -> BTreeSet<V> {
        let mut all = self.server.clone();
        if let Some(w) = &self.wish {
            all.insert(w.value);
            all.extend(&w.after);
        }
        all
    }

    fn want(&mut self, value: V, queued: bool, on_server: V) -> Check {
        if !queued {
            ensure!(
                self.belief().contains(&value),
                "{value:?} is shown, but nothing is queued: {self:?}"
            );
            self.server = self.belief();
            self.wish = None;
        } else {
            self.server = self.belief();
            let served = on_server == value;
            self.wish = Some(Wish {
                value,
                served,
                refused: false,
                after: BTreeSet::new(),
            });
        }
        Ok(())
    }

    /// Nothing is queued any more.
    fn resolve(&mut self) -> Check {
        if let Some(w) = &self.wish {
            if w.served && !w.refused {
                let mut now = w.after.clone();
                now.insert(w.value);
                self.server = now;
            } else if w.refused {
                self.server = self.belief();
            } else if !self.free {
                return Err(format!("the wish was dropped: {self:?}"));
            }
            self.wish = None;
        }
        Ok(())
    }

    /// The store knows everything.
    fn settle(&mut self, on_server: V, queued: bool) {
        self.server = BTreeSet::from([on_server]);
        if !queued {
            self.wish = None;
            self.free = false;
        }
    }
}

/// Whether a letter has to be announced as new mail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum News {
    Never,
    Must,
    /// It depends on what the store has seen when.
    Perhaps,
}

/// What is known about a letter.
#[derive(Debug, Clone)]
struct Track {
    /// How it was on the server when we last looked.
    last: Look,
    flags: Vec<Cell<bool>>,
    folder: Cell<Where>,
    labels: BTreeMap<Where, Cell<bool>>,
    /// The same as [`Cell::free`], for labels it has not had so far.
    free_labels: bool,
    /// It was moved or deleted without the store being told, so for a moment nobody may know where
    /// it is.
    may_be_lost: bool,
    /// The oldest row it has had.
    row: Option<i64>,
    /// When the store first saw it.
    known_since: u64,
    /// Its row was deleted because it was not where it was, but it still exists. It comes back as
    /// something that nobody knows.
    forgotten: bool,
    /// We have tried to move or delete it, and as far as the store knows that may have worked.
    tried: bool,
    /// It was somewhere else by then, or soon after. So the store may take its absence for our
    /// success.
    vain: bool,
    news: News,
    /// For how long the store has had it without anybody asking for new mail.
    unheard: i64,
    announced: u32,
    muted: bool,
    /// Since everything was known, it was only where nothing is kept.
    unkept: bool,
    /// The same, at any time. Whoever forgets a message cannot know that it is not new.
    strayed: bool,
    /// The user has asked the server for it before any sync has brought it.
    found: bool,
}

impl Track {
    fn label(&mut self, l: Where) -> &mut Cell<bool> {
        let (is, free) = (self.last.labels.contains(&l), self.free_labels);
        self.labels.entry(l).or_insert_with(|| Cell {
            free,
            ..Cell::new(is)
        })
    }

    /// Whatever the user wanted about its place may be forgotten.
    fn excuse(&mut self) {
        self.folder.wish.iter_mut().for_each(|w| w.refused = true);
        self.labels
            .values_mut()
            .flat_map(|c| &mut c.wish)
            .for_each(|w| w.refused = true);
    }

    /// Anything can have happened to where it is.
    fn free_places(&mut self) {
        self.folder.free = true;
        self.free_labels = true;
        self.labels.values_mut().for_each(|c| c.free = true);
    }
}

/// What is queued for a row.
#[derive(Debug, Clone, Default)]
struct Queued {
    flags: Flags,
    labels: BTreeSet<Where>,
    /// It will be moved or deleted, which can change its labels, too.
    folder: bool,
}

impl Queued {
    fn label(&self, l: Where) -> bool {
        self.folder || self.labels.contains(&l)
    }
    fn places(&self) -> bool {
        self.folder || !self.labels.is_empty()
    }
    fn is_empty(&self) -> bool {
        self.flags.is_empty() && !self.places()
    }
}

/// A row of the store.
#[derive(Debug, Clone)]
struct Line {
    id: i64,
    letter: usize,
    thread: i64,
    look: Look,
    /// Local ids of the mailboxes that show it.
    at: BTreeSet<i64>,
    address: Option<String>,
    queued: Queued,
    /// It is in a mailbox whose mail is kept.
    kept: bool,
}

impl Line {
    /// The user sees it where nothing is kept, and only there.
    fn is_stray(&self) -> bool {
        self.look.is_there() && !self.kept
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Decisions {
    muted: bool,
    snoozed_until: Option<Timestamp>,
    returned_at: Option<Timestamp>,
    category: Option<i64>,
}

/// The store at one moment.
#[derive(Debug, Clone, Default)]
struct Snap {
    lines: Vec<Line>,
    /// Local ids of mailboxes, and what they are.
    boxes: BTreeMap<i64, Where>,
    /// What each role is used for.
    roles: BTreeMap<i64, Where>,
    threads: BTreeMap<i64, Decisions>,
    queued: i64,
    /// Scopes of which older messages are still missing.
    incomplete: BTreeSet<String>,
}

impl Snap {
    fn shown(&self, letter: usize) -> Vec<&Line> {
        self.lines
            .iter()
            .filter(|l| l.letter == letter && l.look.is_there())
            .collect()
    }
    /// The same without strays.
    fn kept(&self, letter: usize) -> Vec<&Line> {
        self.shown(letter).into_iter().filter(|l| l.kept).collect()
    }
    fn role(&self, role: MailboxRole) -> Option<Where> {
        self.roles.get(&role_number(role)).copied()
    }
    fn is_in(&self, look: &Look, role: MailboxRole) -> bool {
        self.role(role).is_some_and(|w| look.is_in(w))
    }
    /// Where things are that nobody wants.
    fn bins(&self) -> Vec<Where> {
        [MailboxRole::Trash, MailboxRole::Junk]
            .iter()
            .filter_map(|r| self.role(*r))
            .collect()
    }
}

/// A sync or backfill under way.
struct Run {
    scope: String,
    pass: Pass,
    batches: VecDeque<Batch>,
    /// What the server had seen when it answered, for the first time if it was asked repeatedly.
    clock: u64,
    /// `None`: a sync.
    backfill: Option<bool>,
    more: bool,
}

/// An action that can be undone.
struct Deed {
    id: ActionId,
    at: i64,
    /// Letters it has changed, with their looks before and after.
    changed: Vec<(usize, Look, Look)>,
    /// Letters that had several rows then, so that it is not certain what has become of them.
    unclear: BTreeSet<usize>,
}

/// What becomes of an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    Works,
    /// The answer gets lost.
    Unheard,
    /// It does not reach the server.
    Lost,
    Refused,
    /// For some of the messages.
    Partly,
    /// We go down before the answer is in the store.
    Crash,
    CrashBefore,
}

pub struct World {
    dice: Dice,
    dir: TempDir,
    place: u32,
    store: Store,
    /// By how much the clock is ahead.
    ahead: i64,
    account: AccountId,
    server: Server,
    run: Option<Run>,
    /// What the store has seen of a scope.
    synced: BTreeMap<String, u64>,
    /// When the first call of a sync was answered that takes several. Only the next sync knows
    /// everything that has happened since.
    unfinished: BTreeMap<String, u64>,
    /// Scopes that have been synchronised at some time.
    known_once: BTreeSet<String>,
    /// The last thing that happened without the store being told.
    unknown_since: u64,
    tracks: Vec<Track>,
    deeds: Vec<Deed>,
    snap: Snap,
    /// There can be several messages that look the same.
    copies: bool,
    choosy: bool,
    /// Changes that the server did not want at that moment, so the engine asks for others first.
    resting: Vec<i64>,
    pub log: Vec<String>,
}

impl World {
    /// `choosy`: with mailboxes that are not kept. The other histories stay what they were, so that a
    /// seed that has failed once still tells the same story.
    pub async fn new(seed: u64, choosy: bool) -> Check<Self> {
        let mut dice = Dice::new(seed);
        let style = Style::roll(&mut dice);
        let server = Server::new(style, &mut dice);
        let dir = TempDir::new();
        let store = Store::open_with(dir.path().join("store0"), keys(), false)
            .await
            .map_err(said)?;
        let account = store
            .add_account(NewAccount {
                email: me().email,
                name: String::new(),
                display_name: "Me".into(),
                config: AccountConfig {
                    incoming: Incoming::Graph,
                    outgoing: Outgoing::SameAsIncoming,
                    sieve: None,
                    sign_in: SignIn::Password,
                },
                caps: style.caps(),
            })
            .await
            .map_err(said)?
            .id;
        let mut w = Self {
            dice,
            dir,
            place: 0,
            store,
            ahead: 0,
            account,
            server,
            run: None,
            synced: BTreeMap::new(),
            unfinished: BTreeMap::new(),
            known_once: BTreeSet::new(),
            unknown_since: 0,
            tracks: Vec::new(),
            deeds: Vec::new(),
            snap: Snap::default(),
            copies: seed % 4 == 3,
            choosy,
            resting: Vec::new(),
            log: vec![format!("{style:?}")],
        };
        for _ in 0..4 + w.dice.below(10) {
            let age = w.dice.below(40 * DAY as usize) as i64;
            w.deliver(age);
        }
        w.fetch_mailboxes().await?;
        w.look("setup").await?;
        Ok(w)
    }

    fn note(&mut self, what: impl Into<String>) {
        self.log.push(what.into());
    }

    /// Somebody writes a letter that arrived `age` seconds ago.
    fn deliver(&mut self, age: i64) {
        let n = self.server.letters.len();
        let topics = self
            .server
            .letters
            .iter()
            .map(|l| l.topic + 1)
            .max()
            .unwrap_or(0);
        let topic = if topics == 0 || self.dice.often(40) {
            topics
        } else {
            self.dice.below(topics)
        };
        let earlier: Vec<usize> = (0..n)
            .filter(|l| self.server.letters[*l].topic == topic)
            .collect();
        let parent = self.dice.pick(&earlier);
        let mine = self.dice.often(15);
        let received_at = self.store.now() - age;
        let mut headers = MessageHeaders {
            message_id: Some(format!("{n}@example.net")),
            subject: format!(
                "{}Topic {topic}",
                if parent.is_some() { "Re: " } else { "" }
            ),
            from: vec![if mine {
                me()
            } else {
                person(self.dice.below(3))
            }],
            to: vec![if mine { person(0) } else { me() }],
            date: Some(received_at - 5),
            ..MessageHeaders::default()
        };
        if let Some(p) = parent {
            let p = self.server.letters[p].headers.clone();
            headers.references = p.references.iter().chain(&p.message_id).cloned().collect();
            headers.in_reply_to = p.message_id.into_iter().collect();
            if self.dice.often(30) {
                headers.references.clear();
            }
        }
        let mut letter = Letter {
            headers,
            received_at,
            size: 1000 + n as u64,
            topic,
        };
        if self.copies {
            self.disguise(&mut letter);
        }
        self.server.letters.push(letter);

        let inbox = self.server.with_role(MailboxRole::Inbox).unwrap_or(0);
        let sent = self.server.with_role(MailboxRole::Sent);
        let folder = self.any_place();
        let to = match sent.filter(|_| mine) {
            Some(sent) => sent,
            None if self.dice.often(70) => inbox,
            None => folder,
        };
        let flags = if mine || self.dice.often(30) {
            Flags::SEEN
        } else {
            Flags::empty()
        };
        let key = self.server.deliver(n, to, flags);
        let scope = self.scope_of(to);
        let news = match to == inbox {
            true if scope.as_ref().is_some_and(|s| self.synced.contains_key(s)) => News::Must,
            true if self
                .run
                .as_ref()
                .is_some_and(|r| Some(&r.scope) == scope.as_ref()) =>
            {
                News::Perhaps
            }
            // The next sync starts from nothing, but the store remembers the last one.
            true if scope.as_ref().is_some_and(|s| self.known_once.contains(s)) => News::Perhaps,
            _ => News::Never,
        };
        let last = Look {
            flags: Flags::empty(),
            folder: Where::Nowhere,
            labels: BTreeSet::new(),
        };
        self.tracks.push(Track {
            last,
            flags: BITS.iter().map(|_| Cell::new(false)).collect(),
            folder: Cell::new(Where::Nowhere),
            labels: BTreeMap::new(),
            free_labels: false,
            may_be_lost: true,
            row: None,
            known_since: 0,
            forgotten: false,
            tried: false,
            vain: false,
            news,
            unheard: 0,
            announced: 0,
            muted: false,
            unkept: false,
            strayed: false,
            found: false,
        });
        self.note(format!(
            "others: letter {n} (topic {topic}) arrives in {}, mail {key}",
            self.server.places[to].remote_id
        ));
        self.observe(false);
    }

    /// Make a letter look like another one, or like nothing in particular.
    fn disguise(&mut self, letter: &mut Letter) {
        if self.dice.often(15) {
            letter.headers.message_id = None;
        }
        let before = 0..self.server.letters.len();
        let Some(model) = self
            .dice
            .pick(&before.collect::<Vec<_>>())
            .filter(|_| self.dice.often(35))
        else {
            return;
        };
        let model = self.server.letters[model].clone();
        let from = std::mem::take(&mut letter.headers.from);
        let (received_at, size) = (letter.received_at, letter.size);
        *letter = model;
        match self.dice.below(5) {
            0 => letter.headers.from = from,
            1 => letter.size = size,
            2 => letter.received_at = received_at,
            _ => {}
        }
    }

    /// Somewhere a message can be.
    fn any_place(&mut self) -> usize {
        let kind = match self.server.style.kind {
            Kind::Sets => MailboxKind::Label,
            _ => MailboxKind::Folder,
        };
        let places = self.server.choices(kind);
        self.dice.pick(&places).unwrap_or(0)
    }

    fn any_label(&mut self) -> Option<usize> {
        let places = self.server.choices(MailboxKind::Label);
        self.dice.pick(&places)
    }

    fn scope_of(&self, place: usize) -> Option<String> {
        let id = &self.server.places[place].remote_id;
        self.server
            .scopes()
            .into_iter()
            .find(|s| s.mailboxes.contains(id))
            .map(|s| s.id)
    }

    /// Another program changes something.
    fn others(&mut self) {
        let keys: Vec<u32> = self.server.mails.keys().copied().collect();
        let Some(key) = self.dice.pick(&keys).filter(|_| self.dice.often(65)) else {
            return self.deliver(0);
        };
        let mail = self.server.mails[&key].clone();
        let n = mail.letter;
        match self.dice.below(100) {
            0..=39 => {
                let bit = self.dice.pick(&BITS).unwrap_or(Flags::SEEN) & self.server.style.known;
                let (add, remove) = if mail.flags.contains(bit) {
                    (Flags::empty(), bit)
                } else {
                    (bit, Flags::empty())
                };
                self.server.set_flags(key, add, remove);
                self.note(format!(
                    "others: letter {n} gets {add:?} and loses {remove:?}"
                ));
            }
            40..=54 => {
                let Some(l) = self.any_label() else { return };
                let has = mail.labels.contains(&l);
                if has && self.server.style.kind == Kind::Sets && mail.labels.len() == 1 {
                    return;
                }
                if has {
                    self.server.relabel(key, &[], &[l])
                } else {
                    self.server.relabel(key, &[l], &[])
                }
                let what = if has { "loses" } else { "gets" };
                self.note(format!(
                    "others: letter {n} {what} label {}",
                    self.server.places[l].remote_id
                ));
            }
            55..=84 => {
                let to = self.any_place();
                let name = self.server.places[to].remote_id.clone();
                if self.server.style.kind == Kind::Sets {
                    let from: Vec<usize> =
                        mail.labels.iter().copied().filter(|l| *l != to).collect();
                    self.server.relabel(key, &[to], &from);
                } else {
                    self.server.move_to(key, to);
                }
                self.note(format!("others: letter {n} is moved to {name}"));
            }
            85..=91 => {
                self.server.delete(key);
                self.note(format!("others: letter {n} is deleted"));
            }
            92..=95 if self.copies && !self.server.style.multi() => {
                let to = self.any_place();
                self.server.copy(key, to);
                self.note(format!(
                    "others: letter {n} is copied to {}",
                    self.server.places[to].remote_id
                ));
            }
            _ => {
                let folders = self.server.choices(MailboxKind::Folder);
                if matches!(self.server.style.kind, Kind::Folders | Kind::Google)
                    && let Some(f) = self.dice.pick(&folders)
                {
                    self.server.renumber(f);
                    self.note(format!(
                        "others: {} is numbered anew",
                        self.server.places[f].remote_id
                    ));
                }
            }
        }
        self.observe(false);
    }

    fn seen_on_server(&self, m: &Mail) -> Look {
        let labels = m.labels.iter().map(|l| Where::At(*l)).collect();
        Look {
            flags: m.flags,
            folder: m.folder.map_or(Where::Somewhere, Where::At),
            labels,
        }
    }

    /// Take note of what is different on the server.
    fn observe(&mut self, own: bool) {
        let mut looks: BTreeMap<usize, Look> = self
            .server
            .mails
            .values()
            .map(|m| (m.letter, self.seen_on_server(m)))
            .collect();
        let known = self.server.style.known;
        let inbox = self
            .server
            .with_role(MailboxRole::Inbox)
            .and_then(|p| self.scope_of(p));
        let looked = inbox.and_then(|scope| self.synced.get(&scope).copied());
        for (n, t) in self.tracks.iter_mut().enumerate() {
            let now = looks.remove(&n).unwrap_or_else(|| Look {
                folder: Where::Nowhere,
                ..t.last.clone()
            });
            if now == t.last {
                continue;
            }
            let appears = !t.last.is_there();
            for (bit, cell) in BITS
                .iter()
                .zip(&mut t.flags)
                .filter(|(b, _)| known.contains(**b))
            {
                let is = now.flags.contains(*bit);
                if appears {
                    *cell = Cell::new(is);
                } else if is != t.last.flags.contains(*bit) {
                    cell.feed(is, own);
                }
            }
            let different: Vec<Where> = now
                .labels
                .symmetric_difference(&t.last.labels)
                .copied()
                .collect();
            for l in different {
                let is = now.labels.contains(&l);
                if appears {
                    t.labels.insert(l, Cell::new(is));
                } else {
                    t.label(l).feed(is, own);
                }
            }
            if now.folder != t.last.folder {
                t.folder.feed(now.folder, own);
                t.may_be_lost |= !own;
            }
            if !own
                && now.places() != t.last.places()
                && let Some(w) = &mut t.folder.wish
                && w.value == Where::Nowhere
            {
                // Whoever has taken it out of the trash wants to keep it.
                w.refused = true;
            }
            if !own && t.tried && now.places() != t.last.places() {
                t.vain = true;
                t.forgotten |= t
                    .folder
                    .wish
                    .as_ref()
                    .is_some_and(|w| w.value == Where::Nowhere);
            }
            if !own && !appears && now.places() != t.last.places() {
                // It gets into or out of the inbox before the store has seen it. Or it gets into the
                // inbox before the store has looked there again: it could have been sent to both.
                let is_unclear =
                    t.news == News::Never && looked.is_none_or(|at| at <= t.known_since);
                if t.row.is_none() || is_unclear {
                    t.news = News::Perhaps;
                }
            }
            t.last = now;
        }
        self.note_strays();
        if !own {
            self.unknown_since = self.server_clock();
        }
    }

    /// Letters that the user wants on the device.
    fn wanted(&self) -> BTreeSet<usize> {
        self.server
            .mails
            .values()
            .filter(|m| self.server.wants(m))
            .map(|m| m.letter)
            .collect()
    }

    fn note_strays(&mut self) {
        if self.server.off.is_empty() {
            return;
        }
        let wanted = self.wanted();
        for (_, t) in self
            .tracks
            .iter_mut()
            .enumerate()
            .filter(|(n, t)| t.last.is_there() && !wanted.contains(n))
        {
            (t.unkept, t.strayed) = (true, true);
            if t.announced == 0 {
                t.news = News::Perhaps;
            }
        }
    }

    fn server_clock(&self) -> u64 {
        self.server.clock()
    }

    async fn fetch_mailboxes(&mut self) -> Check {
        let list = self.server.mailboxes();
        let found = self
            .store
            .reconcile_mailboxes(self.account, list)
            .await
            .map_err(said)?;
        ensure!(
            found.missing.is_empty(),
            "mailboxes are missing: {:?}",
            found.missing
        );
        self.store
            .set_scopes(self.account, self.server.scopes())
            .await
            .map_err(said)?;
        Ok(())
    }

    fn scope(&mut self) -> SyncScope {
        let scopes = self.server.scopes();
        self.dice.pick(&scopes).unwrap()
    }

    async fn start_sync(&mut self, scope: &SyncScope) -> Check {
        let pass = self
            .store
            .begin_sync(self.account, scope)
            .await
            .map_err(said)?;
        let answer = self
            .server
            .sync(&scope.id, pass.state.as_ref(), &mut self.dice);
        self.start(scope, pass, answer, None).await
    }

    async fn start_backfill(&mut self, scope: &SyncScope) -> Check {
        let pass = self
            .store
            .begin_backfill(self.account, scope)
            .await
            .map_err(said)?;
        match self
            .server
            .backfill(&scope.id, pass.state.as_ref(), &mut self.dice)
        {
            Ok((batches, done)) => self.start(scope, pass, Ok(batches), Some(done)).await,
            Err(e) => self.start(scope, pass, Err(e), Some(false)).await,
        }
    }

    async fn start(
        &mut self,
        scope: &SyncScope,
        pass: Pass,
        answer: pr_types::Result<Vec<Batch>>,
        backfill: Option<bool>,
    ) -> Check {
        let what = if backfill.is_some() {
            "backfill"
        } else {
            "sync"
        };
        match answer {
            Ok(batches) => {
                let begun = self
                    .unfinished
                    .get(&scope.id)
                    .filter(|_| backfill.is_none());
                let clock = begun.copied().unwrap_or_else(|| self.server_clock());
                let first = if pass.state.is_none() {
                    " from nothing"
                } else {
                    ""
                };
                self.note(format!(
                    "{what} of {} begins{first}, {} batches",
                    scope.id,
                    batches.len()
                ));
                let more = backfill.is_none() && self.dice.often(10);
                self.run = Some(Run {
                    scope: scope.id.clone(),
                    pass,
                    batches: batches.into(),
                    clock,
                    backfill,
                    more,
                });
            }
            Err(e) if e.kind == ErrorKind::StateExpired => {
                self.note(format!("{what} of {}: its state has expired", scope.id));
                self.expire(&scope.id).await?;
            }
            Err(e) => return Err(said(e)),
        }
        Ok(())
    }

    async fn expire(&mut self, scope: &str) -> Check {
        self.store
            .reset_scope(self.account, scope)
            .await
            .map_err(said)?;
        self.synced.remove(scope);
        self.unfinished.remove(scope);
        self.not_news();
        Ok(())
    }

    /// Whatever has arrived meanwhile comes with everything else, so it is not known to be new.
    fn not_news(&mut self) {
        for t in self
            .tracks
            .iter_mut()
            .filter(|t| t.row.is_none() || t.found && t.announced == 0)
        {
            if t.news == News::Must {
                t.news = News::Perhaps;
            }
        }
    }

    /// One batch, or the end.
    async fn go_on(&mut self, mut run: Run) -> Check {
        let Some(batch) = run.batches.pop_front() else {
            let changes = match run.backfill {
                Some(done) => self.store.end_backfill(&run.pass, done).await,
                None => self.store.end_sync(&run.pass, run.more).await,
            };
            changes.map_err(said)?;
            if run.backfill.is_none() && run.more {
                self.unfinished.insert(run.scope.clone(), run.clock);
            } else if run.backfill.is_none() {
                self.unfinished.remove(&run.scope);
                self.synced.insert(run.scope.clone(), run.clock);
                self.known_once.insert(run.scope.clone());
            }
            let more = if run.more { ", but there is more" } else { "" };
            self.note(format!("{} is finished{more}", run.scope));
            return Ok(());
        };
        let what: Vec<String> = batch.changes.iter().map(tell).collect();
        let state = if batch.state.is_some() {
            " and the state"
        } else {
            ""
        };
        self.note(format!("{} brings {what:?}{state}", run.scope));
        let resets = batch
            .changes
            .iter()
            .any(|c| matches!(c, crate::Change::ResetMailbox { .. }));
        if resets && self.synced.remove(&run.scope).is_some() {
            self.not_news();
        }
        let applied = self
            .store
            .apply_batch(&run.pass, batch)
            .await
            .map_err(said)?;
        self.run = Some(run);
        if applied.unknown_mailboxes {
            self.note("there is an unknown mailbox");
        }
        if applied.new.is_empty() || self.dice.often(10) {
            // The program may end before the rules have run. They get another chance.
            return Ok(());
        }
        self.look("").await?;
        let fresh = self
            .store
            .arrivals(self.account, 1000)
            .await
            .map_err(said)?;
        let fresh: BTreeSet<MessageId> = fresh.into_iter().map(|a| a.message_id).collect();
        ensure!(
            applied.new.iter().all(|m| fresh.contains(m)),
            "{:?} are new, but only {fresh:?} are arrivals",
            applied.new
        );
        self.receive().await
    }

    /// The rules run for new mail.
    async fn receive(&mut self) -> Check {
        for a in self
            .store
            .arrivals(self.account, 1000)
            .await
            .map_err(said)?
        {
            let Some(line) = self.snap.lines.iter().find(|l| l.id == a.message_id.0) else {
                return Err(format!(
                    "{:?} has arrived, but nobody knows it",
                    a.message_id
                ));
            };
            let (n, before) = (line.letter, self.snap.clone());
            self.tracks[n].announced += 1;
            let mut actions = Vec::new();
            if self.dice.often(20) {
                let choice = [
                    Action::MarkRead,
                    Action::Star,
                    Action::Archive,
                    Action::Trash,
                    Action::Junk,
                ];
                actions.extend(self.dice.pick(&choice));
            }
            self.note(format!("letter {n} is new, rules want {actions:?}"));
            let settled = vec![Settled {
                message_id: a.message_id,
                actions,
            }];
            self.store
                .settle_arrivals(self.account, settled)
                .await
                .map_err(said)?;
            let after = self.read().await?;
            self.intend(&before, &after, &|l| l.letter == n)?;
            self.check(after)?;
        }
        let left = self
            .store
            .arrivals(self.account, 1000)
            .await
            .map_err(said)?;
        ensure!(left.is_empty(), "arrivals come back: {left:?}");
        Ok(())
    }

    /// Something that needs the network. Only one thing at a time does.
    async fn network(&mut self) -> Check {
        if let Some(run) = self.run.take() {
            if self.dice.often(7) {
                self.note(format!("the connection breaks during {}", run.scope));
                return Ok(());
            }
            return self.go_on(run).await;
        }
        let scope = self.scope();
        match self.dice.below(100) {
            0..=39 => self.start_sync(&scope).await,
            40..=49 => self.start_backfill(&scope).await,
            50..=54 => self.poll().await,
            _ => self.operate(None).await.map(|_| ()),
        }
    }

    /// Ask what has changed, and tell the store what has not.
    async fn poll(&mut self) -> Check {
        let asked_at = self.store.now();
        let status = self.store.scopes(self.account).await.map_err(said)?;
        let same = status
            .into_iter()
            .filter(|s| self.server.is_unchanged(&s.scope, s.state.as_ref()));
        let same: Vec<String> = same.map(|s| s.scope).collect();
        self.note(format!("nothing has changed in {same:?}"));
        self.store
            .scopes_unchanged(self.account, same, asked_at)
            .await
            .map(|_| ())
            .map_err(said)
    }

    /// Carry out the next change. Returns false if there is none.
    async fn operate(&mut self, fate: Option<Fate>) -> Check<bool> {
        let at_rest = self.at_rest().await?;
        let next = self
            .store
            .next_operation_except(self.account, self.resting.clone())
            .await
            .map_err(said)?;
        let Some(op) = next.operation else {
            if next.sync_first.is_empty() && !self.resting.is_empty() {
                self.note("what rested goes on");
                self.resting.clear();
                return Ok(true);
            }
            let Some(id) = self.dice.pick(&next.sync_first) else {
                return Ok(false);
            };
            let Some(Where::At(place)) = self.snap.boxes.get(&id.0).copied() else {
                return Err(format!(
                    "{id:?} should be synchronised, but the server does not have it"
                ));
            };
            let name = self.server.places[place].remote_id.clone();
            if self.server.off.contains(&place) {
                self.browse(place).await?;
                self.store.looked_into(id).await.map_err(said)?;
                return Ok(true);
            }
            let scope = self
                .server
                .scopes()
                .into_iter()
                .find(|s| s.mailboxes.contains(&name));
            let Some(scope) = scope else {
                return Err(format!("{name} is in no scope"));
            };
            if self.choosy && fate.is_none() && self.dice.often(20) {
                return self.give_up(id, &name).await;
            }
            self.note(format!("changes wait for a sync of {}", scope.id));
            self.start_sync(&scope).await?;
            return Ok(true);
        };
        ensure!(
            next.sync_first.is_empty(),
            "both an operation and {:?}",
            next.sync_first
        );
        let overtakes = op.message_ids().iter().any(|m| at_rest.contains(&m.0));
        ensure!(
            !overtakes,
            "a change overtakes an earlier one that rests: {}",
            tell_op(&op.remote())
        );
        let fate = fate.unwrap_or_else(|| match self.dice.below(100) {
            0..=54 => Fate::Works,
            55..=64 => Fate::Unheard,
            65..=74 => Fate::Lost,
            75..=79 => Fate::Refused,
            80..=90 => Fate::Partly,
            91..=95 => Fate::Crash,
            _ => Fate::CrashBefore,
        });
        let covered = self.covered_by(&op);
        let retry = if op.retry() { " again" } else { "" };
        self.note(format!(
            "operation{retry}: {} for {covered:?}, {fate:?}",
            tell_op(&op.remote())
        ));

        let unheard = [ErrorKind::Uncertain, ErrorKind::Timeout, ErrorKind::Network];
        let lost = [
            ErrorKind::Network,
            ErrorKind::RateLimited,
            ErrorKind::Auth,
            ErrorKind::Locked,
        ];
        let refusals = [
            ErrorKind::Permission,
            ErrorKind::Quota,
            ErrorKind::Unsupported,
            ErrorKind::Invalid,
        ];
        let answer = match fate {
            Fate::Lost => {
                let kind = self.dice.pick(&lost).unwrap();
                self.attempted(&op, &covered, kind);
                if self.choosy && self.dice.often(50) {
                    self.note("  it rests for a while");
                    self.resting.extend(op.ids());
                }
                self.store
                    .fail(op, &Error::new(kind, "lost"))
                    .await
                    .map_err(said)?
            }
            Fate::CrashBefore => {
                self.attempted(&op, &covered, ErrorKind::Network);
                drop(op);
                return self.maybe_crash().await.map(|()| true);
            }
            // What the first try has achieved is no reason to refuse the second one. But some servers
            // do, and then the store must not believe that nothing was done.
            Fate::Refused if !op.retry() || self.choosy => {
                let kind = self.dice.pick(&refusals).unwrap();
                self.store
                    .fail(op, &Error::new(kind, "refused"))
                    .await
                    .map_err(said)?
            }
            Fate::Works | Fate::Unheard | Fate::Partly | Fate::Crash | Fate::Refused => {
                if matches!(fate, Fate::Unheard | Fate::Crash) {
                    self.try_in_vain(&op);
                }
                let (dice, server) = (&mut self.dice, &mut self.server);
                let refuse = || {
                    let kinds = [
                        ErrorKind::Permission,
                        ErrorKind::Network,
                        ErrorKind::Invalid,
                        ErrorKind::Quota,
                    ];
                    let fails = fate == Fate::Refused || fate == Fate::Partly && dice.often(50);
                    fails.then(|| Error::new(dice.pick(&kinds).unwrap(), "failed"))
                };
                let result = server.apply(&op.remote(), op.retry(), refuse);
                ensure!(
                    server.complaints.is_empty(),
                    "the server complains: {:?}",
                    server.complaints
                );
                self.observe(true);
                if matches!(fate, Fate::Unheard | Fate::Crash) && covered.places {
                    // If it is not tried again, the next sync finds it somewhere else.
                    covered
                        .letters
                        .iter()
                        .for_each(|n| self.tracks[*n].may_be_lost = true);
                }
                match (fate, result) {
                    (Fate::Unheard, _) => {
                        self.unknown_since = self.server_clock();
                        let kind = self.dice.pick(&unheard).unwrap();
                        self.store
                            .fail(op, &Error::new(kind, "no answer"))
                            .await
                            .map_err(said)?
                    }
                    (Fate::Crash, _) => {
                        self.unknown_since = self.server_clock();
                        drop(op);
                        return self.maybe_crash().await.map(|()| true);
                    }
                    (_, Ok(outcome)) => {
                        // What others have changed about a message is told where it is now. Nobody has
                        // told it as long as the message was only in mailboxes that are not kept.
                        let unkept = covered.letters.iter().any(|n| self.tracks[*n].unkept);
                        if !is_exact(&outcome) || op.retry() || covered.places || unkept {
                            self.unknown_since = self.server_clock();
                        }
                        self.note(format!("  {}", tell_outcome(&outcome)));
                        self.not_there(&op, &outcome);
                        self.store.complete(op, outcome).await.map_err(said)?
                    }
                    (_, Err(e)) => {
                        self.note(format!("  {:?}", e.kind));
                        self.attempted(&op, &covered, e.kind);
                        self.store.fail(op, &e).await.map_err(said)?
                    }
                }
            }
        };
        let threads = self.told(&answer)?;
        let hit: BTreeSet<usize> = self
            .snap
            .lines
            .iter()
            .filter(|l| threads.contains(&l.thread))
            .map(|l| l.letter)
            .collect();
        self.refuse(&covered, &hit);
        Ok(true)
    }

    /// Conversations in which something was refused.
    fn told(&mut self, answer: &Answer) -> Check<BTreeSet<i64>> {
        for r in &answer.refused {
            self.note(format!(
                "  refused in {:?}: {:?}, {:?}",
                r.thread_ids, r.action, r.error.kind
            ));
            ensure!(r.action.is_some(), "refused without saying what");
            ensure!(!r.thread_ids.is_empty(), "refused, but nothing is affected");
        }
        Ok(answer
            .refused
            .iter()
            .flat_map(|r| &r.thread_ids)
            .map(|t| t.0)
            .collect())
    }

    /// Messages with a change that rests.
    async fn at_rest(&self) -> Check<BTreeSet<i64>> {
        let resting = serde_json::to_string(&self.resting).map_err(|e| e.to_string())?;
        let read = move |c: &rusqlite::Connection| {
            let sql = "SELECT /* test */ message_id FROM op
                       WHERE message_id <> 0 AND id IN (SELECT value FROM json_each(?1))";
            Ok(c.prepare(sql)?
                .query_map([resting], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        };
        self.store.read(Lane::Normal, read).await.map_err(said)
    }

    /// The server has not let the engine read a mailbox for a while, so nobody knows what has become of
    /// messages in it.
    async fn give_up(&mut self, id: MailboxId, name: &str) -> Check<bool> {
        let older = self.dice.often(30);
        self.note(format!(
            "{name} cannot be read{}",
            if older {
                ", as far as older mail is concerned"
            } else {
                ""
            }
        ));
        let error = Error::new(ErrorKind::Permission, "this cannot be read");
        let answer = self
            .store
            .give_up_waiting(self.account, vec![id], older, &error)
            .await
            .map_err(said)?;
        let threads = self.told(&answer)?;
        for l in self
            .snap
            .lines
            .iter()
            .filter(|l| threads.contains(&l.thread) && !l.queued.is_empty())
        {
            let t = &mut self.tracks[l.letter];
            t.excuse();
            t.flags
                .iter_mut()
                .flat_map(|c| &mut c.wish)
                .for_each(|w| w.refused = true);
        }
        Ok(true)
    }

    /// Nothing has happened, but after an error of this kind the store cannot be sure of that.
    fn attempted(&mut self, op: &Operation, covered: &Covered, kind: ErrorKind) {
        if covered.places && kind == ErrorKind::Network {
            self.try_in_vain(op);
            covered
                .letters
                .iter()
                .for_each(|n| self.tracks[*n].tried = true);
        }
    }

    /// What is not where it was counts as moved if we have tried that before, and as deleted if that
    /// is what we want. Somebody else may have moved it nevertheless.
    fn not_there(&mut self, op: &Operation, outcome: &OpOutcome) {
        let refs = match op.remote() {
            RemoteOp::Move { refs, .. } | RemoteOp::Delete { refs } => refs,
            RemoteOp::DeleteDrafts { drafts, .. } => drafts.into_iter().map(|(r, _)| r).collect(),
            _ => return,
        };
        for (id, r) in op.message_ids().into_iter().zip(&refs) {
            let failed = outcome
                .failed
                .iter()
                .any(|(f, e)| f == r && e.kind == ErrorKind::Network);
            if failed && let Some(l) = self.snap.lines.iter().find(|l| l.id == id.0) {
                self.tracks[l.letter].tried = true;
            }
        }
        for (id, _) in op
            .message_ids()
            .into_iter()
            .zip(refs)
            .filter(|(_, r)| outcome.missing.contains(r))
        {
            let Some(n) = self
                .snap
                .lines
                .iter()
                .find(|l| l.id == id.0)
                .map(|l| l.letter)
            else {
                continue;
            };
            match op.kind() {
                OperationKind::Delete if op.retry() => self.tracks[n].forgotten = true,
                OperationKind::Move if !op.retry() => {}
                OperationKind::Move | OperationKind::Delete => self.tracks[n].excuse(),
                _ => {}
            }
        }
    }

    /// Some of the letters are not where the store thinks, and it will not hear that.
    fn try_in_vain(&mut self, op: &Operation) {
        let there = self.server.letters_of(&op.remote());
        for (id, _) in op
            .message_ids()
            .into_iter()
            .zip(there)
            .filter(|(_, (_, letter))| letter.is_none())
        {
            let Some(n) = self
                .snap
                .lines
                .iter()
                .find(|l| l.id == id.0)
                .map(|l| l.letter)
            else {
                continue;
            };
            match op.kind() {
                OperationKind::Move => self.tracks[n].vain = true,
                OperationKind::Delete => self.tracks[n].forgotten = true,
                _ => {}
            }
        }
    }

    /// Letters and values that an operation is about.
    fn covered_by(&self, op: &Operation) -> Covered {
        let ids: BTreeSet<i64> = op.message_ids().into_iter().map(|m| m.0).collect();
        let lines = self.snap.lines.iter().filter(|l| ids.contains(&l.id));
        let mut c = Covered {
            letters: lines.map(|l| l.letter).collect(),
            ..Covered::default()
        };
        let place = |id: &String| self.server.place(id).map(Where::At);
        match op.remote() {
            RemoteOp::SetFlags { add, remove, .. } => c.flags = add | remove,
            RemoteOp::SetLabels { add, remove, .. } => {
                c.labels = add.iter().chain(&remove).filter_map(place).collect()
            }
            RemoteOp::Move { .. } | RemoteOp::Delete { .. } | RemoteOp::DeleteDrafts { .. } => {
                c.places = true
            }
            _ => {}
        }
        c.creation = op.kind() == OperationKind::CreateMailbox;
        c
    }

    /// The user has heard that something has not worked.
    fn refuse(&mut self, c: &Covered, hit: &BTreeSet<usize>) {
        for n in hit {
            if !c.creation && !c.letters.contains(n) {
                continue;
            }
            let t = &mut self.tracks[*n];
            let refuse = |w: &mut Option<Wish<bool>>| w.iter_mut().for_each(|w| w.refused = true);
            for (bit, cell) in BITS.iter().zip(&mut t.flags) {
                if c.flags.contains(*bit) {
                    refuse(&mut cell.wish);
                }
            }
            for (l, cell) in &mut t.labels {
                if c.creation || c.places || c.labels.contains(l) {
                    refuse(&mut cell.wish);
                }
            }
            if c.creation || c.places {
                t.folder.wish.iter_mut().for_each(|w| w.refused = true);
            }
        }
    }

    /// Mailboxes of a kind that the user could choose, by local id.
    fn offered(&self, kind: MailboxKind) -> Vec<MailboxId> {
        let fits = |w: &Where| matches!(w, Where::At(p) if self.server.places[*p].kind == kind);
        self.snap
            .boxes
            .iter()
            .filter(|(_, w)| fits(w))
            .map(|(id, _)| MailboxId(*id))
            .collect()
    }

    async fn click(&mut self) -> Check {
        let shown: Vec<Line> = self
            .snap
            .lines
            .iter()
            .filter(|l| l.look.is_there())
            .cloned()
            .collect();
        let Some(first) = self.dice.pick(&shown) else {
            return Ok(());
        };
        let action = self.any_action();
        // What the user is looking at.
        let at: Vec<i64> = first.at.iter().copied().collect();
        let mailbox = self.dice.pick(&at).map(|id| View::Mailbox {
            mailbox_id: MailboxId(id),
        });
        let view = match (self.dice.below(3), &mailbox) {
            (0, _) | (_, None) => None,
            (1, _) if self.snap.is_in(&first.look, MailboxRole::Inbox) => Some(View::Role {
                role: MailboxRole::Inbox,
                account_id: None,
                category: None,
            }),
            _ => mailbox,
        };
        let mut threads = BTreeSet::from([first.thread]);
        while self.dice.often(25) {
            threads.extend(self.dice.pick(&shown).map(|l| l.thread));
        }
        let before = self.snap.clone();
        let up_to = before.lines.iter().map(|l| l.id).max().unwrap_or(0);
        let target = match (self.dice.below(10), view) {
            (0 | 1, _) => {
                threads = BTreeSet::from([first.thread]);
                Target::Messages {
                    ids: vec![MessageId(first.id)],
                }
            }
            (2, Some(view)) => {
                threads = self.threads_in(&view);
                Target::Everything {
                    view,
                    up_to: MessageId(up_to),
                }
            }
            (_, view) => Target::Threads {
                ids: threads.iter().map(|t| ThreadId(*t)).collect(),
                view,
            },
        };
        self.note(format!("user: {action:?} for {target:?}"));
        let acted = match self.store.act(target.clone(), action.clone()).await {
            Ok(a) => a,
            Err(e) if e.kind == ErrorKind::Unsupported => {
                self.note("  which is not possible");
                let after = self.read().await?;
                return self.intend(&before, &after, &|_| false);
            }
            Err(e) => return Err(said(e)),
        };
        let after = self.read().await?;
        self.intend(&before, &after, &|l| threads.contains(&l.thread))?;
        self.expect(&before, &after, &threads, &target, &action)?;
        let changed = self.differences(&before, &after);
        let decided = before
            .threads
            .iter()
            .any(|(t, d)| after.threads.get(t).is_some_and(|a| a != d));
        if acted.count == 0 {
            ensure!(
                changed.is_empty() && !decided,
                "something has changed, but the store does not know what"
            );
        }
        if let Some(id) = acted.undo {
            let unclear = (0..self.tracks.len())
                .filter(|n| before.shown(*n).len() > 1)
                .collect();
            self.deeds.push(Deed {
                id,
                at: self.store.now(),
                changed,
                unclear,
            });
        }
        for t in &threads {
            for l in before.lines.iter().filter(|l| l.thread == *t) {
                match action {
                    Action::Mute => {
                        self.tracks[l.letter].muted = after.threads.get(t).is_some_and(|d| d.muted)
                    }
                    Action::Unmute => self.tracks[l.letter].muted = false,
                    _ => {}
                }
            }
        }
        self.check(after)
    }

    fn any_action(&mut self) -> Action {
        use Action as A;
        let folders = self.offered(MailboxKind::Folder);
        let labels = self.offered(MailboxKind::Label);
        let any: Vec<MailboxId> = folders.iter().chain(&labels).copied().collect();
        let mailbox = |dice: &mut Dice, of: &[MailboxId]| dice.pick(of).unwrap_or(MailboxId(1));
        match self.dice.below(21) {
            0 | 1 => A::Archive,
            2 => A::MoveToInbox,
            3 | 4 => A::Trash,
            5 => A::DeleteForever,
            6 => A::Junk,
            7 => A::NotJunk,
            8 => A::MarkRead,
            9 => A::MarkUnread,
            10 => A::Star,
            11 => A::Unstar,
            12 => A::Important,
            13 => A::NotImportant,
            14 | 15 => A::Move {
                mailbox_id: mailbox(&mut self.dice, &any),
            },
            16 => A::AddLabel {
                mailbox_id: mailbox(&mut self.dice, &labels),
            },
            17 => A::RemoveLabel {
                mailbox_id: mailbox(&mut self.dice, &labels),
            },
            18 => A::Mute,
            19 => A::Unmute,
            _ => match self.dice.below(3) {
                0 => A::Unsnooze,
                _ => A::Snooze {
                    until: self.store.now() + 60 + self.dice.below(3 * DAY as usize) as i64,
                },
            },
        }
    }

    /// Conversations that a list has to show.
    fn threads_in(&self, view: &View) -> BTreeSet<i64> {
        // What was thrown away is shown there and nowhere else.
        let bins = self.snap.bins();
        let of = |id: i64| {
            let place = self.snap.boxes.get(&id);
            let bin = place.is_some_and(|w| bins.contains(w));
            let inbox = place.is_some_and(|w| self.snap.role(MailboxRole::Inbox) == Some(*w));
            let later = |l: &Line| {
                self.snap
                    .threads
                    .get(&l.thread)
                    .is_some_and(|d| d.snoozed_until.is_some())
            };
            let shown = |l: &&Line| {
                l.at.contains(&id)
                    && (bin || !bins.iter().any(|b| l.look.is_in(*b)))
                    && !(inbox && later(l))
            };
            self.snap
                .lines
                .iter()
                .filter(shown)
                .map(|l| l.thread)
                .collect()
        };
        match view {
            View::Mailbox { mailbox_id } => of(mailbox_id.0),
            View::Role { role, .. } => {
                let Some(place) = self.snap.role(*role) else {
                    return BTreeSet::new();
                };
                let id = self
                    .snap
                    .boxes
                    .iter()
                    .find(|(_, w)| **w == place)
                    .map(|(id, _)| *id);
                id.map(of).unwrap_or_default()
            }
            _ => BTreeSet::new(),
        }
    }

    /// Letters that look different, if they have one row only.
    fn differences(&self, before: &Snap, after: &Snap) -> Vec<(usize, Look, Look)> {
        let mut out = Vec::new();
        for n in 0..self.tracks.len() {
            if let [b] = before.shown(n)[..]
                && let Some(a) = after.lines.iter().find(|l| l.id == b.id)
                && a.look != b.look
            {
                out.push((n, b.look.clone(), a.look.clone()));
            }
        }
        out
    }

    /// The user has done something. What is different now is what the user wants. Nothing else may
    /// have changed than what `meant` says.
    fn intend(&mut self, before: &Snap, after: &Snap, meant: &dyn Fn(&Line) -> bool) -> Check {
        if self.copies {
            return Ok(());
        }
        let known = self.server.style.known;
        let bins = after.bins();
        // Keywords stay on a message that is moved.
        let moves_labels = matches!(self.server.style.kind, Kind::Google | Kind::Sets);
        self.adopt(after);
        for (n, t) in self.tracks.iter_mut().enumerate() {
            let rows: Vec<(&Line, &Line)> = before
                .lines
                .iter()
                .filter(|l| l.letter == n)
                .filter_map(|b| after.lines.iter().find(|a| a.id == b.id).map(|a| (b, a)))
                .filter(|(b, a)| a.look != b.look)
                .collect();
            let Some((b, a)) = rows.first() else { continue };
            for (b, a) in &rows {
                ensure!(
                    meant(b),
                    "letter {n} was not meant, but went from {:?} to {:?}",
                    b.look,
                    a.look
                );
            }
            if t.found && t.news == News::Must {
                // What the user has dealt with already is no news.
                t.news = News::Perhaps;
            }
            let several = before.shown(n).len() > 1;
            // Labels of something that is nowhere mean nothing.
            let there = a.look.is_there() && b.look.is_there();
            for (i, bit) in BITS.iter().enumerate() {
                let (was, is) = (b.look.flags.contains(*bit), a.look.flags.contains(*bit));
                if several
                    && rows
                        .iter()
                        .any(|(b, a)| (a.look.flags ^ b.look.flags).contains(*bit))
                {
                    t.flags[i].free = true;
                } else if was != is && !known.contains(*bit) {
                    // Only we know it.
                    t.flags[i] = Cell::new(is);
                } else if was != is {
                    let queued = a.queued.flags.contains(*bit);
                    let on_server = t.last.flags.contains(*bit);
                    t.flags[i]
                        .want(is, queued, on_server)
                        .map_err(|e| format!("letter {n}, {bit:?}: {e}"))?;
                }
            }
            if several {
                if rows.iter().any(|(b, a)| a.look.places() != b.look.places()) {
                    t.free_places();
                }
                continue;
            }
            if a.look.folder != b.look.folder {
                let on_server = t.last.folder;
                t.folder
                    .want(a.look.folder, a.queued.folder, on_server)
                    .map_err(|e| format!("letter {n}, folder: {e}"))?;
                // Others have taken it out of the trash before it was to be deleted.
                let rescued = t.last.is_there() && !bins.iter().any(|b| t.last.is_in(*b));
                if let Some(w) = t.folder.wish.as_mut().filter(|w| w.value == Where::Nowhere) {
                    w.refused |= rescued;
                    // In which mailbox it was to be before does not matter any more, even then.
                    t.labels
                        .values_mut()
                        .for_each(|c| (c.server, c.wish) = (c.belief(), None));
                }
            }
            if there {
                for l in a.look.labels.symmetric_difference(&b.look.labels) {
                    let (is, on_server) = (a.look.labels.contains(l), t.last.labels.contains(l));
                    let queued = a.queued.labels.contains(l) || moves_labels && a.queued.folder;
                    t.label(*l)
                        .want(is, queued, on_server)
                        .map_err(|e| format!("letter {n}, {l:?}: {e}"))?;
                }
            }
            if b.queued.folder && !a.queued.folder {
                // The labels that the move would have taken off stay.
                for (l, cell) in &mut t.labels {
                    if !a.queued.labels.contains(l) && cell.wish.is_some() {
                        (cell.server, cell.wish) = (cell.belief(), None);
                    }
                }
            }
            if a.queued.folder && b.queued.folder && there {
                // There is another way out of the trash now, on which the server keeps the labels or not.
                for l in b
                    .queued
                    .labels
                    .iter()
                    .filter(|l| a.look.labels.contains(l) && !a.queued.labels.contains(l))
                {
                    t.label(*l).free = true;
                }
            }
            if a.queued.folder
                && self.server.style.kind == Kind::Google
                && a.look.folder != b.look.folder
            {
                // The move takes all labels off, so the ones that are to stay have to be put on again.
                for l in a
                    .look
                    .labels
                    .iter()
                    .filter(|l| b.look.labels.contains(l) && a.queued.labels.contains(l))
                {
                    let on_server = t.last.labels.contains(l);
                    t.label(*l).want(true, true, on_server)?;
                }
                // The same goes for those that others have put on since. What becomes of them on the
                // way out of the trash is up to the server.
                let others: Vec<Where> = t
                    .labels
                    .keys()
                    .copied()
                    .filter(|l| !a.look.labels.contains(l))
                    .collect();
                for l in others {
                    let on_server = t.last.labels.contains(&l);
                    if bins.contains(&a.look.folder) {
                        t.label(l).want(false, true, on_server)?;
                    } else {
                        t.label(l).free = true;
                    }
                }
            }
        }
        Ok(())
    }

    /// What an action has to achieve, whatever the circumstances.
    fn expect(
        &self,
        before: &Snap,
        after: &Snap,
        threads: &BTreeSet<i64>,
        target: &Target,
        action: &Action,
    ) -> Check {
        use MailboxRole::{Archive, Drafts, Inbox, Junk, Trash};
        let Target::Threads { view, .. } = target else {
            return Ok(());
        };
        if self.copies {
            return Ok(());
        }
        let bin = |look: &Look| after.is_in(look, Trash) || after.is_in(look, Junk);
        for t in threads {
            let all: Vec<&Line> = before
                .lines
                .iter()
                .filter(|l| l.thread == *t && l.look.is_there())
                .collect();
            let in_bin = view.as_ref().is_some_and(|v| {
                let View::Mailbox { mailbox_id } = v else {
                    return false;
                };
                before
                    .boxes
                    .get(&mailbox_id.0)
                    .is_some_and(|w| [Trash, Junk].iter().any(|r| before.role(*r) == Some(*w)))
            });
            if all.is_empty() || in_bin {
                continue;
            }
            let live: Vec<&Line> = all.iter().copied().filter(|l| !bin(&l.look)).collect();
            let meant = if live.is_empty() { all } else { live };
            let now: Vec<(&Line, &Look)> = meant
                .iter()
                .filter_map(|b| {
                    after
                        .lines
                        .iter()
                        .find(|a| a.id == b.id)
                        .map(|a| (*b, &a.look))
                })
                .collect();
            let every = |f: &dyn Fn(&Look) -> bool| now.iter().all(|(_, l)| f(l));
            let some = |f: &dyn Fn(&Look) -> bool| now.iter().any(|(_, l)| f(l));
            let (seen, starred) = (
                |l: &Look| l.flags.contains(Flags::SEEN),
                |l: &Look| l.flags.contains(Flags::FLAGGED),
            );
            let important = |l: &Look| l.flags.contains(Flags::IMPORTANT);
            let at = |id: &MailboxId| self.snap.boxes.get(&id.0).copied();
            let is_draft = |l: &Look| after.is_in(l, Drafts);
            let fine = match action {
                Action::MarkRead => every(&seen),
                Action::MarkUnread => some(&|l| !seen(l)),
                Action::Star => some(&starred),
                Action::Unstar => every(&|l| !starred(l)),
                Action::Important => some(&important),
                Action::NotImportant => every(&|l| !important(l)),
                Action::Mute => every(&|l| !after.is_in(l, Inbox)),
                Action::Archive if view.is_none() => every(&|l| !after.is_in(l, Inbox)),
                Action::MoveToInbox => some(&|l| after.is_in(l, Inbox)),
                Action::Trash if view.is_none() => {
                    let only_drafts = meant.iter().all(|l| is_draft(&l.look));
                    now.iter()
                        .all(|(b, l)| after.is_in(l, Trash) || is_draft(&b.look) && !only_drafts)
                }
                Action::DeleteForever => {
                    let left = after
                        .lines
                        .iter()
                        .filter(|l| l.thread == *t && l.look.is_there());
                    left.filter(|l| bin(&l.look)).count() == 0
                }
                Action::Move { mailbox_id } => {
                    at(mailbox_id).is_some_and(|w| some(&|l| l.is_in(w)))
                }
                // The user's own messages are not junk, and do not belong into the inbox.
                Action::AddLabel { mailbox_id } if at(mailbox_id) == after.role(Junk) => {
                    some(&|l| after.is_in(l, Junk))
                }
                Action::AddLabel { mailbox_id } if at(mailbox_id) == after.role(Inbox) => {
                    some(&|l| after.is_in(l, Inbox))
                }
                // In a list only what is shown there is thrown away.
                Action::AddLabel { mailbox_id }
                    if at(mailbox_id) == after.role(Trash) && view.is_some() =>
                {
                    some(&|l| after.is_in(l, Trash))
                }
                Action::AddLabel { mailbox_id } => at(mailbox_id)
                    .is_some_and(|w| now.iter().all(|(b, l)| l.is_in(w) || is_draft(&b.look))),
                // What is nowhere else is in the archive.
                Action::RemoveLabel { mailbox_id } => at(mailbox_id).is_some_and(|w| {
                    every(&|l| !l.is_in(w) || after.role(Archive) == Some(w) && l.labels.len() == 1)
                }),
                Action::Unmute => after.threads.get(t).is_none_or(|d| !d.muted),
                Action::Snooze { until } => after
                    .threads
                    .get(t)
                    .is_none_or(|d| d.snoozed_until == Some(*until)),
                _ => true,
            };
            ensure!(
                fine,
                "{action:?} has not done its work in conversation {t}: {now:?}"
            );
        }
        Ok(())
    }

    /// Take an action back.
    async fn take_back(&mut self) -> Check {
        // Later than that nobody can.
        let now = self.store.now();
        self.deeds.retain(|d| now - d.at < 7 * DAY);
        if self.deeds.is_empty() {
            return Ok(());
        }
        // Usually the last one.
        let n = if self.dice.often(70) {
            self.deeds.len() - 1
        } else {
            self.dice.below(self.deeds.len())
        };
        let deed = self.deeds.remove(n);
        self.note(format!(
            "user: takes back {:?}, which had changed {:?}",
            deed.id, deed.changed
        ));
        let before = self.snap.clone();
        self.store.undo(deed.id).await.map_err(said)?;
        let after = self.read().await?;
        let meant: BTreeSet<usize> = deed
            .changed
            .iter()
            .map(|(n, ..)| *n)
            .chain(deed.unclear)
            .collect();
        self.intend(&before, &after, &|l| {
            meant.contains(&l.letter) || before.shown(l.letter).len() != 1
        })?;
        for (n, ..) in &deed.changed {
            if before.shown(*n).is_empty() {
                // Nobody knows where it is, but what was not sent yet is forgotten.
                self.tracks[*n].excuse();
            }
        }
        for (n, was, became) in deed.changed.iter().filter(|_| !self.copies) {
            let [now] = before.shown(*n)[..] else {
                continue;
            };
            let Some(then) = after.lines.iter().find(|l| l.id == now.id) else {
                continue;
            };
            for bit in BITS {
                let should = if was.flags.contains(bit) != became.flags.contains(bit) {
                    was
                } else {
                    &now.look
                };
                ensure!(
                    then.look.flags.contains(bit) == should.flags.contains(bit),
                    "{bit:?} of letter {n} is not as before: {was:?}, {became:?}, {:?}, {:?}",
                    now.look,
                    then.look
                );
            }
            // The mailbox it was to go to could not be created after all.
            let refused =
                |w: &Where| matches!(w, Where::Planned(id) if !before.boxes.contains_key(id));
            let possible = !refused(&was.folder) && !was.labels.iter().any(refused);
            if possible && now.look.places() == became.places() && was.places() != became.places() {
                ensure!(
                    then.look.places() == was.places(),
                    "letter {n} is not back: {was:?}, {became:?}, {:?}",
                    then.look
                );
            }
        }
        for l in &before.lines {
            let muted = after.threads.get(&l.thread).is_some_and(|d| d.muted);
            if before.threads.get(&l.thread).is_some_and(|d| d.muted) != muted {
                self.tracks[l.letter].muted = muted;
            }
        }
        self.check(after)
    }

    /// Time passes, and snoozed conversations come back.
    async fn wake(&mut self) -> Check {
        let Some(at) = self.store.next_wakeup().await.map_err(said)? else {
            return Ok(());
        };
        self.pass_time((at - self.store.now()).max(0));
        self.note("snoozed conversations come back");
        let before = self.snap.clone();
        let (woken, _) = self.store.wake(at).await.map_err(said)?;
        let after = self.read().await?;
        let due: BTreeSet<i64> = before
            .threads
            .iter()
            .filter(|(_, d)| d.snoozed_until.is_some_and(|t| t <= at))
            .map(|(t, _)| *t)
            .collect();
        self.intend(&before, &after, &|l| due.contains(&l.thread))?;
        for w in woken {
            let lines: Vec<&Line> = after
                .lines
                .iter()
                .filter(|l| l.thread == w.thread_id.0)
                .collect();
            ensure!(
                lines
                    .iter()
                    .any(|l| after.is_in(&l.look, MailboxRole::Inbox)),
                "{w:?} is not in the inbox"
            );
            ensure!(
                lines.iter().any(|l| !l.look.flags.contains(Flags::SEEN)),
                "{w:?} does not look new"
            );
        }
        ensure!(
            self.store
                .next_wakeup()
                .await
                .map_err(said)?
                .is_none_or(|t| t > at),
            "it is still snoozed"
        );
        self.check(after)
    }

    fn pass_time(&mut self, seconds: i64) {
        self.store.advance_clock(seconds);
        self.ahead += seconds;
        for t in self
            .tracks
            .iter_mut()
            .filter(|t| t.row.is_some() && t.announced == 0 && t.news == News::Must)
        {
            t.unheard += seconds;
            if t.unheard >= DAY {
                t.news = News::Perhaps;
            }
        }
    }

    /// The program ends, one way or another, and starts again.
    async fn restart(&mut self, clean: bool) -> Check {
        self.note(if clean { "restart" } else { "crash" });
        self.run = None;
        self.resting.clear();
        let old = self.dir.path().join(format!("store{}", self.place));
        if clean {
            self.store.close().await.map_err(said)?;
        } else {
            // What a killed program leaves is what has been written so far.
            self.place += 1;
            let new = self.dir.path().join(format!("store{}", self.place));
            copy(&old, &new).map_err(|e| format!("cannot copy the store: {e}"))?;
        }
        let new = self.dir.path().join(format!("store{}", self.place));
        self.store = Store::open_with(new, keys(), false).await.map_err(said)?;
        if !clean {
            let _ = std::fs::remove_dir_all(old);
        }
        self.store.advance_clock(self.ahead);
        while self.store.catch_up().await.map_err(said)?.is_some() {}
        self.look("").await?;
        self.receive().await
    }

    async fn maybe_crash(&mut self) -> Check {
        // Without a crash, nobody answers, and the store has to notice.
        if self.dice.often(60) {
            self.restart(false).await
        } else {
            Ok(())
        }
    }

    /// Something happens.
    pub async fn step(&mut self) -> Check {
        let seconds = self.dice.below(3) as i64;
        self.pass_time(seconds);
        if self.choosy {
            match self.dice.below(100) {
                0..=4 => {
                    self.choose_mailbox().await?;
                    return self.look("mailboxes").await;
                }
                5..=7 => {
                    let off: Vec<usize> = self.server.off.iter().copied().collect();
                    if let Some(place) = self.dice.pick(&off) {
                        self.browse(place).await?;
                        return self.look("network").await;
                    }
                }
                _ => {}
            }
        }
        let what = match self.dice.below(100) {
            0..=49 => {
                self.network().await?;
                "network"
            }
            50..=69 => {
                self.click().await?;
                "click"
            }
            70..=76 => {
                self.take_back().await?;
                "undo"
            }
            77..=93 => {
                self.others();
                "others"
            }
            94 => {
                let clean = self.dice.often(50);
                self.restart(clean).await?;
                "restart"
            }
            95 => {
                self.wake().await?;
                "wake"
            }
            96 => {
                let seconds = self.dice.below(2 * DAY as usize) as i64;
                self.pass_time(seconds);
                self.note(format!("{seconds} seconds pass"));
                "time"
            }
            97 | 98 => {
                self.note("tidy");
                while self
                    .store
                    .tidy(std::time::Duration::from_secs(5))
                    .await
                    .map_err(said)?
                {}
                "tidy"
            }
            _ => {
                self.note("the list of mailboxes is fetched");
                self.fetch_mailboxes().await?;
                "mailboxes"
            }
        };
        self.look(what).await
    }

    /// The user wants the mail of a mailbox on the device, or does not want it any more.
    async fn choose_mailbox(&mut self) -> Check {
        let inbox = self.server.with_role(MailboxRole::Inbox);
        let places = self.snap.boxes.iter().filter_map(|(id, w)| match w {
            Where::At(p) if Some(*p) != inbox => Some((MailboxId(*id), *p)),
            _ => None,
        });
        let Some((id, place)) = self.dice.pick(&places.collect::<Vec<_>>()) else {
            return Ok(());
        };
        let synced = self.server.off.remove(&place);
        if !synced {
            self.server.off.insert(place);
        }
        let name = self.server.places[place].remote_id.clone();
        self.note(format!(
            "user: {name} is {}",
            if synced {
                "to be kept again"
            } else {
                "not to be kept any more"
            }
        ));
        let settings = MailboxSettings {
            synced: Some(synced),
            ..MailboxSettings::default()
        };
        self.store
            .set_mailbox_settings(id, settings)
            .await
            .map_err(said)?;
        self.note_strays();
        if self.dice.often(50) {
            // Otherwise the answer to what was asked before comes in now.
            self.run = None;
        }
        if self.dice.often(15) {
            self.restart(false).await?;
        }
        let scopes = self.server.scopes();
        self.store
            .set_scopes(self.account, scopes.clone())
            .await
            .map_err(said)?;
        let again = |s: &SyncScope| synced && s.mailboxes.contains(&name);
        for known in [&mut self.synced, &mut self.unfinished] {
            known.retain(|id, _| scopes.iter().any(|s| s.id == *id && !again(s)));
        }
        if synced && self.server.style.multi() {
            self.not_news();
        }
        Ok(())
    }

    /// The user looks into a mailbox that is not kept.
    async fn browse(&mut self, place: usize) -> Check {
        let here = self
            .server
            .mails
            .values()
            .filter(|m| m.places().contains(&place));
        let mut found = Vec::new();
        for m in here {
            found.push(self.server.describe(m));
            self.tracks[m.letter].found = true;
        }
        self.note(format!(
            "{} messages are found in {}",
            found.len(),
            self.server.places[place].remote_id
        ));
        let refs = found.iter().map(|m| m.r#ref.clone()).collect();
        let look = self
            .store
            .begin_look(self.account, refs)
            .await
            .map_err(said)?;
        self.store.add_found(&look, found).await.map_err(said)?;
        Ok(())
    }

    /// Read the store and check it.
    async fn look(&mut self, what: &str) -> Check {
        if matches!(what, "others" | "time") {
            // Nobody has told the store.
            return self.check(self.snap.clone());
        }
        let now = self.read().await?;
        if matches!(
            what,
            "network" | "others" | "tidy" | "restart" | "mailboxes" | "time"
        ) {
            self.compare_decisions(&now)?;
        }
        self.check(now)
    }

    async fn read(&self) -> Check<Snap> {
        type Raw = (
            i64,
            BTreeSet<String>,
            Vec<RawLine>,
            Vec<(i64, i64, i64, String, String)>,
            Vec<(i64, String, i64, Option<i64>)>,
            Vec<(i64, Decisions)>,
            Vec<String>,
        );
        struct RawLine {
            id: i64,
            text: String,
            thread: i64,
            flags: i64,
            at: String,
            address: Option<String>,
        }
        // The connection that writes has the pages at hand, which makes this much faster.
        let (waiting, incomplete, lines, ops, boxes, threads, wrong): Raw = self
            .store
            .write(Lane::Normal, Commit::Grouped, |w| {
                let c = w.conn;
                let lines = c
                    .prepare_cached(
                        "SELECT /* test */ id, snippet, thread_id, flags,
                           (SELECT json_group_array(mailbox_id) FROM message_mailbox WHERE message_id = m.id AND state & 2),
                           ifnull(remote_id, box_id || '/' || uid)
                         FROM message m ORDER BY id",
                    )?
                    .query_map([], |r| {
                        Ok(RawLine {
                            id: r.get(0)?,
                            text: r.get(1)?,
                            thread: r.get(2)?,
                            flags: r.get(3)?,
                            at: r.get(4)?,
                            address: r.get(5)?,
                        })
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                let ops = c
                    .prepare_cached("SELECT /* test */ message_id, kind, add_flags | del_flags, add_boxes, del_boxes FROM op")?
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))?
                    .collect::<rusqlite::Result<_>>()?;
                let boxes = c
                    .prepare_cached("SELECT id, remote_id, home, role FROM mailbox")?
                    .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
                    .collect::<rusqlite::Result<_>>()?;
                let threads = c
                    .prepare_cached("SELECT /* test */ id, muted, snoozed_until, returned_at, chosen_category FROM thread")?
                    .query_map([], |r| {
                        let (muted, snoozed_until, returned_at) = (r.get(1)?, r.get(2)?, r.get(3)?);
                        Ok((r.get(0)?, Decisions { muted, snoozed_until, returned_at, category: r.get(4)? }))
                    })?
                    .collect::<rusqlite::Result<_>>()?;
                // Changes to lost messages wait with them.
                let waiting = "SELECT count(*) FROM op LEFT JOIN message m ON m.id = message_id WHERE m.gone_at IS NULL";
                let waiting = c.prepare_cached(waiting)?.query_row([], |r| r.get(0))?;
                let incomplete = c
                    .prepare_cached("SELECT scope FROM sync_scope WHERE complete = 0")?
                    .query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                let wrong = crate::checkup::inconsistencies(c)?;
                Ok((waiting, incomplete, lines, ops, boxes, threads, wrong))
            })
            .await
            .map_err(said)?;
        ensure!(wrong.is_empty(), "the store contradicts itself: {wrong:?}");
        let threads = threads.into_iter().collect();
        let mut snap = Snap {
            threads,
            queued: waiting,
            incomplete,
            ..Snap::default()
        };
        for (id, remote_id, home, role) in boxes {
            let place = self
                .server
                .places
                .iter()
                .position(|p| p.remote_id == remote_id);
            let place = match (home, place) {
                (0, Some(p)) => Where::At(p),
                (1, _) => Where::Planned(id),
                _ => return Err(format!("mailbox {id} ({remote_id}) is not on the server")),
            };
            snap.boxes.insert(id, place);
            if let Some(role) = role {
                let twice = snap.roles.insert(role, place);
                ensure!(
                    twice.is_none(),
                    "{twice:?} and {place:?} have the same role"
                );
            }
        }
        for (role, place) in &self.snap.roles {
            let refused = matches!(place, Where::Planned(id) if !snap.boxes.contains_key(id));
            ensure!(
                refused || snap.roles.contains_key(role),
                "nothing has the role {role} any more"
            );
        }
        let mut queued: BTreeMap<i64, Queued> = BTreeMap::new();
        for (message, kind, flags, add, del) in ops {
            let q = queued.entry(message).or_default();
            q.flags |= Flags::from_bits_truncate(flags as u32);
            q.folder |= kind == 3 || kind == 4;
            for json in [add, del] {
                let ids: Vec<i64> = serde_json::from_str(&json).unwrap();
                q.labels
                    .extend(ids.iter().filter_map(|id| snap.boxes.get(id)));
            }
        }
        for l in lines {
            let letter = l.text.strip_prefix('#').and_then(|n| n.parse().ok());
            let Some(letter) = letter else {
                return Err(format!("message {} has the text {:?}", l.id, l.text));
            };
            let at: BTreeSet<i64> = serde_json::from_str(&l.at).unwrap();
            let places: BTreeSet<Where> = at
                .iter()
                .filter_map(|id| snap.boxes.get(id))
                .copied()
                .collect();
            let (folders, labels): (BTreeSet<Where>, BTreeSet<Where>) =
                places.iter().partition(|w| self.is_folder(**w));
            ensure!(folders.len() < 2, "letter {letter} is in {folders:?}");
            let folder = match folders.first() {
                Some(f) => *f,
                None if self.server.style.kind == Kind::Sets && !labels.is_empty() => {
                    Where::Somewhere
                }
                None => Where::Nowhere,
            };
            ensure!(
                folder != Where::Nowhere || labels.is_empty(),
                "letter {letter} is only in {labels:?}"
            );
            let look = Look {
                flags: Flags::from_bits_truncate(l.flags as u32),
                folder,
                labels,
            };
            let queued = queued.remove(&l.id).unwrap_or_default();
            let kept = self.is_kept(&look);
            snap.lines.push(Line {
                id: l.id,
                letter,
                thread: l.thread,
                look,
                at,
                address: l.address,
                queued,
                kept,
            });
        }
        Ok(snap)
    }

    fn is_kept(&self, look: &Look) -> bool {
        let keeps = |w: &Where| match w {
            Where::At(p) => !self.server.off.contains(p),
            Where::Planned(_) => true,
            Where::Nowhere | Where::Somewhere => false,
        };
        if matches!(look.folder, Where::At(p) if self.server.is_ignored(p)) {
            return false;
        }
        keeps(&look.folder) || self.server.style.multi() && look.labels.iter().any(keeps)
    }

    fn is_folder(&self, w: Where) -> bool {
        match w {
            Where::At(p) => self.server.is_folder(p),
            // Where a message can be in several mailboxes, they are all of the same kind.
            Where::Planned(_) => !self.server.style.multi(),
            Where::Nowhere | Where::Somewhere => false,
        }
    }

    /// A mailbox that was planned exists by now.
    fn adopt(&mut self, now: &Snap) {
        let real = |w: &Where| match w {
            Where::Planned(id) => now.boxes.get(id).copied().unwrap_or(*w),
            _ => *w,
        };
        for (_, was, became) in self.deeds.iter_mut().flat_map(|d| &mut d.changed) {
            for look in [was, became] {
                look.folder = real(&look.folder);
                look.labels = look.labels.iter().map(real).collect();
            }
        }
        for t in &mut self.tracks {
            for v in t.folder.wish.iter_mut().map(|w| &mut w.value) {
                *v = real(v);
            }
            let on_server = t.last.folder;
            if let Some(w) = &mut t.folder.wish {
                w.served |= on_server == w.value;
            }
            t.folder.server = t.folder.server.iter().map(real).collect();
            if t.labels.keys().any(|l| real(l) != *l) {
                let old = std::mem::take(&mut t.labels);
                for (l, cell) in old {
                    t.labels.insert(real(&l), cell);
                }
            }
        }
    }

    /// Whether the store must know everything.
    fn is_settled(&self) -> bool {
        let known = |s: &SyncScope| {
            self.synced
                .get(&s.id)
                .is_some_and(|at| *at >= self.unknown_since)
        };
        self.run.is_none() && self.server.scopes().iter().all(known)
    }

    fn check(&mut self, now: Snap) -> Check {
        self.adopt(&now);
        if self.copies {
            self.snap = now;
            return Ok(());
        }
        for l in &now.lines {
            let muted = now.threads.get(&l.thread).is_some_and(|d| d.muted);
            if muted && !self.snap.lines.iter().any(|old| old.id == l.id) {
                // What comes into the inbox does not stay there.
                self.tracks[l.letter].free_places();
            }
        }
        let known = self.server.style.known;
        let clock = self.server_clock();
        for n in 0..self.tracks.len() {
            let rows: Vec<&Line> = now.lines.iter().filter(|l| l.letter == n).collect();
            // Nobody hears what has become of the others.
            let shown = now.kept(n);
            let t = &mut self.tracks[n];
            let on_server = t.last.is_there();
            let is_gone = t.row.is_some_and(|row| rows.iter().all(|r| r.id != row));
            let old = self.snap.lines.iter().find(|l| Some(l.id) == t.row);
            // It can also be somewhere else by now without the store knowing.
            let was_stray = old.is_some_and(|l| l.is_stray() && l.queued.is_empty());
            if is_gone && t.unkept && !t.forgotten {
                let was_free = was_stray || old.is_none_or(|l| !l.look.is_there());
                ensure!(was_free, "letter {n} was thrown away: {old:?}");
            }
            if is_gone && (t.forgotten || t.unkept || was_stray) {
                self.deeds
                    .iter_mut()
                    .for_each(|d| d.changed.retain(|(l, ..)| *l != n));
                (t.forgotten, t.row, t.muted) = (false, None, false);
                t.strayed |= was_stray;
                t.folder.wish = None;
                t.labels
                    .values_mut()
                    .chain(&mut t.flags)
                    .for_each(|c| c.wish = None);
                // Only this device knew these.
                let local = BITS
                    .iter()
                    .zip(&mut t.flags)
                    .filter(|(bit, _)| !known.contains(**bit));
                local.for_each(|(_, cell)| *cell = Cell::new(false));
                t.news = News::Perhaps;
                t.may_be_lost = true;
            }
            let Some(first) = rows.first() else {
                ensure!(t.row.is_none() || !on_server, "letter {n} has disappeared");
                if t.row.is_some() {
                    t.folder = Cell::new(Where::Nowhere);
                    t.labels
                        .values_mut()
                        .chain(&mut t.flags)
                        .for_each(|c| (c.wish, c.free) = (None, false));
                }
                continue;
            };
            if t.row.is_none() {
                t.known_since = clock;
            }
            let row = *t.row.get_or_insert(first.id);
            ensure!(
                rows.iter().any(|r| r.id == row),
                "letter {n} had row {row}, but now there is only {:?}",
                first.id
            );

            if t.vain {
                t.excuse();
            }
            if self.server.style.kind == Kind::Google {
                // Somebody else has thrown it away before we could. It stays there with all its labels, and with
                // those that an older click of the user puts on.
                for l in rows.iter().filter(|l| !l.queued.folder) {
                    if self
                        .snap
                        .lines
                        .iter()
                        .any(|old| old.id == l.id && old.queued.folder)
                    {
                        l.queued.labels.iter().for_each(|w| t.label(*w).free = true);
                    }
                }
            }
            if self.server.style.kind == Kind::Sets {
                // It has to be somewhere. So taking it out of the last mailbox is given up.
                let left: Vec<Where> = t
                    .labels
                    .iter()
                    .filter(|(_, c)| !c.belief().contains(&false))
                    .map(|(l, _)| *l)
                    .collect();
                let last = |l: &Where| left.iter().all(|k| k == l);
                let given_up = t
                    .labels
                    .iter_mut()
                    .filter(|(l, _)| last(l))
                    .filter_map(|(_, c)| c.wish.as_mut());
                given_up.filter(|w| !w.value).for_each(|w| w.refused = true);
            }
            // What is not queued any more has to have been done, or the user knows that it was not.
            let queued = |of: &dyn Fn(&Queued) -> bool| rows.iter().any(|r| of(&r.queued));
            for (bit, cell) in BITS.iter().zip(&mut t.flags) {
                if !queued(&|q| q.flags.contains(*bit)) {
                    cell.resolve()
                        .map_err(|e| format!("letter {n}, {bit:?}: {e}"))?;
                }
            }
            for (l, cell) in &mut t.labels {
                if !queued(&|q| q.label(*l)) {
                    cell.resolve()
                        .map_err(|e| format!("letter {n}, {l:?}: {e}"))?;
                }
            }
            if !queued(&|q| q.folder) {
                t.folder
                    .resolve()
                    .map_err(|e| format!("letter {n}, folder: {e}"))?;
                t.tried = false;
            }

            if shown.is_empty() {
                let elsewhere = t.unkept || rows.iter().any(|r| r.is_stray());
                let expected = t.may_be_lost || elsewhere || t.folder.allows(Where::Nowhere);
                ensure!(
                    expected,
                    "letter {n} is not shown anywhere, but should be: {:?}",
                    t.folder
                );
            }
            for l in &shown {
                // A second row is where the letter has turned up before it was missed at its old
                // place. The next sync tells.
                let is_second = l.id != row;
                let ok = |allowed: bool, server: bool| allowed || is_second && server;
                let f = l.look.folder;
                ensure!(
                    ok(t.folder.allows(f), t.folder.belief().contains(&f)),
                    "letter {n} is in {f:?}: {:?}",
                    t.folder
                );
                for (bit, cell) in BITS.iter().zip(&t.flags) {
                    let is = l.look.flags.contains(*bit);
                    if is_second && !known.contains(*bit) {
                        continue;
                    }
                    ensure!(
                        ok(cell.allows(is), cell.belief().contains(&is)),
                        "letter {n} has {bit:?}={is}: {cell:?}"
                    );
                }
                let all: BTreeSet<Where> = l
                    .look
                    .labels
                    .iter()
                    .chain(t.labels.keys())
                    .copied()
                    .collect();
                for w in all {
                    let is = l.look.labels.contains(&w);
                    let cell = t.label(w);
                    ensure!(
                        ok(cell.allows(is), cell.belief().contains(&is)),
                        "letter {n} has {w:?}={is}: {cell:?}"
                    );
                }
            }
        }
        self.check_threads(&now)?;
        self.snap = now;
        if self.is_settled() {
            self.settle()?;
        }
        Ok(())
    }

    /// The store has seen everything, so there is only one right answer.
    fn settle(&mut self) -> Check {
        let known = self.server.style.known;
        let wanted = self.wanted();
        for (n, t) in self.tracks.iter_mut().enumerate() {
            let shown = self.snap.kept(n);
            let rows: Vec<&Line> = self.snap.lines.iter().filter(|l| l.letter == n).collect();
            if !t.last.is_there() {
                // After a folder was numbered anew, what is missing is known only at the end. If we have tried
                // to move it from there, it may be in the other one, which has to be looked at again. What is
                // queued for it is the reason to do that next.
                let known = self.snap.incomplete.is_empty();
                let waits = shown.iter().all(|l| l.address.is_none() && l.queued.folder);
                ensure!(
                    waits || !known,
                    "letter {n} is shown, but does not exist: {shown:?}"
                );
                continue;
            }
            if !wanted.contains(&n) {
                let known =
                    self.snap.incomplete.is_empty() && shown.iter().any(|l| !l.queued.places());
                ensure!(
                    !known,
                    "letter {n} is shown, but not there any more: {shown:?}"
                );
                continue;
            }
            if rows.len() > 1 && rows.iter().any(|r| r.is_stray()) {
                // It has moved out of a mailbox that is not kept, and nobody has said that it has left.
                continue;
            }
            // Something older than what was fetched so far, or moved there.
            let scope = if let Where::At(p) = t.last.folder {
                format!("s{p}")
            } else {
                "mail".into()
            };
            let Some(row) = rows
                .iter()
                .find(|r| r.address.is_some())
                .filter(|_| !self.snap.incomplete.contains(&scope))
            else {
                continue;
            };
            // In a folder that was numbered anew, what is missing is known only at the end.
            let addresses = rows.iter().filter(|r| r.address.is_some()).count();
            if rows.len() > 1 && addresses == 1 && !self.snap.incomplete.is_empty() {
                continue;
            }
            ensure!(rows.len() == 1, "letter {n} has several rows: {rows:?}");
            let q = &row.queued;
            for (bit, cell) in BITS
                .iter()
                .zip(&mut t.flags)
                .filter(|(b, _)| known.contains(**b))
            {
                cell.settle(t.last.flags.contains(*bit), q.flags.contains(*bit));
            }
            for (l, cell) in &mut t.labels {
                cell.settle(t.last.labels.contains(l), q.label(*l));
            }
            t.folder.settle(t.last.folder, q.folder);
            t.free_labels &= q.folder || !q.labels.is_empty();
            t.vain &= q.folder;
            t.may_be_lost = false;
            t.unkept = false;
            if q.folder || row.kept || row.is_stray() && q.places() {
                continue;
            }
            return Err(format!("letter {n} is not shown"));
        }
        // Another look, now that there is no excuse left.
        for (n, t) in self.tracks.iter().enumerate() {
            let [l] = self.snap.kept(n)[..] else { continue };
            if !wanted.contains(&n) || self.snap.shown(n).len() > 1 {
                continue;
            }
            ensure!(
                t.folder.allows(l.look.folder),
                "letter {n} is in {:?}: {:?}",
                l.look.folder,
                t.folder
            );
            for (bit, cell) in BITS.iter().zip(&t.flags) {
                let is = l.look.flags.contains(*bit);
                ensure!(
                    cell.allows(is),
                    "letter {n} has {bit:?}={is}, on the server {:?}: {cell:?}",
                    t.last.flags
                );
            }
            for (w, cell) in &t.labels {
                let is = l.look.labels.contains(w);
                ensure!(
                    cell.allows(is),
                    "letter {n} has {w:?}={is}, on the server {:?}: {cell:?}",
                    t.last.labels
                );
            }
            for w in &l.look.labels {
                ensure!(
                    t.labels.contains_key(w),
                    "letter {n} has {w:?} for no reason"
                );
            }
        }
        Ok(())
    }

    fn check_threads(&self, now: &Snap) -> Check {
        let shown: Vec<&Line> = now.lines.iter().filter(|l| l.look.is_there()).collect();
        let topic = |l: &Line| self.server.letters[l.letter].topic;
        for a in &shown {
            for b in &shown {
                if a.thread == b.thread {
                    ensure!(
                        topic(a) == topic(b),
                        "letters {} and {} have nothing in common",
                        a.letter,
                        b.letter
                    );
                    continue;
                }
                let (la, lb) = (
                    &self.server.letters[a.letter].headers,
                    &self.server.letters[b.letter].headers,
                );
                let refers = lb
                    .references
                    .iter()
                    .chain(&lb.in_reply_to)
                    .any(|r| Some(r) == la.message_id.as_ref());
                let related = refers || self.server.style.threads && topic(a) == topic(b);
                ensure!(
                    !related,
                    "letters {} and {} belong together",
                    a.letter,
                    b.letter
                );
            }
            let muted = now.threads.get(&a.thread).is_some_and(|d| d.muted);
            ensure!(
                muted || !self.tracks[a.letter].muted,
                "letter {} was muted",
                a.letter
            );
            let anyone =
                |n: usize| self.tracks[n].muted && self.server.letters[n].topic == topic(a);
            ensure!(
                !muted || (0..self.tracks.len()).any(anyone),
                "letter {} was not muted",
                a.letter
            );
        }
        Ok(())
    }

    /// Only the user decides about conversations, except that new mail ends a snooze.
    fn compare_decisions(&self, now: &Snap) -> Check {
        for b in &self.snap.lines {
            let Some(a) = now
                .lines
                .iter()
                .find(|a| a.id == b.id && a.thread == b.thread)
            else {
                continue;
            };
            let known: BTreeSet<i64> = self.snap.lines.iter().map(|l| l.id).collect();
            if now
                .lines
                .iter()
                .any(|l| l.thread == a.thread && !known.contains(&l.id))
            {
                continue;
            }
            let merged = self.snap.lines.iter().any(|l| {
                l.thread != b.thread
                    && now
                        .lines
                        .iter()
                        .any(|m| m.id == l.id && m.thread == a.thread)
            });
            if !merged {
                let (was, is) = (&self.snap.threads[&b.thread], &now.threads[&a.thread]);
                ensure!(
                    was == is,
                    "conversation {} was {was:?} and is {is:?}",
                    a.thread
                );
            }
        }
        Ok(())
    }

    /// Everybody stops, and the engine finishes its work. Then store and server have to agree.
    pub async fn rest(&mut self) -> Check {
        self.note("rest");
        for _ in 0..60 {
            while let Some(run) = self.run.take() {
                self.go_on(run).await?;
                self.look("network").await?;
            }
            if self.operate(Some(Fate::Works)).await? {
                self.look("network").await?;
                continue;
            }
            let status = self.store.scopes(self.account).await.map_err(said)?;
            let unknown = self.unknown_since;
            let mut busy = false;
            for scope in self.server.scopes() {
                let known = self.synced.get(&scope.id).is_some_and(|at| *at >= unknown);
                let complete = status.iter().any(|s| s.scope == scope.id && s.complete);
                if known && complete {
                    continue;
                }
                busy = true;
                if known {
                    self.start_backfill(&scope).await?
                } else {
                    self.start_sync(&scope).await?
                }
                break;
            }
            if !busy {
                self.look("network").await?;
                self.receive().await?;
                if self.snap.queued == 0 {
                    let wrong = self.store.verify().await.map_err(said)?;
                    ensure!(wrong.is_empty(), "the store contradicts itself: {wrong:?}");
                    return self.agree().await;
                }
            }
        }
        Err("it does not come to rest".into())
    }

    /// Whether two letters read the same. If they do, it does not matter which row is whose.
    fn is_same(&self, a: usize, b: usize) -> bool {
        let of = |n: usize| (&self.server.letters[n].headers, self.server.letters[n].size);
        a == b || self.copies && of(a) == of(b)
    }

    /// Store and server have the same, and nothing is left to be done.
    async fn agree(&mut self) -> Check {
        ensure!(
            self.snap.queued == 0,
            "{} changes are left in the queue",
            self.snap.queued
        );
        ensure!(self.is_settled(), "it should be settled");
        let mut found = BTreeSet::new();
        for m in self.server.mails.values().filter(|m| self.server.wants(m)) {
            let (n, r) = (m.letter, self.server.ref_of(m));
            let id = self
                .store
                .resolve(self.account, vec![r.clone()])
                .await
                .map_err(said)?;
            let mut rows: Vec<&Line> = self
                .snap
                .lines
                .iter()
                .filter(|l| self.is_same(l.letter, n))
                .collect();
            rows.retain(|l| !l.is_stray());
            ensure!(
                rows.len() == 1 || self.copies,
                "letter {n} has the rows {rows:?}"
            );
            let row = rows.iter().find(|l| id == [Some(MessageId(l.id))]);
            let Some(row) = row else {
                return Err(format!("letter {n}: {r:?} is {id:?} and none of {rows:?}"));
            };
            ensure!(
                found.insert(row.id),
                "letter {n}: {} is another one already",
                row.id
            );
            let look = self.seen_on_server(m);
            let known = self.server.style.known;
            ensure!(
                row.look.places() == look.places(),
                "letter {n}: {:?} is not {look:?}",
                row.look
            );
            ensure!(
                row.look.flags & known == look.flags,
                "letter {n}: {:?} is not {look:?}",
                row.look
            );
        }
        for (n, t) in self.tracks.iter().enumerate().filter(|_| !self.copies) {
            let is_there = t.last.is_there();
            ensure!(
                t.announced < 2 || t.strayed,
                "letter {n} was announced {} times",
                t.announced
            );
            ensure!(
                t.news != News::Never || t.announced == 0,
                "letter {n} was announced without being new"
            );
            ensure!(
                !is_there || t.news != News::Must || t.announced == 1,
                "nobody heard of letter {n}, which is new"
            );
        }
        self.check_lists().await?;
        // What is gone is forgotten once everything has been looked at again. A sync that has begun
        // before does not count.
        for scope in self.server.scopes() {
            if self.unfinished.contains_key(&scope.id) {
                self.sync_fully(&scope).await?;
            }
        }
        self.pass_time(3600);
        self.fetch_mailboxes().await?;
        for scope in self.server.scopes() {
            self.sync_fully(&scope).await?;
        }
        self.look("network").await?;
        while self
            .store
            .tidy(std::time::Duration::from_secs(5))
            .await
            .map_err(said)?
        {}
        self.look("tidy").await?;
        let mut days = 0;
        while self.choosy && days < 9 && !self.is_tidy() {
            // What somebody has looked at may stay for a while, and that it has left the scope may be
            // said late.
            days += 1;
            self.pass_time(DAY);
            self.fetch_mailboxes().await?;
            for scope in self.server.scopes() {
                self.sync_fully(&scope).await?;
            }
            while self
                .store
                .tidy(std::time::Duration::from_secs(5))
                .await
                .map_err(said)?
            {}
            self.look("tidy").await?;
        }
        if self.is_settled() {
            ensure!(
                self.is_tidy(),
                "{} rows and {} messages",
                self.snap.lines.len(),
                self.server.mails.len()
            );
        }
        Ok(())
    }

    /// There is a row for everything that is wanted, and for nothing else.
    fn is_tidy(&self) -> bool {
        // A decision about a conversation concerns all of it.
        let decided = |l: &Line| {
            let d = self.snap.threads.get(&l.thread);
            d.is_some_and(|d| d.muted || d.snoozed_until.is_some() || d.category.is_some())
        };
        let here = self
            .snap
            .lines
            .iter()
            .filter(|l| !l.is_stray() || !decided(l))
            .count();
        here == self
            .server
            .mails
            .values()
            .filter(|m| self.server.wants(m))
            .count()
    }

    /// Synchronise until there is no more.
    async fn sync_fully(&mut self, scope: &SyncScope) -> Check {
        let mut more = true;
        while more {
            self.start_sync(scope).await?;
            // An expired state has to be followed by another attempt.
            more = self.run.as_ref().is_none_or(|r| r.more);
            while let Some(run) = self.run.take() {
                self.go_on(run).await?;
            }
        }
        Ok(())
    }

    /// The lists show what they should.
    async fn check_lists(&self) -> Check {
        for (id, place) in &self.snap.boxes {
            if let Where::At(p) = place
                && self.server.places[*p].role == Some(MailboxRole::All)
            {
                continue;
            }
            let view = View::Mailbox {
                mailbox_id: MailboxId(*id),
            };
            let expected = self.threads_in(&view);
            let (offset, limit) = (0, 1000);
            let page = self.store.list(view, offset, limit).await.map_err(said)?;
            let found: Vec<i64> = page.items.iter().map(|r| r.id.0).collect();
            let distinct: BTreeSet<i64> = found.iter().copied().collect();
            ensure!(
                found.len() == distinct.len(),
                "{place:?} lists something twice: {found:?}"
            );
            ensure!(
                distinct == expected,
                "{place:?} shows {distinct:?} instead of {expected:?}"
            );
            ensure!(
                page.total as usize == expected.len(),
                "{place:?} counts {} instead of {}",
                page.total,
                expected.len()
            );
            let dates: Vec<i64> = page
                .items
                .iter()
                .map(|r| r.date.max(r.returned_at.unwrap_or(0)))
                .collect();
            let inbox = self.snap.role(MailboxRole::Inbox) == Some(*place);
            ensure!(
                !inbox || dates.is_sorted_by(|a, b| a >= b),
                "the inbox is not sorted: {dates:?}"
            );
        }
        let bins = self.snap.bins();
        let kept = self
            .snap
            .lines
            .iter()
            .filter(|l| l.kept && !bins.iter().any(|b| l.look.is_in(*b)));
        let kept: BTreeSet<i64> = kept.map(|l| l.thread).collect();
        let all = self
            .store
            .list(View::All { account_id: None }, 0, 1000)
            .await
            .map_err(said)?;
        let all: BTreeSet<i64> = all.items.iter().map(|r| r.id.0).collect();
        ensure!(
            all == kept,
            "the list of everything shows {all:?} instead of {kept:?}"
        );
        Ok(())
    }

    /// Everything about the letters that are in a message, for finding out what went wrong.
    pub async fn dump(&self, about: &str) -> String {
        let digits = |s: &str| {
            s.chars()
                .take_while(char::is_ascii_digit)
                .collect::<String>()
                .parse::<usize>()
                .ok()
        };
        let letters: BTreeSet<usize> = about.split("letter ").skip(1).filter_map(digits).collect();
        let mut out = String::new();
        for n in letters {
            let Some(t) = self.tracks.get(n) else {
                continue;
            };
            out += &format!("\nletter {n}: {t:#?}\n");
            for l in self.snap.lines.iter().filter(|l| l.letter == n) {
                out += &format!("  before: {l:?}\n");
            }
        }
        for sql in [
            "SELECT id, snippet, remote_id, box_id, uid, loose, waiting, gone_at, born, seen, global_id, flags, remote_flags FROM message",
            "SELECT message_id, mailbox_id, state FROM message_mailbox",
            "SELECT id, message_id, action_id, kind, add_flags, del_flags, add_boxes, del_boxes, from_box, to_box, sent, busy, hold, failures FROM op",
            "SELECT id, remote_id, home, role, kind, uidvalidity, passed, seen, synced, sweep_to FROM mailbox",
            "SELECT scope, mailboxes, complete, base, running, synced_at FROM sync_scope",
        ] {
            out += &format!("{sql}\n{}\n", self.table(sql).await.unwrap_or_else(|e| e));
        }
        out
    }

    async fn table(&self, sql: &'static str) -> Check<String> {
        self.store
            .read(Lane::Normal, move |c| {
                let mut s = c.prepare(sql)?;
                let columns = s.column_count();
                let mut rows = s.query([])?;
                let mut out = String::new();
                while let Some(r) = rows.next()? {
                    for i in 0..columns {
                        use rusqlite::types::ValueRef as V;
                        out += &match r.get_ref(i)? {
                            V::Null => "-".into(),
                            V::Integer(n) => n.to_string(),
                            V::Text(t) => String::from_utf8_lossy(t).into_owned(),
                            _ => "?".into(),
                        };
                        out.push('\t');
                    }
                    out.push('\n');
                }
                Ok(out)
            })
            .await
            .map_err(said)
    }

    /// Leave no thread behind.
    pub async fn end(self) {
        let _ = self.store.close().await;
    }
}

/// What an operation is about.
#[derive(Debug, Default)]
struct Covered {
    letters: BTreeSet<usize>,
    flags: Flags,
    labels: BTreeSet<Where>,
    /// It moves or deletes them.
    places: bool,
    /// It creates a mailbox.
    creation: bool,
}

/// Whether the store knows as much about it as the server.
fn is_exact(o: &OpOutcome) -> bool {
    o.failed.is_empty() && o.missing.is_empty() && o.moved.iter().all(|(_, new)| new.is_some())
}

pub fn copy(from: &PathBuf, to: &PathBuf) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        if cfg!(windows) && e.file_name().to_string_lossy().ends_with("-shm") {
            // Locked there while the database is at work. It is made anew from the other files.
            continue;
        }
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy(&e.path(), &target)?;
        } else if let Err(e) = std::fs::copy(e.path(), target)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            // The store answers before it deletes files, so one of them can vanish under our hands.
            return Err(e);
        }
    }
    Ok(())
}

fn tell_ref(r: &RemoteRef) -> String {
    match r {
        RemoteRef::Uid {
            mailbox,
            uidvalidity,
            uid,
        } => format!("{mailbox}/{uidvalidity}/{uid}"),
        RemoteRef::Id(id) => id.clone(),
    }
}

fn tell(c: &crate::Change) -> String {
    use crate::Change as C;
    match c {
        C::Mailbox(m) => format!("mailbox {}", m.remote_id),
        C::Upsert(m) => {
            let text = m.preview.as_deref().unwrap_or("");
            format!(
                "{text}={} in {:?} {:?}",
                tell_ref(&m.r#ref),
                m.mailboxes,
                m.flags.set
            )
        }
        C::Update {
            r#ref,
            flags,
            mailboxes,
        } => {
            format!(
                "update {} {:?} {mailboxes:?}",
                tell_ref(r#ref),
                flags.map(|f| f.set)
            )
        }
        C::Remove(r) => format!("remove {}", tell_ref(r)),
        C::RetainUids {
            mailbox,
            range,
            present,
            ..
        } => format!("{mailbox}: of {range:?} only {:?}", present.ranges()),
        C::RetainIds {
            from,
            until,
            present,
        } => format!("of {from}..{until} only {present:?}"),
        C::ResetMailbox {
            mailbox,
            uidvalidity,
        } => format!("{mailbox} has {uidvalidity}"),
    }
}

fn tell_op(op: &RemoteOp<'_>) -> String {
    let refs = |r: &[RemoteRef]| r.iter().map(tell_ref).collect::<Vec<_>>().join(" ");
    match op {
        RemoteOp::SetFlags {
            refs: r,
            add,
            remove,
        } => format!("+{add:?} -{remove:?} {}", refs(r)),
        RemoteOp::SetLabels {
            refs: r,
            add,
            remove,
        } => format!("+{add:?} -{remove:?} {}", refs(r)),
        RemoteOp::Move { refs: r, from, to } => format!("{from} -> {to} {}", refs(r)),
        RemoteOp::Delete { refs: r } => format!("delete {}", refs(r)),
        RemoteOp::DeleteDrafts { mailbox, drafts } => {
            let r: Vec<_> = drafts.iter().map(|(r, _)| r.clone()).collect();
            format!("delete drafts in {mailbox} {}", refs(&r))
        }
        RemoteOp::CreateMailbox { name, .. } => format!("create {name}"),
        RemoteOp::Append {
            mailbox,
            message_id,
            ..
        } => format!("append {message_id} to {mailbox}"),
        _ => "something else".into(),
    }
}

fn tell_outcome(o: &OpOutcome) -> String {
    let moved: Vec<String> = o
        .moved
        .iter()
        .map(|(a, b)| format!("{} -> {:?}", tell_ref(a), b.as_ref().map(tell_ref)))
        .collect();
    let failed: Vec<String> = o
        .failed
        .iter()
        .map(|(r, e)| format!("{} {:?}", tell_ref(r), e.kind))
        .collect();
    let missing: Vec<String> = o.missing.iter().map(tell_ref).collect();
    format!("moved {moved:?}, failed {failed:?}, missing {missing:?}")
}
