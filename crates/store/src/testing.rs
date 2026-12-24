//! Helpers for tests.

use crate::{Store, StoreKeys};
use rusqlite::trace::{TraceEvent, TraceEventCodes};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// A directory that is removed at the end of the test.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("pr-store-test-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    /// One that somebody else has made. It is removed all the same.
    pub fn existing(dir: PathBuf) -> Self {
        Self(dir)
    }
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn block_on<F: Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

pub fn keys() -> StoreKeys {
    StoreKeys {
        db: [1; 32],
        files: [2; 32],
        secrets: [3; 32],
    }
}

/// Without waiting for the disk, which tests do not need.
pub async fn open(dir: &TempDir) -> Store {
    Store::open_with(dir.path().join("store"), keys(), false)
        .await
        .unwrap()
}

/// How long this thread has been running, not counting the time in which it had to wait for others. Always 0 where
/// the system does not say.
pub fn cpu_time() -> Duration {
    let stat = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap_or_default();
    let nanos = stat.split(' ').next().and_then(|n| n.parse().ok());
    Duration::from_nanos(nanos.unwrap_or(0))
}

/// The file into which every statement goes that runs in this process.
const RECORD: &str = "PR_STORE_RECORD";

/// Write down what a connection is asked, if this process was started for that.
pub fn record(mut conn: rusqlite::Connection) -> rusqlite::Connection {
    static SEEN: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let Some(path) = std::env::var_os(RECORD) else {
        return conn;
    };
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    let note = move |event: TraceEvent<'_>| {
        if let TraceEvent::Stmt(statement, _) = event {
            let sql = statement.sql().to_string();
            let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
            if !seen.contains(&sql) {
                let line = serde_json::to_string(&sql).unwrap() + "\n";
                (&file).write_all(line.as_bytes()).unwrap();
                seen.insert(sql);
            }
        }
    };
    conn.trace_v2(TraceEventCodes::SQLITE_TRACE_STMT, Some(note))
        .unwrap();
    conn
}

/// Run all tests of this crate but those that start processes, and return the statements they use.
pub fn recorded() -> BTreeSet<String> {
    let dir = TempDir::new();
    let path = dir.path().join("sql");
    let mut tests = std::process::Command::new(std::env::current_exe().unwrap());
    tests
        .args(["--skip", "tests::plans", "--skip", "tests::crash"])
        .env(RECORD, &path)
        .env("PR_STORE_SEEDS", "6");
    let out = tests.stdin(std::process::Stdio::null()).output().unwrap();
    // One that fails is told about by itself. It only has to come to the end.
    let said = String::from_utf8_lossy(&out.stdout);
    assert!(said.contains("test result: "), "{said}");
    std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}
