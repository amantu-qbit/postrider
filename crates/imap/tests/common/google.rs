//! A mail server that behaves like Google, as far as Google documents it and other programs have
//! found out: messages exist once, labels look like folders, and three places exclude each other.
//!
//! https://developers.google.com/workspace/google/imap/imap-extensions
//!
//! It is as unhelpful as Google may be. Removals do not raise mod-sequences, `IDLE` says nothing
//! about labels, the label of the open folder is left out of `X-GM-LABELS`, and expunging in `All
//! Mail` has no effect. What a client should not do ends up in `complaints`.

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

/// How the special folders are called.
#[derive(Debug, Clone, Copy)]
pub struct Names {
    pub root: &'static str,
    pub all: &'static str,
    pub spam: &'static str,
    pub trash: &'static str,
    pub sent: &'static str,
    pub drafts: &'static str,
}

pub const ENGLISH: Names = Names {
    root: "[Gmail]",
    all: "All Mail",
    spam: "Spam",
    trash: "Trash",
    sent: "Sent Mail",
    drafts: "Drafts",
};
pub const GERMAN: Names = Names {
    root: "[Google Mail]",
    all: "Alle Nachrichten",
    spam: "Spam",
    trash: "Papierkorb",
    sent: "Gesendet",
    drafts: "Entw&APw-rfe",
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    All,
    Spam,
    Trash,
}

#[derive(Debug, Clone)]
pub struct Mail {
    pub thread: u64,
    pub raw: Vec<u8>,
    pub date: i64,
    pub place: Place,
    /// As the server writes them: `\Inbox`, `Work`.
    pub labels: BTreeSet<String>,
    pub flags: BTreeSet<String>,
    modseq: u64,
}

#[derive(Debug, Clone, Default)]
struct Folder {
    uidvalidity: u32,
    next: u32,
    uids: BTreeMap<u32, u64>,
    highest: u64,
    /// Marked here, which only means something in Spam and Trash.
    deleted: BTreeSet<u32>,
}

pub struct World {
    pub names: Names,
    pub mails: BTreeMap<u64, Mail>,
    folders: BTreeMap<String, Folder>,
    pub hidden: BTreeSet<String>,
    modseq: u64,
    next_id: u64,
    next_validity: u32,
    pub complaints: Vec<String>,
    pub commands: Vec<String>,
    pub connections: usize,
    pub logins: usize,
}

impl World {
    fn new(names: Names) -> Self {
        let mut w = Self {
            names,
            mails: BTreeMap::new(),
            folders: BTreeMap::new(),
            hidden: BTreeSet::new(),
            modseq: 1000,
            next_id: 1_278_455_344_230_334_865,
            next_validity: 1,
            complaints: Vec::new(),
            commands: Vec::new(),
            connections: 0,
            logins: 0,
        };
        w.add_folder("INBOX");
        for n in [
            names.all,
            names.spam,
            names.trash,
            names.sent,
            names.drafts,
            "Starred",
            "Important",
        ] {
            w.add_folder(&w.special(n));
        }
        w
    }

    pub fn special(&self, name: &str) -> String {
        format!("{}/{name}", self.names.root)
    }

    pub fn all_mail(&self) -> String {
        self.special(self.names.all)
    }

    pub fn trash_folder(&self) -> String {
        self.special(self.names.trash)
    }

    pub fn spam_folder(&self) -> String {
        self.special(self.names.spam)
    }

    fn add_folder(&mut self, name: &str) {
        let f = Folder {
            uidvalidity: self.next_validity,
            next: 1,
            highest: self.modseq,
            ..Folder::default()
        };
        self.next_validity += 3;
        self.folders.entry(name.to_owned()).or_insert(f);
    }

    /// The label a folder stands for. `None` for the three places.
    fn label_of(&self, folder: &str) -> Option<String> {
        if folder == "INBOX" {
            return Some("\\Inbox".into());
        }
        match folder
            .strip_prefix(self.names.root)
            .and_then(|r| r.strip_prefix('/'))
        {
            Some(n) if n == self.names.sent => Some("\\Sent".into()),
            Some(n) if n == self.names.drafts => Some("\\Draft".into()),
            Some("Starred") => Some("\\Starred".into()),
            Some("Important") => Some("\\Important".into()),
            Some(_) => None,
            None => Some(folder.to_owned()),
        }
    }

    fn place_of(&self, folder: &str) -> Option<Place> {
        let found = [
            (self.all_mail(), Place::All),
            (self.spam_folder(), Place::Spam),
            (self.trash_folder(), Place::Trash),
        ];
        found.into_iter().find(|(n, _)| n == folder).map(|(_, p)| p)
    }

    fn holds(&self, folder: &str, m: &Mail) -> bool {
        match (self.place_of(folder), self.label_of(folder)) {
            (Some(p), _) => m.place == p,
            (None, Some(l)) if l == "\\Starred" => {
                m.place == Place::All && m.flags.contains("\\Flagged")
            }
            (None, Some(l)) => m.place == Place::All && m.labels.contains(&l),
            (None, None) => false,
        }
    }

    /// After a change to a message: which folders show it now?
    fn settle(&mut self, id: u64) {
        self.modseq += 1;
        let modseq = self.modseq;
        if let Some(m) = self.mails.get_mut(&id) {
            m.modseq = modseq;
        }
        let names: Vec<String> = self.folders.keys().cloned().collect();
        for name in names {
            let holds = self.mails.get(&id).is_some_and(|m| self.holds(&name, m));
            let f = self.folders.get_mut(&name).unwrap();
            let uid = f.uids.iter().find(|(_, i)| **i == id).map(|(uid, _)| *uid);
            match (holds, uid) {
                (true, None) => {
                    f.uids.insert(f.next, id);
                    f.next += 1;
                    f.highest = modseq;
                }
                (true, Some(_)) => f.highest = modseq,
                (false, Some(uid)) => {
                    f.uids.remove(&uid);
                    f.deleted.remove(&uid);
                }
                (false, None) => {}
            }
        }
    }

