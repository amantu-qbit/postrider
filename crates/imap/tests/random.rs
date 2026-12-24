//! Whatever happens in whatever order, in the end there is the same here as on the server, and on
//! the server what both sides wanted.
//!
//! Two programs work on one account: another one, directly, and ours, through a network that fails
//! at arbitrary bytes, at chosen words, and by calls that are dropped half way.
//! `PR_IMAP_SEEDS=100..200` tries other seeds than the usual ones.

mod common;

use bytes::Bytes;
use common::{
    Setup, id_of, in_time, mail,
    random::{Random, Shaky, number, seeds},
};
use pr_testbed::{Server, imap::Imap, lag::Lag};
use pr_types::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

const STEPS: usize = 45;
const WORDS: [&str; 6] = [
    "\\Seen",
    "\\Flagged",
    "\\Answered",
    "\\Draft",
    "work",
    "$label2",
];

/// What has to be on the server: the messages of each folder with their flags.
#[derive(Debug, Clone, Default)]
struct Truth {
    folders: BTreeMap<String, BTreeMap<usize, BTreeSet<String>>>,
    /// The number of the next message and of the next folder.
    next: (usize, usize),
    /// Messages that were copied. The others have to keep their one row.
    copied: BTreeSet<usize>,
}

impl Truth {
    fn names(&self) -> Vec<String> {
        self.folders.keys().cloned().collect()
    }

    fn new_message(&mut self) -> usize {
        self.next.0 += 1;
        self.next.0
    }

    fn new_folder(&mut self, s: &Setup) -> String {
        self.next.1 += 1;
        s.folder(&format!("F{}", self.next.1))
    }
}

/// The UIDs of messages in a folder, by number.
fn uids(other: &mut Imap, folder: &str) -> BTreeMap<usize, u32> {
    let all = other.messages(folder).into_iter();
    all.filter_map(|m| Some((number(&m.message_id?), m.uid)))
        .collect()
}

/// One of the things another program does.
fn meddle(r: &mut Random, truth: &mut Truth, s: &Setup) -> String {
    // Dovecot hangs up on those whose open folder we rename.
    let other = &mut s.other();
    let names = truth.names();
    let folder = r.pick(&names).clone();
    let there: Vec<usize> = truth.folders[&folder].keys().copied().collect();
    let some = r.some(&there, 12);
    let at = |other: &mut Imap, some: &[usize]| {
        let uids = uids(other, &folder);
        some.iter().map(|n| uids[n]).collect::<Vec<_>>()
    };
    match r.below(12) {
        0..=3 => {
            let new: Vec<usize> = (0..1 + r.below(15)).map(|_| truth.new_message()).collect();
            let mails: Vec<Vec<u8>> = new.iter().map(|n| mail(*n)).collect();
            let flags: Vec<Vec<&str>> = new
                .iter()
                .map(|_| WORDS.into_iter().filter(|_| r.chance(25)).collect())
                .collect();
            let all: Vec<(&[u8], &[&str], i64)> = new
                .iter()
                .enumerate()
                .map(|(i, n)| {
                    (
                        mails[i].as_slice(),
                        flags[i].as_slice(),
                        1_766_000_000 + *n as i64 * 60,
                    )
                })
                .collect();
            other.append_all(&folder, &all);
            for (n, f) in new.iter().zip(&flags) {
                let flags = f.iter().map(|f| (*f).to_owned()).collect();
                truth.folders.get_mut(&folder).unwrap().insert(*n, flags);
            }
            format!("they append {new:?} to {folder}")
        }
        4..=6 if !some.is_empty() => {
            let uids = at(other, &some);
            let (add, word) = (r.chance(60), *r.pick(&WORDS));
            other.store(
                &folder,
                &uids,
                if add { "+FLAGS" } else { "-FLAGS" },
                &[word],
            );
            for n in &some {
                let flags = truth.folders.get_mut(&folder).unwrap().get_mut(n).unwrap();
                if add {
                    flags.insert(word.to_owned())
                } else {
                    flags.remove(word)
                };
            }
            format!(
                "they {} {word} in {folder}: {some:?}",
                if add { "add" } else { "remove" }
            )
        }
        7 if !some.is_empty() => {
            let uids = at(other, &some);
            other.expunge(&folder, &uids);
            truth
                .folders
                .get_mut(&folder)
                .unwrap()
                .retain(|n, _| !some.contains(n));
            format!("they expunge {some:?} from {folder}")
        }
        8 | 9 if !some.is_empty() => {
            let to = r.pick(&names).clone();
            let some: Vec<usize> = some
                .into_iter()
                .filter(|n| !truth.folders[&to].contains_key(n))
                .collect();
            if some.is_empty() {
                return String::new();
            }
            let uids = at(other, &some);
            other.move_to(&folder, &uids, &to);
            for n in &some {
                let flags = truth.folders.get_mut(&folder).unwrap().remove(n).unwrap();
                truth.folders.get_mut(&to).unwrap().insert(*n, flags);
            }
            format!("they move {some:?} from {folder} to {to}")
        }
        10 => {
            let new = truth.new_folder(s);
            if folder == "INBOX" || r.chance(40) {
                other.create(&new);
                truth.folders.insert(new.clone(), BTreeMap::new());
                return format!("they create {new}");
            }
            other.rename(&folder, &new);
            let content = truth.folders.remove(&folder).unwrap();
            truth.folders.insert(new.clone(), content);
            format!("they rename {folder} to {new}")
        }
        11 if folder != "INBOX" && names.len() > 3 => {
            other.delete(&folder);
            truth.folders.remove(&folder);
            if r.chance(50) {
                return format!("they delete {folder}");
            }
            // The same name, but everything in it is new.
            other.create(&folder);
            truth.folders.insert(folder.clone(), BTreeMap::new());
            format!("they delete {folder} and make it again")
        }
        _ => String::new(),
    }
}

