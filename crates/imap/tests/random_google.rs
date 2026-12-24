//! What `random.rs` does with folders, done with Google: whatever happens in whatever order, in the
//! end there is the same here as on the server, and on the server what both sides wanted.
//!
//! The server is the one in `common/google.rs`. So this says something about us, and nothing about
//! what Google really does.

mod common;

use bytes::Bytes;
use common::{
    alike::{client, compare},
    google::{ENGLISH, Google, Place, World},
    id_of, in_time, mail,
    random::{Random, Shaky, seeds},
};
use pr_testbed::lag::Lag;
use pr_types::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, PoisonError},
};

const STEPS: usize = 60;
const INBOX: &str = "\\Inbox";
const IMPORTANT: &str = "\\Important";
const DRAFT: &str = "\\Draft";
const ALL: &str = "[Gmail]/All Mail";
const SPAM: &str = "[Gmail]/Spam";
const TRASH: &str = "[Gmail]/Trash";
const WORDS: [&str; 5] = ["\\Seen", "\\Flagged", "\\Answered", "$Forwarded", "$label2"];

/// What a message has to be like on the server.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Wanted {
    place: Place,
    labels: BTreeSet<String>,
    flags: BTreeSet<String>,
}

#[derive(Debug, Clone, Default)]
struct Truth {
    mails: BTreeMap<usize, Wanted>,
    /// Those the user has made.
    labels: BTreeSet<String>,
    /// The number of the last message and of the last label.
    last: (usize, usize),
}

impl Truth {
    fn new_message(&mut self) -> usize {
        self.last.0 += 1;
        self.last.0
    }

    fn new_label(&mut self, r: &mut Random) -> String {
        self.last.1 += 1;
        let name = format!("Label {}", self.last.1);
        let above: Vec<&String> = self.labels.iter().filter(|l| !l.contains('/')).collect();
        if above.is_empty() || r.chance(60) {
            return name;
        }
        format!("{}/{name}", r.pick(&above))
    }

    /// The inbox or one of the user's.
    fn label(&self, r: &mut Random) -> String {
        let all: Vec<&str> = std::iter::once(INBOX)
            .chain(self.labels.iter().map(String::as_str))
            .collect();
        (*r.pick(&all)).to_owned()
    }

    fn placed(&self, some: &[usize], place: Place) -> Vec<usize> {
        let is_there = |n: &&usize| self.mails[*n].place == place;
        some.iter().filter(is_there).copied().collect()
    }

    fn relabel(&mut self, some: &[usize], label: &str, on: bool) {
        for n in some {
            change(&mut self.mails.get_mut(n).unwrap().labels, label, on);
        }
    }

    fn flag(&mut self, some: &[usize], flag: &str, on: bool) {
        for n in some {
            change(&mut self.mails.get_mut(n).unwrap().flags, flag, on);
        }
    }

    /// Only in one of the places there are labels.
    fn move_to(&mut self, some: &[usize], place: Place) {
        for n in some {
            let m = self.mails.get_mut(n).unwrap();
            if m.place != place {
                (m.place, m.labels) = (place, BTreeSet::new());
            }
        }
    }

    /// With those below it. `None`: it is deleted, and those below it stay.
    fn rename(&mut self, old: &str, new: Option<&str>) {
        let renamed = |l: &String| match (l.strip_prefix(old), new) {
            (Some(rest), Some(new)) if rest.is_empty() || rest.starts_with('/') => {
                Some(format!("{new}{rest}"))
            }
            (Some(""), None) => None,
            _ => Some(l.clone()),
        };
        self.labels = self.labels.iter().filter_map(renamed).collect();
        for m in self.mails.values_mut() {
            m.labels = m.labels.iter().filter_map(renamed).collect();
        }
    }
}

fn change(set: &mut BTreeSet<String>, word: &str, on: bool) {
    if on {
        set.insert(word.to_owned());
    } else {
        set.remove(word);
    }
}

/// The messages on the server by their numbers. Panics if one is there twice.
fn numbered(w: &World) -> BTreeMap<usize, u64> {
    let mut out = BTreeMap::new();
    for (id, m) in &w.mails {
        let text = std::str::from_utf8(&m.raw).unwrap();
        let (_, n) = text.split_once("This is number ").expect("one of ours");
        let n: usize = n.trim_end().trim_end_matches('.').parse().unwrap();
        assert!(out.insert(n, *id).is_none(), "message {n} is there twice");
    }
    out
}

