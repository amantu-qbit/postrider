//! The program is killed while somebody writes, at any moment and without a chance to clean up. Whatever it has said
//! to be saved is there afterwards, with its files, and the server gets one copy of it.
//!
//! The program is this test program itself, started once more with a role to play.

use crate::desk::*;
use crate::writing::{attach, blank, lying, save, stored};
use async_trait::async_trait;
use pr_engine::{Engine, EngineOptions, Host};
use pr_testbed::{Testbed, User, wait_until};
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

const DIR: &str = "PR_INTERRUPTED_DIR";
const ME: &str = "PR_INTERRUPTED_ME";
const LAST: &str = "PR_INTERRUPTED_LAST";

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

/// What the user does as long as the program runs. Everything they can see is a line.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a part of the test below"]
async fn the_program() {
    let var = |name| std::env::var(name).ok();
    let (Some(dir), Some(me)) = (var(DIR), var(ME)) else {
        return;
    };
    let (tb, dir) = (testbed().unwrap(), PathBuf::from(dir));
    let me = User {
        name: me,
        ..tb.user("nobody")
    };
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
    let e = Engine::start(options, Arc::new(Disk(dir.join("key"))))
        .await
        .unwrap();
    let known = e.app_bootstrap(Empty {}).await.unwrap().accounts;
    let id = match known.first() {
        Some(a) => a.id,
        None => {
            let req = request(&me, imap(&tb, &me));
            e.accounts_add(req).await.unwrap().id
        }
    };
    println!("ready");
    if var(LAST).is_some() {
        come_to_rest(&e, id).await;
        e.stop().await;
        println!("end");
        return;
    }
    // Until it is killed.
    for n in 0..u64::MAX {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let subject = format!("{}-{n}", now.as_millis());
        let mut draft = blank(&e, id).await;
        draft.subject = subject.clone();
        println!("begun {subject}");
        for version in 1..=3 {
            draft.html = format!("<div>Version {version}</div>");
            if version == 2 {
                attach(&e, &draft, "plan.txt", &[b'x'; 100_000]).await;
                println!("attached {subject}");
            }
            save(&e, &mut draft).await;
            println!("saved {subject} {version}");
            tokio::time::sleep(Duration::from_millis(n * 7 % 40)).await;
        }
        // One in three, but nobody knows which.
        if now.as_millis().is_multiple_of(3) {
            println!("discarding {subject}");
            let req = DraftRef { draft_id: draft.id };
            e.drafts_discard(req).await.unwrap();
            println!("discarded {subject}");
        }
    }
}

/// Waits until the server has every draft, and says which there are.
async fn come_to_rest(e: &Engine, account: AccountId) {
    let view = View::Role {
        role: MailboxRole::Drafts,
        account_id: Some(account),
        category: None,
    };
    let req = ListReq {
        view,
        offset: 0,
        limit: 1000,
        preview: false,
    };
    let start = Instant::now();
    let all = loop {
        let mut all = Vec::new();
        for t in e.threads_list(req.clone()).await.unwrap().items {
            // The other rows are copies that the server still has to delete.
            if let Some(id) = t.draft_id {
                all.push(stored(e, id).await.unwrap());
            }
        }
        if all.iter().all(|d| d.on_server) {
            break all;
        }
        assert!(start.elapsed() < 2 * LIMIT, "{} drafts", all.len());
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    for d in all {
        println!("kept {} {}", d.subject, d.html);
    }
}

// ── The world around it ──

struct Run {
    child: Child,
    lines: Receiver<String>,
}

impl Run {
    fn start(dir: &Path, me: &User, last: bool) -> Self {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["interrupted::the_program", "--exact"])
            .args(["--ignored", "--nocapture"])
            .env(DIR, dir)
            .env(ME, &me.name)
            .stdout(Stdio::piped());
        if last {
            command.env(LAST, "yes");
        }
        let mut child = command.spawn().unwrap();
        let (tell, lines) = channel();
        let out = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in out.lines().map_while(std::result::Result::ok) {
                let _ = tell.send(line);
            }
        });
        let run = Self { child, lines };
        // The test harness writes its own words before the first one.
        run.until(|l| l.ends_with("ready"));
        run
    }
    /// All lines, and this one is the last.
    fn until(&self, is_last: impl Fn(&str) -> bool) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        while !out.last().is_some_and(|l| is_last(l)) {
            let line = self.lines.recv_timeout(LIMIT * 3);
            out.push(line.unwrap_or_else(|_| panic!("nothing more after {out:?}")));
        }
        out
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