struct Ours<'a> {
    s: &'a Setup,
    program: Shaky<'a>,
}

/// What the user wants to happen to messages.
#[derive(Debug, Clone)]
enum Wish {
    Flags(Flags, bool),
    Label(&'static str, bool),
    Move(String),
    Copy(String),
    Delete,
}

impl Ours<'_> {
    /// Repeats an operation until it is done, as the engine does.
    async fn carry_out(&mut self, r: &mut Random, numbers: &[usize], folder: &str, wish: &Wish) {
        let mut left = numbers.to_vec();
        let mut retry = false;
        for round in 0..30 {
            let trouble = round < 3 && r.chance(60);
            let refs: Vec<(usize, RemoteRef)> = left
                .iter()
                .filter_map(|n| Some((*n, self.program.at(*n, Some(folder))?)))
                .collect();
            if refs.is_empty() {
                return;
            }
            let list: Vec<RemoteRef> = refs.iter().map(|(_, r)| r.clone()).collect();
            let label = |on: bool, l: &str| {
                if on {
                    vec![format!("kw:{l}")]
                } else {
                    Vec::new()
                }
            };
            let op = match wish {
                Wish::Flags(f, true) => RemoteOp::SetFlags {
                    refs: list,
                    add: *f,
                    remove: Flags::empty(),
                },
                Wish::Flags(f, false) => RemoteOp::SetFlags {
                    refs: list,
                    add: Flags::empty(),
                    remove: *f,
                },
                Wish::Label(l, on) => RemoteOp::SetLabels {
                    refs: list,
                    add: label(*on, l),
                    remove: label(!*on, l),
                },
                Wish::Move(to) => RemoteOp::Move {
                    refs: list,
                    from: folder.into(),
                    to: to.clone(),
                },
                Wish::Copy(to) => RemoteOp::Copy {
                    refs: list,
                    to: to.clone(),
                },
                Wish::Delete => RemoteOp::Delete { refs: list },
            };
            let result = self
                .program
                .attempt(r, trouble, self.program.client.provider.apply(op, retry))
                .await;
            let out = match result {
                Ok(Some(out)) => out,
                Ok(None) => {
                    retry = true;
                    continue;
                }
                Err(e) if e.kind == ErrorKind::StateExpired => {
                    self.program.catch_up(r, false).await;
                    continue;
                }
                Err(e) => panic!("{wish:?} of {numbers:?} in {folder}: {e} {:?}", e.detail),
            };
            let failed: Vec<&RemoteRef> = out.failed.iter().map(|(r, _)| r).collect();
            if let Some((_, e)) = out.failed.iter().find(|(_, e)| !e.kind.is_transient()) {
                panic!("{wish:?} of {numbers:?} in {folder}: {e} {:?}", e.detail);
            }
            match wish {
                Wish::Move(to) => {
                    for (old, new) in &out.moved {
                        self.program.client.store.moved(old, new.as_ref(), to);
                    }
                }
                Wish::Delete => {
                    let gone = refs.iter().map(|(_, r)| r).filter(|r| !failed.contains(r));
                    gone.for_each(|r| self.program.client.store.gone(r));
                }
                _ => {}
            }
            let is_left = |r: &RemoteRef| {
                let tried = retry && matches!(wish, Wish::Move(_)) || matches!(wish, Wish::Delete);
                failed.contains(&r) || out.missing.contains(r) && !tried
            };
            for (_, r) in refs
                .iter()
                .filter(|(_, r)| retry && matches!(wish, Wish::Move(_)) && out.missing.contains(r))
            {
                self.program.client.store.gone(r);
            }
            left = refs
                .iter()
                .filter(|(_, r)| is_left(r))
                .map(|(n, _)| *n)
                .collect();
            if left.is_empty() {
                return;
            }
            retry |= !failed.is_empty();
            self.program.catch_up(r, false).await;
        }
        panic!("{wish:?} of {numbers:?} in {folder} does not end");
    }

