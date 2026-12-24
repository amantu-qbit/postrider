//! Putting generated mailboxes onto the servers.

use crate::generate::{Kind, Mail, Mailbox};
use crate::imap::encode_name;
use crate::{Server, Testbed, User};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, File, FileTimes};
use std::io::{ErrorKind, Write as _};
use std::os::unix::fs::{MetadataExt, chown, fchown};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// What is on the server after [`Testbed::fill`]: the truth to compare a client with.
#[derive(Debug, Clone)]
pub struct Filled {
    /// In the order in which they arrived.
    pub mails: Vec<Stored>,
}

/// A generated message on a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    /// As the server spells it. See [`decode_name`](crate::imap::decode_name).
    pub folder: String,
    /// The UID it has in this folder.
    pub uid: u32,
    /// As in IMAP. Stalwart returns keywords such as `$Forwarded` in lower case.
    pub flags: Vec<&'static str>,
    /// The internal date, Unix seconds.
    pub received_at: i64,
    /// As the server counts it, with CRLF at the end of every line.
    pub size: u64,
    /// Without angle brackets. `None` for some of the broken messages.
    pub message_id: Option<String>,
    /// What the generator made.
    pub kind: Kind,
    /// The same for messages of the same conversation.
    pub conversation: u32,
}

impl Filled {
    /// Folders with the number of their messages.
    pub fn folders(&self) -> BTreeMap<&str, usize> {
        let mut out = BTreeMap::new();
        for mail in &self.mails {
            *out.entry(mail.folder.as_str()).or_default() += 1;
        }
        out
    }

    /// The messages of one folder by ascending UID.
    pub fn folder(&self, name: &str) -> Vec<&Stored> {
        let mut out: Vec<&Stored> = self.mails.iter().filter(|m| m.folder == name).collect();
        out.sort_by_key(|m| m.uid);
        out
    }
}

impl Testbed {
    /// Put a generated mailbox onto the server, with folders, flags and dates.
    ///
    /// Dovecot gets the files directly in its storage, which takes a few seconds for 100 000
    /// messages. The user may have mail already and may be connected. UIDs have gaps, as they do in
    /// mailboxes from which mail has been deleted. Stalwart gets the messages through IMAP, which
    /// is slower.
    pub fn fill(&self, user: &User, mailbox: &Mailbox) -> Filled {
        match user.server {
            Server::Full | Server::Minimal => {
                let run = self.directory().join(user.server.directory());
                fill_dovecot(&run.join("users"), user, mailbox)
            }
            Server::Stalwart => self.fill_stalwart(user, mailbox),
        }
    }

