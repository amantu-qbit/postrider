//! Attachments and raw messages: encrypted files that are written and read in constant memory.
//!
//! A file is a 24-byte header followed by chunks of 64 KiB, each sealed with XChaCha20-Poly1305 in
//! the STREAM construction (Hoang, Reyhanitabar, Rogaway, Vizár 2015). The nonce is
//! `prefix (19) | chunk number (4) | last (1)`, so a chunk only decrypts in its own place, and only
//! the true last chunk decrypts as the last. The random file name is authenticated with every
//! chunk, so one file cannot stand in for another, and the database knows how long each file is,
//! so a truncated one is noticed when it is opened.

use crate::db::{private_dir, private_file, storage};
use async_trait::async_trait;
use chacha20poly1305::aead::{AeadInOut, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use pr_types::{Error, MessageSource, Result};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll, ready};
use std::time::Instant;
use tokio::io::{AsyncRead, AsyncSeek, AsyncWrite, ReadBuf};
use tokio::task::{JoinHandle, spawn_blocking};

const MAGIC: &[u8; 4] = b"PRF1";
const PREFIX: usize = 19;
/// Magic, nonce prefix, one spare byte.
const HEADER: u64 = 24;
/// Plain bytes per chunk.
const CHUNK: usize = 64 * 1024;
const TAG: usize = 16;
/// Characters in the name of a file.
const NAME_LEN: usize = 32;

/// The folder with encrypted files.
#[derive(Clone)]
pub(crate) struct Files(Arc<Folder>);

struct Folder {
    dir: PathBuf,
    cipher: XChaCha20Poly1305,
    /// Written by this process and not in the database yet, so the sweep must not touch them.
    pending: Mutex<HashSet<String>>,
    /// What somebody can still open.
    held: Mutex<HashMap<String, Held>>,
    /// Never wait for the disk. For tests.
    careless: AtomicBool,
}

#[derive(Default)]
struct Held {
    /// How many can open it.
    by: usize,
    /// To be deleted once nobody can.
    doomed: bool,
}

fn nonce(prefix: &[u8; PREFIX], chunk: u32, last: bool) -> XNonce {
    let mut n = [0u8; 24];
    n[..PREFIX].copy_from_slice(prefix);
    n[PREFIX..PREFIX + 4].copy_from_slice(&chunk.to_be_bytes());
    n[23] = u8::from(last);
    XNonce::from(n)
}

/// Every file has a last chunk, even an empty one: otherwise truncating to nothing would go
/// unnoticed.
fn chunks(len: u64) -> u64 {
    len.div_ceil(CHUNK as u64).max(1)
}

fn file_size(len: u64) -> u64 {
    HEADER
        .saturating_add(len)
        .saturating_add(chunks(len).saturating_mul(TAG as u64))
}

fn broken() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "a stored file is damaged")
}

/// Whether we could have given a file this name.
fn is_ours(name: &str) -> bool {
    name.len() == NAME_LEN && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Names of our files in a folder.
fn names(dir: &Path) -> Result<impl Iterator<Item = String>> {
    let entries = std::fs::read_dir(dir).map_err(|e| storage("list the stored files", &e))?;
    Ok(entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_ours(n)))
}

impl Files {
    pub fn new(dir: PathBuf, key: &[u8; 32]) -> Result<Self> {
        private_dir(&dir)?;
        let cipher = XChaCha20Poly1305::new(key.into());
        let (pending, held) = (Mutex::default(), Mutex::default());
        Ok(Self(Arc::new(Folder {
            dir,
            cipher,
            pending,
            held,
            careless: AtomicBool::new(false),
        })))
    }

