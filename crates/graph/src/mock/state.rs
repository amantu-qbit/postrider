//! What the server believes: users, folders, messages, and what has changed when.

use super::Quirks;
use super::mime;
use bytes::Bytes;
use pr_types::{Address, Timestamp};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub(super) type UserId = usize;
pub(super) type FolderId = usize;
/// Where a message is in a folder sorted by date: when it was received, and its id.
pub(super) type Position = (Timestamp, String);

pub(super) struct World {
    pub users: Vec<User>,
    /// Users by their valid tokens.
    pub tokens: HashMap<String, UserId>,
    pub uploads: HashMap<String, Upload>,
    /// Seconds between the real time and the time here.
    pub offset: i64,
    /// Counts everything: ids, versions, changes.
    pub seq: u64,
    pub quirks: Quirks,
    pub sent: Vec<super::Sent>,
    /// Messages for which the service has told the sender that they were read.
    pub receipts: Vec<String>,
    /// For each first round of a delta query: where its pages ended and when they were sent.
    pub rounds: HashMap<u64, Vec<(Position, u64)>>,
}

pub(super) struct User {
    pub address: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub folders: Vec<Folder>,
    pub messages: HashMap<String, Message>,
    pub categories: Vec<Category>,
    pub replies: serde_json::Value,
    /// The mailbox accepts nothing more, and no delta queries either.
    pub full: bool,
}

pub(super) struct Folder {
    pub id: String,
    pub name: String,
    pub parent: Option<FolderId>,
    pub well_known: Option<&'static str>,
    pub hidden: bool,
    pub search: bool,
    pub class: &'static str,
    pub deleted: bool,
    /// Things that count but are no messages.
    pub others: usize,
    /// By age.
    pub index: BTreeSet<Position>,
    /// What happened here last to each message that is or was here.
    pub log: BTreeMap<u64, Change>,
    /// Links for changes from before this are not valid any more.
    pub oldest_link: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Change {
    Here(String),
    Gone { id: String, deleted: bool },
}

pub(super) struct Message {
    pub id: String,
    pub folder: FolderId,
    /// As it came, or as it was handed in. Drafts and sent mail contain a Bcc line.
    pub raw: Bytes,
    pub received: Timestamp,
    pub modified: Timestamp,
    /// Changes with every change.
    pub version: u64,
    /// Its place in the log of the folder.
    pub logged: u64,
    pub read: bool,
    pub draft: bool,
    /// Written here, so there are no headers from its way.
    pub own: bool,
    pub flag: &'static str,
    pub categories: Vec<String>,
    pub high: bool,
    pub verb: Option<u32>,
    pub conversation: String,
    /// Replaces what the header says, for drafts.
    pub bcc: Vec<Address>,
    /// Attached one by one.
    pub files: Vec<File>,
    /// `PidTagTransportMessageHeaders`, if another client has written it.
    pub transport: Option<String>,
    pub damage: Option<super::Damage>,
}

#[derive(Debug, Clone)]
pub(super) struct File {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub inline: bool,
    pub content_id: Option<String>,
    pub data: Bytes,
}

pub(super) struct Category {
    pub id: String,
    pub name: String,
    pub color: String,
}

pub(super) struct Upload {
    pub user: UserId,
    pub message: String,
    pub file: File,
    pub size: u64,
    pub received: Vec<u8>,
}

/// The folders of a new mailbox.
const FOLDERS: &[(&str, &str)] = &[
    ("msgfolderroot", "Top of Information Store"),
    ("inbox", "Inbox"),
    ("drafts", "Drafts"),
    ("sentitems", "Sent Items"),
    ("deleteditems", "Deleted Items"),
    ("junkemail", "Junk Email"),
    ("archive", "Archive"),
    ("outbox", "Outbox"),
    ("conversationhistory", "Conversation History"),
    ("syncissues", "Sync Issues"),
];

/// Looks like a real one, among other things in its length.
fn make_id(prefix: &str, n: u64, len: usize) -> String {
    let mut x = n.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut id = format!("{prefix}{n:08}");
    while id.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let c =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"[(x % 64) as usize];
        id.push(c as char);
    }
    // Immutable ids end like this, which has to be encoded in an address.
    id.push('=');
    id
}