    fn fill_stalwart(&self, user: &User, mailbox: &Mailbox) -> Filled {
        let mut imap = self.imap(user);
        let existing: BTreeSet<String> = imap.folders().into_iter().map(|f| f.name).collect();
        let used: BTreeSet<usize> = mailbox
            .order()
            .into_iter()
            .map(|(unit, turn)| mailbox.folder_of(unit, turn))
            .collect();
        let names: Vec<String> = mailbox
            .folders()
            .iter()
            .map(|f| encode_name(&name_on(user.server, f)))
            .collect();
        for &folder in &used {
            // Not all servers create the folders above by themselves.
            for (at, _) in names[folder]
                .match_indices('/')
                .chain([(names[folder].len(), "")])
            {
                let name = &names[folder][..at];
                if !existing.contains(name)
                    && imap
                        .try_command(&format!("STATUS \"{name}\" (MESSAGES)"))
                        .is_err()
                {
                    imap.create(name);
                }
            }
        }

        // The server uses one processor for each connection. All messages of a folder take the same
        // one, so that their UIDs are in the order of arrival.
        let mut load = [0; CONNECTIONS];
        let mut connection = vec![0; names.len()];
        let mut sizes = vec![0; names.len()];
        mailbox
            .order()
            .into_iter()
            .for_each(|(unit, turn)| sizes[mailbox.folder_of(unit, turn)] += 1);
        let mut largest_first: Vec<usize> = used.into_iter().collect();
        largest_first.sort_by_key(|&f| std::cmp::Reverse(sizes[f]));
        for folder in largest_first {
            connection[folder] = (0..CONNECTIONS).min_by_key(|&c| load[c]).unwrap_or(0);
            load[connection[folder]] += sizes[folder];
        }

        let by_name: BTreeMap<&str, usize> = mailbox
            .folders()
            .iter()
            .enumerate()
            .map(|(i, f)| (f.as_str(), i))
            .collect();
        let mut waiting: Vec<Batch> = names.iter().map(|_| Vec::new()).collect();
        let mut mails: Vec<(usize, Stored)> = std::thread::scope(|scope| {
            let (queues, writers): (Vec<_>, Vec<_>) = (0..CONNECTIONS)
                .map(|_| {
                    let (queue, batches) = std::sync::mpsc::sync_channel::<(usize, Batch)>(2);
                    let names = &names;
                    (
                        queue,
                        scope.spawn(move || store_batches(&mut self.imap(user), names, batches)),
                    )
                })
                .unzip();
            let send = |folder: usize, batch| {
                queues[connection[folder]]
                    .send((folder, batch))
                    .expect("a writer panicked")
            };
            for (number, mail) in mailbox.messages().enumerate() {
                let folder = by_name[mail.folder.as_str()];
                waiting[folder].push((number, mail));
                let size: usize = waiting[folder].iter().map(|(_, m)| m.raw.len()).sum();
                if size > 1_000_000 || waiting[folder].len() >= 200 {
                    send(folder, std::mem::take(&mut waiting[folder]));
                }
            }
            for (folder, batch) in waiting
                .into_iter()
                .enumerate()
                .filter(|(_, b)| !b.is_empty())
            {
                send(folder, batch);
            }
            drop(queues);
            writers
                .into_iter()
                .flat_map(|w| w.join().expect("a writer panicked"))
                .collect()
        });
        mails.sort_by_key(|(number, _)| *number);
        Filled {
            mails: mails.into_iter().map(|(_, m)| m).collect(),
        }
    }
}

/// To Stalwart, while a mailbox is written.
const CONNECTIONS: usize = 3;

/// Messages for one folder, with their numbers in the mailbox.
type Batch = Vec<(usize, Mail)>;

fn store_batches(
    imap: &mut crate::Imap,
    names: &[String],
    batches: std::sync::mpsc::Receiver<(usize, Batch)>,
) -> Vec<(usize, Stored)> {
    let mut out = Vec::new();
    for (folder, batch) in batches {
        let messages: Vec<(&[u8], &[&str], i64)> = batch
            .iter()
            .map(|(_, m)| (m.raw.as_slice(), m.flags.as_slice(), m.received_at))
            .collect();
        let uids = imap.append_all(&names[folder], &messages);
        for ((number, mail), uid) in batch.iter().zip(uids) {
            out.push((
                *number,
                stored(mail, names[folder].clone(), uid, mail.raw.len() as u64),
            ));
        }
    }
    out
}

/// How the server calls a folder of [`Mailbox`].
fn name_on(server: Server, folder: &str) -> String {
    match (server, folder) {
        (_, "INBOX") => folder.to_owned(),
        (Server::Full, _) => folder.to_owned(),
        (Server::Minimal, "Junk") => "INBOX.spam".to_owned(),
        (Server::Minimal, _) => format!("INBOX.{}", folder.replace('/', ".")),
        (Server::Stalwart, "Sent") => "Sent Items".to_owned(),
        (Server::Stalwart, "Trash") => "Deleted Items".to_owned(),
        (Server::Stalwart, "Junk") => "Junk Mail".to_owned(),
        (Server::Stalwart, _) => folder.to_owned(),
    }
}

fn stored(mail: &Mail, folder: String, uid: u32, size: u64) -> Stored {
    Stored {
        folder,
        uid,
        flags: mail.flags.clone(),
        received_at: mail.received_at,
        size,
        message_id: message_id(&mail.raw),
        kind: mail.kind,
        conversation: mail.conversation,
    }
}