    /// From now on nothing waits for the disk.
    pub fn do_not_sync(&self) {
        self.0.careless.store(true, Ordering::Relaxed);
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.0
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn held(&self) -> std::sync::MutexGuard<'_, HashMap<String, Held>> {
        self.0.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Start a new file. It disappears again unless it is finished and attached to something.
    pub fn create(&self) -> Result<FileWriter> {
        let mut id = [0u8; NAME_LEN / 2];
        rand::fill(&mut id);
        let name = id.iter().fold(String::with_capacity(NAME_LEN), |s, b| {
            s + &format!("{b:02x}")
        });
        self.pending().insert(name.clone());
        let started = Instant::now();
        let ticket = NewFile {
            name,
            len: 0,
            files: self.clone(),
            started,
            durable: false,
            attached: false,
        };

        let mut prefix = [0u8; PREFIX];
        rand::fill(&mut prefix);
        let mut file = private_file(&self.0.dir.join(&ticket.name))?;
        let mut header = [0u8; HEADER as usize];
        header[..4].copy_from_slice(MAGIC);
        header[4..4 + PREFIX].copy_from_slice(&prefix);
        file.write_all(&header)
            .map_err(|e| storage("write a file", &e))?;

        let sink = Sink {
            file,
            prefix,
            chunk: 0,
            buf: Vec::new(),
        };
        Ok(FileWriter {
            ticket,
            plain: Vec::new(),
            state: WriteState::Idle(sink),
        })
    }

    /// A file, as the database describes it. If it is on the disk now, it stays there for as long as
    /// somebody can open it, whatever becomes of its owner. To find out, see [`StoredFile::exists`]:
    /// it may have been deleted since the database was asked.
    pub fn stored(&self, name: String, len: u64) -> StoredFile {
        self.held().entry(name.clone()).or_default().by += 1;
        StoredFile {
            len,
            hold: Arc::new(Hold {
                name,
                files: self.clone(),
            }),
        }
    }

    /// Delete a file, now or when nobody can open it any more.
    pub fn unlink(&self, name: &str) {
        self.pending().remove(name);
        // Until it is gone nobody else may take hold of it.
        let mut held = self.held();
        match held.get_mut(name) {
            Some(h) => h.doomed = true,
            None => self.delete(name),
        }
    }

    /// What is only there because somebody can still open it.
    #[cfg(test)]
    pub fn doomed(&self) -> HashSet<String> {
        self.held()
            .iter()
            .filter(|(_, h)| h.doomed)
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// A missing one is fine: that is what was wanted.
    fn delete(&self, name: &str) {
        match std::fs::remove_file(self.0.dir.join(name)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                tracing::warn!("could not delete a stored file: {}", e.kind());
            }
            _ => {}
        }
    }

    /// Delete every file that is not in `known`, unless somebody in this process is about to attach
    /// it. To be called from a write job, so that no file finds its owner in the meantime.
    pub fn remove_orphans(&self, known: &HashSet<String>) -> Result<()> {
        for name in names(&self.0.dir)? {
            if !known.contains(&name) && !self.pending().contains(&name) {
                self.unlink(&name);
            }
        }
        Ok(())
    }

    /// Delete the folder with all files that were created by [`Files::create`]. Whatever else is in
    /// it stays, and the folder with it.
    pub fn erase(dir: &Path) -> Result<()> {
        if !dir.exists() {
            return Ok(());
        }
        for name in names(dir)? {
            std::fs::remove_file(dir.join(name))
                .map_err(|e| storage("delete the local data", &e))?;
        }
        let _ = std::fs::remove_dir(dir);
        Ok(())
    }
}

/// A file that is complete but belongs to nothing yet. Dropping it deletes it; pass it to the
/// method that stores what it belongs to.
#[derive(Debug)]
pub struct NewFile {
    name: String,
    len: u64,
    files: Files,
    started: Instant,
    durable: bool,
    attached: bool,
}

impl NewFile {
    /// Plain length in bytes.
    pub fn len(&self) -> u64 {
        self.len
    }
    /// Whether nothing was written.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    /// Whether it is on disk even if the power fails now.
    pub(crate) fn is_durable(&self) -> bool {
        self.durable
    }
    /// When somebody began to write it. What it was made from can have changed since.
    pub(crate) fn started(&self) -> Instant {
        self.started
    }
    /// The same file, on disk even if the power fails afterwards.
    pub(crate) async fn into_durable(mut self) -> Result<Self> {
        if self.durable {
            return Ok(self);
        }
        spawn_blocking(move || {
            let folder = &self.files.0;
            // Windows only synchronises what is open for writing.
            File::options()
                .write(true)
                .open(folder.dir.join(&self.name))
                .and_then(|f| folder.sync(&f))
                .map_err(|e| storage("write a file", &e))?;
            self.durable = true;
            Ok(self)
        })
        .await
        .map_err(|_| Error::internal("writing a file was interrupted"))?
    }
    /// Hand the file over to the database.
    pub(crate) fn attach(mut self) -> String {
        self.attached = true;
        self.files.pending().remove(&self.name);
        std::mem::take(&mut self.name)
    }
}

impl Drop for NewFile {
    fn drop(&mut self) {
        if !self.attached {
            self.files.unlink(&self.name);
        }
    }
}

impl std::fmt::Debug for Files {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Files")
    }
}

