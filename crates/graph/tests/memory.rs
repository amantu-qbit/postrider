//! Memory and speed with a large mailbox and with large messages. The server runs in a process of
//! its own, so that only this side is counted.
//!
//! `MESSAGES` in the environment sets how many there are. Without optimisation there are only 10 000 of
//! them, to be done in a minute. `cargo test -p pr-graph --profile bench-fast --test memory --
//! --nocapture` shows the real thing.

use async_trait::async_trait;
use bytes::Bytes;
use cap::Cap;
use pr_graph::GraphProvider;
use pr_graph::mock::{GraphServer, Mailbox};
use pr_net::{NetContext, NetOptions};
use pr_types::*;
use std::alloc::System;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

#[global_allocator]
static HEAP: Cap<System> = Cap::new(System, usize::MAX);

const SERVER: &str = "PR_GRAPH_MEMORY_SERVER";
const NOON: Timestamp = 1_790_000_000;
/// The size of a file in a large message.
const LARGE: usize = 24 << 20;
const MB: usize = 1 << 20;

fn messages() -> usize {
    let usual = if cfg!(debug_assertions) {
        10_000
    } else {
        50_000
    };
    std::env::var("MESSAGES").map_or(usual, |n| n.parse().unwrap())
}

// ---- The other process ------------------------------------------------------------------------------

/// Not a test but the server. Answers every line with a line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server() {
    if std::env::var_os(SERVER).is_none() {
        return;
    }
    let server = GraphServer::start().await;
    let mailbox = server.user("me@here.example");
    for n in 0..messages() {
        mailbox.store("inbox", mail(n), NOON - 60 * n as i64);
    }
    println!("\nREADY {} {}", server.url(), mailbox.token());
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    // Until the test lets go of the pipe.
    while let Ok(Some(line)) = lines.next_line().await {
        println!("ANSWER {}", answer(&line, &server, &mailbox));
    }
    std::process::exit(0);
}

fn answer(line: &str, server: &GraphServer, mailbox: &Mailbox) -> String {
    let (command, argument) = line.split_once(' ').unwrap_or((line, ""));
    match command {
        "requests" => server.requests().len().to_string(),
        "latency" => {
            server.latency(Duration::from_millis(argument.parse().unwrap()));
            String::new()
        }
        "deliver" => mailbox.deliver(mail(1_000_000)),
        "read" => {
            let some = mailbox
                .messages("inbox")
                .into_iter()
                .take(argument.parse().unwrap());
            some.for_each(|m| mailbox.set_read(&m.id, !m.read));
            String::new()
        }
        "expire" => {
            mailbox.expire_links();
            String::new()
        }
        "store" => mailbox.store("archive", with_a_file(), NOON),
        "sent" => {
            let sent = server.sent();
            let last = sent.last().unwrap();
            format!("{} {}", last.raw.len(), last.to.join(","))
        }
        other => panic!("{other}"),
    }
}

/// With a header as long as mail has nowadays.
fn mail(n: usize) -> String {
    let hops: String = (0..5)
        .map(|hop| {
            format!(
                "Received: from mx{hop}.provider.example (mx{hop}.provider.example [192.0.2.{hop}])\r\n\
                 \tby mail{hop}.here.example with ESMTPS id {n:08x}{hop:08x}\r\n\
                 \tfor <me@here.example>; Mon, 12 Nov 2018 10:01:02 +0000 (UTC)\r\n"
            )
        })
        .collect();
    let signature = "b2RkIG51bWJlcnMgYW5kIGV2ZW4gb25lcyBhbGwgdGhlIHdheSBkb3du".repeat(6);
    format!(
        "{hops}DKIM-Signature: v=1; a=rsa-sha256; c=relaxed/relaxed; d=else.example; s=s1;\r\n b={signature}\r\n\
         Authentication-Results: here.example; dkim=pass header.d=else.example; spf=pass; dmarc=pass\r\n\
         X-Something-Nobody-Needs: {signature}\r\n\
         List-Id: List {} <list{}.else.example>\r\nList-Unsubscribe: <https://else.example/u/{n}>\r\n\
         From: Ann {n} <ann{n}@else.example>\r\nTo: me@here.example\r\nSubject: Message number {n}\r\n\
         Date: Mon, 12 Nov 2018 10:01:02 +0000\r\nMessage-ID: <m{n}@else.example>\r\n\
         References: <a{n}@else.example> <b{n}@else.example>\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{}\r\n",
        n % 50,
        n % 50,
        "Something that somebody has to say about this and that.\r\n".repeat(20),
    )
}