    /// Adds a message, or finds the one that is the same.
    fn add(&mut self, raw: &[u8], date: i64, place: Place, labels: &[&str], flags: &[&str]) -> u64 {
        for l in labels.iter().filter(|l| !l.starts_with('\\')) {
            self.add_folder(l);
        }
        let known = self
            .mails
            .iter()
            .find(|(_, m)| m.raw == raw && m.place == place)
            .map(|(id, _)| *id);
        let id = known.unwrap_or_else(|| {
            self.next_id += 7;
            self.next_id
        });
        let new = Mail {
            thread: id,
            raw: raw.to_vec(),
            date,
            place,
            labels: BTreeSet::new(),
            flags: BTreeSet::new(),
            modseq: 0,
        };
        let m = self.mails.entry(id).or_insert(new);
        m.labels.extend(labels.iter().map(|l| (*l).to_owned()));
        m.flags.extend(flags.iter().map(|f| (*f).to_owned()));
        self.settle(id);
        id
    }

    pub fn deliver(&mut self, raw: &[u8], date: i64, labels: &[&str], flags: &[&str]) -> u64 {
        self.add(raw, date, Place::All, labels, flags)
    }

    pub fn relabel(&mut self, id: u64, add: &[&str], remove: &[&str]) {
        for l in add.iter().filter(|l| !l.starts_with('\\')) {
            self.add_folder(l);
        }
        let m = self.mails.get_mut(&id).unwrap();
        m.labels.retain(|l| !remove.contains(&l.as_str()));
        m.labels.extend(add.iter().map(|l| (*l).to_owned()));
        self.settle(id);
    }

    pub fn flag(&mut self, id: u64, add: &[&str], remove: &[&str]) {
        let m = self.mails.get_mut(&id).unwrap();
        m.flags.retain(|l| !remove.contains(&l.as_str()));
        m.flags.extend(add.iter().map(|l| (*l).to_owned()));
        self.settle(id);
    }

    pub fn move_to(&mut self, id: u64, place: Place) {
        let m = self.mails.get_mut(&id).unwrap();
        if m.place != place {
            m.place = place;
            m.labels.clear();
            self.settle(id);
        }
    }

    /// Whether it is marked as deleted in this folder.
    pub fn is_marked(&self, folder: &str, id: u64) -> bool {
        let uid = self.uid(folder, id);
        uid.is_some_and(|uid| self.folders[folder].deleted.contains(&uid))
    }

    pub fn mark(&mut self, folder: &str, id: u64, on: bool) {
        let uid = self.uid(folder, id).unwrap();
        let deleted = &mut self.folders.get_mut(folder).unwrap().deleted;
        if on {
            deleted.insert(uid);
        } else {
            deleted.remove(&uid);
        }
        self.settle(id);
    }

    pub fn delete(&mut self, id: u64) {
        self.mails.remove(&id);
        self.settle(id);
    }

    pub fn rename_label(&mut self, old: &str, new: &str) {
        let below = format!("{old}/");
        let names: Vec<String> = self
            .folders
            .keys()
            .filter(|n| *n == old || n.starts_with(&below))
            .cloned()
            .collect();
        for name in names {
            let to = format!("{new}{}", &name[old.len()..]);
            let f = self.folders.remove(&name).unwrap();
            for id in f.uids.values() {
                let m = self.mails.get_mut(id).unwrap();
                m.labels.remove(&name);
                m.labels.insert(to.clone());
            }
            self.folders.insert(to, f);
        }
    }

    pub fn delete_label(&mut self, name: &str) {
        let Some(f) = self.folders.remove(name) else {
            return;
        };
        for id in f.uids.values() {
            self.mails.get_mut(id).unwrap().labels.remove(name);
            self.settle(*id);
        }
    }

    /// The UIDs in a folder with what they stand for.
    pub fn list(&self, folder: &str) -> Vec<(u32, u64)> {
        self.folders[folder]
            .uids
            .iter()
            .map(|(u, i)| (*u, *i))
            .collect()
    }

    pub fn uid(&self, folder: &str, id: u64) -> Option<u32> {
        self.folders[folder]
            .uids
            .iter()
            .find(|(_, i)| **i == id)
            .map(|(u, _)| *u)
    }

    pub fn uidvalidity(&self, folder: &str) -> u32 {
        self.folders[folder].uidvalidity
    }

    pub fn label_names(&self) -> Vec<String> {
        self.folders
            .keys()
            .filter(|n| *n != "INBOX" && !n.starts_with(self.names.root))
            .cloned()
            .collect()
    }
}

pub struct Google {
    world: Arc<Mutex<World>>,
    pub port: u16,
}

impl Google {
    pub fn new(names: Names) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let world = Arc::new(Mutex::new(World::new(names)));
        let shared = Arc::downgrade(&world);
        std::thread::spawn(move || {
            for io in listener.incoming() {
                let (Ok(io), Some(world)) = (io, shared.upgrade()) else {
                    return;
                };
                std::thread::spawn(move || {
                    lock(&world).connections += 1;
                    let _ = Session::new(io, world.clone()).run();
                    lock(&world).connections -= 1;
                });
            }
        });
        Self { world, port }
    }

    pub fn world(&self) -> MutexGuard<'_, World> {
        lock(&self.world)
    }
}

fn lock(w: &Mutex<World>) -> MutexGuard<'_, World> {
    w.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A piece of a command.