/// The first id in the first Message-ID field.
fn message_id(raw: &[u8]) -> Option<String> {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(raw.len());
    let head = String::from_utf8_lossy(&raw[..end]);
    let mut lines = head.split("\r\n");
    let first = lines.find(|l| {
        l.get(..11)
            .is_some_and(|n| n.eq_ignore_ascii_case("Message-ID:"))
    })?;
    let mut value = first[11..].to_owned();
    for more in lines.take_while(|l| l.starts_with([' ', '\t'])) {
        value.push_str(more);
    }
    let (_, id) = value.split_once('<')?;
    let (id, _) = id.split_once('>')?;
    Some(id.to_owned())
}

// Maildir

/// The names that Dovecot gives to flags in file names, in the order in which they have to be.
const LETTERS: [(&str, char); 5] = [
    ("\\Draft", 'D'),
    ("\\Flagged", 'F'),
    ("\\Answered", 'R'),
    ("\\Seen", 'S'),
    ("\\Deleted", 'T'),
];

/// User and group of the mail, if they are somebody else than we.
type Owner = Option<(u32, u32)>;

fn fill_dovecot(users: &Path, user: &User, mailbox: &Mailbox) -> Filled {
    let meta = must(fs::metadata(users), "read", users);
    let own = fs::metadata("/proc/self").map(|m| m.uid()).ok();
    let owner = (own != Some(meta.uid())).then(|| (meta.uid(), meta.gid()));
    let home = users.join(user.local());
    make_directory(&home, owner);

    // Somebody's files have to have the owner of the directory from the first moment, or the server
    // could not read them in a mailbox that is in use.
    let order = mailbox.order();
    let mut folders: Vec<Option<Maildir>> = mailbox.folders().iter().map(|_| None).collect();
    let mut uids: Vec<Vec<u32>> = vec![Vec::new(); mailbox.conversations()];
    let mut gaps = 0x2545_f491_u32;
    for &(unit, turn) in &order {
        let folder = mailbox.folder_of(unit, turn);
        let name = &mailbox.folders()[folder];
        let maildir = folders[folder].get_or_insert_with(|| {
            let path = match (user.server, name.as_str()) {
                (_, "INBOX") => home.join("inbox"),
                (Server::Minimal, "Junk") => home.join("mail/spam"),
                _ => home.join("mail").join(encode_name(name)),
            };
            Maildir::open(
                &home,
                &path,
                encode_name(&name_on(user.server, name)),
                owner,
            )
        });
        // One message in ten was deleted, together with a few others.
        gaps = gaps.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        if gaps >> 24 < 25 {
            maildir.next += gaps >> 16 & 15;
        }
        // Within a conversation, turns are in the order of their dates.
        uids[unit].push(maildir.next);
        debug_assert_eq!(uids[unit].len(), turn + 1);
        maildir.next += 1;
    }
    for &(unit, turn) in &order {
        let folder = mailbox.folder_of(unit, turn);
        if let Some(maildir) = &mut folders[folder] {
            maildir.learn_keywords(mailbox.flags_of(unit, turn));
        }
    }

    let run = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, usize::from);
    let work = || {
        let mut done: Vec<(usize, usize, Stored, usize, String)> = Vec::new();
        loop {
            let unit = next.fetch_add(1, Ordering::Relaxed);
            if unit >= mailbox.conversations() {
                return done;
            }
            for (turn, mail) in mailbox.write(unit).into_iter().enumerate() {
                let folder = mailbox.folder_of(unit, turn);
                let maildir = folders[folder].as_ref().expect("opened above");
                let line_feeds = mail.raw.iter().zip([0].iter().chain(&mail.raw));
                let bare = line_feeds
                    .filter(|&(&b, &before)| b == b'\n' && before != b'\r')
                    .count();
                let size = (mail.raw.len() + bare) as u64;
                let base = format!(
                    "{}.M{unit}_{turn}P{run}.testbed,S={},W={size}",
                    mail.received_at,
                    mail.raw.len()
                );
                maildir.write(&base, &mail, owner);
                done.push((
                    unit,
                    turn,
                    stored(&mail, maildir.name.clone(), uids[unit][turn], size),
                    folder,
                    base,
                ));
            }
        }
    };
    let mut done: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("a writer panicked"))
            .collect()
    });
    done.sort_by_key(|(unit, turn, mail, ..)| (mail.received_at, *unit, *turn));

    let mut lines: Vec<String> = folders.iter().map(|_| String::new()).collect();
    for (_, _, mail, folder, base) in &done {
        let _ = writeln!(lines[*folder], "{} :{base}", mail.uid);
    }
    let mut subscribe = Vec::new();
    for ((maildir, lines), name) in folders.into_iter().zip(lines).zip(mailbox.folders()) {
        if let Some(maildir) = maildir {
            maildir.close(&lines, owner);
            subscribe.push(if user.server == Server::Minimal && name == "Junk" {
                "spam".to_owned()
            } else {
                encode_name(name)
            });
        }
    }
    add_subscriptions(&home.join("mail"), &subscribe, owner);
    Filled {
        mails: done.into_iter().map(|(_, _, mail, ..)| mail).collect(),
    }
}

