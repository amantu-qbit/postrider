//! The program can end at any moment. Here it really does.

use super::*;
use crate::testing::keys;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

const DIR: &str = "PR_STORE_CRASH_DIR";
/// Messages per batch.
const EACH: u32 = 4;

struct Killed(Child);
impl Drop for Killed {
    fn drop(&mut self) {
        // SIGKILL: nothing of the program runs any more.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn reopen(dir: std::path::PathBuf) -> (Store, AccountId) {
    // Whoever had it last may still be closing it.
    let mut patience = 1000;
    let store = loop {
        match Store::open_with(dir.clone(), keys(), false).await {
            Err(e) if e.kind == pr_types::ErrorKind::Conflict && patience > 0 => {
                patience -= 1;
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            other => break other.unwrap(),
        }
    };
    let account = store.accounts().await.unwrap()[0].id;
    (store, account)
}

/// What the store says about how far it has got: the state of the inbox.
async fn progress(store: &Store, account: AccountId) -> u32 {
    let scopes = store.scopes(account).await.unwrap();
    let state = scopes
        .into_iter()
        .find(|s| s.scope == "Inbox")
        .and_then(|s| s.state)
        .unwrap();
    String::from_utf8(state.0).unwrap().parse().unwrap()
}

#[test]
#[ignore = "runs as a process of its own, started and killed by the test below"]
fn worker() {
    let Some(dir) = std::env::var_os(DIR) else {
        return;
    };
    block_on(async {
        let (store, account) = reopen(dir.into()).await;
        let from = progress(&store, account).await;
        // The directory belongs to the other process.
        let dir = TempDir::existing(std::path::PathBuf::from(std::env::var_os(DIR).unwrap()));
        let desk = std::mem::ManuallyDrop::new(Desk {
            store,
            account,
            shape: Shape::Folders,
            off: RefCell::default(),
            dir,
        });
        println!("open 0");
        for round in from + 1..u32::MAX {
            let mut changes = Vec::new();
            for n in (round - 1) * EACH + 1..=round * EACH {
                let mut m = desk.describe(&letter(n).unread(), &["Inbox"]);
                m.raw = Some(desk.file(&format!("raw {n}")).await);
                changes.push(Change::Upsert(Box::new(m)));
            }
            let pass = desk
                .store
                .begin_sync(account, &desk.scope_of("Inbox"))
                .await
                .unwrap();
            let state = Some(SyncState(round.to_string().into_bytes()));
            desk.store
                .apply_batch(
                    &pass,
                    Batch {
                        changes,
                        state,
                        durable: round % 7 == 0,
                    },
                )
                .await
                .unwrap();
            println!("state {round}");
            desk.store.end_sync(&pass, false).await.unwrap();

            let refs = vec![desk.address(round * EACH, &["Inbox"])];
            let id = desk.store.resolve(account, refs).await.unwrap()[0].unwrap();
            let undo = desk.click(id, "star").await.undo.unwrap();
            if round % 3 == 0 {
                desk.store.undo(undo).await.unwrap();
            }
            println!("clicked {round}");
            if let Some(op) = desk.next().await.operation {
                println!("asked {}", op.message_ids()[0].0);
                let outcome = desk.success(&op);
                desk.store.complete(op, outcome).await.unwrap();
                println!("answered 0");
            }
        }
    });
}

#[test]
fn killing_the_program_loses_nothing_that_was_confirmed() {
    let dir = TempDir::new();
    let store = dir.path().join("store");
    block_on(async {
        let mut desk = Desk::new(Shape::Folders).await;
        desk.store.close().await.unwrap();
        desk.store = Store::open_with(store.clone(), keys(), false)
            .await
            .unwrap();
        desk.account = desk
            .store
            .add_account(account(Shape::Folders))
            .await
            .unwrap()
            .id;
        desk.list().await;
        for scope in desk.scopes() {
            desk.read_all(&scope).await;
        }
        desk.store.close().await.unwrap();
    });

    let mut confirmed = 0;
    for round in 0..12u64 {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args([
            "tests::crash::worker",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ]);
        let child = command
            .env(DIR, &store)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut child = Killed(child);
        let mut lines = BufReader::new(child.0.stdout.take().unwrap())
            .lines()
            .map_while(Result::ok);
        let mut unanswered = None;
        let mut take = |line: String| {
            let mut words = line.split_whitespace();
            let (what, n) = (
                words.next().unwrap_or(""),
                words.next().and_then(|n| n.parse::<u32>().ok()),
            );
            match (what, n) {
                ("state", Some(n)) => confirmed = n,
                ("asked", Some(id)) => unanswered = Some(id),
                ("answered", Some(_)) => unanswered = None,
                _ => {}
            }
        };
        // Somewhere in the middle of something, at a different place each time.
        for line in lines.by_ref().take(10 + round as usize * 7) {
            take(line);
        }
        std::thread::sleep(std::time::Duration::from_micros(round * 700));
        let _ = child.0.kill();
        lines.for_each(take);
        drop(child);

        block_on(async {
            let (store, account) = reopen(store.clone()).await;
            assert!(store.needs_check());
            let state = progress(&store, account).await;
            assert!(
                state >= confirmed,
                "state {state}, but {confirmed} was confirmed"
            );
            // A batch and its state are one.
            let known: Vec<u32> = store
                .known_uids(account, "Inbox", 1)
                .await
                .unwrap()
                .iter()
                .collect();
            assert_eq!(known, (1..=state * EACH).collect::<Vec<_>>());
            while store.catch_up().await.unwrap().is_some() {}
            assert_eq!(store.verify().await.unwrap(), [""; 0]);
            // Nobody knows what became of an operation without an answer, unless the answer was
            // written and only the line about it is missing.
            if let Some(id) = unanswered {
                match store.next_operation(account).await.unwrap().operation {
                    Some(op) => {
                        assert!(op.retry() && op.message_ids()[0] == MessageId(i64::from(id)))
                    }
                    None => assert_eq!(store.queued_operations(Some(account)).await.unwrap(), 0),
                }
            }
            while store.tidy(std::time::Duration::ZERO).await.unwrap() {}
            let files = std::fs::read_dir(dir.path().join("store/files"))
                .unwrap()
                .count();
            assert_eq!(
                files,
                known.len(),
                "every message has its file, and there are no others"
            );
            confirmed = state;
            if round % 2 == 0 {
                store.close().await.unwrap();
            }
        });
    }
    assert!(confirmed > 10, "too little has happened: {confirmed}");
}
