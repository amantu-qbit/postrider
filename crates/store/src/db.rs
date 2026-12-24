//! Opening the database, and the threads that own its connections.
//!
//! SQLite calls block, so they never run on the async runtime: one thread writes, two read. Jobs
//! are closures; callers wait on a oneshot channel. Two lanes keep a click ahead of a background
//! download that was queued earlier.

use crate::fault::{Fault, Res, damaged};
use crate::files::Files;
use crate::people::DeletedContacts;
use crate::seal::SealKey;
use crate::upkeep::Tidying;
use crate::work::{Work, WriterCx};
use crate::{Clock, schema, search};
use pr_types::{Error, ErrorKind, Result};
use rusqlite::{Connection, InterruptHandle, OpenFlags, config::DbConfig, wal::CheckpointMode};
use std::collections::VecDeque;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

/// Sub-keys of the store, derived from the master key by the vault. Wiped from memory on drop.
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct StoreKeys {
    /// Encrypts the database.
    pub db: [u8; 32],
    /// Encrypts attachments and raw messages.
    pub files: [u8; 32],
    /// Seals passwords, tokens and private keys inside the database.
    pub secrets: [u8; 32],
}

impl std::fmt::Debug for StoreKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StoreKeys(…)")
    }
}

/// The encrypted local store. Cheap to clone; all clones share the same connections.
///
/// Every method may be called from any task. Writes are applied in the order they are awaited, and
/// a read that starts after a write has returned sees its result.
#[derive(Clone)]
pub struct Store {
    pub(crate) inner: Arc<Inner>,
}

pub(crate) struct Inner {
    writer: Arc<Queue<WriteJob>>,
    readers: Arc<Queue<ReadJob>>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    pub(crate) files: Files,
    pub(crate) secrets: SealKey,
    pub(crate) path: PathBuf,
    pub(crate) tidying: Tidying,
    pub(crate) deleted: DeletedContacts,
    pub(crate) clock: Arc<Clock>,
    pub(crate) brake: Arc<Brake>,
    /// See [`Store::needs_check`].
    pub(crate) doubt: bool,
}

/// How urgent a job is. Urgent ones overtake the others.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lane {
    /// Someone is looking at the screen.
    Urgent,
    Normal,
}

/// How a write is committed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Commit {
    /// May share a transaction with other small writes. Survives a crash of the process; after a
    /// power failure the last moments may be missing, but never half of a write.
    Grouped,
    /// A transaction of its own, for long jobs that others should not have to wait for.
    Alone,
    /// On disk before the caller continues, whatever happens to the machine.
    Durable,
}