    /// One of the things the user does. Before that the program knows what is there, and what
    /// others do meanwhile is up to `meanwhile`.
    async fn act(&mut self, r: &mut Random, truth: &mut Truth) -> String {
        let names = truth.names();
        let folder = r.pick(&names).clone();
        // Only what we have seen can be changed.
        let there: Vec<usize> = truth.folders[&folder]
            .keys()
            .copied()
            .filter(|n| self.program.at(*n, Some(&folder)).is_some())
            .collect();
        let some = r.some(&there, 12);
        let to = r.pick(&names).clone();
        let free: Vec<usize> = some
            .iter()
            .copied()
            .filter(|n| !truth.folders[&to].contains_key(n))
            .collect();
        match r.below(12) {
            0..=2 if !some.is_empty() => {
                let (flag, word) = *r.pick(&[
                    (Flags::SEEN, "\\Seen"),
                    (Flags::FLAGGED, "\\Flagged"),
                    (Flags::ANSWERED, "\\Answered"),
                    (Flags::FORWARDED, "$Forwarded"),
                ]);
                let add = r.chance(60);
                self.carry_out(r, &some, &folder, &Wish::Flags(flag, add))
                    .await;
                change(truth, &folder, &some, word, add);
                format!(
                    "we {} {word} in {folder}: {some:?}",
                    if add { "add" } else { "remove" }
                )
            }
            3 | 4 if !some.is_empty() => {
                let (word, add) = (*r.pick(&["work", "$label2", "later"]), r.chance(60));
                self.carry_out(r, &some, &folder, &Wish::Label(word, add))
                    .await;
                change(truth, &folder, &some, word, add);
                format!(
                    "we {} the label {word} in {folder}: {some:?}",
                    if add { "add" } else { "remove" }
                )
            }
            5 | 6 if !free.is_empty() => {
                self.carry_out(r, &free, &folder, &Wish::Move(to.clone()))
                    .await;
                for n in &free {
                    let flags = truth.folders.get_mut(&folder).unwrap().remove(n).unwrap();
                    truth.folders.get_mut(&to).unwrap().insert(*n, flags);
                }
                format!("we move {free:?} from {folder} to {to}")
            }
            // Stalwart does not copy, it lets both share their flags.
            7 if !free.is_empty() && self.s.server() != Server::Stalwart => {
                self.carry_out(r, &free, &folder, &Wish::Copy(to.clone()))
                    .await;
                for n in &free {
                    let flags = truth.folders[&folder][n].clone();
                    truth.folders.get_mut(&to).unwrap().insert(*n, flags);
                    truth.copied.insert(*n);
                }
                format!("we copy {free:?} from {folder} to {to}")
            }
            8 if !some.is_empty() => {
                self.carry_out(r, &some, &folder, &Wish::Delete).await;
                truth
                    .folders
                    .get_mut(&folder)
                    .unwrap()
                    .retain(|n, _| !some.contains(n));
                format!("we delete {some:?} from {folder}")
            }
            9 | 10 => {
                let old = r.chance(50).then(|| some.first().copied()).flatten();
                let n = truth.new_message();
                self.append(r, n, &folder, old).await;
                let content = truth.folders.get_mut(&folder).unwrap();
                content.retain(|m, _| Some(*m) != old);
                content.insert(
                    n,
                    BTreeSet::from(["\\Seen".to_owned(), "\\Draft".to_owned()]),
                );
                format!("we append {n} to {folder} for {old:?}")
            }
            _ => self.folders(r, truth, &folder).await,
        }
    }