#[derive(Debug, Clone, PartialEq)]
enum Token {
    Atom(String),
    Text(Vec<u8>),
    List(Vec<Token>),
}

impl Token {
    fn text(&self) -> String {
        match self {
            Self::Atom(a) => a.clone(),
            Self::Text(t) => String::from_utf8_lossy(t).into_owned(),
            Self::List(l) => l.iter().map(Self::text).collect::<Vec<_>>().join(" "),
        }
    }
    fn items(&self) -> Vec<Self> {
        match self {
            Self::List(l) => l.clone(),
            other => vec![other.clone()],
        }
    }
}

/// Reads tokens up to the end or a closing bracket.
fn tokens(b: &[u8], at: &mut usize) -> Vec<Token> {
    let mut out = Vec::new();
    while let Some(c) = b.get(*at) {
        match c {
            b' ' => *at += 1,
            b'(' => {
                *at += 1;
                out.push(Token::List(tokens(b, at)));
            }
            b')' => {
                *at += 1;
                return out;
            }
            b'"' => {
                *at += 1;
                let mut text = Vec::new();
                while b[*at] != b'"' {
                    *at += usize::from(b[*at] == b'\\');
                    text.push(b[*at]);
                    *at += 1;
                }
                *at += 1;
                out.push(Token::Text(text));
            }
            b'{' => {
                let end = *at + b[*at..].iter().position(|c| *c == b'}').unwrap();
                let n: usize = String::from_utf8_lossy(&b[*at + 1..end])
                    .trim_end_matches('+')
                    .parse()
                    .unwrap();
                out.push(Token::Text(b[end + 3..end + 3 + n].to_vec()));
                *at = end + 3 + n;
            }
            _ => {
                let start = *at;
                let mut brackets = 0;
                while let Some(c) = b.get(*at) {
                    match c {
                        b'[' => brackets += 1,
                        b']' => brackets -= 1,
                        b' ' | b'(' | b')' if brackets == 0 => break,
                        _ => {}
                    }
                    *at += 1;
                }
                out.push(Token::Atom(
                    String::from_utf8_lossy(&b[start..*at]).into_owned(),
                ));
            }
        }
    }
    out
}

struct Session {
    world: Arc<Mutex<World>>,
    reader: BufReader<TcpStream>,
    writer: TcpStream,
    /// Name, whether it can be changed, and the UIDs the client knows of.
    open: Option<(String, bool, Vec<u32>)>,
    /// Flags have been reported up to here.
    reported: u64,
    /// Of the command that is being answered.
    tag: String,
}

const BEFORE: &str = "IMAP4rev1 UNSELECT IDLE NAMESPACE QUOTA ID XLIST CHILDREN X-GM-EXT-1 XYZZY SASL-IR \
    AUTH=XOAUTH2 AUTH=PLAIN AUTH=PLAIN-CLIENTTOKEN AUTH=OAUTHBEARER";
const AFTER: &str = "IMAP4rev1 UNSELECT IDLE NAMESPACE QUOTA ID XLIST CHILDREN X-GM-EXT-1 UIDPLUS ENABLE MOVE \
    CONDSTORE ESEARCH UTF8=ACCEPT LIST-EXTENDED LIST-STATUS LITERAL- SPECIAL-USE APPENDLIMIT=35651584";

impl Session {
    fn new(io: TcpStream, world: Arc<Mutex<World>>) -> Self {
        io.set_nodelay(true).unwrap();
        Self {
            world,
            writer: io.try_clone().unwrap(),
            reader: BufReader::new(io),
            open: None,
            reported: 0,
            tag: String::new(),
        }
    }

    fn say(&mut self, line: &str) -> std::io::Result<()> {
        self.writer.write_all(line.as_bytes())?;
        self.writer.write_all(b"\r\n")
    }

    /// A command with its literals.
    fn command(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        let mut all = Vec::new();
        loop {
            let start = all.len();
            self.reader.read_until(b'\n', &mut all)?;
            if all.len() == start || !all.ends_with(b"\r\n") {
                // The connection has ended, perhaps in the middle of a command.
                return Ok(None);
            }
            let line = String::from_utf8_lossy(&all[start..]).trim_end().to_owned();
            let Some((_, size)) = line.strip_suffix('}').and_then(|l| l.rsplit_once('{')) else {
                all.truncate(all.len() - 2);
                return Ok(Some(all));
            };
            let n: usize = size.trim_end_matches('+').parse().unwrap();
            if !size.ends_with('+') {
                self.say("+ go ahead")?;
            } else if n > 4096 {
                lock(&self.world)
                    .complaints
                    .push(format!("a literal of {n} bytes without asking"));
            }
            let from = all.len();
            all.resize(from + n, 0);
            self.reader.read_exact(&mut all[from..])?;
        }
    }