/// Encrypts what is written to it. Call [`FileWriter::finish`] at the end; flushing and shutting
/// down do not complete the file, and a writer that is dropped leaves nothing behind.
pub struct FileWriter {
    ticket: NewFile,
    plain: Vec<u8>,
    state: WriteState,
}

enum WriteState {
    Idle(Sink),
    Busy(JoinHandle<io::Result<(Sink, Vec<u8>)>>),
    Failed,
}

struct Sink {
    file: File,
    prefix: [u8; PREFIX],
    chunk: u32,
    /// Emptied and reused for the next chunk.
    buf: Vec<u8>,
}

impl Sink {
    fn seal(
        &mut self,
        folder: &Folder,
        name: &str,
        data: &mut Vec<u8>,
        last: bool,
    ) -> io::Result<()> {
        let n = nonce(&self.prefix, self.chunk, last);
        folder
            .cipher
            .encrypt_in_place(&n, name.as_bytes(), data)
            .map_err(|_| broken())?;
        self.file.write_all(data)?;
        self.chunk = self
            .chunk
            .checked_add(1)
            .ok_or_else(|| io::Error::from(io::ErrorKind::FileTooLarge))?;
        data.clear();
        Ok(())
    }
}

impl FileWriter {
    /// Encrypt and write a full chunk in the background.
    fn send(&mut self) {
        let WriteState::Idle(mut sink) = std::mem::replace(&mut self.state, WriteState::Failed)
        else {
            return;
        };
        let mut data = std::mem::replace(&mut self.plain, std::mem::take(&mut sink.buf));
        let (files, name) = (self.ticket.files.clone(), self.ticket.name.clone());
        self.state = WriteState::Busy(spawn_blocking(move || {
            sink.seal(&files.0, &name, &mut data, false)?;
            Ok((sink, data))
        }));
    }

    fn poll_idle(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut self.state {
            WriteState::Idle(_) => Poll::Ready(Ok(())),
            WriteState::Failed => Poll::Ready(Err(io::Error::other("an earlier write failed"))),
            WriteState::Busy(task) => {
                let done = ready!(Pin::new(task).poll(cx));
                self.state = WriteState::Failed;
                let (mut sink, buf) = done.map_err(io::Error::other)??;
                sink.buf = buf;
                self.state = WriteState::Idle(sink);
                Poll::Ready(Ok(()))
            }
        }
    }

    /// Write the end of the file. With `durable` it is on disk afterwards even if the power fails.
    pub async fn finish(mut self, durable: bool) -> Result<NewFile> {
        let done = std::future::poll_fn(|cx| self.poll_idle(cx)).await;
        done.map_err(|e| storage("write a file", &e))?;
        let WriteState::Idle(mut sink) = std::mem::replace(&mut self.state, WriteState::Failed)
        else {
            return Err(Error::internal("writer in a wrong state"));
        };
        let mut data = std::mem::take(&mut self.plain);
        let mut ticket = self.ticket;
        spawn_blocking(move || {
            let folder = &ticket.files.0;
            sink.seal(folder, &ticket.name, &mut data, true)
                .and_then(|()| {
                    if durable {
                        folder.sync(&sink.file)
                    } else {
                        Ok(())
                    }
                })
                .map_err(|e| storage("write a file", &e))?;
            ticket.durable = durable;
            Ok(ticket)
        })
        .await
        .map_err(|_| Error::internal("writing a file was interrupted"))?
    }
}