type Reply = Box<dyn FnOnce(Result<()>) + Send>;
/// Gets an error if there is no transaction to work in. Returns whether to keep the changes, and what to
/// tell the caller once that is decided.
type WriteFn = Box<dyn FnOnce(Result<&mut Work<'_>>) -> (bool, Reply) + Send>;

struct WriteJob {
    commit: Commit,
    run: WriteFn,
}

type ReadJob = Box<dyn FnOnce(&Connection) + Send>;

const DB_FILE: &str = "mail.db";
const LOCK_FILE: &str = "lock";
const FORMAT_FILE: &str = "format.json";
const FORMAT_TMP: &str = "format.tmp";
const FILES_DIR: &str = "files";
/// Bytes per page: the default of SQLCipher 4. It is not stored in the file, so a database with
/// another page size could not be opened at all.
const PAGE: i64 = 4096;
/// Page caches, in KiB as SQLite wants them.
const WRITER_CACHE: i64 = 4096;
const READER_CACHE: i64 = 2048;
const READERS: usize = 2;
/// Small writes that may share one transaction.
const MAX_GROUP: usize = 32;
/// Copy the write-ahead log into the database when idle and it has this many pages…
const CHECKPOINT_IDLE: i32 = 64;
/// …and in any case at this many, about 16 MB.
const CHECKPOINT_BUSY: i32 = 4000;
const IDLE_AFTER: Duration = Duration::from_millis(400);

impl Store {
    /// Open the store in `dir`, creating it if there is none.
    ///
    /// The kind of an error says what can be done about it: `Crypto` if the keys belong to a different
    /// store, `Conflict` if another process uses this one, `Unsupported` if a newer version wrote it,
    /// and `Storage` if it is damaged or the disk does not cooperate, which [`crate::is_damage`] tells
    /// apart.
    pub async fn open(dir: impl Into<PathBuf>, keys: StoreKeys) -> Result<Store> {
        Self::open_with(dir.into(), keys, true).await
    }

    /// `fsync: false` trades safety against power failure for speed. For tests.
    pub(crate) async fn open_with(dir: PathBuf, keys: StoreKeys, fsync: bool) -> Result<Store> {
        tokio::task::spawn_blocking(move || Self::open_blocking(&dir, &keys, fsync))
            .await
            .map_err(|_| Error::internal("opening the store was interrupted"))?
    }

    fn open_blocking(dir: &Path, keys: &StoreKeys, fsync: bool) -> Result<Store> {
        private_dir(dir)?;
        let lock = occupy(dir)?;
        let path = dir.join(DB_FILE);
        let fresh = !Self::exists(dir);
        let key_known = check_key(&dir.join(FORMAT_FILE), &keys.db, fresh)?;
        // SQLite would create it readable for everyone.
        drop(private_file(&path)?);

        let (conn, doubt) = match open_writer(&path, &keys.db, fsync) {
            Ok(x) => x,
            Err(Fault::Db(e)) if !fresh && !key_known && is_unreadable(&e) => {
                return Err(Error::crypto(
                    "The key does not fit this database, or the database is damaged",
                ));
            }
            Err(e) => return Err(e.into()),
        };
        let files = Files::new(dir.join(FILES_DIR), &keys.files)?;
        if !fsync {
            files.do_not_sync();
        }
        let mut cx = WriterCx::new(&conn, files.clone()).map_err(Error::from)?;

        let writer = Arc::new(Queue::new());
        let readers = Arc::new(Queue::new());
        let mut threads = Vec::new();
        let (reading, readers_left) = std::sync::mpsc::channel::<()>();
        for i in 0..READERS {
            let (path, key) = (path.clone(), Zeroizing::new(keys.db));
            let connect = move || open_reader(&path, &key);
            let conn = connect().map_err(Error::from)?;
            let (queue, reading) = (readers.clone(), reading.clone());
            threads.push(spawn(&format!("store-read-{i}"), move || {
                read_loop(conn, &queue, connect);
                drop(reading);
            })?);
        }
        drop(reading);
        let clock = Arc::new(Clock::default());
        let (queue, time) = (writer.clone(), clock.clone());
        let connect = {
            let (path, key) = (path.clone(), Zeroizing::new(keys.db));
            move || connect_writer(&path, &key, fsync)
        };
        threads.push(spawn("store-write", move || {
            let conn = write_loop(conn, &mut cx, &queue, &time, fsync, connect);
            // Only the last connection takes the log away, and those that read cannot write.
            let _ = readers_left.recv();
            finish(conn, cx);
            drop(lock);
        })?);

        let inner = Inner {
            writer,
            readers,
            threads: Mutex::new(threads),
            files,
            secrets: SealKey::new(&keys.secrets),
            path,
            tidying: Tidying::default(),
            deleted: DeletedContacts::default(),
            clock,
            brake: Arc::default(),
            doubt,
        };
        Ok(Store {
            inner: Arc::new(inner),
        })
    }

    /// Finish what is queued, write everything into the database file and release it. Calls made
    /// afterwards fail with `Storage`.
    pub async fn close(&self) -> Result<()> {
        self.inner.shut();
        let threads = std::mem::take(&mut *lock(&self.inner.threads));
        tokio::task::spawn_blocking(move || {
            for t in threads {
                let _ = t.join();
            }
        })
        .await
        .map_err(|_| Error::internal("closing the store was interrupted"))
    }

    /// Whether there is a store in this folder, readable or not. If so, a new key would lock the user
    /// out of it.
    pub fn exists(dir: &Path) -> bool {
        std::fs::metadata(dir.join(DB_FILE)).is_ok_and(|m| m.len() > 0)
    }

    /// Delete everything the store has ever written to this folder, and nothing else, whether it can
    /// be opened or not. Fails with `Conflict` while it is in use.
    pub async fn erase(dir: &Path) -> Result<()> {
        let dir = dir.to_owned();
        tokio::task::spawn_blocking(move || Self::erase_blocking(&dir))
            .await
            .map_err(|_| Error::internal("deleting the store was interrupted"))?
    }

    fn erase_blocking(dir: &Path) -> Result<()> {
        if !dir.exists() {
            return Ok(());
        }
        let lock = occupy(dir)?;
        let remove = |name: &str| match std::fs::remove_file(dir.join(name)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(storage("delete the local data", &e))
            }
            _ => Ok(()),
        };
        // The database first: without it, the rest means nothing and is not taken for a store.
        for suffix in ["", "-wal", "-shm", "-journal"] {
            remove(&format!("{DB_FILE}{suffix}"))?;
        }
        Files::erase(&dir.join(FILES_DIR))?;
        remove(FORMAT_FILE)?;
        remove(FORMAT_TMP)?;
        remove(LOCK_FILE)?;
        drop(lock);
        Ok(())
    }

    /// Give back the memory of the page caches, as soon as nobody needs them. They fill up again with
    /// use.
    pub async fn trim(&self) -> Result<()> {
        self.inner.writer.trim();
        self.inner.readers.trim();
        Ok(())
    }

    /// Run `f` in a write transaction. An error from `f` undoes everything it did.
    pub(crate) async fn write<T, F>(&self, lane: Lane, commit: Commit, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Work<'_>) -> Res<T> + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        let run = Box::new(move |w: Result<&mut Work<'_>>| {
            let result = w.and_then(|w| {
                f(w).and_then(|v| w.flush().map(|()| v))
                    .map_err(Error::from)
            });
            let keep = result.is_ok();
            let reply: Reply = Box::new(move |committed| {
                // A caller that has gone away does not matter: the write itself is done.
                let _ = tx.send(result.and_then(|v| committed.map(|()| v)));
            });
            (keep, reply)
        });
        if !self.inner.writer.push(lane, WriteJob { commit, run }) {
            return Err(closed());
        }
        rx.await.map_err(|_| closed())?
    }

    /// Run `f` on a consistent snapshot.
    pub(crate) async fn read<T, F>(&self, lane: Lane, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Res<T> + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        let job: ReadJob = Box::new(move |c| {
            let _ = tx.send(f(c).map_err(Error::from));
        });
        if !self.inner.readers.push(lane, job) {
            return Err(closed());
        }
        rx.await.map_err(|_| closed())?
    }
}

impl Inner {
    fn shut(&self) {
        self.writer.close();
        self.readers.close();
        self.brake.pull();
    }
}

impl Drop for Inner {
    /// Without `close` the threads still finish properly, only nobody waits for them.
    fn drop(&mut self) {
        self.shut();
    }
}

