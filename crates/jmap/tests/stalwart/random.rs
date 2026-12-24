//! Everything at once and in any order: another client, our own operations, connections that
//! break, futures that are dropped, commits that fail, mailboxes that are switched on and off.
//! Whatever happens, in the end the store has to have what the server has.
//!
//! `JMAP_SEEDS=100..200` tries others than the usual seeds.

use crate::support::dice::Dice;
use crate::support::front::Front;
use crate::support::moods::{Moods, WORDS};
use crate::support::raw::{Raw, Truth, assert_same, assert_same_in, assert_same_over_imap};
use crate::support::store::Store;
use crate::support::{
    arrive, assert_quiet, backfill, net_with, now, password, provider_at, scope_of, sync, user,
    with_id,
};
use bytes::Bytes;
use pr_jmap::JmapProvider;
use pr_testbed::lag::{Fault, Lag, Side};
use pr_testbed::{Testbed, User};
use pr_types::{
    Error, ErrorKind, Flags, MailProvider, OpOutcome, RemoteChange, RemoteOp, RemoteQuery,
    RemoteRef, Result, SyncBatch, SyncContext, SyncScope,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::time::timeout;

/// A server that fails in ways of its own.
struct Moody {
    front: Front,
    moods: Moods,
}

struct World<'a> {
    tb: &'a Testbed,
    user: User,
    raw: Raw,
    /// Between us and the lag, if there is one.
    moody: Option<Moody>,
    lag: Lag,
    p: JmapProvider,
    store: Store,
    dice: Dice,
    /// Mailboxes that are not kept here, by id.
    off: BTreeSet<String>,
    message_ids: Vec<String>,
    /// The store has learnt of an old message since the last sync. Should the message disappear
    /// before the next one, only the provider knows that this has to be found out, so it must not be
    /// replaced now. Recent messages are looked for after a restart.
    knows_old: bool,
    /// What has been done, for the case that it fails.
    /// For when it takes for ever.
    doing: String,
    log: Vec<String>,
}

const KEYWORDS: [&str; 6] = [
    "$seen",
    "$flagged",
    "$answered",
    "work",
    "$label1",
    "$deleted",
];
/// Few, so that many messages have the same time.
const TIMES: [i64; 6] = [
    1_500_000_000,
    1_600_000_000,
    1_600_000_001,
    1_700_000_000,
    1_700_000_100,
    1_750_000_000,
];

impl<'a> World<'a> {
    async fn new(tb: &'a Testbed, seed: u64, moody: bool) -> Self {
        let user = user(tb, "jrandom");
        let raw = Raw::new(tb, &user).await;
        let (moody, lag) = if moody {
            let moods = Moods::new(seed);
            let front = Front::new(tb, moods.looks()).await;
            let lag = Lag::to(("127.0.0.1", front.port));
            front.announce(lag.port());
            (Some(Moody { front, moods }), lag)
        } else {
            (None, Lag::to((tb.host(), tb.jmap().https_any_port)))
        };
        let p = start(tb, &user, &lag, moody.as_ref());
        let dice = Dice::new(seed);
        let store = Store::default();
        Self {
            tb,
            user,
            raw,
            moody,
            lag,
            p,
            store,
            dice,
            off: BTreeSet::new(),
            message_ids: Vec::new(),
            knows_old: false,
            doing: String::new(),
            log: Vec::new(),
        }
    }

    // --- The other client ---

    fn new_message(&mut self) -> Vec<u8> {
        let id = format!(
            "r{}.{}@random.example",
            self.message_ids.len(),
            self.user.name
        );
        let mut more = String::new();
        if self.dice.chance(40) {
            // Joins conversations, sometimes two that had nothing to do with each other.
            let refs: Vec<String> = self
                .dice
                .some(&self.message_ids, 3)
                .iter()
                .map(|id| format!("<{id}>"))
                .collect();
            more = format!("References: {}\r\n", refs.join(" "));
        }
        let subject = format!(
            "{} {}",
            ["Plan", "Lunch", "Re: Plan"][self.dice.below(3)],
            self.dice.below(4)
        );
        self.message_ids.push(id.clone());
        with_id(&id, &subject, &more)
    }