impl Folder {
    /// Without its entry in the folder, a file is lost although its content is on disk.
    fn sync(&self, file: &File) -> io::Result<()> {
        if self.careless.load(Ordering::Relaxed) {
            return Ok(());
        }
        file.sync_all()?;
        if cfg!(unix) {
            File::open(&self.dir)?.sync_all()
        } else {
            Ok(())
        }
    }
}

impl AsyncWrite for FileWriter {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if data.is_empty() {
            return Poll::Ready(Ok(0));
        }
        // A full chunk is only sent once more data follows: the last one has to be marked.
        if self.plain.len() == CHUNK {
            ready!(self.poll_idle(cx))?;
            self.send();
        } else if matches!(self.state, WriteState::Failed) {
            return self.poll_idle(cx).map_ok(|()| 0);
        }
        let n = data.len().min(CHUNK - self.plain.len());
        self.plain.extend_from_slice(&data[..n]);
        self.ticket.len += n as u64;
        Poll::Ready(Ok(n))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_idle(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_idle(cx)
    }
}

/// A file the store holds. Cheap to clone; nothing is opened until it is read. It can be read for as
/// long as this exists, even if it was replaced or deleted meanwhile.
#[derive(Debug, Clone)]
pub struct StoredFile {
    len: u64,
    hold: Arc<Hold>,
}

/// As long as this exists, the file stays on the disk.
#[derive(Debug)]
struct Hold {
    name: String,
    files: Files,
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut held = self.files.held();
        let Some(h) = held.get_mut(&self.name) else {
            return;
        };
        h.by = h.by.saturating_sub(1);
        if h.by == 0 && held.remove(&self.name).is_some_and(|h| h.doomed) {
            self.files.delete(&self.name);
        }
    }
}

impl StoredFile {
    pub(crate) fn name(&self) -> &str {
        &self.hold.name
    }
    /// Whether it is on the disk.
    pub(crate) fn exists(&self) -> bool {
        self.hold.files.0.dir.join(&self.hold.name).exists()
    }
    /// Plain length in bytes.
    pub fn len(&self) -> u64 {
        self.len
    }
    /// Whether the file has no content.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    /// Open for reading and seeking.
    pub async fn reader(&self) -> Result<FileReader> {
        let this = self.clone();
        spawn_blocking(move || this.open_blocking())
            .await
            .map_err(|_| Error::internal("opening a file was interrupted"))?
    }

    /// The whole content, for things that are known to be small.
    pub async fn read_all(&self, limit: u64) -> Result<Vec<u8>> {
        if self.len > limit {
            return Err(Error::new(
                pr_types::ErrorKind::Quota,
                "This is too large to be shown",
            ));
        }
        let mut out = Vec::with_capacity(usize::try_from(self.len).unwrap_or(0));
        let mut r = self.reader().await?;
        tokio::io::AsyncReadExt::read_to_end(&mut r, &mut out)
            .await
            .map_err(|e| storage("read a stored file", &e))?;
        Ok(out)
    }

    fn open_blocking(&self) -> Result<FileReader> {
        let fail = |e: io::Error| storage("read a stored file", &e);
        let mut file = File::open(self.hold.files.0.dir.join(self.name())).map_err(fail)?;
        if file.metadata().map_err(fail)?.len() != file_size(self.len) {
            return Err(Error::storage("A stored file is damaged"));
        }
        let mut header = [0u8; HEADER as usize];
        file.read_exact(&mut header).map_err(fail)?;
        if &header[..4] != MAGIC {
            return Err(Error::storage("A stored file is damaged"));
        }
        let mut prefix = [0u8; PREFIX];
        prefix.copy_from_slice(&header[4..4 + PREFIX]);
        let source = Source {
            file: Mutex::new(file),
            prefix,
            of: self.clone(),
        };
        Ok(FileReader {
            source: Arc::new(source),
            pos: 0,
            chunk: None,
            task: None,
            spare: Vec::new(),
        })
    }
}

