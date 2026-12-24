//! A large mailbox: how long everything takes, and how much memory.
//!
//! Prints what it measures and fails if something is far from what it should be. Filling the
//! mailbox takes longest, so there are only 5000 messages unless `POSTRIDER_MESSAGES` says more.

mod common;

use cap::Cap;
use common::scope;
use pr_net::{NetContext, NetOptions};
use pr_pop3::Pop3Provider;
use pr_testbed::{
    Server, Testbed, User,
    generate::{Mailbox, Options},
    lag::{Lag, Side},
};
use pr_types::{
    AuthMethod, Credential, MailProvider, RemoteChange, RemoteOp, RemoteRef, Result, ServerConfig,
    StaticCredential, SyncBatch, SyncContext, SyncState, Timestamp, TlsMode, UidSet,
};
use std::{
    alloc::System,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

#[global_allocator]
static HEAP: Cap<System> = Cap::new(System, usize::MAX);

const MESSAGES: usize = 5_000;
const FILL: &str = "POSTRIDER_FILL";

/// A store that forgets everything but the addresses, which a real one has on the disk, too.
#[derive(Default)]
struct Light {
    ids: Mutex<Vec<String>>,
    state: Mutex<Option<SyncState>>,
    bytes: AtomicU64,
    /// The most memory that was in use whenever something was stored.
    most: AtomicUsize,
}

#[async_trait::async_trait]
impl SyncContext for Light {
    fn state(&self) -> Option<SyncState> {
        self.state.lock().unwrap().clone()
    }
    async fn commit(&self, batch: SyncBatch) -> Result<()> {
        self.most.fetch_max(HEAP.allocated(), Ordering::Relaxed);
        for change in batch.changes {
            let RemoteChange::Upsert(message) = change else {
                panic!("only new messages");
            };
            self.bytes.fetch_add(message.size, Ordering::Relaxed);
            let RemoteRef::Id(id) = message.r#ref else {
                panic!("not an id");
            };
            self.ids.lock().unwrap().push(id);
        }
        if batch.state.is_some() {
            *self.state.lock().unwrap() = batch.state;
        }
        Ok(())
    }
    async fn known_uids(&self, _: &str, _: u32) -> Result<UidSet> {
        panic!("there are no UIDs");
    }
    async fn known_ids(&self) -> Result<Vec<String>> {
        Ok(self.ids.lock().unwrap().clone())
    }
    fn oldest_wanted(&self) -> Option<Timestamp> {
        None
    }
    fn progress(&self, _: u64, _: Option<u64>) {}
    fn is_cancelled(&self) -> bool {
        false
    }
}