/// Ends what takes long and that nobody waits for when the store is closed.
#[derive(Default)]
pub(crate) struct Brake(Mutex<Braking>);

#[derive(Default)]
struct Braking {
    closed: bool,
    running: Option<InterruptHandle>,
}

impl Brake {
    /// Do something that can be interrupted at any time.
    pub fn release<T>(&self, c: &Connection, f: impl FnOnce() -> Res<T>) -> Res<T> {
        {
            let mut b = lock(&self.0);
            if b.closed {
                return Err(closed().into());
            }
            b.running = Some(c.get_interrupt_handle());
        }
        let done = f();
        lock(&self.0).running = None;
        done
    }

    fn pull(&self) {
        let mut b = lock(&self.0);
        b.closed = true;
        if let Some(running) = &b.running {
            running.interrupt();
        }
    }
}

/// Keep other processes out until the returned file is closed.
///
/// A program that is just being started shares every open file until it runs, and so the lock of a store
/// that was closed at that moment. So one that is taken is looked at again for a moment.
fn occupy(dir: &Path) -> Result<File> {
    let started = Instant::now();
    loop {
        // Opened anew each time: whoever erases the store takes the file away.
        let lock = private_file(&dir.join(LOCK_FILE))?;
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(TryLockError::WouldBlock) if started.elapsed() < Duration::from_secs(1) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(Error::new(
                    ErrorKind::Conflict,
                    "Postrider is already running and uses this mailbox data",
                ));
            }
            Err(TryLockError::Error(e)) => return Err(storage("lock the data folder", &e)),
        }
    }
}

fn closed() -> Error {
    Error::storage("The local store is closed")
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) -> Result<JoinHandle<()>> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(f)
        .map_err(|e| storage("start a thread", &e))
}

/// File system errors, without the path.
pub(crate) fn storage(what: &str, e: &std::io::Error) -> Error {
    Error::storage(format!("Could not {what}: {}", e.kind()))
}

struct Queue<J> {
    lanes: Mutex<Lanes<J>>,
    wake: Condvar,
}

struct Lanes<J> {
    urgent: VecDeque<J>,
    normal: VecDeque<J>,
    closed: bool,
    /// How often memory was asked back. Every thread that serves the queue has to notice.
    trims: u64,
}

enum Next<J> {
    Job(J),
    Idle,
    Trim,
    Closed,
}

impl<J> Queue<J> {
    fn new() -> Self {
        let lanes = Lanes {
            urgent: VecDeque::new(),
            normal: VecDeque::new(),
            closed: false,
            trims: 0,
        };
        Self {
            lanes: Mutex::new(lanes),
            wake: Condvar::new(),
        }
    }

    /// `false` if the queue is closed.
    fn push(&self, lane: Lane, job: J) -> bool {
        let mut l = lock(&self.lanes);
        if l.closed {
            return false;
        }
        match lane {
            Lane::Urgent => l.urgent.push_back(job),
            Lane::Normal => l.normal.push_back(job),
        }
        drop(l);
        self.wake.notify_one();
        true
    }

    /// Jobs that are already queued are still handed out.
    fn close(&self) {
        lock(&self.lanes).closed = true;
        self.wake.notify_all();
    }

    fn trim(&self) {
        lock(&self.lanes).trims += 1;
        self.wake.notify_all();
    }

    /// Wait for a job, at most for `patience` if given. `trims` belongs to the thread that asks.
    fn next(&self, patience: Option<Duration>, trims: &mut u64) -> Next<J> {
        let mut l = lock(&self.lanes);
        loop {
            if let Some(j) = l.urgent.pop_front().or_else(|| l.normal.pop_front()) {
                return Next::Job(j);
            }
            if l.closed {
                return Next::Closed;
            }
            if *trims != l.trims {
                *trims = l.trims;
                return Next::Trim;
            }
            l = match patience {
                None => self.wake.wait(l).unwrap_or_else(PoisonError::into_inner),
                Some(d) => {
                    let (l, timeout) = self
                        .wake
                        .wait_timeout(l, d)
                        .unwrap_or_else(PoisonError::into_inner);
                    let nothing = l.urgent.is_empty()
                        && l.normal.is_empty()
                        && !l.closed
                        && *trims == l.trims;
                    if timeout.timed_out() && nothing {
                        return Next::Idle;
                    }
                    l
                }
            };
        }
    }

    /// The next job if it is there already and `ok`.
    fn next_if(&self, ok: impl Fn(&J) -> bool) -> Option<J> {
        let mut l = lock(&self.lanes);
        let lane = if l.urgent.is_empty() {
            &mut l.normal
        } else {
            &mut l.urgent
        };
        if lane.front().is_some_and(ok) {
            lane.pop_front()
        } else {
            None
        }
    }
}

fn shrink_memory(conn: &Connection) {
    conn.flush_prepared_statement_cache();
    let _ = conn.execute_batch("PRAGMA shrink_memory");
}

/// Whether this connection can still be used. After a single page that does not fit its checksum,
/// SQLCipher refuses to read any other.
pub(crate) fn works(conn: &Connection) -> bool {
    conn.query_row("PRAGMA cipher_status", [], |r| r.get::<_, String>(0))
        .is_ok_and(|s| s == "1")
}

/// Another connection in place of one that does not work any more, because most of the mail may still be
/// readable.
fn replace(conn: &mut Connection, connect: impl Fn() -> Res<Connection>) {
    tracing::error!("a page of the database is damaged");
    match connect() {
        Ok(new) => *conn = new,
        Err(e) => tracing::error!("could not open the database again: {}", Error::from(e)),
    }
}