#[async_trait]
impl MessageSource for StoredFile {
    fn len(&self) -> u64 {
        self.len
    }
    async fn open(&self) -> Result<Box<dyn AsyncRead + Send + Unpin>> {
        Ok(Box::new(self.reader().await?))
    }
}

struct Source {
    file: Mutex<File>,
    prefix: [u8; PREFIX],
    of: StoredFile,
}

impl Source {
    fn load(&self, index: u64, mut buf: Vec<u8>) -> io::Result<Vec<u8>> {
        let start = index * CHUNK as u64;
        let plain = (self.of.len - start.min(self.of.len)).min(CHUNK as u64) as usize;
        buf.clear();
        buf.resize(plain + TAG, 0);
        {
            let mut f = self.file.lock().unwrap_or_else(PoisonError::into_inner);
            f.seek(SeekFrom::Start(HEADER + index * (CHUNK + TAG) as u64))?;
            f.read_exact(&mut buf)?;
        }
        let last = index + 1 == chunks(self.of.len);
        let n = nonce(
            &self.prefix,
            u32::try_from(index).map_err(|_| broken())?,
            last,
        );
        let cipher = &self.of.hold.files.0.cipher;
        cipher
            .decrypt_in_place(&n, self.of.name().as_bytes(), &mut buf)
            .map_err(|_| broken())?;
        Ok(buf)
    }
}

/// Decrypts a stored file. Every byte it returns has been authenticated; damage is reported as
/// `io::ErrorKind::InvalidData`.
pub struct FileReader {
    source: Arc<Source>,
    pos: u64,
    chunk: Option<(u64, Vec<u8>)>,
    task: Option<(u64, JoinHandle<io::Result<Vec<u8>>>)>,
    spare: Vec<u8>,
}

impl FileReader {
    /// Plain length in bytes.
    pub fn len(&self) -> u64 {
        self.source.of.len
    }
    /// Whether the file has no content.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl AsyncRead for FileReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = &mut *self;
        if out.remaining() == 0 || this.pos >= this.len() {
            // Nothing to return, but an empty file still has a tag to check.
            if !this.is_empty() || out.remaining() == 0 || this.chunk.is_some() {
                return Poll::Ready(Ok(()));
            }
        }
        let want = this.pos / CHUNK as u64;
        loop {
            if let Some((index, data)) = &this.chunk
                && *index == want
            {
                let from = (this.pos % CHUNK as u64) as usize;
                let rest = data.get(from..).unwrap_or_default();
                let n = rest.len().min(out.remaining());
                out.put_slice(&rest[..n]);
                this.pos += n as u64;
                return Poll::Ready(Ok(()));
            }
            if let Some((index, task)) = &mut this.task {
                let done = ready!(Pin::new(task).poll(cx));
                let index = *index;
                this.task = None;
                this.chunk = Some((index, done.map_err(io::Error::other)??));
                continue;
            }
            let buf = match this.chunk.take() {
                Some((_, buf)) => buf,
                None => std::mem::take(&mut this.spare),
            };
            let source = this.source.clone();
            this.task = Some((want, spawn_blocking(move || source.load(want, buf))));
        }
    }
}