/// Fills a mailbox. In a process of its own, so that the memory for this is not counted.
fn fill(tb: &Testbed, messages: usize) {
    let user = tb.user("pop-large");
    let mut options = Options::new(9, 1_798_000_000, messages).owner(&user.name);
    options.max_attachment = 20_000;
    options.broken = false;
    let mailbox = Mailbox::new(options);
    let mut imap = tb.imap(&user);
    let mut mails = mailbox.messages();
    loop {
        let group: Vec<_> = mails.by_ref().take(500).collect();
        if group.is_empty() {
            break;
        }
        let group: Vec<_> = group
            .iter()
            .map(|m| (&m.raw[..], &[][..], m.received_at))
            .collect();
        imap.append_all("INBOX", &group);
    }
    println!("filled {}", user.name);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_mailbox() {
    let Some(tb) = Testbed::get() else { return };
    let messages = std::env::var("POSTRIDER_MESSAGES");
    let messages = messages.map_or(MESSAGES, |n| n.parse().unwrap());
    if std::env::var(FILL).is_ok() {
        return fill(&tb, messages);
    }
    let start = Instant::now();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--nocapture", "--exact", "a_large_mailbox"])
        .env(FILL, "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&child.stdout).into_owned();
    let name = said.lines().find_map(|l| l.split("filled ").nth(1));
    let name = name.unwrap_or_else(|| panic!("{said} {}", String::from_utf8_lossy(&child.stderr)));
    let user = User {
        name: name.trim().to_owned(),
        password: "testbed-pass".into(),
        server: Server::Full,
    };
    println!("{messages} messages are there after {:?}", start.elapsed());

    let lag = Lag::to((tb.host(), tb.full().pop3s));
    let provider = |port| {
        let net = NetContext::new(NetOptions {
            extra_roots: vec![tb.ca_der().to_vec().into()],
            ..NetOptions::default()
        });
        let config = ServerConfig {
            host: "localhost".into(),
            port,
            tls: TlsMode::Implicit,
            username: user.name.clone(),
            auth: AuthMethod::Plain,
        };
        let password = Credential::Password(user.password.as_str().into());
        Pop3Provider::new(net.unwrap(), config, Arc::new(StaticCredential(password)))
    };
    let store = Light::default();
    let mail = provider(tb.full().pop3s);
    let sync = async |mail: &Pop3Provider| {
        let mut added = 0;
        loop {
            let report = mail.sync(&scope(), &store).await.unwrap();
            added += report.added;
            if !report.more {
                return added;
            }
        }
    };

    let (before, start) = (HEAP.allocated(), Instant::now());
    let peak = HEAP.max_allocated();
    assert_eq!(sync(&mail).await, 50);
    println!("the newest 50 after {:?}", start.elapsed());
    let start = Instant::now();
    let mut calls = 0;
    let mut longest = Duration::ZERO;
    loop {
        let call = Instant::now();
        let report = mail.backfill(&scope(), &store).await.unwrap();
        longest = longest.max(call.elapsed());
        calls += 1;
        if report.done {
            break;
        }
    }
    let (bytes, seconds) = (
        store.bytes.load(Ordering::Relaxed),
        start.elapsed().as_secs_f64(),
    );
    let most = HEAP.max_allocated().max(peak) - before;
    let ids: usize = store
        .ids
        .lock()
        .unwrap()
        .iter()
        .map(|id| id.len() + 24)
        .sum();
    println!(
        "the others in {seconds:.1} s, {:.0} messages and {:.1} MB per second, {calls} calls of at \
         most {longest:?}, {} KB of memory at most, of which {} KB are the test's list of ids",
        (messages - 50) as f64 / seconds,
        bytes as f64 / 1e6 / seconds,
        most / 1000,
        ids / 1000,
    );
    assert_eq!(store.ids.lock().unwrap().len(), messages);
    assert!(most < 25_000_000, "{most} bytes");
    mail.close().await;
    let left = HEAP.allocated().saturating_sub(before + ids);
    println!(
        "{} KB are still in use when nothing is going on",
        left / 1000
    );

    // Through a connection where a round trip takes 40 ms.
    lag.set_rtt(Duration::from_millis(40));
    let mail = provider(lag.port());
    let measure = async |what: &str, expected: u32| {
        let (trips, bytes, start) = (lag.round_trips(), lag.bytes(Side::Server), Instant::now());
        assert_eq!(sync(&mail).await, expected, "{what}");
        let taken = start.elapsed();
        mail.close().await;
        let bytes = lag.bytes(Side::Server) - bytes;
        let trips = lag.round_trips() - trips;
        println!("{what}: {taken:?}, {trips} round trips with QUIT, {bytes} bytes");
        (taken, bytes)
    };
    measure("comparing everything, as after a start", 0).await;
    let (_, bytes) = measure("nothing new", 0).await;
    assert!(bytes < 10_000);
    tb.deliver(&user, b"Message-ID: <1@x>\r\nSubject: one\r\n\r\nnew\r\n");
    let (_, bytes) = measure("one new message", 1).await;
    assert!(bytes < 10_000);
    for count in [1, 100] {
        let ids: Vec<String> = store.ids.lock().unwrap()[1000..1000 + count].to_vec();
        let refs = ids.into_iter().map(RemoteRef::Id).collect();
        let (trips, start) = (lag.round_trips(), Instant::now());
        let outcome = mail.apply(RemoteOp::Discard { refs }, false).await.unwrap();
        assert!(outcome.failed.is_empty() && outcome.missing.is_empty());
        let trips = lag.round_trips() - trips;
        println!(
            "discarding {count}: {:?}, {trips} round trips",
            start.elapsed()
        );
        measure("nothing new after that", 0).await;
    }
    tb.remove(&user);
}