    fn run(&mut self) -> std::io::Result<()> {
        self.say("* OK Gimap ready for requests from 203.0.113.5 a1b2c3")?;
        let mut signed_in = false;
        while let Some(raw) = self.command()? {
            let text = String::from_utf8_lossy(&raw).into_owned();
            let (tag, rest) = text.split_once(' ').unwrap_or((&text, ""));
            self.tag = tag.to_owned();
            let words = tokens(&raw, &mut (tag.len() + 1));
            let mut words = words.into_iter();
            let mut verb = words
                .next()
                .map(|t| t.text().to_uppercase())
                .unwrap_or_default();
            let by_uid = verb == "UID";
            if by_uid {
                verb = words
                    .next()
                    .map(|t| t.text().to_uppercase())
                    .unwrap_or_default();
            }
            let args: Vec<Token> = words.collect();
            let secret = matches!(verb.as_str(), "LOGIN" | "AUTHENTICATE" | "APPEND");
            lock(&self.world).commands.push(if secret {
                verb.clone()
            } else {
                rest.to_owned()
            });
            let answer = match verb.as_str() {
                "CAPABILITY" => {
                    self.say(&format!(
                        "* CAPABILITY {}",
                        if signed_in { AFTER } else { BEFORE }
                    ))?;
                    "OK Thats all she wrote! a1b2c3".to_owned()
                }
                "LOGIN" | "AUTHENTICATE" => {
                    signed_in = true;
                    lock(&self.world).logins += 1;
                    self.say(&format!("* CAPABILITY {AFTER}"))?;
                    "OK joe@example.com authenticated (Success)".into()
                }
                "ID" => {
                    self.say("* ID (\"name\" \"GImap\" \"vendor\" \"Google, Inc.\")")?;
                    "OK Success".into()
                }
                "LOGOUT" => {
                    self.say("* BYE LOGOUT Requested")?;
                    return self.say(&format!("{tag} OK 73 good day (Success)"));
                }
                _ if !signed_in => "BAD Unknown command".into(),
                "IDLE" => {
                    self.say("+ idling")?;
                    self.idle()?;
                    "OK IDLE terminated (Success)".into()
                }
                _ => self.answer(&verb, by_uid, &args)?,
            };
            if !matches!(verb.as_str(), "FETCH" | "STORE" | "SEARCH") || by_uid {
                self.news()?;
            }
            self.say(&format!("{tag} {answer}"))?;
        }
        Ok(())
    }

    fn idle(&mut self) -> std::io::Result<()> {
        self.writer
            .set_read_timeout(Some(Duration::from_millis(5)))?;
        let mut line = Vec::new();
        loop {
            self.news()?;
            match self.reader.read_until(b'\n', &mut line) {
                Ok(_) => break,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => return Err(e),
            }
        }
        self.writer.set_read_timeout(None)
    }

    /// What has happened in the open folder: removed messages, new ones, and flags, but not labels.
    fn news(&mut self) -> std::io::Result<()> {
        let Some((name, writable, known)) = self.open.take() else {
            return Ok(());
        };
        let mut lines = Vec::new();
        let world = lock(&self.world);
        let Some(f) = world.folders.get(&name) else {
            self.open = Some((name, writable, known));
            return Ok(());
        };
        let mut known = known;
        for i in (0..known.len()).rev() {
            if !f.uids.contains_key(&known[i]) {
                known.remove(i);
                lines.push(format!("* {} EXPUNGE", i + 1));
            }
        }
        let last = known.last().copied().unwrap_or(0);
        let new: Vec<u32> = f.uids.keys().copied().filter(|u| *u > last).collect();
        if !new.is_empty() {
            known.extend(new);
            lines.push(format!("* {} EXISTS", known.len()));
        }
        for (i, uid) in known.iter().enumerate() {
            let m = &world.mails[&f.uids[uid]];
            if m.modseq > self.reported && last >= *uid {
                lines.push(format!(
                    "* {} FETCH (UID {uid} MODSEQ ({}) FLAGS ({}))",
                    i + 1,
                    m.modseq,
                    flags(m, f, *uid)
                ));
            }
        }
        self.reported = world.modseq;
        drop(world);
        self.open = Some((name, writable, known));
        for l in lines {
            self.say(&l)?;
        }
        Ok(())
    }