impl World {
    pub fn new() -> Self {
        Self {
            users: Vec::new(),
            tokens: HashMap::new(),
            uploads: HashMap::new(),
            offset: 0,
            seq: 0,
            quirks: Quirks::default(),
            sent: Vec::new(),
            receipts: Vec::new(),
            rounds: HashMap::new(),
        }
    }

    pub fn now(&self) -> Timestamp {
        crate::time::now() + self.offset
    }

    pub fn next(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    pub fn user_by_address(&self, address: &str) -> Option<UserId> {
        let is = |a: &str| a.eq_ignore_ascii_case(address);
        self.users
            .iter()
            .position(|u| is(&u.address) || u.aliases.iter().any(|a| is(a)))
    }

    pub fn add_user(&mut self, address: &str) -> UserId {
        let name = address.split('@').next().unwrap_or_default().to_owned();
        self.users.push(User {
            address: address.to_owned(),
            name,
            aliases: Vec::new(),
            folders: Vec::new(),
            messages: HashMap::new(),
            categories: Vec::new(),
            replies: serde_json::json!({
                "status": "disabled", "externalAudience": "all",
                "scheduledStartDateTime": {"dateTime": "2026-12-23T09:00:00.0000000", "timeZone": "UTC"},
                "scheduledEndDateTime": {"dateTime": "2026-12-24T09:00:00.0000000", "timeZone": "UTC"},
                "internalReplyMessage": "", "externalReplyMessage": "",
            }),
            full: false,
        });
        let user = self.users.len() - 1;
        for (well_known, name) in FOLDERS {
            let parent = (*well_known != "msgfolderroot").then_some(0);
            let folder = self.add_folder(user, parent, name);
            self.users[user].folders[folder].well_known = Some(well_known);
        }
        for (name, color) in [("Red category", "preset0"), ("Blue category", "preset7")] {
            self.add_category(user, name, color);
        }
        user
    }

    pub fn add_folder(&mut self, user: UserId, parent: Option<FolderId>, name: &str) -> FolderId {
        let id = make_id("AAMkF", self.next(), 119);
        self.users[user].folders.push(Folder {
            id,
            name: name.to_owned(),
            parent,
            well_known: None,
            hidden: false,
            search: false,
            class: "IPF.Note",
            deleted: false,
            others: 0,
            index: BTreeSet::new(),
            log: BTreeMap::new(),
            oldest_link: 0,
        });
        self.users[user].folders.len() - 1
    }

    pub fn add_category(&mut self, user: UserId, name: &str, color: &str) -> usize {
        let id = format!("{:08x}-0000-4000-8000-000000000000", self.next());
        self.users[user].categories.push(Category {
            id,
            name: name.to_owned(),
            color: color.to_owned(),
        });
        self.users[user].categories.len() - 1
    }

    /// Put a new message into a folder. Returns its id.
    pub fn add_message(&mut self, user: UserId, folder: FolderId, new: NewMessage) -> String {
        let n = self.next();
        let id = make_id("AAkALgAAAAAAHYQDEapm", n, 151);
        let modified = self.now();
        let m = Message {
            id: id.clone(),
            folder,
            conversation: mime::conversation(&new.raw),
            raw: new.raw,
            received: new.received,
            modified,
            version: n,
            logged: 0,
            read: new.read,
            draft: new.draft,
            own: new.own,
            flag: "notFlagged",
            categories: Vec::new(),
            high: new.high,
            verb: None,
            bcc: new.bcc,
            files: new.files,
            transport: new.transport,
            damage: None,
        };
        self.users[user].folders[folder]
            .index
            .insert((m.received, id.clone()));
        self.users[user].messages.insert(id.clone(), m);
        self.log(user, &id);
        id
    }

    /// Note that a message is new in its folder or has changed there.
    fn log(&mut self, user: UserId, id: &str) {
        let n = self.next();
        let u = &mut self.users[user];
        let Some(m) = u.messages.get_mut(id) else {
            return;
        };
        let log = &mut u.folders[m.folder].log;
        log.remove(&m.logged);
        log.insert(n, Change::Here(id.to_owned()));
        m.logged = n;
    }

    /// Change something about a message, as any client can.
    pub fn change<T>(
        &mut self,
        user: UserId,
        id: &str,
        f: impl FnOnce(&mut Message) -> T,
    ) -> Option<T> {
        let (now, version) = (self.now(), self.next());
        let u = &mut self.users[user];
        let m = u.messages.get_mut(id)?;
        let before = m.received;
        let out = f(m);
        m.modified = now;
        m.version = version;
        if m.received != before {
            let index = &mut u.folders[m.folder].index;
            index.remove(&(before, id.to_owned()));
            index.insert((m.received, id.to_owned()));
        }
        self.log(user, id);
        Some(out)
    }

    pub fn move_message(&mut self, user: UserId, id: &str, to: FolderId) -> bool {
        let (now, n) = (self.now(), self.next());
        let returns = self.quirks.returns;
        let u = &mut self.users[user];
        let Some(m) = u.messages.get_mut(id) else {
            return false;
        };
        if m.folder == to {
            return true;
        }
        let from = &mut u.folders[m.folder];
        from.index.remove(&(m.received, id.to_owned()));
        from.log.remove(&m.logged);
        from.log.insert(
            n,
            Change::Gone {
                id: id.to_owned(),
                deleted: false,
            },
        );
        let target = &mut u.folders[to];
        target.index.insert((m.received, id.to_owned()));
        // It has been here before.
        let gone = target
            .log
            .iter()
            .find(|(_, c)| matches!(c, Change::Gone { id: g, .. } if g == id));
        let gone = gone.map(|(n, _)| *n);
        m.folder = to;
        m.modified = now;
        m.version = n;
        m.logged = 0;
        match (gone, returns) {
            (Some(gone), super::Returns::Silent) => {
                u.folders[to].log.remove(&gone);
            }
            (Some(_), super::Returns::OnlyRemoval) => {}
            (Some(gone), super::Returns::Shown) => {
                u.folders[to].log.remove(&gone);
                self.log(user, id);
            }
            (None, _) | (_, super::Returns::Both) => self.log(user, id),
        }
        true
    }

    pub fn delete_message(&mut self, user: UserId, id: &str) -> bool {
        let n = self.next();
        let u = &mut self.users[user];
        let Some(m) = u.messages.remove(id) else {
            return false;
        };
        let folder = &mut u.folders[m.folder];
        folder.index.remove(&(m.received, m.id.clone()));
        folder.log.remove(&m.logged);
        folder.log.insert(
            n,
            Change::Gone {
                id: m.id,
                deleted: true,
            },
        );
        true
    }

    pub fn delete_folder(&mut self, user: UserId, folder: FolderId) {
        let inside: Vec<String> = self.users[user].folders[folder]
            .index
            .iter()
            .map(|(_, id)| id.clone())
            .collect();
        for id in inside {
            self.delete_message(user, &id);
        }
        self.users[user].folders[folder].deleted = true;
        let children: Vec<FolderId> = (0..self.users[user].folders.len())
            .filter(|f| {
                self.users[user].folders[*f].parent == Some(folder)
                    && !self.users[user].folders[*f].deleted
            })
            .collect();
        for child in children {
            self.delete_folder(user, child);
        }
    }
}

pub(super) struct NewMessage {
    pub raw: Bytes,
    pub received: Timestamp,
    pub read: bool,
    pub draft: bool,
    pub own: bool,
    pub high: bool,
    pub bcc: Vec<Address>,
    pub files: Vec<File>,
    pub transport: Option<String>,
}

impl NewMessage {
    pub fn received(raw: Bytes, received: Timestamp) -> Self {
        Self {
            raw,
            received,
            read: false,
            draft: false,
            own: false,
            high: false,
            bcc: Vec::new(),
            files: Vec::new(),
            transport: None,
        }
    }
}

impl User {
    /// By id or by well-known name, which are case-insensitive.
    pub fn folder(&self, id: &str) -> Option<FolderId> {
        self.folders.iter().position(|f| {
            !f.deleted && (f.id == id || f.well_known.is_some_and(|n| n.eq_ignore_ascii_case(id)))
        })
    }

    pub fn children(&self, parent: FolderId) -> impl Iterator<Item = FolderId> + '_ {
        (0..self.folders.len())
            .filter(move |f| self.folders[*f].parent == Some(parent) && !self.folders[*f].deleted)
    }
}