fn words<'a>(lines: &'a [String], first: &str) -> impl Iterator<Item = &'a str> {
    let first = format!("{first} ");
    lines
        .iter()
        .filter_map(move |l| l.strip_prefix(first.as_str()))
}

/// The subject and the version of what lies on the server, and whether it has its file.
fn copies(tb: &Testbed, me: &User) -> Vec<(String, u32, bool)> {
    let between = |raw: &str, from: &str| {
        let (_, rest) = raw.split_once(from).unwrap();
        let end = rest.find(['\r', '<']).unwrap();
        rest[..end].to_owned()
    };
    let read = |raw: &String| {
        let version = between(raw, "<div>Version ").parse().unwrap();
        (
            between(raw, "\r\nSubject: "),
            version,
            raw.contains("plan.txt"),
        )
    };
    lying(tb, me).iter().map(read).collect()
}

#[test]
fn no_draft_is_lost_or_there_twice_after_the_program_was_killed() {
    let Some(tb) = testbed() else { return };
    let rounds = std::env::var("ROUNDS").map_or(10, |r| r.parse().unwrap());
    let me = tb.user("engine-interrupted");
    let dir = tempfile::tempdir().unwrap();
    let mut lines = Vec::new();
    for round in 0..rounds {
        let run = Run::start(dir.path(), &me, false);
        // On a busy machine it takes a while until there is anything to lose.
        for _ in 0..=round % 3 {
            lines.append(&mut run.until(|l| l.starts_with("saved ")));
        }
        std::thread::sleep(Duration::from_millis(round * 389 % 1700));
        lines.append(&mut run.kill());
    }
    let run = Run::start(dir.path(), &me, true);
    let end = run.until(|l| l == "end");
    let kept: BTreeSet<&str> = words(&end, "kept")
        .filter_map(|l| l.split(' ').next())
        .collect();
    let there = wait_until(LIMIT, "only the newest versions are left", || {
        Some(copies(&tb, &me)).filter(|all| all.len() == kept.len())
    });

    let begun: BTreeSet<&str> = words(&lines, "begun").collect();
    let attached: BTreeSet<&str> = words(&lines, "attached").collect();
    let discarding: BTreeSet<&str> = words(&lines, "discarding").collect();
    let discarded: BTreeSet<&str> = words(&lines, "discarded").collect();
    let mut saved: BTreeMap<&str, u32> = BTreeMap::new();
    for l in words(&lines, "saved") {
        let (subject, version) = l.split_once(' ').unwrap();
        saved.insert(subject, version.parse().unwrap());
    }
    println!(
        "{} begun, {} saved, {} thrown away, {} on the server",
        begun.len(),
        saved.len(),
        discarded.len(),
        there.len()
    );
    assert!(saved.len() as u64 >= rounds, "this proves nothing");
    let once: BTreeMap<&str, (u32, bool)> = there
        .iter()
        .map(|(subject, version, file)| (subject.as_str(), (*version, *file)))
        .collect();
    assert_eq!(once.len(), there.len(), "twice: {there:?}");
    assert_eq!(once.keys().copied().collect::<BTreeSet<_>>(), kept);
    assert!(kept.is_subset(&begun));
    assert_eq!(kept.intersection(&discarded).next(), None);
    for (subject, version) in saved {
        let Some((newest, has_file)) = once.get(subject) else {
            // It may have been killed between throwing it away and saying so.
            assert!(discarding.contains(subject), "{subject} is missing");
            continue;
        };
        assert!(*newest >= version, "{subject} is only version {newest}");
        assert!(
            *has_file || !attached.contains(subject),
            "{subject} has lost its file"
        );
    }
}