    async fn somebody_else(&mut self) {
        let boxes: Vec<String> = self.raw.mailboxes().await.into_values().collect();
        let ids: Vec<String> = self.raw.everything().await.into_keys().collect();
        let action = self.dice.below(12);
        match action {
            0..5 => {
                let most = if self.dice.chance(10) { 60 } else { 4 };
                let count = 1 + self.dice.below(most);
                let to = self.dice.some(&boxes, 2);
                let keywords = if self.dice.chance(50) {
                    self.dice.some(&KEYWORDS[..5], 2)
                } else {
                    Vec::new()
                };
                let mut mails = Vec::new();
                for _ in 0..count {
                    let at = if self.dice.chance(60) {
                        None
                    } else {
                        self.dice.pick(&TIMES)
                    };
                    mails.push((self.new_message(), at));
                }
                let to: Vec<&str> = to.iter().map(String::as_str).collect();
                let new = self.raw.import_all(&mails, &to, &keywords).await;
                self.log
                    .push(format!("somebody else puts {new:?} into {to:?}"));
            }
            5..7 => {
                let mut update = Map::new();
                for id in self.dice.some(&ids, 8) {
                    let keyword = self.dice.pick(&KEYWORDS).unwrap();
                    let value = if self.dice.chance(60) {
                        json!(true)
                    } else {
                        Value::Null
                    };
                    update.insert(id, json!({ (format!("keywords/{keyword}")): value }));
                }
                self.change(json!({ "update": update })).await;
            }
            7..9 => {
                let mut update = Map::new();
                for id in self.dice.some(&ids, 6) {
                    let places: Map<_, _> = self
                        .dice
                        .some(&boxes, 2)
                        .into_iter()
                        .map(|b| (b, Value::Bool(true)))
                        .collect();
                    update.insert(id, json!({ "mailboxIds": places }));
                }
                self.change(json!({ "update": update })).await;
            }
            9 => {
                let destroy = self.dice.some(&ids, 5);
                self.change(json!({ "destroy": destroy })).await;
            }
            10 if boxes.len() < 10 => {
                let name = format!("Box {}", self.dice.below(1000));
                let done = self
                    .raw
                    .call(
                        "Mailbox/set",
                        json!({ "create": { "m": { "name": name } } }),
                    )
                    .await;
                self.log
                    .push(format!("somebody else creates {}", done["created"]));
            }
            _ => {
                let gone = self.dice.pick(&boxes).unwrap();
                let arguments = json!({ "destroy": [gone], "onDestroyRemoveEmails": true });
                let done = self.raw.call("Mailbox/set", arguments).await;
                self.log.push(format!(
                    "somebody else deletes the mailbox {gone}: {}",
                    done["destroyed"]
                ));
            }
        }
    }

    /// Of messages that may be gone.
    async fn change(&mut self, arguments: Value) {
        self.log.push(format!("somebody else: {arguments}"));
        self.raw.call("Email/set", arguments).await;
    }

    // --- Us ---

    /// Something that may go wrong with the next request.
    fn trouble(&mut self) {
        if self.dice.chance(35) {
            let side = if self.dice.chance(50) {
                Side::Client
            } else {
                Side::Server
            };
            let at = self.dice.below(9000) as u64;
            let fault = Fault::after_bytes(side, at);
            self.lag.inject(if self.dice.chance(30) {
                fault.reset()
            } else {
                fault
            });
            self.log.push(format!(
                "the connection breaks after {at} bytes of the {side:?}"
            ));
        }
        if self.dice.chance(15) {
            self.store.lock().fail_after = Some(self.dice.below(3));
            self.log.push("the store fails".into());
        }
        if self.dice.chance(5) {
            self.store.cancelled.store(true, Ordering::Relaxed);
        }
        if let Some(moody) = &self.moody {
            moody.moods.set(self.dice.pick(&[0, 3, 10, 40]).unwrap());
        }
    }