fn with_a_file() -> Bytes {
    let mut out = String::from(
        "From: me@here.example\r\nTo: ann@else.example\r\nSubject: Large\r\nMessage-ID: <large@here.example>\r\n\
         MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\
         Content-Type: text/plain\r\n\r\nSee the file.\r\n--b\r\nContent-Type: application/zip; name=a.zip\r\n\
         Content-Disposition: attachment; filename=a.zip\r\nContent-Transfer-Encoding: base64\r\n\r\n",
    );
    let line = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVphYmNkZWZnaGlqa2xtbm9wcXJzdHV2d3h5ejAxMjM0\r\n";
    out.reserve(LARGE * 4 / 3 + LARGE / 30);
    for _ in 0..LARGE / 57 {
        out += line;
    }
    out += "--b--\r\n";
    out.into()
}

// ---- This one ---------------------------------------------------------------------------------------

struct Remote {
    _process: Child,
    input: ChildStdin,
    output: Lines<BufReader<ChildStdout>>,
}

impl Remote {
    async fn start() -> (Self, GraphProvider) {
        let mut process = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "server", "--nocapture"])
            .env(SERVER, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let output = BufReader::new(process.stdout.take().unwrap()).lines();
        let mut remote = Self {
            input: process.stdin.take().unwrap(),
            _process: process,
            output,
        };
        let ready = remote.line("READY ").await;
        let (url, token) = ready.split_once(' ').unwrap();
        let credentials = Arc::new(StaticCredential(Credential::Bearer(
            token.to_owned().into(),
        )));
        let net = NetContext::new(NetOptions::default()).unwrap();
        (
            remote,
            GraphProvider::new(net, credentials).with_base(url).unwrap(),
        )
    }

    async fn line(&mut self, start: &str) -> String {
        loop {
            let line = self
                .output
                .next_line()
                .await
                .unwrap()
                .expect("the server is there");
            if let Some(rest) = line.strip_prefix(start) {
                return rest.to_owned();
            }
        }
    }

    async fn ask(&mut self, command: &str) -> String {
        self.input
            .write_all(format!("{command}\n").as_bytes())
            .await
            .unwrap();
        self.input.flush().await.unwrap();
        self.line("ANSWER ").await
    }
}

/// What this process has kept the processor busy for. Unlike the time on the clock it does not depend
/// on what else the machine does.
fn busy() -> Option<Duration> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let fields: Vec<&str> = stat.rsplit_once(") ")?.1.split(' ').collect();
    let ticks: u64 = fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?;
    Some(Duration::from_millis(ticks * 10))
}

/// Watches the heap in a thread of its own.
struct Watch {
    peak: Arc<AtomicUsize>,
    base: usize,
    begun: Instant,
    busy: Option<Duration>,
}

impl Watch {
    fn new() -> Self {
        let peak = Arc::new(AtomicUsize::new(0));
        let watched = Arc::downgrade(&peak);
        std::thread::spawn(move || {
            while let Some(peak) = watched.upgrade() {
                peak.fetch_max(HEAP.allocated(), Ordering::Relaxed);
                std::thread::sleep(Duration::from_micros(200));
            }
        });
        Self {
            peak,
            base: HEAP.allocated(),
            begun: Instant::now(),
            busy: busy(),
        }
    }

    fn begin(&mut self) {
        self.base = HEAP.allocated();
        self.peak.store(self.base, Ordering::Relaxed);
        (self.begun, self.busy) = (Instant::now(), busy());
    }

