//! Measurements, not checks. They take a minute or two, so they only run when asked for:
//!
//! ```text
//! cargo test -p pr-imap --profile bench-fast --test measure -- --ignored --nocapture
//! ```
//!
//! Each measurement is a process of its own, so that its memory can be told from that of the
//! mailbox generator. `PR_IMAP_MESSAGES` changes the size of the mailbox (50 000), and
//! `PR_IMAP_SERVER` the server (`full`, `minimal` or `stalwart`).

mod common;

use async_trait::async_trait;
use common::{append, mail, net};
use pr_imap::ImapProvider;
use pr_testbed::{
    Server, Testbed,
    generate::{Mailbox, Options},
    lag::Lag,
};
use pr_types::*;
use std::{
    collections::{BTreeMap, HashMap},
    process::Command,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;

const NOW: i64 = 1_766_400_000;

fn server() -> Server {
    match std::env::var("PR_IMAP_SERVER").as_deref() {
        Ok("minimal") => Server::Minimal,
        Ok("stalwart") => Server::Stalwart,
        _ => Server::Full,
    }
}

/// `VmRSS` or `VmHWM` of this process, in KB.
fn memory(what: &str) -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = status.lines().find(|l| l.starts_with(what)).unwrap();
    line.split_whitespace().nth(1).unwrap().parse().unwrap()
}

/// Remembers which UIDs there are and nothing else, as the real store does in memory.
#[derive(Default)]
struct Counter(Mutex<Counted>);

#[derive(Default)]
struct Counted {
    uids: HashMap<String, UidSet>,
    states: HashMap<String, SyncState>,
    messages: usize,
    bytes: usize,
}

struct View<'a>(&'a Counter, &'a str);

#[async_trait]
impl SyncContext for View<'_> {
    fn state(&self) -> Option<SyncState> {
        self.0.0.lock().unwrap().states.get(self.1).cloned()
    }

    async fn commit(&self, batch: SyncBatch) -> Result<()> {
        let mut c = self.0.0.lock().unwrap();
        for change in batch.changes {
            if let RemoteChange::Upsert(m) = change {
                let RemoteRef::Uid { mailbox, uid, .. } = &m.r#ref else {
                    panic!("no UID")
                };
                c.uids.entry(mailbox.clone()).or_default().insert(*uid);
                c.messages += 1;
                c.bytes += m.preview.as_ref().map_or(0, String::len);
            }
        }
        if let Some(state) = batch.state {
            c.states.insert(self.1.to_owned(), state);
        }
        Ok(())
    }

    async fn known_uids(&self, mailbox: &str, _: u32) -> Result<UidSet> {
        Ok(self
            .0
            .0
            .lock()
            .unwrap()
            .uids
            .get(mailbox)
            .cloned()
            .unwrap_or_default())
    }

    async fn known_ids(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    fn oldest_wanted(&self) -> Option<Timestamp> {
        None
    }

    fn progress(&self, _: u64, _: Option<u64>) {}

    fn is_cancelled(&self) -> bool {
        false
    }
}

struct Account {
    user: String,
    password: String,
    host: String,
    port: u16,
}

impl Account {
    fn provider(&self) -> Arc<ImapProvider> {
        let config = ServerConfig {
            host: self.host.clone(),
            port: self.port,
            tls: TlsMode::None,
            username: self.user.clone(),
            auth: AuthMethod::Auto,
        };
        let credentials = Arc::new(StaticCredential(Credential::Password(
            self.password.clone().into(),
        )));
        Arc::new(ImapProvider::new(net(), config, credentials))
    }
}

/// Runs one of the functions below in a process of its own.
fn apart(what: &str, a: &Account) {
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "child", "--nocapture", "--quiet"])
        .env(
            "PR_IMAP_CHILD",
            format!("{what} {} {} {} {}", a.host, a.port, a.user, a.password),
        )
        .status()
        .unwrap();
    assert!(status.success(), "{what}");
}