/// One of the things that happen on the web, or that another program does.
fn meddle(r: &mut Random, truth: &mut Truth, google: &Google) -> String {
    let w = &mut *google.world();
    let ids = numbered(w);
    let there: Vec<usize> = truth.mails.keys().copied().collect();
    let some = r.some(&there, 12);
    let (word, on) = (*r.pick(&WORDS), r.chance(60));
    let label = truth.label(r);
    let words = |on: bool, word: &str| {
        let word = vec![word.to_owned()];
        if on { (word, vec![]) } else { (vec![], word) }
    };
    fn all(l: &[String]) -> Vec<&str> {
        l.iter().map(String::as_str).collect()
    }
    let verb = if on { "add" } else { "remove" };
    match r.below(12) {
        0..=3 => {
            let new: Vec<usize> = (0..1 + r.below(12)).map(|_| truth.new_message()).collect();
            for n in &new {
                let known = truth.labels.iter().map(String::as_str);
                let labels: Vec<&str> = known
                    .chain([INBOX, INBOX, IMPORTANT])
                    .filter(|_| r.chance(40))
                    .collect();
                let flags: Vec<&str> = WORDS.into_iter().filter(|_| r.chance(25)).collect();
                w.deliver(&mail(*n), 1_766_000_000 + *n as i64 * 60, &labels, &flags);
                let owned = |l: &[&str]| l.iter().map(|l| (*l).to_owned()).collect();
                let wanted = Wanted {
                    place: Place::All,
                    labels: owned(&labels),
                    flags: owned(&flags),
                };
                truth.mails.insert(*n, wanted);
            }
            format!("they get {new:?}")
        }
        4 | 5 if !some.is_empty() => {
            let (add, remove) = words(on, word);
            for n in &some {
                w.flag(ids[n], &all(&add), &all(&remove));
            }
            truth.flag(&some, word, on);
            format!("they {verb} {word}: {some:?}")
        }
        6 | 7 => {
            let some = truth.placed(&some, Place::All);
            let (add, remove) = words(on, &label);
            for n in &some {
                w.relabel(ids[n], &all(&add), &all(&remove));
            }
            truth.relabel(&some, &label, on);
            format!("they {verb} the label {label}: {some:?}")
        }
        8 | 9 => {
            let place = *r.pick(&[Place::All, Place::Spam, Place::Trash]);
            for n in &some {
                w.move_to(ids[n], place);
            }
            truth.move_to(&some, place);
            format!("they move {some:?} to {place:?}")
        }
        10 => {
            let some = truth.placed(&some, *r.pick(&[Place::Spam, Place::Trash]));
            for n in &some {
                w.delete(ids[n]);
                truth.mails.remove(n);
            }
            format!("they delete {some:?} for good")
        }
        _ if label == INBOX => {
            // A label appears with the first message that has it.
            let new = truth.new_label(r);
            let some = truth.placed(&some, Place::All);
            if some.is_empty() {
                return String::new();
            }
            for n in &some {
                w.relabel(ids[n], &[&new], &[]);
            }
            truth.labels.insert(new.clone());
            truth.relabel(&some, &new, true);
            format!("they make {new} for {some:?}")
        }
        _ if r.chance(50) => {
            let new = truth.new_label(r);
            if new.starts_with(&format!("{label}/")) {
                return String::new();
            }
            w.rename_label(&label, &new);
            truth.rename(&label, Some(&new));
            format!("they rename {label} to {new}")
        }
        _ => {
            w.delete_label(&label);
            truth.rename(&label, None);
            format!("they delete the label {label}")
        }
    }
}

/// What the user wants to happen to messages.
#[derive(Debug, Clone)]
enum Wish {
    Flags(Flags, bool),
    Label(String, bool),
    Move { from: String, to: String },
    Delete,
}