impl AsyncSeek for FileReader {
    fn start_seek(mut self: Pin<&mut Self>, to: SeekFrom) -> io::Result<()> {
        let target = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(d) => self.len().checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        };
        self.pos = target.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(())
    }

    fn poll_complete(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<u64>> {
        Poll::Ready(Ok(self.pos))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{TempDir, block_on};
    use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

    fn pattern(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 31 + i / 251) as u8).collect()
    }

    async fn write(files: &Files, data: &[u8], step: usize) -> (String, u64) {
        let mut w = files.create().unwrap();
        for c in data.chunks(step.max(1)) {
            w.write_all(c).await.unwrap();
        }
        let file = w.finish(false).await.unwrap();
        let len = file.len();
        (file.attach(), len)
    }

    fn path(files: &Files, name: &str) -> PathBuf {
        files.0.dir.join(name)
    }

    async fn read(files: &Files, name: &str, len: u64) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        let mut r = files
            .stored(name.into(), len)
            .reader()
            .await
            .map_err(io::Error::other)?;
        r.read_to_end(&mut out).await?;
        Ok(out)
    }

    #[test]
    fn round_trips_every_awkward_length() {
        block_on(async {
            let dir = TempDir::new();
            let files = Files::new(dir.path().join("files"), &[7; 32]).unwrap();
            for n in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK, 3 * CHUNK + 17] {
                let data = pattern(n);
                for step in [977, CHUNK, 4 * CHUNK] {
                    let (name, len) = write(&files, &data, step).await;
                    assert_eq!(len, n as u64);
                    assert_eq!(
                        std::fs::metadata(path(&files, &name)).unwrap().len(),
                        file_size(len)
                    );
                    assert!(
                        read(&files, &name, len).await.unwrap() == data,
                        "length {n}, step {step}"
                    );
                }
            }
        });
    }

    /// The nonce layout is written down in the module documentation. Decrypt a file with nothing
    /// but that description, so the format cannot change by accident.
    #[test]
    fn format_is_as_documented() {
        use chacha20poly1305::aead::{Aead, Payload};
        block_on(async {
            let dir = TempDir::new();
            let files = Files::new(dir.path().join("files"), &[9; 32]).unwrap();
            let data = pattern(CHUNK + 5);
            let (name, _) = write(&files, &data, 1000).await;
            let raw = std::fs::read(path(&files, &name)).unwrap();
            assert_eq!(&raw[..4], b"PRF1");
            let cipher = XChaCha20Poly1305::new(&[9; 32].into());
            let open = |chunk: &[u8], tail: [u8; 5]| {
                let mut n = raw[4..23].to_vec();
                n.extend(tail);
                let n = XNonce::try_from(n.as_slice()).unwrap();
                cipher
                    .decrypt(
                        &n,
                        Payload {
                            msg: chunk,
                            aad: name.as_bytes(),
                        },
                    )
                    .unwrap()
            };
            let (first, second) = raw[24..].split_at(65536 + 16);
            let mut plain = open(first, [0, 0, 0, 0, 0]);
            plain.extend(open(second, [0, 0, 0, 1, 1]));
            assert!(plain == data);
        });
    }

    #[test]
    fn seeking_reads_the_right_bytes() {
        block_on(async {
            let dir = TempDir::new();
            let files = Files::new(dir.path().join("files"), &[7; 32]).unwrap();
            let data = pattern(3 * CHUNK + 100);
            let (name, len) = write(&files, &data, 5000).await;
            let mut r = files.stored(name, len).reader().await.unwrap();
            let c = CHUNK as i64;
            for at in [0, 10, c - 1, c, 2 * c + 5, 3 * c + 99, 3 * c, 1, c - 3] {
                r.seek(SeekFrom::Start(at as u64)).await.unwrap();
                let mut buf = [0u8; 40];
                let n = r.read(&mut buf).await.unwrap();
                assert!(n > 0);
                assert_eq!(buf[..n], data[at as usize..at as usize + n], "at {at}");
            }
            r.seek(SeekFrom::End(-7)).await.unwrap();
            let mut rest = Vec::new();
            r.read_to_end(&mut rest).await.unwrap();
            assert_eq!(rest, data[data.len() - 7..]);
            r.seek(SeekFrom::Start(len + 1000)).await.unwrap();
            assert_eq!(r.read(&mut [0; 8]).await.unwrap(), 0);
            assert!(
                r.seek(SeekFrom::Current(-(len as i64) - 5000))
                    .await
                    .is_err()
            );
        });
    }

    #[test]
    fn any_change_on_disk_is_detected() {
        block_on(async {
            let dir = TempDir::new();
            let files = Files::new(dir.path().join("files"), &[7; 32]).unwrap();
            let data = pattern(2 * CHUNK + 50);
            let (name, len) = write(&files, &data, 9000).await;
            let p = path(&files, &name);
            let good = std::fs::read(&p).unwrap();
            let sealed = CHUNK + TAG;
            let h = HEADER as usize;

            let check = |what: &'static str, bytes: Vec<u8>| {
                std::fs::write(&p, bytes).unwrap();
                let (files, name) = (files.clone(), name.clone());
                async move {
                    assert!(
                        read(&files, &name, len).await.is_err(),
                        "{what} went unnoticed"
                    )
                }
            };
            check(
                "truncation at a chunk border",
                good[..h + 2 * sealed].to_vec(),
            )
            .await;
            check("truncation inside a chunk", good[..good.len() - 1].to_vec()).await;
            check("truncation to nothing", Vec::new()).await;
            check("appended bytes", [good.as_slice(), b"x"].concat()).await;
            let mut swapped = good.clone();
            let (a, b) = swapped[h..h + 2 * sealed].split_at_mut(sealed);
            a.swap_with_slice(b);
            check("reordered chunks", swapped).await;
            for at in [0, 5, h, h + 100, h + sealed + 3, good.len() - 1] {
                let mut bad = good.clone();
                bad[at] ^= 1;
                check("a flipped bit", bad).await;
            }
            check("nothing", good.clone())
                .await_err(&files, &name, len, &data)
                .await;

            // Another file of the same length, renamed over this one.
            let (other, _) = write(&files, &data, 9000).await;
            std::fs::copy(path(&files, &other), &p).unwrap();
            assert!(
                read(&files, &name, len).await.is_err(),
                "a swapped file went unnoticed"
            );
            // Truncated together with what the database says cannot happen, but the reader would
            // still notice that the last chunk is not marked as such.
            std::fs::write(&p, &good[..h + sealed]).unwrap();
            assert!(read(&files, &name, CHUNK as u64).await.is_err());
        });
    }

    /// The unchanged file must still read, or the test above proves nothing.
    trait AwaitErr {
        async fn await_err(self, files: &Files, name: &str, len: u64, data: &[u8]);
    }
    impl<F: Future<Output = ()>> AwaitErr for F {
        async fn await_err(self, files: &Files, name: &str, len: u64, data: &[u8]) {
            assert!(read(files, name, len).await.unwrap() == data);
        }
    }

    #[test]
    fn an_empty_file_is_authenticated_too() {
        block_on(async {
            let dir = TempDir::new();
            let files = Files::new(dir.path().join("files"), &[7; 32]).unwrap();
            let (name, len) = write(&files, b"", 1).await;
            assert_eq!(read(&files, &name, len).await.unwrap(), b"");
            let p = path(&files, &name);
            let mut raw = std::fs::read(&p).unwrap();
            *raw.last_mut().unwrap() ^= 1;
            std::fs::write(&p, raw).unwrap();
            assert!(read(&files, &name, len).await.is_err());
        });
    }

    #[test]
    fn unfinished_and_unattached_files_leave_nothing_behind() {
        block_on(async {
            let dir = TempDir::new();
            let files = Files::new(dir.path().join("files"), &[7; 32]).unwrap();
            let count = || std::fs::read_dir(dir.path().join("files")).unwrap().count();
            let mut w = files.create().unwrap();
            w.write_all(&pattern(3 * CHUNK)).await.unwrap();
            assert_eq!(count(), 1);
            assert!(
                files.remove_orphans(&HashSet::new()).is_ok(),
                "a file in progress must be left alone"
            );
            drop(w);
            assert_eq!(count(), 0);
            let w = files.create().unwrap();
            drop(w.finish(true).await.unwrap());
            assert_eq!(count(), 0);
        });
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_read_files() {
        use std::os::unix::fs::PermissionsExt;
        block_on(async {
            let dir = TempDir::new();
            let files = Files::new(dir.path().join("files"), &[7; 32]).unwrap();
            let (name, _) = write(&files, b"x", 1).await;
            let mode = |p: PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(path(&files, &name)), 0o600);
            assert_eq!(mode(dir.path().join("files")), 0o700);
        });
    }
}