#[test]
#[ignore = "takes minutes"]
fn everything() {
    let Some(testbed) = Testbed::get() else {
        return;
    };
    let messages = std::env::var("PR_IMAP_MESSAGES").map_or(50_000, |n| n.parse().unwrap());
    let server = server();
    let user = testbed.user_on(server, "measure");
    let began = Instant::now();
    let mailbox = Mailbox::new(Options::new(3, NOW, messages).owner(&user.name));
    let filled = testbed.fill(&user, &mailbox);
    eprintln!(
        "{server:?}: {} messages, made in {:.0?}",
        filled.mails.len(),
        began.elapsed()
    );
    let port = testbed.ports(server).imap_plain;
    let a = Account {
        user: user.name.clone(),
        password: user.password.clone(),
        host: testbed.host().into(),
        port,
    };
    for what in ["screen", "initial", "reconnect", "idle"] {
        apart(what, &a);
    }
    push(&testbed, server);
}

#[test]
#[ignore = "run by the one above"]
fn child() {
    let Ok(what) = std::env::var("PR_IMAP_CHILD") else {
        return;
    };
    let words: Vec<&str> = what.split(' ').collect();
    let [what, host, port, user, password] = words.as_slice() else {
        panic!("{what}")
    };
    let a = Account {
        user: (*user).into(),
        password: (*password).into(),
        host: (*host).into(),
        port: port.parse().unwrap(),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        match *what {
            "screen" => screen(&a).await,
            "initial" => initial(&a).await,
            "reconnect" => reconnect(&a).await,
            "idle" => idle(&a).await,
            other => panic!("{other}"),
        }
    });
}

/// From nothing to the first page of the inbox, on this machine and over a slow line.
async fn screen(a: &Account) {
    for rtt in [0, 40] {
        let lag = Lag::to((a.host.as_str(), a.port));
        lag.set_rtt(Duration::from_millis(rtt));
        let near = Account {
            host: "127.0.0.1".into(),
            port: lag.port(),
            user: a.user.clone(),
            password: a.password.clone(),
        };
        let counter = Counter::default();
        let provider = near.provider();
        let began = Instant::now();
        let list = provider.list_mailboxes().await.unwrap();
        let listed = began.elapsed();
        let scopes = provider.scopes(&list);
        let report = provider
            .sync(&scopes[0], &View(&counter, &scopes[0].id))
            .await
            .unwrap();
        eprintln!(
            "first screen, {rtt} ms away: mailboxes after {listed:.0?}, {} messages of {} after {:.0?}, {} round trips",
            report.added,
            scopes[0].id,
            began.elapsed(),
            lag.round_trips(),
        );
    }
}

async fn initial(a: &Account) {
    let provider = a.provider();
    let before = memory("VmRSS");
    let counter = Counter::default();
    let began = Instant::now();
    let scopes = provider.scopes(&provider.list_mailboxes().await.unwrap());
    for scope in &scopes {
        while provider
            .sync(scope, &View(&counter, &scope.id))
            .await
            .unwrap()
            .more
        {}
    }
    let first = began.elapsed();
    for scope in &scopes {
        while !provider
            .backfill(scope, &View(&counter, &scope.id))
            .await
            .unwrap()
            .done
        {}
    }
    let took = began.elapsed();
    let n = counter.0.lock().unwrap().messages;
    eprintln!(
        "initial sync: a page of each of {} folders after {first:.1?}, {n} messages after {took:.1?}, {:.0} per second; \
         memory {} KB before, {} KB at most",
        scopes.len(),
        n as f64 / took.as_secs_f64(),
        before,
        memory("VmHWM"),
    );
}

