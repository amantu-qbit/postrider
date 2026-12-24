//! A mail server in memory, and a provider that reads it the way the protocol crates read real ones.

use crate::{Batch, Change, IncomingMessage};
use pr_types::{
    Address, Category, Error, Flags, MailboxKind, MailboxRole, MessageHeaders, OpOutcome,
    ProviderCaps, RemoteFlags, RemoteMailbox, RemoteOp, RemoteRef, Result, SyncScope, SyncState,
    Timestamp, UidRange,
};
use rand::rngs::SmallRng;
use rand::{RngExt, SeedableRng};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Decides what happens. The same seed makes the same decisions.
pub struct Dice(SmallRng);

impl Dice {
    pub fn new(seed: u64) -> Self {
        Self(SmallRng::seed_from_u64(seed))
    }
    /// A number below `n`.
    pub fn below(&mut self, n: usize) -> usize {
        if n < 2 { 0 } else { self.0.random_range(0..n) }
    }
    pub fn often(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
    pub fn pick<T: Clone>(&mut self, of: &[T]) -> Option<T> {
        of.get(self.below(of.len())).cloned()
    }
    pub fn shuffle<T>(&mut self, of: &mut [T]) {
        for i in (1..of.len()).rev() {
            of.swap(i, self.below(i + 1));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// IMAP: a message has a number in its folder, and gets a new one when it is moved.
    Folders,
    /// Exchange Web Services: an id, and a new one after a move.
    Items,
    /// Microsoft Graph: an id that survives a move.
    Immutable,
    /// Google over IMAP: three folders that exclude each other, and labels for the rest.
    Google,
    /// JMAP: a message has a set of mailboxes.
    Sets,
}

#[derive(Debug, Clone, Copy)]
pub struct Style {
    pub kind: Kind,
    /// Says where a message went (COPYUID, APPENDUID).
    pub tells: bool,
    /// Offers an id that survives moves.
    global: bool,
    /// Lists what was removed. Otherwise it only says what is still there.
    lists_removed: bool,
    /// Groups messages into conversations.
    pub threads: bool,
    /// Flags it can store.
    pub known: Flags,
}

impl Style {
    pub fn roll(dice: &mut Dice) -> Self {
        use Kind::{Folders, Google, Immutable, Items, Sets};
        let kind = dice
            .pick(&[
                Folders, Folders, Folders, Items, Immutable, Google, Google, Sets,
            ])
            .unwrap_or(Folders);
        let some = Flags::SEEN | Flags::FLAGGED;
        Self {
            kind,
            tells: dice.often(50),
            global: match kind {
                Folders => dice.often(50),
                Items => false,
                Immutable | Google | Sets => true,
            },
            lists_removed: dice.often(50),
            threads: match kind {
                Folders => false,
                Items | Immutable | Google | Sets => dice.often(70),
            },
            known: match kind {
                Folders => Flags::all() - Flags::IMPORTANT - Flags::DELETED,
                Items => some,
                Immutable => some | Flags::IMPORTANT,
                Google => {
                    some | Flags::IMPORTANT
                        | Flags::ANSWERED
                        | Flags::DRAFT
                        | Flags::JUNK
                        | Flags::NOT_JUNK
                }
                Sets => Flags::all() - Flags::DELETED,
            },
        }
    }

    /// A server that does everything it can, for tests that need no surprises.
    pub fn plain(kind: Kind) -> Self {
        Self {
            kind,
            tells: true,
            global: matches!(kind, Kind::Immutable | Kind::Google | Kind::Sets),
            lists_removed: true,
            threads: false,
            known: Flags::all() - Flags::DELETED,
        }
    }

    fn uids(&self) -> bool {
        matches!(self.kind, Kind::Folders | Kind::Google)
    }

    pub fn multi(&self) -> bool {
        matches!(self.kind, Kind::Google | Kind::Sets)
    }

    pub fn caps(&self) -> ProviderCaps {
        ProviderCaps {
            multi_mailbox: self.multi(),
            keywords: true,
            server_threads: self.threads,
            create_mailboxes: true,
            ..ProviderCaps::default()
        }
    }
}

/// A message as it was written.
#[derive(Debug, Clone)]
pub struct Letter {
    pub headers: MessageHeaders,
    pub received_at: Timestamp,
    pub size: u64,
    /// Which conversation it belongs to.
    pub topic: usize,
}

pub fn person(n: usize) -> Address {
    Address {
        name: Some(format!("Person {n}")),
        email: format!("p{n}@example.net"),
    }
}

/// The user.
pub fn me() -> Address {
    Address {
        name: Some("Me".into()),
        email: "me@example.org".into(),
    }
}

#[derive(Debug, Clone)]
pub struct Place {
    pub remote_id: String,
    pub name: String,
    pub role: Option<MailboxRole>,
    pub kind: MailboxKind,
    stable_id: Option<String>,
    pub validity: u32,
    next_uid: u32,
    pub gone: bool,
}

/// A copy of a letter.
#[derive(Debug, Clone)]
pub struct Mail {
    pub letter: usize,
    /// The folder it is in. `None` where there are only sets.
    pub folder: Option<usize>,
    /// Mailboxes it can be in besides others.
    pub labels: BTreeSet<usize>,
    pub flags: Flags,
    pub size: u64,
    uid: u32,
    id: String,
    /// The same for all copies made of it.
    origin: u32,
    /// When it came to its folder, and when it last changed.
    entered: u64,
    pub changed: u64,
}

impl Mail {
    pub fn places(&self) -> BTreeSet<usize> {
        self.folder
            .into_iter()
            .chain(self.labels.iter().copied())
            .collect()
    }
}

/// Something has left a scope.
#[derive(Debug, Clone)]
struct Departure {
    at: u64,
    scope: usize,
    r#ref: RemoteRef,
}

/// The state of a scope, as the provider keeps it.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Progress {
    /// Everything up to here has been reported.
    seen: u64,
    validity: u32,
    /// Everything from here on is covered: a uid, or the time a message was received.
    low: i64,
    done: bool,
    /// Places that were left out.
    off: BTreeSet<usize>,
}

pub struct Server {
    pub style: Style,
    pub places: Vec<Place>,
    /// Those whose mail the user does not want on the device. The provider knows them.
    pub off: BTreeSet<usize>,
    pub mails: BTreeMap<u32, Mail>,
    pub letters: Vec<Letter>,
    departures: Vec<Departure>,
    clock: u64,
    next: u32,
    /// Requests that no client should make.
    pub complaints: Vec<String>,
}

/// Until when messages can have been received.
const FOREVER: Timestamp = 1 << 40;

impl Server {
    pub fn new(style: Style, dice: &mut Dice) -> Self {
        use MailboxRole as R;
        let mut s = Self {
            style,
            places: Vec::new(),
            off: BTreeSet::new(),
            mails: BTreeMap::new(),
            letters: Vec::new(),
            departures: Vec::new(),
            clock: 1,
            next: 1,
            complaints: Vec::new(),
        };
        let (folder, label) = (MailboxKind::Folder, MailboxKind::Label);
        match style.kind {
            Kind::Folders | Kind::Items | Kind::Immutable => {
                s.add_place("INBOX", Some(R::Inbox), folder);
                s.add_place("Work", None, folder);
                for (name, role) in [
                    ("Archive", R::Archive),
                    ("Trash", R::Trash),
                    ("Junk", R::Junk),
                    ("Sent", R::Sent),
                    ("Drafts", R::Drafts),
                ] {
                    // What is missing is created when somebody needs it.
                    if dice.often(70) {
                        s.add_place(name, Some(role), folder);
                    }
                }
                s.add_place("kw:red", None, label);
                s.add_place("kw:blue", None, label);
            }
            Kind::Google => {
                s.add_place("[Gmail]/All Mail", Some(R::All), folder);
                s.add_place("[Gmail]/Trash", Some(R::Trash), folder);
                s.add_place("[Gmail]/Spam", Some(R::Junk), folder);
                s.add_place("INBOX", Some(R::Inbox), label);
                s.add_place("[Gmail]/Sent Mail", Some(R::Sent), label);
                s.add_place("[Gmail]/Drafts", Some(R::Drafts), label);
                s.add_place("gl:Work", None, label);
                s.add_place("gl:Home", None, label);
            }
            Kind::Sets => {
                s.add_place("m1", Some(R::Inbox), label);
                s.add_place("m2", None, label);
                for (name, role) in [
                    ("m3", R::Archive),
                    ("m4", R::Trash),
                    ("m5", R::Junk),
                    ("m6", R::Sent),
                    ("m7", R::Drafts),
                ] {
                    if dice.often(80) {
                        s.add_place(name, Some(role), label);
                    }
                }
            }
        }
        s
    }

    fn add_place(
        &mut self,
        remote_id: &str,
        role: Option<MailboxRole>,
        kind: MailboxKind,
    ) -> usize {
        let n = self.places.len();
        let named = !remote_id.starts_with("kw:") && !remote_id.starts_with("gl:");
        let ids = self.style.global && self.style.uids() && named;
        self.places.push(Place {
            remote_id: remote_id.to_owned(),
            name: remote_id
                .rsplit([':', '/'])
                .next()
                .unwrap_or(remote_id)
                .to_owned(),
            role,
            kind,
            stable_id: ids.then(|| format!("box{n}")),
            validity: 1000 + n as u32,
            next_uid: 1,
            gone: false,
        });
        n
    }

    /// Add the mailboxes that were left out.
    pub fn complete(&mut self) {
        use MailboxRole as R;
        for (name, role) in [
            ("Archive", R::Archive),
            ("Trash", R::Trash),
            ("Junk", R::Junk),
            ("Sent", R::Sent),
            ("Drafts", R::Drafts),
        ] {
            if self.style.kind != Kind::Google && self.with_role(role).is_none() {
                let kind = if self.style.kind == Kind::Sets {
                    MailboxKind::Label
                } else {
                    MailboxKind::Folder
                };
                self.add_place(name, Some(role), kind);
            }
        }
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    /// Counts what has happened.
    pub fn clock(&self) -> u64 {
        self.clock
    }

    pub fn place(&self, remote_id: &str) -> Option<usize> {
        self.places
            .iter()
            .position(|p| !p.gone && p.remote_id == remote_id)
    }

    pub fn with_role(&self, role: MailboxRole) -> Option<usize> {
        self.places
            .iter()
            .position(|p| !p.gone && p.role == Some(role))
    }

    pub fn is_folder(&self, place: usize) -> bool {
        self.places[place].kind == MailboxKind::Folder
    }

    /// Places of one kind that a user could choose.
    pub fn choices(&self, kind: MailboxKind) -> Vec<usize> {
        (0..self.places.len())
            .filter(|p| !self.places[*p].gone && self.places[*p].kind == kind)
            .collect()
    }

    /// A letter arrives. `to` is a folder, or a label where there are only a few folders.
    pub fn deliver(&mut self, letter: usize, to: usize, flags: Flags) -> u32 {
        let now = self.tick();
        let (key, folder) = (
            self.next,
            if self.is_folder(to) {
                Some(to)
            } else {
                self.default_folder()
            },
        );
        self.next += 1;
        let mail = Mail {
            letter,
            folder: None,
            labels: if self.is_folder(to) {
                BTreeSet::new()
            } else {
                BTreeSet::from([to])
            },
            flags: flags & self.style.known,
            size: self.letters[letter].size,
            uid: 0,
            id: String::new(),
            origin: key,
            entered: now,
            changed: now,
        };
        self.mails.insert(key, mail);
        self.enter(key, folder);
        key
    }

    /// Where Google keeps what is not in Trash or Spam.
    fn default_folder(&self) -> Option<usize> {
        self.with_role(MailboxRole::All)
    }

    /// Give a mail its address in a folder. Leaving the old one is the caller's business.
    fn enter(&mut self, key: u32, folder: Option<usize>) {
        let now = self.tick();
        let uid = folder.map_or(0, |f| {
            let p = &mut self.places[f];
            p.next_uid += 1;
            p.next_uid - 1
        });
        let keeps_id = matches!(self.style.kind, Kind::Immutable | Kind::Sets);
        if let Some(m) = self.mails.get_mut(&key) {
            if m.id.is_empty() || !keeps_id {
                m.id = format!("id{key}.{now}");
            }
            (m.folder, m.uid, m.entered, m.changed) = (folder, uid, now, now);
        }
    }

    fn note_departure(&mut self, key: u32) {
        let at = self.tick();
        let mail = &self.mails[&key];
        let (scope, r#ref) = (mail.folder.unwrap_or(0), self.ref_of(mail));
        self.departures.push(Departure { at, scope, r#ref });
    }

    pub fn set_flags(&mut self, key: u32, add: Flags, remove: Flags) {
        let now = self.tick();
        let known = self.style.known;
        if let Some(m) = self.mails.get_mut(&key) {
            m.flags = (m.flags | (add & known)) - remove;
            m.changed = now;
        }
    }

    pub fn relabel(&mut self, key: u32, add: &[usize], remove: &[usize]) {
        let now = self.tick();
        if let Some(m) = self.mails.get_mut(&key) {
            m.labels.retain(|l| !remove.contains(l));
            m.labels.extend(add);
            m.changed = now;
        }
    }

    /// Into another folder.
    pub fn move_to(&mut self, key: u32, folder: usize) {
        if self.mails[&key].folder == Some(folder) {
            return;
        }
        self.note_departure(key);
        self.enter(key, Some(folder));
        if self.style.kind == Kind::Google
            && let Some(m) = self.mails.get_mut(&key)
        {
            m.labels.clear();
        }
    }

    pub fn copy(&mut self, key: u32, folder: usize) -> u32 {
        let mail = self.mails[&key].clone();
        let new = self.next;
        self.next += 1;
        self.mails.insert(
            new,
            Mail {
                id: String::new(),
                ..mail
            },
        );
        self.enter(new, Some(folder));
        new
    }

    pub fn delete(&mut self, key: u32) {
        self.note_departure(key);
        self.mails.remove(&key);
    }

    /// The server has rebuilt a folder: every number in it is void.
    pub fn renumber(&mut self, folder: usize) {
        let now = self.tick();
        let p = &mut self.places[folder];
        p.validity += 100;
        p.next_uid = 1;
        for m in self.mails.values_mut().filter(|m| m.folder == Some(folder)) {
            m.uid = p.next_uid;
            p.next_uid += 1;
            (m.entered, m.changed) = (now, now);
        }
    }

    pub fn ref_of(&self, m: &Mail) -> RemoteRef {
        match m.folder.filter(|_| self.style.uids()) {
            Some(f) => {
                let p = &self.places[f];
                RemoteRef::Uid {
                    mailbox: p.remote_id.clone(),
                    uidvalidity: p.validity,
                    uid: m.uid,
                }
            }
            None => RemoteRef::Id(m.id.clone()),
        }
    }

    pub fn find(&self, r: &RemoteRef) -> Option<u32> {
        self.mails
            .iter()
            .find(|(_, m)| self.ref_of(m) == *r)
            .map(|(k, _)| *k)
    }

    pub fn mailboxes(&self) -> Vec<RemoteMailbox> {
        // Servers do not list keywords.
        self.places
            .iter()
            .filter(|p| !p.gone && !p.remote_id.starts_with("kw:"))
            .map(|p| self.mailbox(p))
            .collect()
    }

    fn mailbox(&self, p: &Place) -> RemoteMailbox {
        RemoteMailbox {
            remote_id: p.remote_id.clone(),
            path: vec![p.name.clone()],
            parent: None,
            stable_id: p.stable_id.clone(),
            role: p.role,
            kind: p.kind,
            selectable: true,
            subscribed: true,
            can_rename: true,
            can_delete: true,
            total: None,
            unread: None,
            color: None,
        }
    }

    pub fn scopes(&self) -> Vec<SyncScope> {
        let ids = |of: &dyn Fn(&Place) -> bool| -> Vec<String> {
            let some = self
                .places
                .iter()
                .enumerate()
                .filter(|(n, p)| !p.gone && !self.off.contains(n) && of(p));
            some.map(|(_, p)| p.remote_id.clone()).collect()
        };
        if self.style.kind == Kind::Sets {
            return vec![SyncScope {
                id: "mail".into(),
                mailboxes: ids(&|_| true),
                rank: 0,
                poll: None,
            }];
        }
        let folders = self
            .places
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.gone && p.kind == MailboxKind::Folder);
        folders
            .map(|(n, p)| {
                let mut mailboxes = if self.off.contains(&n) {
                    Vec::new()
                } else {
                    vec![p.remote_id.clone()]
                };
                if p.role == Some(MailboxRole::All) {
                    mailboxes.extend(ids(&|l| l.kind == MailboxKind::Label));
                }
                SyncScope {
                    id: format!("s{n}"),
                    mailboxes,
                    rank: 1,
                    poll: None,
                }
            })
            .filter(|s| !s.mailboxes.is_empty())
            .collect()
    }

    /// Nobody looks into this folder, not even for mail with a label.
    pub fn is_ignored(&self, folder: usize) -> bool {
        self.off.contains(&folder) && self.places[folder].role != Some(MailboxRole::All)
    }

    /// Whether the user wants a mail on the device. Where there are folders, a keyword is no place.
    pub fn wants(&self, m: &Mail) -> bool {
        if m.folder.is_some_and(|f| self.is_ignored(f)) {
            return false;
        }
        let holds = |p: &usize| self.style.multi() || self.is_folder(*p);
        m.places().iter().any(|p| holds(p) && !self.off.contains(p))
    }

    /// What a scope would feed as well if the user wanted it.
    fn left_out(&self, scope: usize) -> BTreeSet<usize> {
        let labels = self.places[scope].role == Some(MailboxRole::All);
        let feeds = |p: &usize| {
            self.style.kind == Kind::Sets || labels && (*p == scope || !self.is_folder(*p))
        };
        self.off.iter().copied().filter(feeds).collect()
    }

    /// Something is wanted that was left out when this state was made.
    fn wants_more(&self, scope: usize, p: &Progress) -> bool {
        !p.off.is_subset(&self.left_out(scope))
    }

    /// `None` if the folder does not exist any more.
    fn scope_number(&self, scope: &str) -> Option<usize> {
        let n = scope
            .strip_prefix('s')
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        (self.style.kind == Kind::Sets || self.places.get(n).is_some_and(|p| !p.gone)).then_some(n)
    }

    /// What orders the messages of a scope.
    fn position(&self, m: &Mail) -> i64 {
        if self.style.uids() {
            i64::from(m.uid)
        } else {
            self.letters[m.letter].received_at
        }
    }

    pub fn describe(&self, m: &Mail) -> IncomingMessage {
        let l = &self.letters[m.letter];
        IncomingMessage {
            r#ref: self.ref_of(m),
            global_id: self.style.global.then(|| match self.style.kind {
                Kind::Immutable | Kind::Sets => m.id.clone(),
                _ => format!("g{}", m.origin),
            }),
            thread_key: self.style.threads.then(|| format!("t{}", l.topic)),
            mailboxes: self.names(m),
            flags: self.flags_of(m),
            revision: None,
            received_at: l.received_at,
            size: m.size,
            headers: l.headers.clone(),
            parts: Vec::new(),
            preview: Some(format!("#{}", m.letter)),
            category: Category::default(),
            body: None,
            raw: None,
            from_verified: false,
        }
    }

    fn names(&self, m: &Mail) -> Vec<String> {
        m.places()
            .into_iter()
            .map(|p| self.places[p].remote_id.clone())
            .collect()
    }

    fn flags_of(&self, m: &Mail) -> RemoteFlags {
        RemoteFlags {
            known: self.style.known,
            set: m.flags,
        }
    }

    fn encode(&self, scope: usize, low: i64, seen: u64) -> SyncState {
        let validity = self.places[scope].validity;
        SyncState::encode(&Progress {
            seen,
            validity,
            low,
            done: low == i64::MIN,
            off: self.left_out(scope),
        })
        .unwrap()
    }

    /// Which messages exist in a range. It does not matter whether those that nobody wants are among
    /// them.
    fn retain(&self, scope: usize, low: i64, until: i64, dice: &mut Dice) -> Change {
        let all = self.off.is_empty() || dice.often(50);
        let here = self
            .mails
            .values()
            .filter(|m| m.folder.unwrap_or(0) == scope && (all || self.wants(m)));
        let here = here.filter(|m| (low..until).contains(&self.position(m)));
        if self.style.uids() {
            Change::RetainUids {
                mailbox: self.places[scope].remote_id.clone(),
                uidvalidity: self.places[scope].validity,
                range: UidRange {
                    first: low.max(1) as u32,
                    last: (until - 1).min(i64::from(u32::MAX)) as u32,
                },
                present: here.map(|m| m.uid).collect(),
            }
        } else {
            Change::RetainIds {
                from: low.max(0),
                until,
                present: here.map(|m| m.id.clone()).collect(),
            }
        }
    }

    /// The newest few messages below `until`, and the lower end of the range they cover.
    fn newest(&self, scope: usize, until: i64, dice: &mut Dice) -> (Vec<&Mail>, i64) {
        let mut all: Vec<&Mail> = self
            .mails
            .values()
            .filter(|m| m.folder.unwrap_or(0) == scope)
            .collect();
        all.retain(|m| self.position(m) < until && self.wants(m));
        all.sort_by_key(|m| -self.position(m));
        let n = 1 + dice.below(4);
        let Some(last) = all
            .get(n - 1)
            .map(|m| self.position(m))
            .filter(|_| all.len() > n)
        else {
            return (all, i64::MIN);
        };
        // Several can have been received in the same second.
        all.retain(|m| self.position(m) >= last);
        (all, last)
    }

    /// The batches that a call of `sync` commits.
    pub fn sync(
        &self,
        scope: &str,
        state: Option<&SyncState>,
        dice: &mut Dice,
    ) -> Result<Vec<Batch>> {
        let Some(n) = self.scope_number(scope) else {
            return Err(Error::not_found("no such folder"));
        };
        let mut progress: Option<Progress> = state.map(|s| s.decode().unwrap());
        if progress
            .as_ref()
            .is_some_and(|p| self.style.uids() && p.validity != self.places[n].validity)
        {
            if dice.often(50) {
                return Err(Error::state_expired("renumbered"));
            }
            progress = None;
        }
        if progress.as_ref().is_some_and(|p| self.wants_more(n, p)) {
            // What the store has is only compared.
            progress = None;
        }
        let Some(p) = progress else {
            let (page, low) = self.newest(n, FOREVER, dice);
            let mut first = Vec::new();
            if self.style.uids() {
                let p = &self.places[n];
                first.push(Change::ResetMailbox {
                    mailbox: p.remote_id.clone(),
                    uidvalidity: p.validity,
                });
            }
            first.push(self.retain(n, low, FOREVER, dice));
            let page = page
                .into_iter()
                .map(|m| Change::Upsert(Box::new(self.describe(m))))
                .collect();
            return Ok(self.batches(first, page, self.encode(n, low, self.clock), dice));
        };

        let mut first = Vec::new();
        if self.style.lists_removed {
            let gone = self
                .departures
                .iter()
                .filter(|d| d.scope == n && d.at > p.seen);
            // Only how things are now, not everything that has happened.
            let back = |d: &Departure| {
                self.find(&d.r#ref)
                    .is_some_and(|k| self.mails[&k].folder.unwrap_or(0) == n)
            };
            let gone = gone.filter(|d| !back(d));
            first.extend(gone.map(|d| Change::Remove(d.r#ref.clone())));
        } else {
            first.push(self.retain(n, p.low, FOREVER, dice));
        }
        let mut then = Vec::new();
        for m in self
            .mails
            .values()
            .filter(|m| m.folder.unwrap_or(0) == n && m.changed > p.seen)
        {
            if self.position(m) < p.low {
                continue;
            }
            if !self.wants(m) {
                then.push(Change::Remove(self.ref_of(m)));
                continue;
            }
            // Whatever comes from where nothing is kept is new to the store.
            let surprising = !p.off.is_empty() || !self.left_out(n).is_empty();
            if m.entered > p.seen || surprising || dice.often(50) {
                then.push(Change::Upsert(Box::new(self.describe(m))));
            } else {
                let (flags, mailboxes) = (Some(self.flags_of(m)), Some(self.names(m)));
                then.push(Change::Update {
                    r#ref: self.ref_of(m),
                    flags,
                    mailboxes,
                });
            }
        }
        dice.shuffle(&mut then);
        Ok(self.batches(first, then, self.encode(n, p.low, self.clock), dice))
    }

    /// The batches that a call of `backfill` commits, and whether nothing older is left.
    pub fn backfill(
        &self,
        scope: &str,
        state: Option<&SyncState>,
        dice: &mut Dice,
    ) -> Result<(Vec<Batch>, bool)> {
        let Some(n) = self.scope_number(scope) else {
            return Err(Error::not_found("no such folder"));
        };
        let Some(p) = state.map(|s| s.decode::<Progress>().unwrap()) else {
            return Ok((Vec::new(), false));
        };
        if self.style.uids() && p.validity != self.places[n].validity {
            return Err(Error::state_expired("renumbered"));
        }
        let until = if self.wants_more(n, &p) {
            FOREVER
        } else {
            p.low
        };
        if p.done && until < FOREVER {
            return Ok((Vec::new(), true));
        }
        let (page, low) = self.newest(n, until, dice);
        let first = vec![self.retain(n, low, until, dice)];
        let page = page
            .into_iter()
            .map(|m| Change::Upsert(Box::new(self.describe(m))))
            .collect();
        let state = SyncState::encode(&Progress {
            low,
            done: low == i64::MIN,
            off: self.left_out(n),
            ..p
        })
        .unwrap();
        Ok((self.batches(first, page, state, dice), low == i64::MIN))
    }

    /// Keywords are not in the list of mailboxes. Providers describe them before the first message
    /// that has them, but the store has to cope with one that nobody has told it about.
    fn batches(
        &self,
        first: Vec<Change>,
        then: Vec<Change>,
        state: SyncState,
        dice: &mut Dice,
    ) -> Vec<Batch> {
        let mut out = split(first, then, state, dice);
        for b in &mut out {
            let names = b.changes.iter().filter_map(|c| match c {
                Change::Upsert(m) => Some(&m.mailboxes),
                Change::Update { mailboxes, .. } => mailboxes.as_ref(),
                _ => None,
            });
            let keywords: BTreeSet<&String> =
                names.flatten().filter(|n| n.starts_with("kw:")).collect();
            let places: Vec<usize> = keywords.into_iter().filter_map(|k| self.place(k)).collect();
            for p in places.into_iter().filter(|_| dice.often(50)) {
                b.changes
                    .insert(0, Change::Mailbox(Box::new(self.mailbox(&self.places[p]))));
            }
        }
        out
    }

    /// Whether a scope looks the same as when this state was made.
    pub fn is_unchanged(&self, scope: &str, state: Option<&SyncState>) -> bool {
        let (Some(n), Some(state)) = (self.scope_number(scope), state) else {
            return false;
        };
        let p: Progress = state.decode().unwrap();
        let same_numbers = !self.style.uids() || p.validity == self.places[n].validity;
        same_numbers
            && p.off == self.left_out(n)
            && !self
                .mails
                .values()
                .any(|m| m.folder.unwrap_or(0) == n && m.changed > p.seen)
            && !self
                .departures
                .iter()
                .any(|d| d.scope == n && d.at > p.seen)
    }

    /// The letters that an operation is about, in the order of its messages.
    pub fn letters_of(&self, op: &RemoteOp<'_>) -> Vec<(RemoteRef, Option<usize>)> {
        let refs = match op {
            RemoteOp::SetFlags { refs, .. }
            | RemoteOp::SetLabels { refs, .. }
            | RemoteOp::Move { refs, .. }
            | RemoteOp::Delete { refs } => refs.clone(),
            RemoteOp::DeleteDrafts { drafts, .. } => {
                drafts.iter().map(|(r, _)| r.clone()).collect()
            }
            _ => Vec::new(),
        };
        refs.into_iter()
            .map(|r| (self.find(&r).map(|k| self.mails[&k].letter), r))
            .map(|(l, r)| (r, l))
            .collect()
    }

    /// Carry out an operation. `refuse` is asked for every message that would change.
    pub fn apply(
        &mut self,
        op: &RemoteOp<'_>,
        retry: bool,
        mut refuse: impl FnMut() -> Option<Error>,
    ) -> Result<OpOutcome> {
        let mut out = OpOutcome::default();
        let refs: Vec<RemoteRef> = self.letters_of(op).into_iter().map(|(r, _)| r).collect();
        let distinct: std::collections::HashSet<_> = refs.iter().collect();
        let once = distinct.len() == refs.len();
        self.demand(once, || format!("a message is named twice: {refs:?}"));
        for r in &refs {
            if let RemoteRef::Uid {
                mailbox,
                uidvalidity,
                ..
            } = r
                && self
                    .place(mailbox)
                    .is_none_or(|p| self.places[p].validity != *uidvalidity)
            {
                return Err(Error::state_expired("other numbers"));
            }
        }
        let known = self.style.known;
        match op {
            RemoteOp::SetFlags { add, remove, .. } => {
                let fine = known.contains(*add | *remove)
                    && (*add & *remove).is_empty()
                    && !(*add | *remove).is_empty();
                self.demand(fine, || format!("impossible flags: {add:?}, {remove:?}"));
            }
            RemoteOp::SetLabels { add, remove, .. } => {
                let is_label = |l: &String| self.place(l).is_none_or(|p| !self.is_folder(p));
                let fine = add.iter().chain(remove).all(is_label)
                    && !(add.is_empty() && remove.is_empty());
                self.demand(fine, || format!("impossible labels: {add:?}, {remove:?}"));
            }
            RemoteOp::Move { from, to, .. } => {
                let fine = from != to && self.style.kind != Kind::Sets;
                self.demand(fine, || format!("impossible move from {from} to {to}"));
            }
            _ => {}
        }
        for r in refs {
            let Some(key) = self.find(&r) else {
                out.missing.push(r);
                continue;
            };
            let mail = self.mails[&key].clone();
            match op {
                RemoteOp::SetFlags { add, remove, .. } => {
                    if (mail.flags | *add) - *remove != mail.flags {
                        if let Some(e) = refuse() {
                            out.failed.push((r, e));
                            continue;
                        }
                        self.set_flags(key, *add, *remove);
                    }
                }
                RemoteOp::SetLabels { add, remove, .. } => {
                    let mut labels = mail.labels.clone();
                    let unknown = add.iter().any(|l| self.place(l).is_none());
                    let list = |names: &[String]| {
                        names
                            .iter()
                            .filter_map(|l| self.place(l))
                            .collect::<Vec<_>>()
                    };
                    let (add, remove) = (list(add), list(remove));
                    labels.retain(|l| !remove.contains(l));
                    labels.extend(&add);
                    if unknown || self.style.kind == Kind::Sets && labels.is_empty() {
                        out.failed
                            .push((r, Error::invalid("a message has to be somewhere")));
                    } else if labels != mail.labels {
                        if let Some(e) = refuse() {
                            out.failed.push((r, e));
                            continue;
                        }
                        self.relabel(key, &add, &remove);
                    }
                }
                RemoteOp::Move { from, to, .. } => {
                    let (from, Some(to)) = (self.place(from), self.place(to)) else {
                        return Err(Error::not_found("no such folder"));
                    };
                    let folder = if self.is_folder(to) {
                        Some(to)
                    } else {
                        self.default_folder()
                    };
                    let fine = self.style.kind != Kind::Folders || from == mail.folder;
                    self.demand(fine, || format!("{r:?} is not in {from:?}"));
                    let leaves = from.is_some_and(|f| mail.labels.contains(&f));
                    if folder == mail.folder
                        && !leaves
                        && (Some(to) == folder || mail.labels.contains(&to))
                    {
                        continue;
                    }
                    if let Some(e) = refuse() {
                        out.failed.push((r, e));
                        continue;
                    }
                    if let Some(f) = folder {
                        self.move_to(key, f);
                    }
                    let add = if Some(to) == folder { vec![] } else { vec![to] };
                    self.relabel(key, &add, &from.into_iter().collect::<Vec<_>>());
                    let new = self.ref_of(&self.mails[&key]);
                    if new != r {
                        let told = self.style.tells || !self.style.uids();
                        out.moved.push((r, told.then_some(new)));
                    }
                }
                RemoteOp::Delete { .. } | RemoteOp::DeleteDrafts { .. } => {
                    if let RemoteOp::DeleteDrafts { mailbox, .. } = op
                        && self.is_no_draft(&mail, self.place(mailbox))
                    {
                        out.failed
                            .push((r, Error::conflict("it is no draft any more")));
                        continue;
                    }
                    if let Some(e) = refuse() {
                        out.failed.push((r, e));
                        continue;
                    }
                    self.delete(key);
                }
                _ => {}
            }
        }
        match op {
            RemoteOp::Append {
                mailbox,
                flags,
                message_id,
                replace,
                ..
            } => {
                let Some(to) = self.place(mailbox) else {
                    return Err(Error::not_found("no such folder"));
                };
                let letter = self
                    .letters
                    .iter()
                    .position(|l| l.headers.message_id.as_deref() == Some(message_id));
                let letter = letter.expect("an unknown message was uploaded");
                // Whoever asks again looks for the Message-ID, and that can find what another program has made of it.
                let bears = |m: &Mail| {
                    self.letters[m.letter].headers.message_id.as_deref() == Some(message_id)
                };
                let there = self
                    .mails
                    .iter()
                    .rev()
                    .find(|(_, m)| bears(m) && m.places().contains(&to));
                let key = match there.map(|(k, _)| *k).filter(|_| retry) {
                    Some(k) => k,
                    None => {
                        if let Some(e) = refuse() {
                            return Err(e);
                        }
                        let key = self.deliver(letter, to, *flags);
                        // Some servers add a line.
                        let m = self.mails.get_mut(&key).unwrap();
                        m.size += 11 * u64::from(key % 2);
                        key
                    }
                };
                if self.style.tells || !self.style.uids() {
                    out.created = Some(self.ref_of(&self.mails[&key]));
                }
                if let Some((old, _)) = replace {
                    let is_other = |m: &Mail| match flags.contains(Flags::DRAFT) {
                        true => self.is_no_draft(m, Some(to)),
                        false => self.keeps_address() && !m.places().contains(&to),
                    };
                    match self.find(old) {
                        Some(k) if k == key => {}
                        Some(k) if is_other(&self.mails[&k]) => {
                            out.failed.push((
                                old.clone(),
                                Error::conflict("it was changed at the same time"),
                            ));
                        }
                        Some(k) => self.delete(k),
                        None => out.missing.push(old.clone()),
                    }
                }
            }
            RemoteOp::CreateMailbox { name, kind, .. } => {
                let known = self.places.iter().position(|p| !p.gone && p.name == *name);
                let n = match known {
                    Some(n) => n,
                    None => {
                        if let Some(e) = refuse() {
                            return Err(e);
                        }
                        self.tick();
                        self.add_place(name, None, *kind)
                    }
                };
                out.mailbox = Some(self.mailbox(&self.places[n]));
            }
            _ => {}
        }
        Ok(out)
    }
}

impl Server {
    /// A message can be found under its address wherever it goes, or in several mailboxes.
    fn keeps_address(&self) -> bool {
        matches!(self.style.kind, Kind::Immutable | Kind::Sets | Kind::Google)
    }

    /// Somebody has sent or filed it since it was a draft in this mailbox.
    fn is_no_draft(&self, m: &Mail, drafts: Option<usize>) -> bool {
        let is_marked = m.flags.contains(Flags::DRAFT) || !self.style.known.contains(Flags::DRAFT);
        self.keeps_address() && !(is_marked && drafts.is_some_and(|d| m.places().contains(&d)))
    }

    fn demand(&mut self, fine: bool, what: impl FnOnce() -> String) {
        if !fine {
            self.complaints.push(what());
        }
    }
}

/// Cut changes into batches, of which the last one has the state.
fn split(
    first: Vec<Change>,
    mut then: Vec<Change>,
    state: SyncState,
    dice: &mut Dice,
) -> Vec<Batch> {
    let mut out = vec![Batch {
        changes: first,
        ..Batch::default()
    }];
    while !then.is_empty() {
        let n = (1 + dice.below(3)).min(then.len());
        let changes = then.drain(..n).collect();
        match out.last_mut().filter(|_| dice.often(30)) {
            Some(b) => b.changes.extend::<Vec<Change>>(changes),
            None => out.push(Batch {
                changes,
                ..Batch::default()
            }),
        }
    }
    if let Some(b) = out.last_mut() {
        b.state = Some(state);
    }
    out
}
