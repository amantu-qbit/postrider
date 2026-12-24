//! Speed and memory.
//!
//! By default this is a check with a small mailbox: memory has to stay within bounds, and a reconnect
//! must not take more round trips than it should. For numbers worth quoting, use a large mailbox and
//! optimised code:
//!
//! `JMAP_USER=big JMAP_MESSAGES=20000 cargo test -p pr-jmap --profile bench-fast --test measure -- --nocapture`
//!
//! The mailbox of that user is filled if there is nothing in it.

#[path = "support/mod.rs"]
mod support;

use async_trait::async_trait;
use cap::Cap;
use pr_jmap::JmapProvider;
use pr_testbed::generate::{Mailbox, Options};
use pr_testbed::{Server, Testbed, User};
use pr_types::{
    MailProvider, RemoteChange, RemoteSignal, Result, SyncBatch, SyncContext, SyncScope, SyncState,
    Timestamp, UidSet,
};
use std::alloc::System;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use support::front::{Front, Looks};
use support::watching::{Watching, changed};
use support::{look, mail, now, provider, provider_behind, scope_of, user};

#[global_allocator]
static MEMORY: Cap<System> = Cap::new(System, usize::MAX);

/// Counts what a store would have to write, and forgets it.
#[derive(Default)]
struct Counter {
    state: Mutex<Option<SyncState>>,
    messages: AtomicUsize,
    commits: AtomicUsize,
    /// The first commit with a message in it.
    first: Mutex<Option<Instant>>,
}

#[async_trait]
impl SyncContext for Counter {
    fn state(&self) -> Option<SyncState> {
        self.state.lock().unwrap().clone()
    }
    async fn commit(&self, batch: SyncBatch) -> Result<()> {
        let messages = batch
            .changes
            .iter()
            .filter(|c| matches!(c, RemoteChange::Upsert(_)))
            .count();
        if messages > 0 {
            self.first.lock().unwrap().get_or_insert_with(Instant::now);
        }
        self.messages.fetch_add(messages, Ordering::Relaxed);
        self.commits.fetch_add(1, Ordering::Relaxed);
        if batch.state.is_some() {
            *self.state.lock().unwrap() = batch.state;
        }
        Ok(())
    }
    async fn known_uids(&self, _: &str, _: u32) -> Result<UidSet> {
        unreachable!()
    }
    async fn known_ids(&self) -> Result<Vec<String>> {
        unreachable!()
    }
    fn oldest_wanted(&self) -> Option<Timestamp> {
        None
    }
    fn progress(&self, _: u64, _: Option<u64>) {}
    fn is_cancelled(&self) -> bool {
        false
    }
}

/// How much more memory is in use at the worst moment than was when it was started. Looks several
/// thousand times a second.
struct Peak {
    before: usize,
    most: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
}

impl Peak {
    fn start() -> Self {
        let (most, stop) = (
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        let (most_, stop_) = (most.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop_.load(Ordering::Relaxed) {
                most_.fetch_max(MEMORY.allocated(), Ordering::Relaxed);
                std::thread::sleep(Duration::from_micros(100));
            }
        });
        Self {
            before: MEMORY.allocated(),
            most,
            stop,
        }
    }

    /// In megabytes.
    fn stop(self) -> f64 {
        self.stop.store(true, Ordering::Relaxed);
        self.most
            .load(Ordering::Relaxed)
            .saturating_sub(self.before) as f64
            / 1e6
    }
}

async fn everything(p: &JmapProvider, scope: &SyncScope, counter: &Counter) {
    while p.sync(scope, counter).await.unwrap().more {}
    while !p.backfill(scope, counter).await.unwrap().done {}
}

fn mailbox(tb: &Testbed) -> (User, usize) {
    let count = std::env::var("JMAP_MESSAGES").map_or(1500, |n| n.parse().unwrap());
    let user = match std::env::var("JMAP_USER") {
        Ok(name) => User {
            name: format!("{name}@stalwart.test"),
            password: "testbed-pass".into(),
            server: Server::Stalwart,
        },
        Err(_) => user(tb, "jmeasure"),
    };
    if tb.imap(&user).status("INBOX").messages == 0 {
        tb.fill(
            &user,
            &Mailbox::new(Options::new(5, now(), count).owner(&user.name)),
        );
    }
    (user, count)
}

#[tokio::test(flavor = "multi_thread")]
async fn speed_and_memory() {
    let Some(tb) = Testbed::get() else { return };
    let (user, count) = mailbox(&tb);

    // From nothing to the first screen, with the connection and everything before it.
    for what in ["first screen, server cold", "first screen"] {
        let (p, counter, start) = (provider(&tb, &user), Counter::default(), Instant::now());
        let scope = scope_of(&p, &p.list_mailboxes().await.unwrap());
        p.sync(&scope, &counter).await.unwrap();
        let first = counter.first.lock().unwrap().unwrap();
        let shown = counter.messages.load(Ordering::Relaxed);
        println!(
            "{what}: {shown} messages after {:?}",
            first.duration_since(start)
        );
    }

    // All mail.
    let (p, counter) = (provider(&tb, &user), Counter::default());
    let scope = scope_of(&p, &p.list_mailboxes().await.unwrap());
    let (peak, start) = (Peak::start(), Instant::now());
    everything(&p, &scope, &counter).await;
    let (took, peak) = (start.elapsed(), peak.stop());
    let read = counter.messages.load(Ordering::Relaxed);
    let commits = counter.commits.load(Ordering::Relaxed);
    let rate = read as f64 / took.as_secs_f64();
    println!(
        "all mail: {read} of {count} messages in {took:?}, {rate:.0}/s, {commits} commits, at most {peak:.1} MB"
    );
    assert!(read >= count * 9 / 10, "{read} of {count}");
    assert!(peak < 40.0, "{peak} MB");

    // Everything is there already, and nothing has changed.
    let mut times = Vec::new();
    for _ in 0..5 {
        let (p, start) = (provider(&tb, &user), Instant::now());
        let scope = scope_of(&p, &p.list_mailboxes().await.unwrap());
        assert_eq!(p.sync(&scope, &counter).await.unwrap().added, 0);
        times.push(start.elapsed());
    }
    println!("reconnect with nothing changed: {times:?}");
    let front = Front::new(&tb, Looks::default()).await;
    let p = provider_behind(&tb, &user, &front);
    let scope = scope_of(&p, &p.list_mailboxes().await.unwrap());
    p.sync(&scope, &counter).await.unwrap();
    println!(
        "requests for that, without the session object: {}",
        front.requests()
    );
    assert!(front.requests() <= 2);

    // New mail while listening.
    let p = Arc::new(provider(&tb, &user));
    let store = support::store::Store::default();
    let scope = look(&p, &store).await;
    p.sync(&scope, &counter).await.unwrap();
    let mut watching = Watching::start(&p, &scope).await;
    _ = watching.rest().await;
    let (mut signalled, mut stored) = (Vec::new(), Vec::new());
    for n in 0..10 {
        tb.deliver(&user, &mail(&format!("New {n}"), ""));
        let delivered = Instant::now();
        assert_eq!(watching.next().await, changed(&scope));
        signalled.push(delivered.elapsed());
        assert_eq!(p.sync(&scope, &counter).await.unwrap().added, 1);
        stored.push(delivered.elapsed());
        assert!(
            !watching
                .rest()
                .await
                .contains(&RemoteSignal::MailboxesChanged)
        );
    }
    println!("from the end of a delivery to the signal: {signalled:?}");
    println!("and to the commit: {stored:?}");
}