    fn answer(&mut self, verb: &str, by_uid: bool, args: &[Token]) -> std::io::Result<String> {
        let shared = self.world.clone();
        let mut world = lock(&shared);
        let name = args.first().map(Token::text).map(|n| {
            if n.eq_ignore_ascii_case("INBOX") {
                "INBOX".into()
            } else {
                n
            }
        });
        let name = name.unwrap_or_default();
        let ok = |s: &str| Ok(format!("OK {s}(Success)"));
        let unknown = |n: &str| Ok(format!("NO [NONEXISTENT] Unknown Mailbox: {n} (Failure)"));
        match verb {
            "NOOP" | "SUBSCRIBE" | "UNSUBSCRIBE" => ok(""),
            "ENABLE" => {
                self.say("* ENABLED CONDSTORE")?;
                ok("")
            }
            "NAMESPACE" => {
                self.say("* NAMESPACE ((\"\" \"/\")) NIL NIL")?;
                ok("")
            }
            "LIST" | "LSUB" => {
                let pattern = args.get(1).map(Token::text).unwrap_or_default();
                let fits = |n: &str| match pattern.strip_suffix('*') {
                    Some(start) => n.starts_with(start),
                    None => n == pattern,
                };
                let mut lines = Vec::new();
                let wants_status = args
                    .iter()
                    .any(|a| a.items().iter().any(|i| i.text() == "STATUS"));
                let root = world.names.root.to_owned();
                if fits(&root) {
                    lines.push(format!(
                        "* {verb} (\\HasChildren \\Noselect) \"/\" \"{root}\""
                    ));
                }
                for (n, f) in world
                    .folders
                    .iter()
                    .filter(|(n, _)| fits(n) && !world.hidden.contains(*n))
                {
                    let below = format!("{n}/");
                    let mut a = if world.folders.keys().any(|k| k.starts_with(&below)) {
                        "\\HasChildren"
                    } else {
                        "\\HasNoChildren"
                    }
                    .to_owned();
                    let special = match world.label_of(n).as_deref() {
                        _ if n == "INBOX" => "",
                        Some("\\Sent") => " \\Sent",
                        Some("\\Draft") => " \\Drafts",
                        Some("\\Starred") => " \\Flagged",
                        Some("\\Important") => " \\Important",
                        Some(_) => "",
                        None => match world.place_of(n) {
                            Some(Place::All) => " \\All",
                            Some(Place::Spam) => " \\Junk",
                            _ => " \\Trash",
                        },
                    };
                    a.push_str(special);
                    lines.push(format!("* {verb} ({a}) \"/\" {}", quoted(n)));
                    if wants_status {
                        lines.push(status(&world, n, f));
                    }
                }
                for l in lines {
                    self.say(&l)?;
                }
                ok("")
            }
            "STATUS" => match world
                .folders
                .get(&name)
                .filter(|_| !world.hidden.contains(&name))
            {
                None => unknown(&name),
                Some(f) => {
                    let line = status(&world, &name, f);
                    self.say(&line)?;
                    ok("")
                }
            },
            "SELECT" | "EXAMINE" => {
                self.open = None;
                let Some(f) = world
                    .folders
                    .get(&name)
                    .filter(|_| !world.hidden.contains(&name))
                else {
                    return Ok(format!(
                        "NO [NONEXISTENT] Unknown Mailbox: {name} (now in authenticated state) (Failure)"
                    ));
                };
                let (v, n, h, count) = (f.uidvalidity, f.next, f.highest, f.uids.len());
                let uids: Vec<u32> = f.uids.keys().copied().collect();
                self.reported = world.modseq;
                let mode = if verb == "SELECT" {
                    "READ-WRITE"
                } else {
                    "READ-ONLY"
                };
                let permanent = if verb == "SELECT" {
                    "\\Answered \\Flagged \\Draft \\Deleted \\Seen $NotPhishing $Phishing \\*"
                } else {
                    ""
                };
                for l in [
                    "* FLAGS (\\Answered \\Flagged \\Draft \\Deleted \\Seen $NotPhishing $Phishing)".to_owned(),
                    format!("* OK [PERMANENTFLAGS ({permanent})] Flags permitted."),
                    format!("* OK [UIDVALIDITY {v}] UIDs valid."),
                    format!("* {count} EXISTS"),
                    "* 0 RECENT".to_owned(),
                    format!("* OK [UIDNEXT {n}] Predicted next UID."),
                    format!("* OK [HIGHESTMODSEQ {h}]"),
                ] {
                    self.say(&l)?;
                }
                self.open = Some((name.clone(), verb == "SELECT", uids));
                Ok(format!("OK [{mode}] {name} selected. (Success)"))
            }
            "CREATE" => {
                if world.folders.contains_key(&name) {
                    return Ok("NO [ALREADYEXISTS] Duplicate folder name (Failure)".into());
                }
                if name.starts_with(world.names.root)
                    || ["trash", "spam", "sent"].contains(&name.to_lowercase().as_str())
                {
                    return Ok("NO [CANNOT] Invalid folder name (Failure)".into());
                }
                world.add_folder(&name);
                ok("")
            }
            "RENAME" => {
                let to = args[1].text();
                if !world.folders.contains_key(&name) {
                    return unknown(&name);
                }
                if world.folders.contains_key(&to) {
                    return Ok("NO [ALREADYEXISTS] Folder name conflicts with existing folder name. (Failure)".into());
                }
                world.rename_label(&name, &to);
                ok("")
            }
            "DELETE" => {
                if !world.folders.contains_key(&name) {
                    return unknown(&name);
                }
                if world.label_of(&name).is_none_or(|l| l.starts_with('\\')) {
                    return Ok("NO [CANNOT] Cannot delete system folder (Failure)".into());
                }
                world.delete_label(&name);
                ok("")
            }
            "APPEND" => {
                let Token::Text(raw) = args.last().unwrap() else {
                    panic!("no message")
                };
                let flags = args.iter().find_map(|a| {
                    if let Token::List(l) = a {
                        Some(l.clone())
                    } else {
                        None
                    }
                });
                let flags: Vec<String> =
                    flags.unwrap_or_default().iter().map(Token::text).collect();
                let flags: Vec<&str> = flags.iter().map(String::as_str).collect();
                if !world.folders.contains_key(&name) {
                    return Ok("NO [TRYCREATE] Folder doesn't exist. (Failure)".into());
                }
                let place = world.place_of(&name).unwrap_or(Place::All);
                let label = world.label_of(&name);
                let id = world.add(
                    raw,
                    1_766_000_000,
                    place,
                    &label.iter().map(String::as_str).collect::<Vec<_>>(),
                    &flags,
                );
                let (v, uid) = (world.uidvalidity(&name), world.uid(&name, id).unwrap());
                Ok(format!("OK [APPENDUID {v} {uid}] (Success)"))
            }
            "GETQUOTAROOT" => {
                self.say("* QUOTAROOT \"INBOX\" \"\"")?;
                self.say("* QUOTA \"\" (STORAGE 5 15728640)")?;
                ok("")
            }
            _ => {
                let Some((folder, writable, known)) = self.open.clone() else {
                    return Ok(format!("BAD {verb} not allowed now."));
                };
                drop(world);
                self.on_messages(verb, by_uid, args, &folder, writable, &known)
            }
        }
    }