/// A folder on disk, with the files that Dovecot keeps next to the messages.
struct Maildir {
    path: PathBuf,
    /// As IMAP shows it.
    name: String,
    /// The lines of `dovecot-uidlist` after the first one.
    uidlist: String,
    uidvalidity: u64,
    guid: String,
    /// The UID of the next message.
    next: u32,
    /// Their position is the letter in the file name.
    keywords: Vec<String>,
    _lock: Lock,
}

/// Whoever has this file may change the list of UIDs. Dovecot respects it, and it has to go away
/// even if a test panics, or the server would wait for it.
struct Lock(PathBuf);

impl Lock {
    fn take(path: PathBuf) -> Self {
        let start = Instant::now();
        while let Err(e) = File::options().write(true).create_new(true).open(&path) {
            assert!(
                e.kind() == ErrorKind::AlreadyExists,
                "cannot create {}: {e}",
                path.display()
            );
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "{} has been there for too long",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        Self(path)
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

impl Maildir {
    fn open(home: &Path, path: &Path, name: String, owner: Owner) -> Self {
        let mut directory = home.to_owned();
        for part in path
            .strip_prefix(home)
            .expect("a path below the home directory")
        {
            directory.push(part);
            make_directory(&directory, owner);
        }
        for part in ["cur", "new", "tmp"] {
            make_directory(&path.join(part), owner);
        }
        let lock = Lock::take(path.join("dovecot-uidlist.lock"));
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let mut out = Self {
            path: path.to_owned(),
            name,
            uidlist: String::new(),
            uidvalidity: now.as_secs(),
            guid: format!(
                "{:032x}",
                now.as_nanos() ^ u128::from(std::process::id()) << 96
            ),
            next: 1,
            keywords: Vec::new(),
            _lock: lock,
        };
        let list = fs::read_to_string(path.join("dovecot-uidlist")).unwrap_or_default();
        if let Some((head, rest)) = list.split_once('\n') {
            rest.clone_into(&mut out.uidlist);
            for word in head.split(' ').skip(1) {
                match word.split_at_checked(1) {
                    Some(("V", v)) => out.uidvalidity = v.parse().expect("a UIDVALIDITY"),
                    Some(("N", n)) => out.next = n.parse().expect("the next UID"),
                    Some(("G", g)) => g.clone_into(&mut out.guid),
                    _ => panic!("{} has an unknown format: {head}", path.display()),
                }
            }
            // When Dovecot adds a line it leaves the number in the first one as it is.
            let uids = rest
                .lines()
                .filter_map(|l| l.split(' ').next()?.parse::<u32>().ok());
            out.next = out.next.max(uids.max().unwrap_or(0) + 1);
        }
        let keywords = fs::read_to_string(path.join("dovecot-keywords")).unwrap_or_default();
        out.keywords = keywords
            .lines()
            .filter_map(|l| Some(l.split_once(' ')?.1.to_owned()))
            .collect();
        out
    }

    fn learn_keywords(&mut self, flags: &[&'static str]) {
        for &flag in flags.iter().filter(|f| !f.starts_with('\\')) {
            if !self.keywords.iter().any(|k| k == flag) {
                assert!(
                    self.keywords.len() < 26,
                    "no letter is left for {flag} in {}",
                    self.name
                );
                self.keywords.push(flag.to_owned());
            }
        }
    }

    fn write(&self, base: &str, mail: &Mail, owner: Owner) {
        let mut info: Vec<char> = LETTERS
            .iter()
            .filter(|(f, _)| mail.flags.contains(f))
            .map(|&(_, c)| c)
            .collect();
        let keywords = ('a'..='z')
            .zip(&self.keywords)
            .filter(|(_, k)| mail.flags.iter().any(|f| f == k));
        info.extend(keywords.map(|(letter, _)| letter));
        let path = self
            .path
            .join("cur")
            .join(format!("{base}:2,{}", info.into_iter().collect::<String>()));
        let received = UNIX_EPOCH + Duration::from_secs(mail.received_at.max(0) as u64);
        let write = || -> std::io::Result<()> {
            let mut file = File::options().write(true).create_new(true).open(&path)?;
            if let Some((uid, gid)) = owner {
                fchown(&file, Some(uid), Some(gid))?;
            }
            file.write_all(&mail.raw)?;
            // This is where Dovecot finds the internal date.
            file.set_times(FileTimes::new().set_modified(received))
        };
        must(write(), "write", &path);
    }

    /// Write the lists. The server may use the folder again when this is dropped.
    fn close(self, lines: &str, owner: Owner) {
        if !self.keywords.is_empty() {
            let text: String = self
                .keywords
                .iter()
                .enumerate()
                .map(|(i, k)| format!("{i} {k}\n"))
                .collect();
            replace(&self.path.join("dovecot-keywords"), &text, owner);
        }
        let Self {
            uidvalidity,
            next,
            guid,
            uidlist,
            ..
        } = &self;
        let text = format!("3 V{uidvalidity} N{next} G{guid}\n{uidlist}{lines}");
        replace(&self.path.join("dovecot-uidlist"), &text, owner);
    }
}

fn add_subscriptions(directory: &Path, names: &[String], owner: Owner) {
    make_directory(directory, owner);
    let path = directory.join("subscriptions");
    let mut text = fs::read_to_string(&path).unwrap_or_default();
    if text.is_empty() {
        text.push_str("V\t2\n\n");
    }
    for name in names.iter().filter(|n| *n != "INBOX") {
        let line = name.replace('/', "\t");
        if !text.lines().any(|l| l == line) {
            let _ = writeln!(text, "{line}");
        }
    }
    replace(&path, &text, owner);
}

/// Readers see the old or the new file, and never half of one.
fn replace(path: &Path, text: &str, owner: Owner) {
    let temporary = path.with_extension("testbed-new");
    must(fs::write(&temporary, text), "write", &temporary);
    if let Some((uid, gid)) = owner {
        must(
            chown(&temporary, Some(uid), Some(gid)),
            "change the owner of",
            &temporary,
        );
    }
    must(fs::rename(&temporary, path), "replace", path);
}

fn make_directory(path: &Path, owner: Owner) {
    match fs::create_dir(path) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        result => {
            must(result, "create", path);
            if let Some((uid, gid)) = owner {
                must(
                    chown(path, Some(uid), Some(gid)),
                    "change the owner of",
                    path,
                );
            }
        }
    }
}

fn must<T>(result: std::io::Result<T>, action: &str, path: &Path) -> T {
    result.unwrap_or_else(|e| panic!("cannot {action} {}: {e}", path.display()))
}
