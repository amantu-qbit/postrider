//! Measurements, which are not run by default:
//!
//! `cargo test -p pr-ews --profile bench-fast --test measure -- --ignored --nocapture --test-threads 1`
//!
//! The server runs in a process of its own, so that memory and processor time are those of the
//! client. It is our mock, so its speed says nothing about that of an Exchange server.

mod support;

use async_trait::async_trait;
use pr_ews::EwsProvider;
use pr_ews::mock::EwsServer;
use pr_net::{NetContext, NetOptions};
use pr_types::*;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use support::*;
use tokio::sync::mpsc;

const START: Timestamp = 1_700_000_000;
const LARGE: usize = 60 << 20;

/// What people get: some kilobytes of HTML, now and then with something attached.
fn message(n: usize) -> String {
    let text =
        format!("<p>Paragraph of message {n} with <b>some</b> text that goes on and on.</p>\r\n");
    let mut raw = format!(
        "From: Sender {} <sender{}@example.org>\r\nTo: Anna <anna@example.org>\r\nSubject: message {n:05}\r\n\
         Date: Tue, 1 Dec 2026 10:00:00 +0000\r\nMessage-ID: <{n}@example.org>\r\nMIME-Version: 1.0\r\n",
        n % 97,
        n % 97
    );
    for hop in 0..5 {
        raw += &format!(
            "Received: from mx{hop}.example.org (mx{hop}.example.org [192.0.2.{hop}])\r\n\
             \tby mail.example.org with ESMTPS id {n:016x}\r\n\tfor <anna@example.org>; Tue, 1 Dec 2026 10:00:0{hop} +0000\r\n"
        );
    }
    let html = |raw: &mut String| {
        *raw += "Content-Type: text/html; charset=utf-8\r\n\r\n<html><body>\r\n";
        *raw += &text.repeat(20 + n % 60);
        *raw += "</body></html>\r\n";
    };
    if !n.is_multiple_of(10) {
        html(&mut raw);
        return raw;
    }
    raw += "Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n";
    html(&mut raw);
    raw += "\r\n--b\r\nContent-Type: application/pdf; name=\"paper.pdf\"\r\n\
            Content-Disposition: attachment; filename=\"paper.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\n";
    raw += &format!("{}\r\n", "QUJD".repeat(19)).repeat(200);
    raw + "--b--\r\n"
}

/// The process with the server: it says its address, and after every line that it reads there is a
/// new message.
#[tokio::test]
#[ignore = "part of the measurement"]
async fn server() {
    let Some(count) = std::env::var("EWS_MEASURE")
        .ok()
        .and_then(|n| n.parse::<usize>().ok())
    else {
        return;
    };
    let server = EwsServer::start().await;
    let anna = server.user("anna@example.org");
    for n in 0..60 {
        anna.add_folder("msgfolderroot", &format!("folder {n}"));
    }
    for n in 0..count {
        anna.store("inbox", message(n), START + n as i64 * 600);
    }
    let large =
        simple("large") + &"Forty-two bytes of text make up this line.\r\n".repeat(LARGE / 44);
    anna.store("folder 0", large, START);
    server.requests();
    println!("\nURL {}", server.url());
    let lines = tokio::task::spawn_blocking(move || {
        for line in std::io::stdin().lines() {
            match line.unwrap().as_str() {
                "requests" => println!("REQUESTS {:?}", server.requests()),
                subject => drop(anna.deliver(simple(subject))),
            }
        }
    });
    lines.await.unwrap();
}

struct Server {
    child: Child,
    input: ChildStdin,
    output: BufReader<std::process::ChildStdout>,
    url: String,
}