    fn on_messages(
        &mut self,
        verb: &str,
        by_uid: bool,
        args: &[Token],
        folder: &str,
        writable: bool,
        known: &[u32],
    ) -> std::io::Result<String> {
        let shared = self.world.clone();
        let mut world = lock(&shared);
        let chosen = |set: &str| -> Vec<(usize, u32)> {
            let last = if by_uid {
                known.last().copied().unwrap_or(0)
            } else {
                known.len() as u32
            };
            let set = ranges(set, last);
            let all = known.iter().enumerate().map(|(i, uid)| (i + 1, *uid));
            all.filter(|(seq, uid)| {
                set.iter()
                    .any(|(a, b)| (*a..=*b).contains(&if by_uid { *uid } else { *seq as u32 }))
            })
            .collect()
        };
        let set = args.first().map(Token::text).unwrap_or_default();
        match verb {
            "FETCH" => {
                let since = args
                    .get(2)
                    .map(Token::items)
                    .filter(|l| l[0].text() == "CHANGEDSINCE")
                    .map(|l| l[1].text().parse::<u64>().unwrap());
                let mut out = Vec::new();
                for (seq, uid) in chosen(&set) {
                    let f = &world.folders[folder];
                    let Some(m) = f.uids.get(&uid).map(|id| (id, &world.mails[id])) else {
                        continue;
                    };
                    if since.is_some_and(|s| m.1.modseq <= s) {
                        continue;
                    }
                    out.extend(fetch(
                        &world,
                        folder,
                        f,
                        seq,
                        uid,
                        *m.0,
                        m.1,
                        &args[1].items(),
                        by_uid,
                        since.is_some(),
                    ));
                }
                drop(world);
                self.writer.write_all(&out)?;
                Ok("OK Success".into())
            }
            "STORE" => {
                if !writable {
                    return Ok("NO [READ-ONLY] Folder is read-only. (Failure)".into());
                }
                let what = args[1].text().to_uppercase();
                let list: Vec<String> = args[2].items().iter().map(Token::text).collect();
                let list: Vec<&str> = list.iter().map(String::as_str).collect();
                let (none, adds) = (Vec::new(), what.starts_with('+'));
                let (add, remove) = if adds { (&list, &none) } else { (&none, &list) };
                let mut out = Vec::new();
                for (seq, uid) in chosen(&set) {
                    let Some(id) = world.folders[folder].uids.get(&uid).copied() else {
                        continue;
                    };
                    let labels = what.contains("X-GM-LABELS");
                    if labels {
                        if world.place_of(folder) != Some(Place::All) {
                            world.complaints.push(format!("labels changed in {folder}"));
                        }
                        world.relabel(id, add, remove);
                    } else {
                        if list.contains(&"\\Deleted") {
                            if !matches!(world.place_of(folder), Some(Place::Spam | Place::Trash)) {
                                world
                                    .complaints
                                    .push(format!("a message was marked as deleted in {folder}"));
                            }
                            let f = world.folders.get_mut(folder).unwrap();
                            if adds {
                                f.deleted.insert(uid)
                            } else {
                                f.deleted.remove(&uid)
                            };
                        }
                        let real = |l: &[&'_ str]| {
                            l.iter()
                                .filter(|f| **f != "\\Deleted")
                                .map(|f| (*f).to_owned())
                                .collect::<Vec<_>>()
                        };
                        let (a, r) = (real(add), real(remove));
                        world.flag(
                            id,
                            &a.iter().map(String::as_str).collect::<Vec<_>>(),
                            &r.iter().map(String::as_str).collect::<Vec<_>>(),
                        );
                    }
                    if !what.contains("SILENT") {
                        let f = &world.folders[folder];
                        let item = Token::Atom(if labels { "X-GM-LABELS" } else { "FLAGS" }.into());
                        if let Some(id) = f.uids.get(&uid) {
                            out.extend(fetch(
                                &world,
                                folder,
                                f,
                                seq,
                                uid,
                                *id,
                                &world.mails[id],
                                &[item],
                                by_uid,
                                true,
                            ));
                        }
                    }
                }
                drop(world);
                self.writer.write_all(&out)?;
                Ok("OK Success".into())
            }
            "COPY" | "MOVE" => {
                let to = args[1].text();
                if !world.folders.contains_key(&to) || world.hidden.contains(&to) {
                    return Ok(format!("NO [TRYCREATE] No folder {to} (Failure)"));
                }
                let (mut old, mut new) = (Vec::new(), Vec::new());
                for (_, uid) in chosen(&set) {
                    let Some(id) = world.folders[folder].uids.get(&uid).copied() else {
                        continue;
                    };
                    let from = world.label_of(folder);
                    let (place, label) = (world.place_of(&to), world.label_of(&to));
                    if verb == "COPY" && place.is_some() {
                        world.complaints.push(format!("a copy to {to}"));
                    }
                    world.move_to(id, place.unwrap_or(Place::All));
                    let gone = from.filter(|_| verb == "MOVE" && place.is_none());
                    let (add, remove) = (label.as_slice(), gone.as_slice());
                    let list = |l: &[String]| l.to_vec();
                    let (add, remove) = (list(add), list(remove));
                    world.relabel(
                        id,
                        &add.iter().map(String::as_str).collect::<Vec<_>>(),
                        &remove.iter().map(String::as_str).collect::<Vec<_>>(),
                    );
                    old.push(uid.to_string());
                    new.push(world.uid(&to, id).unwrap().to_string());
                }
                let v = world.uidvalidity(&to);
                drop(world);
                if old.is_empty() {
                    return Ok("OK (Success)".into());
                }
                let code = format!("[COPYUID {v} {} {}]", old.join(","), new.join(","));
                if verb == "COPY" {
                    return Ok(format!("OK {code} (Success)"));
                }
                self.say(&format!("* OK {code}"))?;
                Ok("OK (Success)".into())
            }
            "EXPUNGE" => {
                if !by_uid {
                    world.complaints.push("a plain EXPUNGE".into());
                }
                let marked = world.folders[folder].deleted.clone();
                let gone = if by_uid {
                    chosen(&set).into_iter().map(|(_, u)| u).collect()
                } else {
                    known.to_vec()
                };
                for uid in gone.into_iter().filter(|u| marked.contains(u)) {
                    if matches!(world.place_of(folder), Some(Place::Spam | Place::Trash))
                        && let Some(id) = world.folders[folder].uids.get(&uid).copied()
                    {
                        world.delete(id);
                    }
                }
                Ok("OK Success".into())
            }
            "SEARCH" => {
                let mut args = args.to_vec();
                let extended = args
                    .first()
                    .is_some_and(|a| a.text().eq_ignore_ascii_case("RETURN"));
                if extended {
                    args.drain(..2);
                }
                if args
                    .first()
                    .is_some_and(|a| a.text().eq_ignore_ascii_case("CHARSET"))
                {
                    args.drain(..2);
                }
                let mut found = Vec::new();
                for (i, uid) in known.iter().enumerate() {
                    let f = &world.folders[folder];
                    let Some(id) = f.uids.get(uid) else { continue };
                    let about = About {
                        world: &world,
                        folder,
                        seq: i as u32 + 1,
                        uid: *uid,
                        id: *id,
                        last: known.last().copied().unwrap_or(0),
                        count: known.len() as u32,
                    };
                    let mut rest = args.iter();
                    let mut fits = true;
                    while rest.len() > 0 {
                        fits &= about.fits(&mut rest);
                    }
                    if fits {
                        found.push(if by_uid { *uid } else { i as u32 + 1 });
                    }
                }
                drop(world);
                if extended {
                    let list: Vec<String> = found.iter().map(u32::to_string).collect();
                    let all = if list.is_empty() {
                        String::new()
                    } else {
                        format!(" ALL {}", list.join(","))
                    };
                    let by = if by_uid { " UID" } else { "" };
                    let line = format!("* ESEARCH (TAG \"{}\"){by}{all}", self.tag);
                    self.say(&line)?;
                } else {
                    let list: String = found.iter().map(|n| format!(" {n}")).collect();
                    self.say(&format!("* SEARCH{list}"))?;
                }
                Ok("OK SEARCH completed (Success)".into())
            }
            other => Ok(format!("BAD Unknown command {other}")),
        }
    }
}