    fn worked(&self) -> Duration {
        busy()
            .zip(self.busy)
            .map(|(now, then)| now.saturating_sub(then))
            .unwrap_or_default()
    }

    /// Prints what the step took and returns the peak above what was there before.
    fn end(&self, what: &str) -> usize {
        let took = self.begun.elapsed();
        let more = |n: usize| n.saturating_sub(self.base);
        let (peak, kept) = (
            more(self.peak.load(Ordering::Relaxed)),
            more(HEAP.allocated()),
        );
        let worked = self.worked();
        println!(
            "{what}: {took:.2?}, {worked:.2?} of work, {} KB at most, {} KB stay",
            peak >> 10,
            kept >> 10
        );
        peak
    }
}

/// Counts what a store would keep.
struct Store {
    state: Mutex<Option<SyncState>>,
    ids: Mutex<HashSet<u64>>,
    /// When the first messages came.
    first: Mutex<Option<(Instant, usize)>>,
    handed_over: AtomicU64,
}

impl Store {
    fn new() -> Self {
        Self {
            state: Mutex::default(),
            // All of it now, so that it does not count later.
            ids: Mutex::new(HashSet::with_capacity(messages() + 1000)),
            first: Mutex::default(),
            handed_over: AtomicU64::new(0),
        }
    }
    fn begin(&self) {
        *self.first.lock().unwrap() = None;
        self.handed_over.store(0, Ordering::Relaxed);
    }
}

fn hash(id: &str) -> u64 {
    let mut h = DefaultHasher::new();
    id.hash(&mut h);
    h.finish()
}

#[async_trait]
impl SyncContext for Store {
    fn state(&self) -> Option<SyncState> {
        self.state.lock().unwrap().clone()
    }
    async fn commit(&self, batch: SyncBatch) -> Result<()> {
        let mut n = 0;
        for change in batch.changes {
            if let RemoteChange::Upsert(m) = change {
                let RemoteRef::Id(id) = m.r#ref else { panic!() };
                self.ids.lock().unwrap().insert(hash(&id));
                n += 1;
            }
        }
        self.handed_over.fetch_add(n, Ordering::Relaxed);
        if n > 0 {
            self.first
                .lock()
                .unwrap()
                .get_or_insert((Instant::now(), usize::try_from(n).unwrap()));
        }
        if batch.state.is_some() {
            *self.state.lock().unwrap() = batch.state;
        }
        Ok(())
    }
    async fn known_uids(&self, _: &str, _: u32) -> Result<UidSet> {
        panic!()
    }
    async fn known_ids(&self) -> Result<Vec<String>> {
        panic!()
    }
    fn oldest_wanted(&self) -> Option<Timestamp> {
        None
    }
    fn progress(&self, _: u64, _: Option<u64>) {}
    fn is_cancelled(&self) -> bool {
        false
    }
}

/// Goes on until everything is there.
async fn backfill(graph: &GraphProvider, scope: &SyncScope, store: &Store) {
    while !graph.backfill(scope, store).await.unwrap().done {}
}