impl Server {
    fn start(count: usize) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "server", "--nocapture"])
            .env("EWS_MEASURE", count.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut server = Self {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            url: String::new(),
        };
        server.url = server.line("URL ");
        server
    }
    fn line(&mut self, begin: &str) -> String {
        loop {
            let mut line = String::new();
            assert!(
                self.output.read_line(&mut line).unwrap() > 0,
                "the server has ended"
            );
            if let Some(rest) = line.trim().strip_prefix(begin) {
                return rest.to_owned();
            }
        }
    }
    fn requests(&mut self) -> String {
        writeln!(self.input, "requests").unwrap();
        self.line("REQUESTS ")
    }
    fn work(&self) -> f64 {
        work_of(&self.child.id().to_string())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Remembers next to nothing, so that the memory is that of the provider.
#[derive(Default)]
struct Counting {
    state: Mutex<Option<SyncState>>,
    messages: Mutex<usize>,
}

#[async_trait]
impl SyncContext for Counting {
    fn state(&self) -> Option<SyncState> {
        self.state.lock().unwrap().clone()
    }
    async fn commit(&self, batch: SyncBatch) -> Result<()> {
        let new = |change: &&RemoteChange| matches!(change, RemoteChange::Upsert(_));
        *self.messages.lock().unwrap() += batch.changes.iter().filter(new).count();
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

/// Memory of this process in megabytes: now, and the most since the last [`forget_peak`].
fn memory() -> (f64, f64) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let field = |name: &str| {
        let line = status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .unwrap();
        line.trim()
            .trim_end_matches(" kB")
            .trim()
            .parse::<f64>()
            .unwrap()
            / 1024.0
    };
    (field("VmRSS:"), field("VmHWM:"))
}

fn forget_peak() {
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
}

/// Processor time of this process in seconds.
fn work() -> f64 {
    work_of("self")
}

fn work_of(process: &str) -> f64 {
    let stat = std::fs::read_to_string(format!("/proc/{process}/stat")).unwrap();
    let fields: Vec<&str> = stat
        .rsplit_once(')')
        .unwrap()
        .1
        .split_whitespace()
        .collect();
    (fields[11].parse::<f64>().unwrap() + fields[12].parse::<f64>().unwrap()) / 100.0
}

struct Nothing(Mutex<(usize, u64)>);

#[async_trait]
impl ContentSink for Nothing {
    async fn content(&self, _: u64, content: Result<RemoteContent>) -> Result<()> {
        let size = match content? {
            RemoteContent::Raw(raw) => raw.len() as u64,
            RemoteContent::Encoded(parts) => parts.iter().map(|part| part.data.len() as u64).sum(),
            RemoteContent::Decoded {
                text,
                html,
                calendar,
            } => {
                let all = [text, html, calendar].into_iter().flatten();
                all.map(|text| text.len() as u64).sum()
            }
        };
        let mut all = self.0.lock().unwrap();
        *all = (all.0 + 1, all.1 + size);
        Ok(())
    }
}

#[tokio::test]
#[ignore = "a measurement"]
async fn a_large_mailbox() {
    if std::env::var("EWS_MEASURE").is_ok() {
        return;
    }
    let count = std::env::var("EWS_MESSAGES")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(20_000);
    let mut server = Server::start(count);
    let net = NetContext::new(NetOptions::default()).unwrap();
    let credentials = StaticCredential(Credential::Password(PASSWORD.into()));
    let provider = EwsProvider::new(
        net,
        server.url.clone(),
        "anna".into(),
        Arc::new(credentials),
    );

    let begun = Instant::now();
    MailProvider::verify(&provider).await.unwrap();
    println!("connect and sign in: {:?}", begun.elapsed());
    let begun = Instant::now();
    let mailboxes = provider.list_mailboxes().await.unwrap();
    println!("{} folders: {:?}", mailboxes.len(), begun.elapsed());
    let scopes = provider.scopes(&mailboxes);
    let inbox = scope(&scopes, &role(&mailboxes, MailboxRole::Inbox)).clone();
    let store = Counting::default();
    let (before, _) = memory();
    let begun = Instant::now();
    let more = provider.sync(&inbox, &store).await.unwrap().more;
    let first = *store.messages.lock().unwrap();
    println!("the newest {first}: {:?}, more: {more}", begun.elapsed());

    println!("requests so far: {}", server.requests());
    forget_peak();
    let (begun, work_before, served_before) = (Instant::now(), work(), server.work());
    let mut steps = 0;
    while !provider.backfill(&inbox, &store).await.unwrap().done {
        steps += 1;
    }
    let all = *store.messages.lock().unwrap();
    let (time, used) = (begun.elapsed().as_secs_f64(), work() - work_before);
    let (_, peak) = memory();
    println!(
        "{all} messages in {steps} steps: {time:.1} s, {:.0} messages/s; {used:.1} s of work, {:.0} messages/s of it; \
         {:.1} s of work for the server; memory {before:.1} MB before, {peak:.1} MB at most",
        all as f64 / time,
        all as f64 / used,
        server.work() - served_before,
    );
    assert!(all >= count, "{all}");
    let requests = server.requests();
    let count_of = |name: &str| requests.matches(name).count();
    println!(
        "requests: {} SyncFolderItems, {} FindItem, {} GetItem, {} others",
        count_of("SyncFolderItems"),
        count_of("FindItem"),
        count_of("GetItem"),
        requests.matches(',').count() + 1
            - count_of("SyncFolderItems")
            - count_of("FindItem")
            - count_of("GetItem")
    );

    // Everything is known, and nothing has changed.
    for scope in &scopes {
        let other = Counting::default();
        if scope.id != inbox.id {
            provider.sync(scope, &other).await.unwrap();
        }
    }
    let states: Vec<_> = scopes.iter().map(|s| (s.clone(), store.state())).collect();
    provider.trim().await;
    server.requests();
    let begun = Instant::now();
    provider.changed(&states).await.unwrap();
    println!(
        "changed, for {} folders on a new connection: {:?}, {}",
        states.len(),
        begun.elapsed(),
        server.requests()
    );

    // From the delivery to the store.
    let (sender, mut signals) = mpsc::channel(16);
    let mut times = Vec::new();
    let listen = provider.watch(&scopes, sender);
    let news = async {
        while signals.recv().await != Some(RemoteSignal::Listening) {}
        provider.sync(&inbox, &store).await.unwrap();
        for n in 0..50 {
            let known = *store.messages.lock().unwrap();
            let begun = Instant::now();
            writeln!(server.input, "new {n}").unwrap();
            while *store.messages.lock().unwrap() == known {
                match signals.recv().await.unwrap() {
                    RemoteSignal::Changed { scopes } if scopes.contains(&inbox.id) => {
                        provider.sync(&inbox, &store).await.unwrap();
                    }
                    _ => {}
                }
            }
            times.push(begun.elapsed());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::select! {
        end = listen => panic!("{end:?}"),
        () = news => {}
    }
    times.sort();
    println!(
        "from the delivery to the store: {:?} in the middle, {:?} at most",
        times[25], times[49]
    );

    // Contents for a mailbox that is kept completely.
    let query = RemoteQuery {
        mailbox: Some(inbox.id.clone()),
        ..RemoteQuery::default()
    };
    let refs = provider.search(&query, 1000).await.unwrap();
    let mut rows = Vec::new();
    for some in refs.chunks(100) {
        rows.extend(provider.fetch_messages(some).await.unwrap());
    }
    for raw in [false, true] {
        let requests = rows.iter().enumerate().map(|(token, row)| ContentRequest {
            token: token as u64,
            r#ref: row.r#ref.clone(),
            parts: row.parts.clone(),
            want_raw: raw,
            max_part_bytes: 1 << 20,
        });
        let sink = Nothing(Mutex::default());
        forget_peak();
        let (before, _) = memory();
        let (begun, work_before) = (Instant::now(), work());
        provider
            .fetch_content(requests.collect(), Priority::Background, &sink)
            .await
            .unwrap();
        let (n, bytes) = *sink.0.lock().unwrap();
        println!(
            "contents, raw: {raw}: {n} with {:.1} MB in {:?}, {:.2} s of work; {before:.1} MB before, {:.1} MB at most",
            bytes as f64 / 1e6,
            begun.elapsed(),
            work() - work_before,
            memory().1
        );
    }

    // One message that is larger than all memory we should use.
    let archive = mailboxes.iter().find(|m| m.path == ["folder 0"]).unwrap();
    let query = RemoteQuery {
        mailbox: Some(archive.remote_id.clone()),
        ..RemoteQuery::default()
    };
    let large = provider.search(&query, 1).await.unwrap();
    forget_peak();
    let (before, _) = memory();
    let (begun, work_before) = (Instant::now(), work());
    let size = provider
        .fetch_raw(&large[0], Priority::Background, &mut tokio::io::sink())
        .await
        .unwrap();
    println!(
        "a message of {:.1} MB: {:?}, {:.2} s of work; {before:.1} MB before, {:.1} MB at most",
        size as f64 / 1e6,
        begun.elapsed(),
        work() - work_before,
        memory().1
    );
}