    fn calm(&mut self) {
        if let Some(moody) = &self.moody {
            moody.moods.set(0);
            self.log.extend(moody.moods.failures());
        }
        self.lag.clear_faults();
        self.store.lock().fail_after = None;
        self.store.cancelled.store(false, Ordering::Relaxed);
    }

    /// The scope for the mailboxes there are, less those that are switched off.
    async fn look(&mut self) -> Result<SyncScope> {
        self.store.learn(&self.p.list_mailboxes().await?);
        let mut scope = scope_of(&self.p, &self.store.mailboxes());
        scope.mailboxes.retain(|m| !self.off.contains(m));
        Ok(scope)
    }

    /// What the engine makes of an error.
    fn heard(&mut self, what: &str, e: &Error) {
        self.log.push(format!("{what}: {e:?}"));
        assert!(!e.message.contains(WORDS), "{e:?}");
        match e.kind {
            ErrorKind::StateExpired => self.store.forget_state(),
            ErrorKind::Storage | ErrorKind::Cancelled => {}
            _ if self.moody.is_some() => {}
            _ => assert!(e.is_transient(), "{what}: {e:?}"),
        }
    }

    async fn synchronise(&mut self, scope: &SyncScope) {
        let limit = if self.dice.chance(25) {
            self.dice.below(30) as u64
        } else {
            60_000
        };
        let old = self.dice.chance(40);
        let context = self.store.context(scope);
        let mut is_complete = false;
        let work = async {
            if old {
                self.p
                    .backfill(scope, &context)
                    .await
                    .map(|r| format!("{r:?}"))
            } else {
                let report = self.p.sync(scope, &context).await?;
                is_complete = !report.more;
                Ok(format!("{report:?}"))
            }
        };
        let outcome = timeout(Duration::from_millis(limit), work).await;
        self.knows_old &= !is_complete;
        let state = self.store.lock().state.clone();
        let state = state.map_or(String::new(), |s| {
            String::from_utf8_lossy(&s.0).into_owned()
        });
        self.log.push(format!(
            "with {:?} the state becomes {state}",
            scope.mailboxes
        ));
        match outcome {
            Ok(Ok(report)) => self.log.push(report),
            Ok(Err(e)) => self.heard("sync", &e),
            Err(_) => self.log.push(format!("sync dropped after {limit} ms")),
        }
    }