fn read_loop(mut conn: Connection, queue: &Queue<ReadJob>, connect: impl Fn() -> Res<Connection>) {
    let mut trims = 0;
    loop {
        let job = match queue.next(None, &mut trims) {
            Next::Job(job) => job,
            Next::Trim => {
                shrink_memory(&conn);
                continue;
            }
            Next::Idle => continue,
            Next::Closed => break,
        };
        // Several statements have to see the same state. If this fails, so will the job.
        let _ = conn.execute_batch("BEGIN");
        if catch_unwind(AssertUnwindSafe(|| job(&conn))).is_err() {
            tracing::error!("a read job panicked");
        }
        if !conn.is_autocommit() {
            let _ = conn.execute_batch("ROLLBACK");
        }
        if !works(&conn) {
            replace(&mut conn, &connect);
        }
    }
}

fn write_loop(
    mut conn: Connection,
    cx: &mut WriterCx,
    queue: &Queue<WriteJob>,
    clock: &Clock,
    fsync: bool,
    connect: impl Fn() -> Res<Connection>,
) -> Connection {
    let mut patience = Some(IDLE_AFTER);
    let mut trims = 0;
    loop {
        match queue.next(patience, &mut trims) {
            Next::Job(first) => {
                let mut group = vec![first];
                if group[0].commit == Commit::Grouped {
                    while group.len() < MAX_GROUP {
                        let Some(j) = queue.next_if(|j| j.commit == Commit::Grouped) else {
                            break;
                        };
                        group.push(j);
                    }
                }
                run_group(&conn, cx, group, clock, fsync);
                if !works(&conn) {
                    replace(&mut conn, &connect);
                    cx.reset(&conn);
                }
                if log_pages(&conn) >= CHECKPOINT_BUSY {
                    checkpoint(&conn, CheckpointMode::PASSIVE);
                }
                patience = Some(IDLE_AFTER);
            }
            Next::Idle => {
                if log_pages(&conn) >= CHECKPOINT_IDLE {
                    checkpoint(&conn, CheckpointMode::PASSIVE);
                }
                patience = None;
            }
            Next::Trim => shrink_memory(&conn),
            Next::Closed => break conn,
        }
    }
}

/// Leave a complete database file behind.
fn finish(conn: Connection, cx: WriterCx) {
    if let Err(e) = schema::set_clean(&conn, true) {
        tracing::warn!(
            "could not mark the store as closed: {}",
            Error::from(Fault::from(e))
        );
    }
    checkpoint(&conn, CheckpointMode::TRUNCATE);
    drop(cx);
    if conn.close().is_err() {
        tracing::warn!("the database did not close");
    }
}

/// Pages in the write-ahead log.
fn log_pages(conn: &Connection) -> i32 {
    conn.wal_checkpoint_v2(None::<&str>, CheckpointMode::NOOP)
        .map_or(0, |(log, _)| log)
}

fn checkpoint(conn: &Connection, mode: CheckpointMode) {
    if let Err(e) = conn.wal_checkpoint_v2(None::<&str>, mode) {
        // Nothing is lost: the log stays and the next attempt continues.
        tracing::warn!("checkpoint failed: {}", Error::from(Fault::from(e)));
    }
}

/// Run jobs in one transaction. Each succeeds or fails on its own; the callers hear about it after
/// the commit.
fn run_group(
    conn: &Connection,
    cx: &mut WriterCx,
    group: Vec<WriteJob>,
    clock: &Clock,
    fsync: bool,
) {
    let durable = fsync && group.iter().any(|j| j.commit == Commit::Durable);
    let shared = group.len() > 1;
    if durable {
        let _ = conn.execute_batch("PRAGMA synchronous=FULL");
    }

    let mut replies: Vec<Reply> = Vec::with_capacity(group.len());
    let mut unlink = Vec::new();
    let mut keep_any = false;
    let mut outcome = conn
        .execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| Error::from(Fault::from(e)));
    let mut group = group.into_iter();
    if outcome.is_ok() {
        for job in group.by_ref() {
            if shared {
                let _ = conn.execute_batch("SAVEPOINT job");
            }
            let mut work = Work::new(conn, cx, clock.now());
            let ran = catch_unwind(AssertUnwindSafe(|| (job.run)(Ok(&mut work))));
            let files = work.finish();
            let keep = match ran {
                Ok((keep, reply)) => {
                    replies.push(reply);
                    keep
                }
                Err(_) => {
                    tracing::error!("a write job panicked");
                    false
                }
            };
            if conn.is_autocommit() {
                // A full disk or an I/O error makes SQLite roll back on its own. Whatever ran
                // after that would be written without a transaction.
                outcome = Err(Error::storage("The local database could not be written"));
                break;
            }
            if keep {
                keep_any = true;
                unlink.extend(files);
            } else {
                let _ = conn.execute_batch(if shared {
                    "ROLLBACK TO job"
                } else {
                    "ROLLBACK"
                });
                cx.reset(conn);
            }
            if shared {
                let _ = conn.execute_batch("RELEASE job");
            }
        }
        if keep_any && outcome.is_ok() {
            // Once for all of them: every transaction costs the index a segment.
            outcome = search::settle(conn).map_err(Error::from);
        }
        if !conn.is_autocommit() {
            let end = if keep_any && outcome.is_ok() {
                "COMMIT"
            } else {
                "ROLLBACK"
            };
            if let Err(e) = conn.execute_batch(end) {
                outcome = Err(Fault::from(e).into());
                let _ = conn.execute_batch("ROLLBACK");
            }
        }
    }
    if durable {
        let _ = conn.execute_batch("PRAGMA synchronous=NORMAL");
    }
    if let Err(why) = &outcome {
        cx.reset(conn);
        // It was not the turn of these any more. They have to hear what is wrong as well.
        replies.extend(group.map(|job| (job.run)(Err(why.clone())).1));
    }
    let committed = outcome.is_ok();
    for reply in replies {
        reply(outcome.clone());
    }
    if committed {
        // After the commit: a crash in between leaves files without an owner, which the next start
        // removes. The other way round it would leave messages without their files.
        for name in unlink {
            cx.files.unlink(&name);
        }
    }
}

