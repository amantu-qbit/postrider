//! The program is killed at any moment, without a chance to clean up. Afterwards nothing that was promised
//! is missing, and nothing has happened twice.
//!
//! The program is this test program itself, started once more with a role to play.

use crate::desk::*;
use crate::sending::{draft, hasty, request, sent_folder, subjects};
use async_trait::async_trait;
use pr_engine::{Engine, EngineOptions, Host};
use pr_testbed::{Testbed, User};
use pr_types::api::*;
use pr_types::*;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use zeroize::Zeroizing;

const DIR: &str = "PR_KILLED_DIR";
const ME: &str = "PR_KILLED_ME";
const ANN: &str = "PR_KILLED_ANN";
const LAST: &str = "PR_KILLED_LAST";
const EVENING: i64 = 7 * 3600;

// ── The program ──

/// A keychain that survives.
struct Disk(PathBuf);

#[async_trait]
impl Host for Disk {
    async fn read_key(&self) -> Result<Option<Zeroizing<Vec<u8>>>> {
        Ok(std::fs::read(&self.0).ok().map(Zeroizing::new))
    }
    async fn write_key(&self, key: &[u8]) -> Result<()> {
        std::fs::write(&self.0, key).unwrap();
        Ok(())
    }
    async fn delete_key(&self) -> Result<()> {
        Ok(())
    }
    async fn open_url(&self, _: &str) -> Result<()> {
        Ok(())
    }
    async fn open_file(&self, _: &Path) -> Result<()> {
        Ok(())
    }
}

/// The engine with everything it keeps in this folder.
pub async fn engine_in(tb: &Testbed, dir: &Path) -> Engine {
    let options = EngineOptions {
        data_dir: dir.join("data"),
        opened_dir: dir.join("opened"),
        downloads_dir: dir.join("downloads"),
        resource_base: "pr-resource://localhost".into(),
        platform: Platform::Linux,
        version: "0.0.0-test".into(),
        oauth_clients: Vec::new(),
        extra_roots: std::fs::read(tb.ca_file()).unwrap(),
    };
    Engine::start(options, Arc::new(Disk(dir.join("key"))))
        .await
        .unwrap()
}

/// What the user does as long as the program runs. Everything they can see is a line.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a part of the test below"]
async fn the_program() {
    let var = |name| std::env::var(name).ok();
    let (Some(dir), Some(me), Some(ann)) = (var(DIR), var(ME), var(ANN)) else {
        return;
    };
    let (tb, dir) = (testbed().unwrap(), PathBuf::from(dir));
    let me = User {
        name: me,
        ..tb.user("nobody")
    };
    let e = engine_in(&tb, &dir).await;
    let known = e.app_bootstrap(Empty {}).await.unwrap().accounts;
    let id = match known.first() {
        Some(a) => a.id,
        None => {
            hasty(&e).await;
            let account = e.accounts_add(pr_request(&tb, &me)).await.unwrap();
            account.id
        }
    };
    println!("ready");
    if var(LAST).is_some() {
        come_to_rest(&e).await;
        e.stop().await;
        println!("end");
        return;
    }
    // Until somebody ends it.
    let mut n = 0u64;
    loop {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let subject = format!("{}-{n}", now.as_millis());
        let mut req = request(draft(&e, id, &[&ann], &subject).await);
        let now = now.as_secs() as i64;
        match n % 6 {
            // It can be taken back for a while.
            2 => req.send_at = Some(now + 3),
            // For the evening. But then the user does not want to wait.
            5 => req.send_at = Some(now + EVENING),
            _ => {}
        }
        println!("try {subject}");
        let sent = e.compose_send(req).await.unwrap();
        println!("sent {subject}");
        tokio::time::sleep(Duration::from_millis(n * 7 % 40)).await;
        let by = OutboxRef {
            outbox_id: sent.outbox_id,
        };
        if n % 6 == 5 {
            e.outbox_send_now(by).await.unwrap();
            println!("now {subject}");
        } else if n.is_multiple_of(2) {
            println!("undo {subject}");
            if e.outbox_cancel(by).await.is_ok() {
                println!("back {subject}");
            }
        }
        n += 1;
    }
}

fn pr_request(tb: &Testbed, me: &User) -> AddAccountReq {
    crate::desk::request(me, imap(tb, me))
}