impl Wish {
    fn op(&self, refs: Vec<RemoteRef>) -> RemoteOp<'static> {
        let none = Flags::empty();
        match self.clone() {
            Self::Flags(add, true) => RemoteOp::SetFlags {
                refs,
                add,
                remove: none,
            },
            Self::Flags(remove, false) => RemoteOp::SetFlags {
                refs,
                add: none,
                remove,
            },
            Self::Label(label, true) => RemoteOp::SetLabels {
                refs,
                add: vec![label],
                remove: vec![],
            },
            Self::Label(label, false) => RemoteOp::SetLabels {
                refs,
                add: vec![],
                remove: vec![label],
            },
            Self::Move { from, to } => RemoteOp::Move { refs, from, to },
            Self::Delete => RemoteOp::Delete { refs },
        }
    }
}

struct Ours<'a> {
    google: &'a Google,
    program: Shaky<'a>,
}

impl Ours<'_> {
    /// Repeats an operation until it is done, as the engine does.
    async fn carry_out(&mut self, r: &mut Random, numbers: &[usize], wish: Wish) {
        let mut left = numbers.to_vec();
        let mut retry = false;
        for round in 0..30 {
            let trouble = round < 3 && r.chance(60);
            let refs: Vec<(usize, RemoteRef)> = left
                .iter()
                .filter_map(|n| Some((*n, self.program.at(*n, None)?)))
                .collect();
            if refs.is_empty() {
                return;
            }
            let op = wish.op(refs.iter().map(|(_, r)| r.clone()).collect());
            let call = self.program.client.provider.apply(op, retry);
            let out = match self.program.attempt(r, trouble, call).await {
                Ok(Some(out)) => out,
                Ok(None) => {
                    retry = true;
                    continue;
                }
                Err(e) => panic!("{wish:?} of {numbers:?}: {e} {:?}", e.detail),
            };
            if let Some((_, e)) = out.failed.iter().find(|(_, e)| !e.kind.is_transient()) {
                panic!("{wish:?} of {numbers:?}: {e} {:?}", e.detail);
            }
            let failed: Vec<&RemoteRef> = out.failed.iter().map(|(r, _)| r).collect();
            let store = &self.program.client.store;
            if let Wish::Move { to, .. } = &wish {
                // What only gets another label stays where it is.
                for (old, new) in out.moved.iter().filter(|(o, n)| n.as_ref() != Some(o)) {
                    store.moved(old, new.as_ref(), to);
                }
            }
            // Gone means done for some wishes, for one of them only if we have tried before.
            let is_done = match wish {
                Wish::Delete => true,
                Wish::Move { .. } => retry,
                _ => false,
            };
            for (_, r) in &refs {
                let deleted = matches!(wish, Wish::Delete) && !failed.contains(&r);
                if deleted || is_done && out.missing.contains(r) {
                    store.gone(r);
                }
            }
            let is_left =
                |r: &RemoteRef| failed.contains(&r) || out.missing.contains(r) && !is_done;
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
        panic!("{wish:?} of {numbers:?} does not end");
    }

    /// One of the things the user does, with what the program has seen.
    async fn act(&mut self, r: &mut Random, truth: &mut Truth) -> String {
        let seen = |n: &&usize| self.program.at(**n, None).is_some();
        let there: Vec<usize> = truth.mails.keys().filter(seen).copied().collect();
        let some = r.some(&there, 12);
        let on = r.chance(60);
        let verb = if on { "add" } else { "remove" };
        let label = truth.label(r);
        let place = *r.pick(&[Place::All, Place::Spam, Place::Trash]);
        let here = truth.placed(&some, place);
        let bin = |place| if place == Place::Spam { SPAM } else { TRASH };
        match r.below(14) {
            0..=2 if !some.is_empty() => {
                let (flag, word) = *r.pick(&[
                    (Flags::SEEN, "\\Seen"),
                    (Flags::FLAGGED, "\\Flagged"),
                    (Flags::ANSWERED, "\\Answered"),
                ]);
                self.carry_out(r, &some, Wish::Flags(flag, on)).await;
                truth.flag(&some, word, on);
                format!("we {verb} {word}: {some:?}")
            }
            3 => {
                let some = truth.placed(&some, Place::All);
                self.carry_out(r, &some, Wish::Flags(Flags::IMPORTANT, on))
                    .await;
                truth.relabel(&some, IMPORTANT, on);
                format!("we {verb} {IMPORTANT}: {some:?}")
            }
            4..=6 => {
                let some = truth.placed(&some, Place::All);
                self.carry_out(r, &some, Wish::Label(format!("gl:{label}"), on))
                    .await;
                truth.relabel(&some, &label, on);
                format!("we {verb} the label {label}: {some:?}")
            }
            7 | 8 if place == Place::All => {
                let to = truth.label(r);
                let (from, new) = (format!("gl:{label}"), format!("gl:{to}"));
                self.carry_out(r, &here, Wish::Move { from, to: new }).await;
                truth.relabel(&here, &label, false);
                truth.relabel(&here, &to, true);
                format!("we move {here:?} from {label} to {to}")
            }
            7 | 8 => {
                // Out of the trash or the spam.
                let (from, to) = (bin(place).to_owned(), format!("gl:{label}"));
                let nowhere = r.chance(30);
                let to = if nowhere { ALL.to_owned() } else { to };
                self.carry_out(r, &here, Wish::Move { from, to }).await;
                truth.move_to(&here, Place::All);
                if !nowhere {
                    truth.relabel(&here, &label, true);
                }
                format!("we take {here:?} back from {place:?}: {label}, {nowhere}")
            }
            9 | 10 => {
                let to = *r.pick(&[Place::Spam, Place::Trash]);
                let from = match place {
                    Place::All => format!("gl:{label}"),
                    other => bin(other).to_owned(),
                };
                if to == place {
                    return String::new();
                }
                let (from, new) = (from, bin(to).to_owned());
                self.carry_out(r, &here, Wish::Move { from, to: new }).await;
                truth.move_to(&here, to);
                format!("we move {here:?} from {place:?} to {to:?}")
            }
            11 if !some.is_empty() => {
                self.carry_out(r, &some, Wish::Delete).await;
                truth.mails.retain(|n, _| !some.contains(n));
                format!("we delete {some:?}")
            }
            12 => {
                let is_draft = |n: &&usize| truth.mails[*n].labels.contains(DRAFT);
                let old = there.iter().find(is_draft).copied();
                let n = truth.new_message();
                self.append(r, n, old).await;
                truth.mails.retain(|m, _| Some(*m) != old);
                let draft = Wanted {
                    place: Place::All,
                    labels: BTreeSet::from([DRAFT.to_owned()]),
                    flags: BTreeSet::from(["\\Seen".to_owned(), DRAFT.to_owned()]),
                };
                truth.mails.insert(n, draft);
                format!("we save the draft {n} in place of {old:?}")
            }
            _ => self.labels(r, truth, &label).await,
        }
    }

    async fn append(&mut self, r: &mut Random, n: usize, old: Option<usize>) {
        let message = Bytes::from(mail(n));
        let mut retry = false;
        for round in 0..30 {
            let replace = old.and_then(|o| self.program.at(o, None));
            let op = RemoteOp::Append {
                mailbox: format!("gl:{DRAFT}"),
                message: &message,
                flags: Flags::SEEN | Flags::DRAFT,
                received_at: None,
                message_id: id_of(n),
                replace: replace.clone().map(|r| (r, None)),
            };
            let trouble = round < 3 && r.chance(60);
            let call = self.program.client.provider.apply(op, retry);
            match self.program.attempt(r, trouble, call).await {
                Ok(Some(out)) if out.failed.is_empty() => {
                    let store = &self.program.client.store;
                    return replace.iter().for_each(|r| store.gone(r));
                }
                Ok(_) => retry = true,
                Err(e) => panic!("draft {n}: {e} {:?}", e.detail),
            }
        }
        panic!("draft {n} does not end");
    }

    /// Creates, renames or deletes one.
    async fn labels(&mut self, r: &mut Random, truth: &mut Truth, label: &str) -> String {
        let new = truth.new_label(r);
        let below = new.starts_with(&format!("{label}/"));
        let what = if label == INBOX || below {
            0
        } else {
            r.below(3)
        };
        let (parent, name) = match new.rsplit_once('/') {
            Some((parent, name)) => (Some(format!("gl:{parent}")), name),
            None => (None, new.as_str()),
        };
        let mut retry = false;
        for round in 0..30 {
            let op = match what {
                0 => RemoteOp::CreateMailbox {
                    name: name.into(),
                    parent: parent.clone(),
                    kind: MailboxKind::Label,
                },
                1 => RemoteOp::RenameMailbox {
                    mailbox: format!("gl:{label}"),
                    name: name.into(),
                    parent: Some(parent.clone()),
                },
                _ => RemoteOp::DeleteMailbox {
                    mailbox: format!("gl:{label}"),
                },
            };
            let trouble = round < 3 && r.chance(60);
            let call = self.program.client.provider.apply(op, retry);
            let out = match self.program.attempt(r, trouble, call).await {
                Ok(Some(out)) => out,
                Ok(None) => {
                    retry = true;
                    continue;
                }
                Err(e) if what == 2 && e.kind == ErrorKind::Invalid => {
                    let below = format!("{label}/");
                    assert!(truth.labels.iter().any(|l| l.starts_with(&below)), "{e}");
                    return format!("we cannot delete {label}, which contains others");
                }
                Err(e) => panic!("{what} of {label}, {new}: {e} {:?}", e.detail),
            };
            self.program.list(r, false).await;
            if what == 2 {
                truth.rename(label, None);
                return format!("we delete the label {label}");
            }
            assert_eq!(out.mailbox.unwrap().remote_id, format!("gl:{new}"));
            if what == 0 {
                truth.labels.insert(new.clone());
                return format!("we create the label {new}");
            }
            truth.rename(label, Some(&new));
            return format!("we rename the label {label} to {new}");
        }
        panic!("{what} of {label}, {new} does not end");
    }

    /// Whether the server has what it should have, and we have what the server has.
    fn check(&self, truth: &Truth) {
        let w = self.google.world();
        let there: BTreeMap<usize, Wanted> = numbered(&w)
            .into_iter()
            .map(|(n, id)| {
                let m = &w.mails[&id];
                let wanted = Wanted {
                    place: m.place,
                    labels: m.labels.clone(),
                    flags: m.flags.clone(),
                };
                (n, wanted)
            })
            .collect();
        for n in there.keys().chain(truth.mails.keys()) {
            assert_eq!(there.get(n), truth.mails.get(n), "message {n}");
        }
        let labels: BTreeSet<String> = w.label_names().into_iter().collect();
        assert_eq!(labels, truth.labels);
        compare(&self.program.client, &w);
        self.program.check_rows(truth.mails.keys());
    }
}