    async fn append(&mut self, r: &mut Random, n: usize, folder: &str, old: Option<usize>) {
        let message = Bytes::from(mail(n));
        let mut retry = false;
        for round in 0..30 {
            let replace = old.and_then(|o| self.program.at(o, Some(folder)));
            let op = RemoteOp::Append {
                mailbox: folder.into(),
                message: &message,
                flags: Flags::SEEN | Flags::DRAFT,
                received_at: Some(1_766_000_000),
                message_id: id_of(n),
                replace: replace.clone().map(|r| (r, None)),
            };
            let trouble = round < 3 && r.chance(60);
            match self
                .program
                .attempt(r, trouble, self.program.client.provider.apply(op, retry))
                .await
            {
                Ok(Some(out)) if out.failed.is_empty() => {
                    replace
                        .iter()
                        .for_each(|r| self.program.client.store.gone(r));
                    return;
                }
                Ok(_) => retry = true,
                Err(e) if e.kind == ErrorKind::StateExpired => {
                    self.program.catch_up(r, false).await
                }
                Err(e) => panic!("append of {n} to {folder}: {e} {:?}", e.detail),
            }
        }
        panic!("append of {n} to {folder} does not end");
    }

    /// Creates, renames or deletes one.
    async fn folders(&mut self, r: &mut Random, truth: &mut Truth, folder: &str) -> String {
        let new = truth.new_folder(self.s);
        let name = new.trim_start_matches("INBOX.").to_owned();
        let what = if folder == "INBOX" { 0 } else { r.below(3) };
        let mut retry = false;
        for round in 0..30 {
            let op = match what {
                0 => RemoteOp::CreateMailbox {
                    name: name.clone(),
                    parent: None,
                    kind: MailboxKind::Folder,
                },
                1 => RemoteOp::RenameMailbox {
                    mailbox: folder.into(),
                    name: name.clone(),
                    parent: None,
                },
                _ => RemoteOp::DeleteMailbox {
                    mailbox: folder.into(),
                },
            };
            let trouble = round < 3 && r.chance(60);
            match self
                .program
                .attempt(r, trouble, self.program.client.provider.apply(op, retry))
                .await
            {
                Ok(None) => retry = true,
                Err(e) if what == 2 && e.kind == ErrorKind::Invalid => {
                    assert!(!truth.folders[folder].is_empty(), "{e}");
                    return format!("we cannot delete {folder}");
                }
                Err(e) => panic!("{what} of {folder}: {e} {:?}", e.detail),
                Ok(Some(out)) => {
                    self.program.list(r, false).await;
                    if what == 2 {
                        assert!(
                            truth.folders.remove(folder).unwrap().is_empty(),
                            "{folder} was not empty"
                        );
                        return format!("we delete {folder}");
                    }
                    assert_eq!(out.mailbox.unwrap().remote_id, new);
                    let content = if what == 1 {
                        truth.folders.remove(folder).unwrap()
                    } else {
                        BTreeMap::new()
                    };
                    truth.folders.insert(new.clone(), content);
                    return format!(
                        "we {} {folder} {new}",
                        if what == 0 { "create" } else { "rename" }
                    );
                }
            }
        }
        panic!("{what} of {folder} does not end");
    }
}

fn change(truth: &mut Truth, folder: &str, some: &[usize], word: &str, add: bool) {
    for n in some {
        let flags = truth.folders.get_mut(folder).unwrap().get_mut(n).unwrap();
        if add {
            flags.insert(word.to_owned())
        } else {
            flags.remove(word)
        };
    }
}