    async fn operate(&mut self) {
        let ids: Vec<String> = self.store.lock().rows.keys().cloned().collect();
        let boxes: Vec<String> = self
            .store
            .lock()
            .mailboxes
            .keys()
            .filter(|m| !m.starts_with("kw:"))
            .cloned()
            .collect();
        let refs: Vec<RemoteRef> = self
            .dice
            .some(&ids, 6)
            .into_iter()
            .map(RemoteRef::Id)
            .collect();
        let (from, to) = (
            self.dice.pick(&boxes).unwrap(),
            self.dice.pick(&boxes).unwrap(),
        );
        let version = Bytes::from(self.new_message());
        let message_id = self.message_ids.last().unwrap().clone();
        let kind = self.dice.below(8);
        let flags = [Flags::SEEN, Flags::FLAGGED, Flags::ANSWERED][self.dice.below(3)];
        let received_at = self
            .dice
            .chance(50)
            .then(|| self.dice.pick(&TIMES).unwrap());
        let replace = self
            .dice
            .chance(50)
            .then(|| self.dice.pick(&ids))
            .flatten()
            .map(|id| (RemoteRef::Id(id), None));
        let until = self.dice.pick(&[now() + 5, TIMES[2], TIMES[4]]).unwrap();
        let before = self.raw.everything().await;
        let op = || match kind {
            0 => RemoteOp::SetFlags {
                refs: refs.clone(),
                add: flags,
                remove: Flags::empty(),
            },
            1 => RemoteOp::SetFlags {
                refs: refs.clone(),
                add: Flags::empty(),
                remove: flags,
            },
            2 => RemoteOp::SetLabels {
                refs: refs.clone(),
                add: vec![to.clone(), "kw:mine".into()],
                remove: vec![],
            },
            3 => RemoteOp::Move {
                refs: refs.clone(),
                from: from.clone(),
                to: to.clone(),
            },
            4 => RemoteOp::Copy {
                refs: refs.clone(),
                to: to.clone(),
            },
            5 => RemoteOp::Delete { refs: refs.clone() },
            6 => RemoteOp::EmptyMailbox {
                mailbox: to.clone(),
                received_until: until,
                last_uid: None,
            },
            _ => RemoteOp::Append {
                mailbox: to.clone(),
                message: &version,
                flags,
                received_at,
                message_id: message_id.clone(),
                replace: replace.clone(),
            },
        };
        let mut attempts = 0;
        let outcome = loop {
            match self.p.apply(op(), attempts > 0).await {
                Ok(outcome) => break Ok(outcome),
                Err(e) if self.may_be_repeated(&e) => {
                    // The server may still be busy with it.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    attempts += 1;
                    assert!(attempts < 10, "{e:?}");
                    if attempts == 5 {
                        self.calm();
                    }
                }
                Err(e) => break Err(e),
            }
        };
        let what = match kind {
            0 => format!("set {flags:?}"),
            1 => format!("remove {flags:?}"),
            2 => format!("label with {to}"),
            3 => format!("move from {from} to {to}"),
            4 => format!("copy to {to}"),
            5 => "delete".into(),
            6 => format!("empty {to} up to {until}"),
            _ => format!("store {message_id} in {to} instead of {replace:?}"),
        };
        self.log.push(format!(
            "we {what}: {refs:?}, after {attempts} failures: {outcome:?}"
        ));
        match outcome {
            Ok(outcome) if kind == 6 => self.check_emptied(&to, until, &before, &outcome).await,
            Ok(outcome) => {
                self.check(kind, &refs, &from, &to, flags, &message_id, &outcome)
                    .await;
                if let Some(created) = outcome.created {
                    self.learn_of(&[created]).await;
                }
            }
            // A mailbox that is not there any more.
            Err(e) => assert_eq!(e.kind, ErrorKind::NotFound, "{e:?}"),
        }
    }

    /// Whether whatever was in the way of an operation goes away by itself.
    fn may_be_repeated(&self, e: &Error) -> bool {
        e.is_transient()
            || e.kind == ErrorKind::Uncertain
            || self.moody.is_some() && matches!(e.kind, ErrorKind::Protocol | ErrorKind::Quota)
    }

    /// Messages get into the store by other ways than a sync: our own, and those a search finds.
    async fn learn_of(&mut self, refs: &[RemoteRef]) {
        let mailboxes: Vec<String> = self.store.lock().mailboxes.keys().cloned().collect();
        match self.p.fetch_messages(refs).await {
            Ok(messages) => {
                self.knows_old |= messages.iter().any(|m| m.received_at < now() - 3600);
                let known = messages
                    .into_iter()
                    .filter(|m| m.mailboxes.iter().all(|m| mailboxes.contains(m)));
                let changes: Vec<_> = known.map(|m| RemoteChange::Upsert(Box::new(m))).collect();
                self.log
                    .push(format!("we learn of {} of {refs:?}", changes.len()));
                let scope = SyncScope {
                    id: String::new(),
                    mailboxes,
                    rank: 0,
                    poll: None,
                };
                self.store
                    .context(&scope)
                    .commit(SyncBatch {
                        changes,
                        state: None,
                    })
                    .await
                    .unwrap();
            }
            Err(e) => self.heard("fetch", &e),
        }
    }

    async fn search(&mut self) {
        let mailbox = self.dice.pick(
            &self
                .store
                .lock()
                .mailboxes
                .keys()
                .cloned()
                .collect::<Vec<_>>(),
        );
        let query = RemoteQuery {
            mailbox: mailbox.filter(|_| self.dice.chance(50)),
            ..RemoteQuery::default()
        };
        match self.p.search(&query, 5).await {
            Ok(found) => self.learn_of(&found).await,
            Err(e) if e.kind == ErrorKind::NotFound || query.mailbox.is_some() => {}
            Err(e) => self.heard("search", &e),
        }
    }