#[tokio::test]
async fn a_large_mailbox_and_large_messages() {
    if std::env::var_os(SERVER).is_some() {
        return;
    }
    let n = messages();
    let (mut server, graph) = Remote::start().await;
    let store = Store::new();
    let mut watch = Watch::new();

    let mailboxes = graph.list_mailboxes().await.unwrap();
    let scope = graph
        .scopes(&mailboxes)
        .into_iter()
        .find(|s| s.rank == 0)
        .unwrap();
    watch.end("the list of folders");

    // A server far away, for the first thing that somebody sees.
    server.ask("latency 100").await;
    watch.begin();
    graph.sync(&scope, &store).await.unwrap();
    let (at, shown) = store.first.lock().unwrap().unwrap();
    println!(
        "the first {shown} of {n} messages after {:.2?}, 100 ms away",
        at - watch.begun
    );
    watch.end("the first look");
    assert!(shown >= 50);
    server.ask("latency 0").await;

    server.ask("requests").await;
    watch.begin();
    backfill(&graph, &scope, &store).await;
    let (took, worked) = (watch.begun.elapsed(), watch.worked());
    let peak = watch.end("everything else");
    let per_second = |time: Duration| n as f64 / time.as_secs_f64().max(0.01);
    let (all, own) = (per_second(took), per_second(worked));
    println!(
        "    {all:.0} messages a second, {own:.0} per second of work, {} requests",
        server.ask("requests").await
    );
    assert_eq!(store.ids.lock().unwrap().len(), n);
    assert!(peak < 16 * MB);

    watch.begin();
    for _ in 0..20 {
        let asked = [(scope.clone(), store.state())];
        assert!(graph.changed(&asked).await.unwrap().is_empty());
    }
    watch.end("asking 20 times whether there is something new");

    server.ask("deliver").await;
    store.begin();
    watch.begin();
    let asked = [(scope.clone(), store.state())];
    assert_eq!(graph.changed(&asked).await.unwrap().len(), 1);
    graph.sync(&scope, &store).await.unwrap();
    watch.end("a new message");
    assert_eq!(store.handed_over.load(Ordering::Relaxed), 1);

    let many = 2000.min(n);
    server.ask(&format!("read {many}")).await;
    store.begin();
    server.ask("requests").await;
    watch.begin();
    while graph.sync(&scope, &store).await.unwrap().more {}
    let peak = watch.end(&format!("{many} messages read elsewhere"));
    println!("    {} requests", server.ask("requests").await);
    assert!(store.handed_over.load(Ordering::Relaxed) >= many as u64);
    assert!(peak < 16 * MB);

    server.ask("expire").await;
    let expired = graph.sync(&scope, &store).await.unwrap_err();
    assert_eq!(expired.kind, ErrorKind::StateExpired);
    *store.state.lock().unwrap() = None;
    store.begin();
    watch.begin();
    graph.sync(&scope, &store).await.unwrap();
    backfill(&graph, &scope, &store).await;
    let peak = watch.end("everything again after the link had expired");
    println!("    {} requests", server.ask("requests").await);
    assert!(peak < 16 * MB);

    watch.begin();
    graph.trim().await;
    println!(
        "trimming frees {} KB",
        (watch.base - HEAP.allocated().min(watch.base)) >> 10
    );

    large_messages(&mut server, &graph, &mut watch).await;
}

async fn large_messages(server: &mut Remote, graph: &GraphProvider, watch: &mut Watch) {
    let id = RemoteRef::Id(server.ask("store").await);
    let found = graph
        .fetch_messages(std::slice::from_ref(&id))
        .await
        .unwrap()
        .remove(0);
    let file = found
        .parts
        .iter()
        .find(|p| p.role == PartRole::Attachment)
        .unwrap();
    watch.begin();
    let mut out = tokio::io::sink();
    let size = graph
        .fetch_part(&id, file, Priority::Interactive, &mut out)
        .await
        .unwrap();
    let peak = watch.end(&format!("reading a file of {} MB", LARGE / MB));
    assert_eq!(size as usize, LARGE / 57 * 57);
    assert!(peak < 2 * MB);

    watch.begin();
    let size = graph
        .fetch_raw(&id, Priority::Interactive, &mut out)
        .await
        .unwrap();
    let peak = watch.end(&format!("reading a message of {} MB", size as usize / MB));
    assert!(peak < 2 * MB);

    // The engine has it in a file, so what it takes in memory here does not count.
    let message = with_a_file();
    let to = Envelope {
        mail_from: "me@here.example".into(),
        rcpt_to: vec!["ann@else.example".into(), "hidden@else.example".into()],
        require_tls: false,
    };
    watch.begin();
    let receipt = graph.submit(&to, &message).await.unwrap();
    let peak = watch.end(&format!("sending a message of {} MB", message.len() / MB));
    assert!(receipt.rejected.is_empty());
    let sent = server.ask("sent").await;
    let (size, to) = sent.split_once(' ').unwrap();
    assert!(size.parse::<usize>().unwrap() > LARGE);
    assert_eq!(to, "ann@else.example,hidden@else.example");
    assert!(peak < 14 * MB);
}