fn is_unreadable(e: &rusqlite::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    matches!(e.sqlite_error_code(), Some(NotADatabase | DatabaseCorrupt))
}

fn connect(path: &Path, key: &[u8; 32], flags: OpenFlags) -> Res<Connection> {
    // The first connection of a process sets SQLCipher up, and SQLite lets others go ahead before
    // that is done. They would fail.
    static SET_UP: std::sync::Once = std::sync::Once::new();
    SET_UP.call_once(|| drop(Connection::open_in_memory()));
    let conn = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    #[cfg(test)]
    let conn = crate::testing::record(conn);
    // The raw-key syntax of SQLCipher: no key stretching, the key is random already.
    let mut spec = Zeroizing::new(Vec::with_capacity(67));
    spec.extend_from_slice(b"x'");
    for b in key {
        write!(spec, "{b:02x}").map_err(|_| Error::internal("key"))?;
    }
    spec.extend_from_slice(b"'");
    conn.key(None::<&str>, spec.as_slice(), false)?;
    conn.set_prepared_statement_cache_capacity(200);
    // Otherwise a statement whose parameter meets the condition of a partial index is prepared again
    // for every new value, which costs more than most of them take to run.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG, true)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    // Reads the first page, and with it proves the key.
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
        r.get::<_, i64>(0)
    })?;
    Ok(conn)
}