    /// What was reported as done has been done.
    #[expect(
        clippy::too_many_arguments,
        reason = "all that the operation was made of"
    )]
    async fn check(
        &self,
        kind: usize,
        refs: &[RemoteRef],
        from: &String,
        to: &String,
        flags: Flags,
        message_id: &str,
        outcome: &OpOutcome,
    ) {
        let all = self.raw.everything().await;
        if kind == 7 {
            let Some(RemoteRef::Id(id)) = &outcome.created else {
                panic!("{outcome:?}")
            };
            assert!(all[id].mailboxes.contains(to));
            let mine = json!({ "filter": { "inMailbox": to }, "limit": 5000 });
            let found = self.raw.call("Email/query", mine).await;
            let got = json!({ "ids": found["ids"], "properties": ["messageId"] });
            let got = self.raw.call("Email/get", got).await;
            let same = got["list"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|m| m["messageId"][0] == message_id)
                .count();
            assert_eq!(same, 1, "stored more than once");
            return;
        }
        for r in refs {
            let RemoteRef::Id(id) = r else { panic!() };
            let there = all.get(id);
            if outcome.missing.contains(r) {
                assert!(there.is_none());
                continue;
            }
            if outcome.failed.iter().any(|(f, _)| f == r) {
                continue;
            }
            let is_done = match (kind, there) {
                (0, Some(m)) => m.flags.contains(flags),
                (1, Some(m)) => !m.flags.intersects(flags),
                (2, Some(m)) => m.mailboxes.contains(to) && m.mailboxes.contains("kw:mine"),
                // For which the server is not even asked.
                (3, _) if from == to => true,
                (3, Some(m)) => m.mailboxes.contains(to) && !m.mailboxes.contains(from),
                (4, Some(m)) => m.mailboxes.contains(to),
                (5, None) => true,
                _ => false,
            };
            assert!(is_done, "{id} is left as {there:?}");
        }
    }

    /// What was in a mailbox and nowhere else has been deleted, and the rest is where it was.
    async fn check_emptied(
        &self,
        mailbox: &str,
        until: i64,
        before: &BTreeMap<String, Truth>,
        outcome: &OpOutcome,
    ) {
        assert!(
            outcome.missing.is_empty() && outcome.failed.is_empty(),
            "{outcome:?}"
        );
        let after = self.raw.everything().await;
        let is_due = |m: &&Truth| m.received_at <= until && m.mailboxes.contains(mailbox);
        assert_eq!(after.values().filter(is_due).count(), 0);
        let places = |m: &Truth| {
            m.mailboxes
                .iter()
                .filter(|m| !m.starts_with("kw:"))
                .cloned()
                .collect::<Vec<_>>()
        };
        // Not by id: a message may just have got another one.
        let expected = before.values().filter_map(|m| {
            let mut places = places(m);
            places.retain(|p| p != mailbox || !is_due(&m));
            (!places.is_empty()).then_some((m.received_at, m.size, places))
        });
        let mut expected: Vec<_> = expected.collect();
        let mut really: Vec<_> = after
            .values()
            .map(|m| (m.received_at, m.size, places(m)))
            .collect();
        expected.sort();
        really.sort();
        assert_eq!(really, expected);
    }

    async fn step(&mut self) {
        let what = self.dice.below(21);
        self.doing = format!("step {what}");
        match what {
            0..8 => self.somebody_else().await,
            8..15 => {
                self.trouble();
                match self.look().await {
                    Ok(scope) => self.synchronise(&scope).await,
                    Err(e) => self.heard("list", &e),
                }
                self.calm();
            }
            15..18 => {
                self.trouble();
                self.store.lock().fail_after = None;
                if self.store.len() > 0 {
                    self.operate().await;
                }
                self.calm();
            }
            18 => {
                let boxes: Vec<String> = self.raw.mailboxes().await.into_values().collect();
                let one = self.dice.pick(&boxes).unwrap();
                if !self.off.remove(&one) && self.off.len() < 3 {
                    self.off.insert(one.clone());
                }
                self.log.push(format!("mailbox {one} is switched"));
            }
            20 => {
                self.trouble();
                self.store.lock().fail_after = None;
                self.search().await;
                self.calm();
            }
            _ if self.knows_old => {}
            _ => {
                self.p = start(self.tb, &self.user, &self.lag, self.moody.as_ref());
                self.log.push("restart".into());
            }
        }
    }

    /// Once there is nothing in the way, the store gets to where the server is.
    async fn compare(&mut self) -> BTreeMap<String, Truth> {
        self.calm();
        for _ in 0..3 {
            self.doing = "comparing: the list".into();
            let scope = self.look().await.unwrap();
            self.doing = "comparing: the changes".into();
            let synced = sync(&self.p, &self.store, &scope).await;
            self.doing = "comparing: the rest".into();
            let filled = backfill(&self.p, &self.store, &scope).await;
            self.doing = "comparing: the changes since then".into();
            match (synced, filled) {
                (Ok(_), Ok(_)) => {
                    let truth = arrive(&self.p, &self.store, &scope, &self.raw).await;
                    self.knows_old = false;
                    assert_same_in(&self.store, &truth, &scope.mailboxes);
                    self.log.push("compared".into());
                    if self.moody.is_none() {
                        assert_quiet(&self.p, &self.store, &scope).await;
                    }
                    return truth;
                }
                (Err(e), _) | (_, Err(e)) => self.heard("catching up", &e),
            }
        }
        panic!("does not catch up");
    }
}