fn flags(m: &Mail, f: &Folder, uid: u32) -> String {
    let mut all: Vec<&str> = m.flags.iter().map(String::as_str).collect();
    if f.deleted.contains(&uid) {
        all.push("\\Deleted");
    }
    all.join(" ")
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('\\', "\\\\").replace('"', "\\\""))
}

fn status(w: &World, name: &str, f: &Folder) -> String {
    let unseen = f
        .uids
        .values()
        .filter(|id| !w.mails[id].flags.contains("\\Seen"))
        .count();
    format!(
        "* STATUS {} (MESSAGES {} UIDNEXT {} UIDVALIDITY {} UNSEEN {unseen} HIGHESTMODSEQ {})",
        quoted(name),
        f.uids.len(),
        f.next,
        f.uidvalidity,
        f.highest
    )
}

fn ranges(set: &str, last: u32) -> Vec<(u32, u32)> {
    let number = |s: &str| if s == "*" { last } else { s.parse().unwrap() };
    set.split(',')
        .map(|r| {
            let (a, b) = r.split_once(':').unwrap_or((r, r));
            let (a, b) = (number(a), number(b));
            (a.min(b), a.max(b))
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn fetch(
    w: &World,
    name: &str,
    f: &Folder,
    seq: usize,
    uid: u32,
    id: u64,
    m: &Mail,
    items: &[Token],
    by_uid: bool,
    modseq: bool,
) -> Vec<u8> {
    let (head, body) = split(&m.raw);
    let mut out = Vec::new();
    let mut add = |name: &str, value: &[u8]| {
        out.extend(
            if out.is_empty() {
                format!("* {seq} FETCH (")
            } else {
                " ".into()
            }
            .into_bytes(),
        );
        out.extend_from_slice(name.as_bytes());
        out.push(b' ');
        out.extend_from_slice(value);
    };
    let literal = |b: &[u8]| [format!("{{{}}}\r\n", b.len()).as_bytes(), b].concat();
    let mut said_uid = false;
    for item in items {
        let item = item.text();
        let upper = item.to_uppercase();
        match upper.as_str() {
            "UID" => {
                said_uid = true;
                add("UID", uid.to_string().as_bytes());
            }
            "FLAGS" => add("FLAGS", format!("({})", flags(m, f, uid)).as_bytes()),
            "X-GM-MSGID" => add("X-GM-MSGID", id.to_string().as_bytes()),
            "X-GM-THRID" => add("X-GM-THRID", m.thread.to_string().as_bytes()),
            "X-GM-LABELS" => {
                let mut labels: Vec<String> = m.labels.iter().cloned().collect();
                if m.flags.contains("\\Flagged") {
                    labels.push("\\Starred".into());
                }
                let own = w.label_of(name);
                let written: Vec<String> = labels
                    .iter()
                    .filter(|l| Some(*l) != own.as_ref())
                    .map(|l| {
                        let plain = l
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"&-/".contains(&b));
                        if plain { l.clone() } else { quoted(l) }
                    })
                    .collect();
                add("X-GM-LABELS", format!("({})", written.join(" ")).as_bytes());
            }
            "INTERNALDATE" => add("INTERNALDATE", format!("\"{}\"", date(m.date)).as_bytes()),
            "RFC822.SIZE" => add("RFC822.SIZE", m.raw.len().to_string().as_bytes()),
            "BODYSTRUCTURE" => {
                let lines = body.iter().filter(|b| **b == b'\n').count();
                add(
                    "BODYSTRUCTURE",
                    format!("(\"TEXT\" \"PLAIN\" (\"CHARSET\" \"UTF-8\") NIL NIL \"7BIT\" {} {lines} NIL NIL NIL)", body.len()).as_bytes(),
                );
            }
            _ if upper.starts_with("BODY.PEEK[") => {
                let section = &item[10..item.find(']').unwrap()];
                let data = match section.split_once(' ') {
                    Some(("HEADER.FIELDS", list)) => {
                        let wanted = list.trim_matches(['(', ')']).to_uppercase();
                        fields(head, &wanted.split(' ').collect::<Vec<_>>())
                    }
                    _ if section.is_empty() => m.raw.clone(),
                    _ => body.to_vec(),
                };
                add(&format!("BODY[{section}]"), &literal(&data));
            }
            other => panic!("FETCH {other}?"),
        }
    }
    if by_uid && !said_uid {
        add("UID", uid.to_string().as_bytes());
    }
    if modseq {
        add("MODSEQ", format!("({})", m.modseq).as_bytes());
    }
    out.extend_from_slice(b")\r\n");
    out
}

fn split(raw: &[u8]) -> (&[u8], &[u8]) {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(raw.len(), |i| i + 4);
    raw.split_at(end)
}

fn fields(head: &[u8], wanted: &[&str]) -> Vec<u8> {
    let mut out = String::new();
    let mut on = false;
    for line in String::from_utf8_lossy(head).split_inclusive("\r\n") {
        if !line.starts_with([' ', '\t']) {
            on = line
                .split_once(':')
                .is_some_and(|(n, _)| wanted.contains(&n.to_uppercase().as_str()));
        }
        if on {
            out.push_str(line);
        }
    }
    out.push_str("\r\n");
    out.into_bytes()
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// ` 9-Dec-2025 08:00:00 +0000`
fn date(t: i64) -> String {
    let (y, m, d) = civil(t.div_euclid(86_400));
    let s = t.rem_euclid(86_400);
    format!(
        "{d:2}-{}-{y} {:02}:{:02}:{:02} +0000",
        MONTHS[m as usize - 1],
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

/// The date of a day since 1970.
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (
        doy - (153 * mp + 2) / 5 + 1,
        if mp < 10 { mp + 3 } else { mp - 9 },
    );
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// A message that is held against search criteria.
struct About<'a> {
    world: &'a World,
    folder: &'a str,
    seq: u32,
    uid: u32,
    id: u64,
    last: u32,
    count: u32,
}

impl About<'_> {
    fn fits(&self, rest: &mut std::slice::Iter<'_, Token>) -> bool {
        let key = rest.next().unwrap();
        if let Token::List(l) = key {
            let mut inner = l.iter();
            let mut fits = true;
            while inner.len() > 0 {
                fits &= self.fits(&mut inner);
            }
            return fits;
        }
        let m = &self.world.mails[&self.id];
        let f = &self.world.folders[self.folder];
        let mut word = || rest.next().map(Token::text).unwrap_or_default();
        let in_set = |set: &str, n: u32, last: u32| {
            ranges(set, last)
                .iter()
                .any(|(a, b)| (*a..=*b).contains(&n))
        };
        let text = |t: &str| {
            String::from_utf8_lossy(&m.raw)
                .to_lowercase()
                .contains(&t.to_lowercase())
        };
        match key.text().to_uppercase().as_str() {
            "ALL" => true,
            "UID" => in_set(&word(), self.uid, self.last),
            "DELETED" => f.deleted.contains(&self.uid),
            "UNDELETED" => !f.deleted.contains(&self.uid),
            "SEEN" => m.flags.contains("\\Seen"),
            "UNSEEN" => !m.flags.contains("\\Seen"),
            "FLAGGED" => m.flags.contains("\\Flagged"),
            "KEYWORD" => {
                let word = word();
                m.flags.iter().any(|f| f.eq_ignore_ascii_case(&word))
            }
            "OR" => {
                let (a, b) = (self.fits(rest), self.fits(rest));
                a || b
            }
            "SINCE" => m.date >= day(&word()),
            "BEFORE" => m.date < day(&word()),
            "TEXT" => text(&word()),
            "HEADER" => {
                let (name, value) = (word(), word());
                String::from_utf8_lossy(&fields(split(&m.raw).0, &[&name.to_uppercase()]))
                    .contains(&value)
            }
            "X-GM-MSGID" => word() == self.id.to_string(),
            "X-GM-LABELS" => {
                let label = word();
                m.labels.iter().any(|l| l.eq_ignore_ascii_case(&label))
            }
            "X-GM-RAW" => word().split(' ').all(|w| match w.split_once(':') {
                Some(("in", "inbox")) => m.labels.contains("\\Inbox"),
                Some(("in", "sent")) => m.labels.contains("\\Sent"),
                Some(("in", "drafts")) => m.labels.contains("\\Draft"),
                Some(("in", _)) => true,
                Some(("subject", t)) => {
                    String::from_utf8_lossy(&fields(split(&m.raw).0, &["SUBJECT"])).contains(t)
                }
                _ => text(w),
            }),
            set if set.starts_with(|c: char| c.is_ascii_digit() || c == '*') => {
                in_set(set, self.seq, self.count)
            }
            other => panic!("SEARCH {other}?"),
        }
    }
}

/// `17-Dec-2025`
fn day(s: &str) -> i64 {
    let mut parts = s.split('-');
    let (d, m, y) = (
        parts.next().unwrap(),
        parts.next().unwrap(),
        parts.next().unwrap(),
    );
    let month = MONTHS
        .iter()
        .position(|n| n.eq_ignore_ascii_case(m))
        .unwrap() as i64
        + 1;
    let (d, y): (i64, i64) = (d.trim().parse().unwrap(), y.parse().unwrap());
    let y = if month <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (month + if month > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    (era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468) * 86_400
}