fn connect_writer(path: &Path, key: &[u8; 32], fsync: bool) -> Res<Connection> {
    let conn = connect(path, key, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    // auto_vacuum only counts before the first table exists.
    conn.execute_batch(&format!(
        "PRAGMA auto_vacuum=INCREMENTAL;
         PRAGMA journal_mode=WAL;
         PRAGMA synchronous={};
         PRAGMA wal_autocheckpoint=0;
         PRAGMA journal_size_limit=8388608;
         PRAGMA cache_size=-{WRITER_CACHE};
         PRAGMA temp_store=MEMORY;
         PRAGMA foreign_keys=OFF;
         PRAGMA cell_size_check=ON;
         PRAGMA trusted_schema=OFF;",
        if fsync { "NORMAL" } else { "OFF" },
    ))?;
    Ok(conn)
}

/// The connection that writes, and whether the store should be checked.
fn open_writer(path: &Path, key: &[u8; 32], fsync: bool) -> Res<(Connection, bool)> {
    let conn = connect_writer(path, key, fsync)?;
    // After this the file has to be complete, so a truncated one can be told by its length.
    conn.wal_checkpoint_v2(None::<&str>, CheckpointMode::TRUNCATE)?;
    let pages: i64 = conn.query_row("PRAGMA page_count", [], |r| r.get(0))?;
    let bytes = std::fs::metadata(path)
        .map_err(|e| storage("read the database", &e))?
        .len();
    if i64::try_from(bytes).unwrap_or(i64::MAX) < pages.saturating_mul(PAGE) {
        return Err(damaged().into());
    }
    let doubt = schema::migrate(&conn)?;
    schema::probe(&conn)?;
    schema::set_clean(&conn, false)?;
    Ok((conn, doubt))
}

fn open_reader(path: &Path, key: &[u8; 32]) -> Res<Connection> {
    let conn = connect(path, key, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.execute_batch(&format!(
        "PRAGMA cache_size=-{READER_CACHE};
         PRAGMA temp_store=MEMORY;
         PRAGMA query_only=ON;
         PRAGMA trusted_schema=OFF;"
    ))?;
    Ok(conn)
}

/// The format file next to the database lets us tell a wrong key from a damaged database, which
/// look the same to SQLCipher. Returns whether the key was confirmed.
fn check_key(path: &Path, key: &[u8; 32], fresh: bool) -> Result<bool> {
    #[derive(serde::Serialize, serde::Deserialize)]
    struct Format {
        version: u32,
        check: String,
    }
    // A keyed hash of a constant says nothing about a random 256-bit key.
    let check = blake3::keyed_hash(key, b"postrider store key check").to_hex()[..32].to_owned();
    if !fresh && let Ok(data) = std::fs::read(path) {
        return match serde_json::from_slice::<Format>(&data) {
            Ok(f) if f.version > 1 => Err(newer()),
            Ok(f) if f.check == check => Ok(true),
            Ok(_) => Err(Error::crypto("The key does not fit this database")),
            // The file is only a convenience. The database decides.
            Err(_) => Ok(false),
        };
    }
    if fresh {
        let data = serde_json::to_vec(&Format { version: 1, check })?;
        let tmp = path.with_file_name(FORMAT_TMP);
        let _ = std::fs::remove_file(&tmp);
        let mut f = private_file(&tmp)?;
        f.write_all(&data)
            .and_then(|()| f.sync_all())
            .map_err(|e| storage("write to the data folder", &e))?;
        std::fs::rename(&tmp, path).map_err(|e| storage("write to the data folder", &e))?;
    }
    Ok(fresh)
}

pub(crate) fn newer() -> Error {
    Error::unsupported("The local data was written by a newer version of Postrider")
}

/// Create a directory only its owner can enter, or make an existing one so.
pub(crate) fn private_dir(dir: &Path) -> Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
        .map_err(|e| storage("create the data folder", &e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
            .map_err(|e| storage("protect the data folder", &e))?;
    }
    Ok(())
}

/// Open a file for reading and writing that only its owner can access, creating it if necessary.
pub(crate) fn private_file(path: &Path) -> Result<File> {
    let mut o = OpenOptions::new();
    o.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let f = o
        .open(path)
        .map_err(|e| storage("open a file in the data folder", &e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| storage("protect a file in the data folder", &e))?;
    }
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TempDir, block_on, keys, open};
    use pr_types::ErrorKind;

    async fn put(s: &Store, key: &'static str, value: i64) -> Result<()> {
        s.write(Lane::Normal, Commit::Grouped, move |w| {
            w.conn.execute(
                "INSERT OR REPLACE INTO meta(key, value) VALUES(?1, ?2)",
                (key, value),
            )?;
            Ok(())
        })
        .await
    }

    async fn get(s: &Store, key: &'static str) -> Option<i64> {
        s.read(Lane::Normal, move |c| schema::meta(c, key))
            .await
            .unwrap()
    }

    fn files_in(dir: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if e.path().is_dir() {
                out.extend(files_in(&e.path()));
            }
            out.push(e.path());
        }
        out
    }

    #[test]
    fn data_survives_closing_and_the_disk_shows_nothing() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            assert!(!s.needs_check());
            put(&s, "marmalade-key", 7).await.unwrap();
            assert_eq!(get(&s, "marmalade-key").await, Some(7));
            s.close().await.unwrap();
            assert_eq!(put(&s, "x", 1).await.unwrap_err().kind, ErrorKind::Storage);
            assert!(
                !dir.path().join("store/mail.db-wal").exists(),
                "closing must leave a complete database file"
            );

            for f in files_in(dir.path()).iter().filter(|f| f.is_file()) {
                let data = std::fs::read(f).unwrap();
                for needle in ["marmalade", "SQLite format", "CREATE TABLE"] {
                    let found = data.windows(needle.len()).any(|w| w == needle.as_bytes());
                    assert!(!found, "{needle:?} is readable in {f:?}");
                }
            }

            let s = open(&dir).await;
            assert!(!s.needs_check());
            assert_eq!(get(&s, "marmalade-key").await, Some(7));
        });
    }

    #[cfg(unix)]
    #[test]
    fn nobody_else_can_read_the_data() {
        use std::os::unix::fs::PermissionsExt;
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            put(&s, "a", 1).await.unwrap();
            // The write-ahead log exists now, too.
            let root = dir.path().join("store");
            let all = files_in(&root);
            assert!(all.len() >= 5, "{all:?}");
            for f in all.iter().chain([&root]) {
                let mode = std::fs::metadata(f).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, if f.is_dir() { 0o700 } else { 0o600 }, "{f:?}");
            }
        });
    }

    #[test]
    fn a_second_user_of_the_directory_is_refused() {
        block_on(async {
            let dir = TempDir::new();
            let path = dir.path().join("store");
            let s = open(&dir).await;
            let e = Store::open(&path, keys()).await.err().unwrap();
            assert_eq!(e.kind, ErrorKind::Conflict);
            assert!(e.message.contains("already running"), "{e}");
            assert_eq!(
                Store::erase(&path).await.unwrap_err().kind,
                ErrorKind::Conflict
            );
            put(&s, "a", 1).await.unwrap();
            s.close().await.unwrap();
            Store::open(&path, keys())
                .await
                .unwrap()
                .close()
                .await
                .unwrap();
        });
    }

    #[test]
    fn a_lock_that_is_about_to_go_is_waited_for() {
        block_on(async {
            let dir = TempDir::new();
            let path = dir.path().join("store");
            open(&dir).await.close().await.unwrap();
            let held = private_file(&path.join(LOCK_FILE)).unwrap();
            held.lock().unwrap();
            let gone = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                drop(held);
            });
            open(&dir).await.close().await.unwrap();
            gone.join().unwrap();
        });
    }

    #[test]
    fn a_wrong_key_is_told_apart_from_damage() {
        block_on(async {
            let dir = TempDir::new();
            let path = dir.path().join("store");
            let s = open(&dir).await;
            put(&s, "a", 1).await.unwrap();
            s.close().await.unwrap();

            let wrong = || StoreKeys {
                db: [9; 32],
                ..clone(&keys())
            };
            assert_eq!(
                Store::open(&path, wrong()).await.err().unwrap().kind,
                ErrorKind::Crypto
            );
            // Even if the file that helps to tell the difference is missing.
            std::fs::remove_file(path.join(FORMAT_FILE)).unwrap();
            assert_eq!(
                Store::open(&path, wrong()).await.err().unwrap().kind,
                ErrorKind::Crypto
            );
            // None of this may have changed anything.
            let s = open(&dir).await;
            assert_eq!(get(&s, "a").await, Some(1));
        });
    }

    fn clone(k: &StoreKeys) -> StoreKeys {
        StoreKeys {
            db: k.db,
            files: k.files,
            secrets: k.secrets,
        }
    }

    #[test]
    fn damage_is_reported_and_not_repaired_silently() {
        block_on(async {
            let dir = TempDir::new();
            let path = dir.path().join("store");
            let s = open(&dir).await;
            put(&s, "a", 1).await.unwrap();
            s.close().await.unwrap();
            let file = path.join(DB_FILE);
            let good = std::fs::read(&file).unwrap();

            let cases: Vec<(&str, Vec<u8>)> = vec![
                (
                    "half of the file is missing",
                    good[..good.len() / 2].to_vec(),
                ),
                (
                    "the last page is missing",
                    good[..good.len() - 4096].to_vec(),
                ),
                (
                    "the first page was overwritten",
                    [&[0u8; 4096], &good[4096..]].concat(),
                ),
                ("one bit on the first page is wrong", {
                    let mut b = good.clone();
                    b[100] ^= 1;
                    b
                }),
            ];
            for (what, bytes) in cases {
                std::fs::write(&file, &bytes).unwrap();
                let e = Store::open(&path, keys())
                    .await
                    .err()
                    .unwrap_or_else(|| panic!("{what} went unnoticed"));
                assert!(
                    e.kind == ErrorKind::Storage && crate::is_damage(&e),
                    "{what}: {e}"
                );
                assert!(
                    std::fs::read(&file).unwrap() == bytes,
                    "{what}: the file was modified"
                );
            }
            // Something is wrong with the disk, but not with the mail.
            std::fs::remove_file(&file).unwrap();
            std::fs::create_dir(&file).unwrap();
            let e = Store::open(&path, keys()).await.err().unwrap();
            assert!(e.kind == ErrorKind::Storage && !crate::is_damage(&e), "{e}");
            std::fs::remove_dir(&file).unwrap();
            std::fs::write(&file, &good).unwrap();
            assert_eq!(get(&open(&dir).await, "a").await, Some(1));
        });
    }

    #[test]
    fn a_newer_database_is_left_alone() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            s.write(Lane::Normal, Commit::Alone, |w| {
                Ok(w.conn.execute_batch("PRAGMA user_version=99")?)
            })
            .await
            .unwrap();
            s.close().await.unwrap();
            let e = Store::open(dir.path().join("store"), keys())
                .await
                .err()
                .unwrap();
            assert!(
                e.kind == ErrorKind::Unsupported && e.message.contains("newer"),
                "{e}"
            );
        });
    }

    #[test]
    fn erasing_removes_what_the_store_wrote_and_nothing_else() {
        block_on(async {
            let dir = TempDir::new();
            let path = dir.path().join("store");
            assert!(!Store::exists(&path));
            Store::erase(&path).await.unwrap();
            assert!(!path.exists(), "erasing nothing must not create anything");

            let s = open(&dir).await;
            put(&s, "a", 1).await.unwrap();
            let file = s.create_file().unwrap().finish(true).await.unwrap();
            s.write(Lane::Normal, Commit::Alone, |w| {
                w.attach(crate::content::Owner::Message, 1, "raw", file)
            })
            .await
            .unwrap();
            s.close().await.unwrap();
            assert!(Store::exists(&path));
            assert_eq!(std::fs::read_dir(path.join("files")).unwrap().count(), 1);

            // Damaged, or written with a key nobody has any more: it still has to go.
            std::fs::write(path.join(DB_FILE), b"nonsense").unwrap();
            std::fs::write(path.join("notes.txt"), b"mine").unwrap();
            std::fs::write(path.join("files/notes.txt"), b"mine").unwrap();
            assert!(Store::exists(&path));
            Store::erase(&path).await.unwrap();
            assert!(!Store::exists(&path));
            let left: Vec<_> = files_in(&path)
                .into_iter()
                .filter(|f| f.is_file())
                .collect();
            assert_eq!(left.len(), 2, "{left:?}");
            assert!(left.iter().all(|f| f.ends_with("notes.txt")));

            // A new store can begin, with another key.
            let other = StoreKeys {
                db: [9; 32],
                ..clone(&keys())
            };
            Store::open(&path, other)
                .await
                .unwrap()
                .close()
                .await
                .unwrap();
        });
    }

    #[test]
    fn memory_can_be_given_back_at_any_time() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            for n in 0..20 {
                put(&s, "a", n).await.unwrap();
                s.trim().await.unwrap();
                assert_eq!(get(&s, "a").await, Some(n));
            }
        });
    }

    /// Jobs that share a transaction must not share their fate.
    #[test]
    fn a_failing_write_undoes_only_itself() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            // Keep the writer busy, so that the following jobs are taken as one group.
            let (go, wait) = std::sync::mpsc::channel::<()>();
            let busy = s.write(Lane::Normal, Commit::Alone, move |_| {
                let _ = wait.recv();
                Ok(())
            });
            let bad = s.write(Lane::Normal, Commit::Grouped, |w| {
                w.conn
                    .execute("INSERT INTO meta(key, value) VALUES('bad', 1)", [])?;
                Err::<(), _>(Error::invalid("no").into())
            });
            let panics = s.write(Lane::Normal, Commit::Grouped, |w| {
                w.conn
                    .execute("INSERT INTO meta(key, value) VALUES('panic', 1)", [])?;
                if w.now > 0 {
                    panic!("on purpose");
                }
                Ok(())
            });
            let (a, bad, panics, b, _, _) = tokio::join!(
                put(&s, "a", 1),
                bad,
                panics,
                put(&s, "b", 2),
                async {
                    tokio::task::yield_now().await;
                    go.send(()).unwrap();
                },
                busy
            );
            assert!(a.is_ok() && b.is_ok());
            assert_eq!(bad.unwrap_err().kind, ErrorKind::Invalid);
            assert_eq!(panics.unwrap_err().kind, ErrorKind::Storage);
            assert_eq!((get(&s, "a").await, get(&s, "b").await), (Some(1), Some(2)));
            assert_eq!((get(&s, "bad").await, get(&s, "panic").await), (None, None));
        });
    }

    /// On a full disk SQLite takes the whole transaction back, and the jobs after that have none.
    #[test]
    fn everybody_hears_why_a_transaction_was_given_up() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            let (started, begun) = oneshot::channel::<()>();
            let (go, wait) = std::sync::mpsc::channel::<()>();
            let busy = s.write(Lane::Normal, Commit::Alone, move |_| {
                let _ = started.send(());
                let _ = wait.recv();
                Ok(())
            });
            // They come together, because all of them wait for that one.
            let others = async {
                begun.await.unwrap();
                tokio::join!(
                    put(&s, "a", 1),
                    s.write(Lane::Normal, Commit::Grouped, |w| Ok(w
                        .conn
                        .execute_batch("ROLLBACK")?)),
                    put(&s, "b", 2),
                    async {
                        tokio::task::yield_now().await;
                        go.send(()).unwrap();
                    }
                )
            };
            let (_, (a, fills, b, ())) = tokio::join!(busy, others);
            for (what, result) in [("before", a), ("at that moment", fills), ("after", b)] {
                assert_eq!(
                    result.unwrap_err().message,
                    "The local database could not be written",
                    "{what}"
                );
            }
            assert_eq!((get(&s, "a").await, get(&s, "b").await), (None, None));
            put(&s, "a", 3).await.unwrap();
            assert_eq!(get(&s, "a").await, Some(3));
        });
    }

    #[test]
    fn urgent_jobs_overtake_queued_ones() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            let (go, wait) = std::sync::mpsc::channel::<()>();
            let order = Arc::new(Mutex::new(Vec::new()));
            let note = |lane, name: &'static str| {
                let order = order.clone();
                s.write(lane, Commit::Alone, move |_| {
                    lock(&order).push(name);
                    Ok(())
                })
            };
            let busy = s.write(Lane::Normal, Commit::Alone, move |_| {
                let _ = wait.recv();
                Ok(())
            });
            let release = async {
                tokio::task::yield_now().await;
                go.send(()).unwrap();
                Ok::<_, Error>(())
            };
            tokio::try_join!(
                busy,
                note(Lane::Normal, "sync"),
                note(Lane::Urgent, "click"),
                release
            )
            .unwrap();
            assert_eq!(*lock(&order), ["click", "sync"]);
        });
    }

    #[test]
    fn a_reader_sees_one_state_throughout() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            put(&s, "a", 1).await.unwrap();
            let (started, has_started) = std::sync::mpsc::channel::<()>();
            let (go, wait) = std::sync::mpsc::channel::<()>();
            let s2 = s.clone();
            let reading = tokio::spawn(async move {
                s2.read(Lane::Normal, move |c| {
                    let before: Option<i64> = schema::meta(c, "a")?;
                    let _ = started.send(());
                    let _ = wait.recv();
                    Ok((before, schema::meta::<i64>(c, "a")?))
                })
                .await
                .unwrap()
            });
            tokio::task::spawn_blocking(move || has_started.recv())
                .await
                .unwrap()
                .unwrap();
            put(&s, "a", 2).await.unwrap();
            assert_eq!(
                get(&s, "a").await,
                Some(2),
                "the other reader must see it at once"
            );
            go.send(()).unwrap();
            assert_eq!(reading.await.unwrap(), (Some(1), Some(1)));
        });
    }

    #[test]
    fn a_store_that_was_not_closed_says_so() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            put(&s, "a", 1).await.unwrap();
            // What a killed process leaves behind.
            let copy = TempDir::new();
            std::fs::create_dir_all(copy.path().join("store/files")).unwrap();
            for f in ["mail.db", "mail.db-wal", "format.json"] {
                std::fs::copy(
                    dir.path().join("store").join(f),
                    copy.path().join("store").join(f),
                )
                .unwrap();
            }
            let s = open(&copy).await;
            assert!(s.needs_check());
            assert_eq!(get(&s, "a").await, Some(1));
            // Closing it properly afterwards says nothing about what happened before.
            s.close().await.unwrap();
            let s = open(&copy).await;
            assert!(s.needs_check());
            assert_eq!(s.verify().await.unwrap(), [""; 0]);
            s.close().await.unwrap();
            assert!(!open(&copy).await.needs_check());
        });
    }

    #[test]
    fn closing_ends_a_check() {
        block_on(async {
            let dir = TempDir::new();
            let s = open(&dir).await;
            let (brake, (started, wait)) = (s.inner.brake.clone(), oneshot::channel());
            let forever = "SELECT max(x) FROM (WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n) SELECT x FROM n)";
            let check = tokio::spawn({
                let s = s.clone();
                async move {
                    let look = move |c: &Connection| {
                        brake.release(c, || {
                            let _ = started.send(());
                            Ok(c.query_row(forever, [], |r| r.get::<_, i64>(0))?)
                        })
                    };
                    s.read(Lane::Normal, look).await
                }
            });
            wait.await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
            s.close().await.unwrap();
            assert_eq!(check.await.unwrap().unwrap_err().kind, ErrorKind::Cancelled);
        });
    }
}