pub async fn come_to_rest(e: &Engine) {
    use OutboxState::*;
    let start = Instant::now();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let evening = now.as_secs() as i64 + EVENING / 2;
    loop {
        let all = e.outbox_list(Empty {}).await.unwrap();
        let waits = |i: &&OutboxItem| match i.state {
            Scheduled => i.send_at < evening,
            Sending | Waiting => true,
            _ => false,
        };
        if !all.iter().any(|i| waits(&i)) {
            break;
        }
        assert!(start.elapsed() < LIMIT, "{all:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // Copies in Sent. One that is missing is looked for after 2 and 10 seconds.
    let (mut before, mut since) = (0, Instant::now());
    while since.elapsed() < Duration::from_secs(25) {
        let all = e.app_bootstrap(Empty {}).await.unwrap().mailboxes;
        let sent = all.iter().find(|m| m.role == Some(MailboxRole::Sent));
        let now = sent.map_or(0, |m| m.total);
        if now != before {
            (before, since) = (now, Instant::now());
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    for item in e.outbox_list(Empty {}).await.unwrap() {
        println!("left {} {:?}", item.subject, item.state);
    }
}

// ── The world around it ──

struct Run {
    child: Child,
    lines: Receiver<String>,
}

impl Run {
    fn start(dir: &Path, me: &User, ann: &User, last: bool) -> Self {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["killed::the_program", "--exact", "--ignored", "--nocapture"])
            .env(DIR, dir)
            .env(ME, &me.name)
            .env(ANN, &ann.name)
            .stdout(Stdio::piped());
        if last {
            command.env(LAST, "yes");
        }
        let mut child = command.spawn().unwrap();
        let (tell, lines) = channel();
        let out = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in out.lines().map_while(Result::ok) {
                let _ = tell.send(line);
            }
        });
        let run = Self { child, lines };
        run.until("ready");
        run
    }
    /// All lines before this one.
    fn until(&self, last: &str) -> Vec<String> {
        let mut out = Vec::new();
        loop {
            let line = self.lines.recv_timeout(LIMIT * 2);
            let line = line.unwrap_or_else(|_| panic!("no {last:?} after {out:?}"));
            // The test harness writes its own words before the first one.
            if line.ends_with(last) {
                return out;
            }
            out.push(line);
        }
    }
    /// Whatever it has said until then counts.
    fn kill(mut self) -> Vec<String> {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
        self.lines.iter().collect()
    }
}

/// It would go on for ever after a test that has failed.
impl Drop for Run {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn words(lines: &[String], first: &str) -> BTreeSet<String> {
    let of = |l: &String| {
        let rest = l.strip_prefix(first)?.strip_prefix(' ')?;
        Some(rest.to_owned())
    };
    lines.iter().filter_map(of).collect()
}

#[test]
fn nothing_that_was_promised_is_missing_after_the_program_was_killed() {
    let Some(tb) = testbed() else { return };
    let rounds = std::env::var("ROUNDS").map_or(10, |r| r.parse().unwrap());
    let (me, ann) = (tb.user("engine-killed"), tb.user("engine-ann"));
    let dir = tempfile::tempdir().unwrap();
    let (mut round, mut lines) = (0, Vec::new());
    // If the computer is busy, less happens in each of them.
    while round < rounds || words(&lines, "sent").len() <= 10 && round < 8 * rounds {
        let run = Run::start(dir.path(), &me, &ann, false);
        std::thread::sleep(Duration::from_millis(round * 389 % 1700));
        lines.append(&mut run.kill());
        round += 1;
    }
    let run = Run::start(dir.path(), &me, &ann, true);
    let left: BTreeMap<String, String> = words(&run.until("end"), "left")
        .into_iter()
        .filter_map(|l| {
            let (subject, state) = l.split_once(' ')?;
            Some((subject.to_owned(), state.to_owned()))
        })
        .collect();

    let [tried, sent, now, undo, back] =
        ["try", "sent", "now", "undo", "back"].map(|w| words(&lines, w));
    let got = subjects(&tb, &ann, "INBOX");
    let once: BTreeSet<String> = got.iter().cloned().collect();
    println!(
        "{round} times: {} written, {} of them sent, {} earlier than planned, {} taken back, {} arrived, left {left:?}",
        tried.len(),
        sent.len(),
        now.len(),
        back.len(),
        got.len()
    );
    assert!(sent.len() > 10, "this proves nothing");
    assert_eq!(once.len(), got.len(), "twice: {got:?}");
    assert_eq!(
        once.intersection(&back).next(),
        None,
        "taken back, and sent"
    );
    assert!(once.is_subset(&tried));
    for (subject, state) in &left {
        match state.as_str() {
            "Uncertain" => {}
            // Killed before it was to go out earlier.
            "Scheduled" => assert!(
                !now.contains(subject) && !once.contains(subject),
                "{subject}"
            ),
            _ => panic!("{subject}: {state}"),
        }
    }
    let missing: Vec<&String> = sent
        .iter()
        .filter(|s| !once.contains(*s) && !back.contains(*s) && !left.contains_key(*s))
        .collect();
    // It may have been killed between taking a message back and saying so. Then that is a draft again.
    assert!(missing.iter().all(|s| undo.contains(*s)), "{missing:?}");
    assert!(missing.len() <= round as usize, "{missing:?}");
    let filed = subjects(&tb, &me, &sent_folder(&tb, &me).unwrap());
    let expected: Vec<String> = once
        .iter()
        .filter(|s| !left.contains_key(*s))
        .cloned()
        .collect();
    assert_eq!(filed, expected, "copies in Sent");
}