/// Whether the server has what it should have.
fn check_server(truth: &Truth, other: &mut Imap) {
    for (folder, wanted) in &truth.folders {
        let mut there: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
        for m in other
            .messages(folder)
            .into_iter()
            .filter(|m| !m.has_flag("\\Deleted"))
        {
            let n = number(m.message_id.as_deref().unwrap());
            // Stalwart adds one of its own.
            let own = |f: &String| {
                f.eq_ignore_ascii_case("$hasnoattachment")
                    || f.eq_ignore_ascii_case("$hasattachment")
            };
            let flags = m
                .flags
                .iter()
                .filter(|f| !own(f))
                .map(|f| f.to_lowercase())
                .collect();
            assert!(
                there.insert(n, flags).is_none(),
                "message {n} is twice in {folder}"
            );
        }
        let lower =
            |f: &BTreeSet<String>| f.iter().map(|f| f.to_lowercase()).collect::<BTreeSet<_>>();
        let wanted: BTreeMap<usize, BTreeSet<String>> =
            wanted.iter().map(|(n, f)| (*n, lower(f))).collect();
        assert_eq!(there, wanted, "{folder}");
    }
}

async fn one_life(s: &Setup, seed: u64, log: &Mutex<Vec<String>>) {
    let mut r = Random::new(seed);
    let lag = Lag::to((s.testbed.host(), s.testbed.ports(s.server()).imap_plain));
    let client = s.client_at("127.0.0.1", lag.port());
    let mut truth = Truth::default();
    truth.folders.insert("INBOX".into(), BTreeMap::new());
    for _ in 0..2 {
        let new = truth.new_folder(s);
        s.other().create(&new);
        truth.folders.insert(new, BTreeMap::new());
    }
    let program = Shaky::new(&lag, client);
    let mut ours = Ours { s, program };
    let say = |what: String| {
        if !what.is_empty() {
            log.lock().unwrap().push(what);
        }
    };
    for _ in 0..STEPS {
        match r.below(10) {
            0..=3 => say(meddle(&mut r, &mut truth, s)),
            4..=6 => {
                // What the user sees is not older than the last change of the folders.
                ours.program.catch_up(&mut r, false).await;
                say(ours.act(&mut r, &mut truth).await);
            }
            7 => {
                ours.program.catch_up(&mut r, true).await;
                say("we synchronise".into());
            }
            8 => {
                // Both at once.
                let mut theirs = Random::new(r.next());
                let mut now = truth.clone();
                let work = std::thread::scope(|scope| {
                    let worker = scope.spawn(|| {
                        (0..4)
                            .map(|_| meddle(&mut theirs, &mut now, s))
                            .collect::<Vec<_>>()
                    });
                    tokio::task::block_in_place(|| {
                        tokio::runtime::Handle::current()
                            .block_on(ours.program.catch_up(&mut r, true));
                    });
                    worker.join().unwrap()
                });
                truth = now;
                say(format!("while we synchronise: {work:?}"));
            }
            _ => match r.below(3) {
                0 => {
                    ours.program.client.restart();
                    say("the program starts again".into());
                }
                1 => ours.program.client.trim().await,
                _ => lag.cut(),
            },
        }
    }
    ours.program.catch_up(&mut r, false).await;
    ours.program.client.everything().await;
    let mut other = s.other();
    check_server(&truth, &mut other);
    ours.program.client.compare(&mut other, &[]);
    if std::env::var_os("PR_IMAP_SHOW").is_some() {
        eprintln!(
            "seed {seed}: {} faults, {} connections\n{}",
            lag.fired(),
            lag.connections(),
            log.lock().unwrap().join("\n")
        );
    }
    let numbers: BTreeSet<usize> = truth
        .folders
        .values()
        .flat_map(|f| f.keys().copied())
        .collect();
    // A copy has a row of its own.
    ours.program.check_rows(numbers.difference(&truth.copied));
}

async fn lives(server: Server) {
    for seed in seeds(1..4) {
        let Some(s) = Setup::new(server, "random") else {
            return;
        };
        let log = Arc::new(Mutex::new(Vec::new()));
        let shared = log.clone();
        let life = tokio::spawn(async move { in_time(one_life(&s, seed, &shared)).await });
        if let Err(e) = life.await {
            let log = log
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            eprintln!("--- seed {seed} on {server:?} ---\n{}", log.join("\n"));
            std::panic::resume_unwind(e.into_panic());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full() {
    lives(Server::Full).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn minimal() {
    lives(Server::Minimal).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalwart() {
    lives(Server::Stalwart).await;
}