/// The program is started.
fn start(tb: &Testbed, user: &User, lag: &Lag, moody: Option<&Moody>) -> JmapProvider {
    let patience = Duration::from_secs(5);
    match moody {
        None => provider_at(tb, user, lag.port(), patience),
        Some(moody) => JmapProvider::new(
            net_with(tb, patience),
            moody.front.url(),
            user.name.clone(),
            password(user),
        ),
    }
}

/// Says what has led to a failure.
struct Report<'a, 'b>(u64, &'b mut World<'a>);

impl Drop for Report<'_, '_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            println!(
                "seed {}:\n  {}\n  now {}",
                self.0,
                self.1.log.join("\n  "),
                self.1.doing
            );
        }
    }
}

/// Returns how often the server has failed.
async fn run(tb: &Testbed, seed: u64, steps: usize, moody: bool) -> usize {
    let mut world = World::new(tb, seed, moody).await;
    let report = Report(seed, &mut world);
    let world = &mut *report.1;
    for n in 1..=steps {
        let step = async {
            world.step().await;
            if n % 15 == 0 {
                world.compare().await;
            }
        };
        timeout(Duration::from_secs(40), step)
            .await
            .expect("it hangs");
    }
    world.off.clear();
    let truth = world.compare().await;
    assert_same(&world.store, &truth);
    assert_same_over_imap(tb, &world.user, &world.store);
    if let Some(moody) = &world.moody {
        assert_eq!(
            moody.front.counters.too_much.load(Ordering::SeqCst),
            0,
            "asked for too much"
        );
    }
    world
        .log
        .iter()
        .filter(|line| line.contains(" fails in way "))
        .count()
}

async fn run_all(moody: bool) {
    let Some(tb) = Testbed::get() else { return };
    let given = std::env::var("JMAP_SEEDS").ok();
    let range = given
        .as_deref()
        .and_then(|s| s.split_once(".."))
        .map(|(a, b)| a.parse().unwrap()..b.parse().unwrap());
    let start = now();
    let seeds: std::ops::Range<u64> = range.unwrap_or(1..7);
    let count = seeds.end - seeds.start;
    for seed in seeds {
        let start = Instant::now();
        let failures = run(&tb, seed, 60, moody).await;
        println!(
            "seed {seed} took {:?}, {failures} failures of the server",
            start.elapsed()
        );
    }
    println!("{count} seeds in {} s", now() - start);
}

#[tokio::test(flavor = "multi_thread")]
async fn any_order_of_events() {
    run_all(false).await;
}

/// The same with a server that has small limits and fails now and then.
#[tokio::test(flavor = "multi_thread")]
async fn on_a_bad_day() {
    run_all(true).await;
}