async fn one_life(seed: u64, log: &Mutex<Vec<String>>) {
    let mut r = Random::new(seed);
    let google = Google::new(ENGLISH);
    let lag = Lag::to(("127.0.0.1", google.port));
    let mut truth = Truth::default();
    let program = Shaky::new(&lag, client(lag.port()));
    let mut ours = Ours {
        google: &google,
        program,
    };
    let say = |what: String| {
        if !what.is_empty() {
            log.lock().unwrap().push(what);
        }
    };
    for _ in 0..STEPS {
        match r.below(10) {
            0..=3 => say(meddle(&mut r, &mut truth, &google)),
            4..=6 => {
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
                        let mut work = Vec::new();
                        for _ in 0..6 {
                            work.push(meddle(&mut theirs, &mut now, &google));
                            std::thread::sleep(std::time::Duration::from_millis(3));
                        }
                        work
                    });
                    tokio::task::block_in_place(|| {
                        let sync = ours.program.catch_up(&mut r, true);
                        tokio::runtime::Handle::current().block_on(sync);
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
    if std::env::var_os("PR_IMAP_SHOW").is_some() {
        let log = log.lock().unwrap().join("\n");
        eprintln!("seed {seed}: {} faults\n{log}", lag.fired());
    }
    ours.check(&truth);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn google() {
    for seed in seeds(1..7) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let shared = log.clone();
        let life = tokio::spawn(async move { in_time(one_life(seed, &shared)).await });
        if let Err(e) = life.await {
            let log = log.lock().unwrap_or_else(PoisonError::into_inner);
            eprintln!("--- seed {seed} on Google ---\n{}", log.join("\n"));
            std::panic::resume_unwind(e.into_panic());
        }
    }
}