/// What it costs to find out that nothing has happened.
async fn reconnect(a: &Account) {
    let provider = a.provider();
    let counter = Counter::default();
    let scopes = provider.scopes(&provider.list_mailboxes().await.unwrap());
    for scope in &scopes {
        while provider
            .sync(scope, &View(&counter, &scope.id))
            .await
            .unwrap()
            .more
        {}
    }
    let states = counter.0.lock().unwrap().states.clone();
    let largest = states.values().map(|s| s.0.len()).max().unwrap_or(0);
    let asked: Vec<_> = scopes
        .iter()
        .map(|s| (s.clone(), states.get(&s.id).cloned()))
        .collect();
    let mut times = Vec::new();
    for _ in 0..10 {
        provider.trim().await;
        let began = Instant::now();
        assert_eq!(
            provider.changed(&asked).await.unwrap(),
            Vec::<String>::new()
        );
        times.push(began.elapsed());
    }
    times.sort();
    eprintln!(
        "reconnect, {} folders, nothing new: {:.1?} (median of 10); largest state {largest} bytes",
        scopes.len(),
        times[5]
    );
}

/// The memory of connections that only wait.
async fn idle(a: &Account) {
    const ACCOUNTS: usize = 40;
    let one = a.provider();
    let scopes = one.scopes(&one.list_mailboxes().await.unwrap());
    let mut listening = Vec::new();
    // The first ones pay for what all of them use.
    let mut before = 0;
    for i in 0..ACCOUNTS + 5 {
        if i == 5 {
            before = memory("VmRSS");
        }
        let (provider, scopes) = (a.provider(), scopes.clone());
        let (tx, mut rx) = mpsc::channel(10);
        let task = tokio::spawn(async move { provider.watch(&scopes, tx).await });
        match rx.recv().await {
            Some(signal) => assert_eq!(signal, RemoteSignal::Listening),
            None => {
                return eprintln!(
                    "idle memory: no push here ({})",
                    task.await.unwrap().unwrap_err().message
                );
            }
        }
        listening.push((task, rx));
    }
    let now = memory("VmRSS");
    eprintln!(
        "idle memory: {} KB for each account with one waiting connection",
        (now - before) / ACCOUNTS as u64
    );
}

/// From the delivery of a message to the signal, and to the message itself.
fn push(testbed: &Testbed, server: Server) {
    let user = testbed.user_on(server, "delivery");
    append(&mut testbed.imap(&user), "INBOX", 0..5);
    let port = testbed.ports(server).imap_plain;
    let a = Account {
        user: user.name.clone(),
        password: user.password.clone(),
        host: testbed.host().into(),
        port,
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let provider = a.provider();
        let counter = Counter::default();
        let scopes = provider.scopes(&provider.list_mailboxes().await.unwrap());
        provider
            .sync(&scopes[0], &View(&counter, &scopes[0].id))
            .await
            .unwrap();
        let (tx, mut rx) = mpsc::channel(10);
        let (p, s) = (provider.clone(), scopes.clone());
        let task = tokio::spawn(async move { p.watch(&s, tx).await });
        if rx.recv().await != Some(RemoteSignal::Listening) {
            return eprintln!(
                "push: none here ({})",
                task.await.unwrap().unwrap_err().message
            );
        }
        let mut times: BTreeMap<&str, Vec<Duration>> = BTreeMap::new();
        for n in 10..25 {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            while rx.try_recv().is_ok() {}
            let (raw, testbed, user) = (mail(n), testbed.clone(), user.clone());
            let began = Instant::now();
            // `deliver` returns when the server has said that it has the message.
            tokio::task::spawn_blocking(move || testbed.deliver(&user, &raw))
                .await
                .unwrap();
            times.entry("delivery").or_default().push(began.elapsed());
            let delivered = Instant::now();
            rx.recv().await.unwrap();
            times.entry("signal").or_default().push(delivered.elapsed());
            assert_eq!(
                provider
                    .sync(&scopes[0], &View(&counter, &scopes[0].id))
                    .await
                    .unwrap()
                    .added,
                1
            );
            times
                .entry("the message")
                .or_default()
                .push(delivered.elapsed());
        }
        for (what, mut times) in times {
            times.sort();
            eprintln!(
                "push, {what}: median {:.1?}, fastest {:.1?}, slowest {:.1?}",
                times[7], times[0], times[14]
            );
        }
        task.abort();
    });
}
