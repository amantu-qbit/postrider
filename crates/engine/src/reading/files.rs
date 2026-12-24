//! Files that go to a folder of the user.
//!
//! A file is written under a name that nobody uses, and gets its own when it is complete. Whatever has
//! that name already stays as it is: the new one is called `name (1)`. If something goes wrong, or the
//! request is dropped, nothing stays behind.

use super::decoded::{Decoded, decoded};
use super::{attachments, body, parts};
use crate::session::Session;
use pr_types::api::{ExportReq, SaveAttachmentsReq, SavedPaths};
use pr_types::{Error, RemotePart, Result};
use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::{AsyncWrite, AsyncWriteExt};

/// After so many files with the same name something else is wrong.
const MOST: u32 = 10_000;

/// `attachments.save`
pub(super) async fn save(s: &Arc<Session>, req: SaveAttachmentsReq) -> Result<SavedPaths> {
    let d = decoded(s, req.message_id).await?;
    let mut wanted: Vec<&RemotePart> = Vec::new();
    for id in &req.parts {
        let part = d.part(id).ok_or_else(parts::gone)?;
        if !wanted.iter().any(|p| p.id == part.id) {
            wanted.push(part);
        }
    }
    if req.parts.is_empty() {
        wanted = everything(s, &d).await?;
    }
    if wanted.is_empty() {
        return Err(Error::invalid("This message has no attachments"));
    }
    let target = Target::choose(s, req.path.as_deref(), wanted.len() == 1).await?;
    let mut all = Vec::with_capacity(wanted.len());
    for part in wanted {
        let mut file = target.create(|| attachments::file_name(part)).await?;
        parts::copy(s, &d, part, &mut file.out).await?;
        all.push(file.complete().await?);
    }
    place(all).await
}

/// What the interface lists below the message. If there is nothing but pictures inside of the text,
/// these.
async fn everything<'a>(s: &Arc<Session>, d: &'a Arc<Decoded>) -> Result<Vec<&'a RemotePart>> {
    if d.shown.get().is_none() && d.unreadable.is_none() {
        body::rendered(s, d, false).await?;
    }
    let used = d.shown.get().map(Vec::as_slice).unwrap_or_default();
    let (inside, below): (Vec<_>, Vec<_>) =
        attachments::of(d, used).partition(|(_, inline)| *inline);
    let some = if below.is_empty() { inside } else { below };
    Ok(some.into_iter().map(|(p, _)| p).collect())
}

/// `messages.export`
pub(super) async fn export(s: &Arc<Session>, req: ExportReq) -> Result<SavedPaths> {
    let m = s.store.message(req.message_id).await?;
    let target = Target::choose(s, req.path.as_deref(), true).await?;
    // The subject outside: the one inside an encryption has no business on the disk.
    let mut file = target
        .create(|| attachments::message_name(&m.headers.subject))
        .await?;
    parts::copy_whole(s, &m, &mut file.out).await?;
    place(vec![file.complete().await?]).await
}

/// Where the user wants it.
struct Target {
    folder: PathBuf,
    /// If the user has chosen that, too.
    name: Option<String>,
}

impl Target {
    /// `single`: there is only one file, for which a name can be chosen.
    async fn choose(s: &Session, path: Option<&str>, single: bool) -> Result<Self> {
        let Some(path) = path else {
            let folder = s.options.downloads_dir.clone();
            tokio::fs::create_dir_all(&folder)
                .await
                .map_err(parts::disk)?;
            return Ok(Self { folder, name: None });
        };
        let path = s.paths.check(path)?;
        if tokio::fs::metadata(&path).await.is_ok_and(|m| m.is_dir()) {
            return Ok(Self {
                folder: path,
                name: None,
            });
        }
        match (path.parent(), path.file_name()) {
            (Some(folder), Some(name)) if single => Ok(Self {
                folder: folder.to_owned(),
                name: Some(name.to_string_lossy().into_owned()),
            }),
            _ => Err(Error::invalid(
                "This folder does not exist any more. Choose another one.",
            )),
        }
    }

    async fn create(&self, name: impl FnOnce() -> String) -> Result<Unfinished> {
        let temp = Temp(
            self.folder
                .join(format!(".postrider-{:016x}.part", rand::random::<u64>())),
        );
        let (out, temp) = in_one_go(move || {
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp.0)?;
            Ok((file, temp))
        })
        .await?;
        let name = self.name.clone().unwrap_or_else(name);
        Ok(Unfinished {
            out: tokio::fs::File::from_std(out),
            temp,
            folder: self.folder.clone(),
            name,
        })
    }
}

/// Do something on the disk that runs to its end. If nobody waits for it any more, its result is
/// dropped, and with it whatever deletes itself.
pub(super) async fn in_one_go<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T> {
    let result = tokio::task::spawn_blocking(work).await;
    result
        .map_err(|_| Error::cancelled("The program is about to end"))?
        .map_err(parts::disk)
}

/// A file that is being written. Dropping it removes it.
struct Unfinished {
    out: tokio::fs::File,
    // After `out`, because Windows does not like to delete an open file.
    temp: Temp,
    folder: PathBuf,
    name: String,
}

/// A path that is deleted when this is dropped.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

/// Everything is in it, and on the disk.
struct Complete {
    temp: Temp,
    folder: PathBuf,
    name: String,
}

impl Unfinished {
    async fn complete(mut self) -> Result<Complete> {
        // Errors of the last write show up here.
        self.out.flush().await.map_err(parts::disk)?;
        self.out.sync_all().await.map_err(parts::disk)?;
        Ok(Complete {
            temp: self.temp,
            folder: self.folder,
            name: self.name,
        })
    }
}

/// Give the files their names, all or none.
async fn place(files: Vec<Complete>) -> Result<SavedPaths> {
    let all = in_one_go(move || {
        let mut all = Vec::with_capacity(files.len());
        for f in files {
            mark(&f.temp.0);
            all.push(Temp(rename_free(&f.temp.0, &f.folder, &f.name)?));
        }
        Ok(all)
    });
    // From here on they are the user's.
    let paths = all
        .await?
        .into_iter()
        .map(|mut t| std::mem::take(&mut t.0).to_string_lossy().into_owned());
    Ok(SavedPaths {
        paths: paths.collect(),
    })
}

/// Move `from` into `folder`, as `name` or the next name that is free. They have to be on the same disk.
pub(super) fn rename_free(from: &Path, folder: &Path, name: &str) -> io::Result<PathBuf> {
    let is_dir = std::fs::symlink_metadata(from)?.is_dir();
    for n in 0..MOST {
        let path = folder.join(numbered(name, n));
        // Whoever creates it first has the name. Renaming alone would replace what is there.
        let reserved = if is_dir {
            std::fs::create_dir(&path).and_then(|()| std::fs::remove_dir(&path))
        } else {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .map(drop)
        };
        match reserved {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            // What Windows says if there is a folder with the name of the file.
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && path.is_dir() => continue,
            r => r?,
        }
        if let Err(e) = std::fs::rename(from, &path) {
            if !is_dir {
                let _ = std::fs::remove_file(&path);
            }
            return Err(e);
        }
        return Ok(path);
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// `report (1).pdf`
fn numbered(name: &str, n: u32) -> String {
    if n == 0 {
        return name.to_owned();
    }
    let is_ending =
        |e: &str| !e.is_empty() && e.len() <= 10 && e.bytes().all(|b| b.is_ascii_alphanumeric());
    let (stem, ending) = match name.rsplit_once('.') {
        Some((stem, ending)) if !stem.is_empty() && is_ending(ending) => {
            let double = stem.len().checked_sub(4).filter(|at| {
                *at > 0
                    && stem
                        .get(*at..)
                        .is_some_and(|t| t.eq_ignore_ascii_case(".tar"))
            });
            name.split_at(double.unwrap_or(stem.len()))
        }
        _ => (name, ""),
    };
    format!("{stem} ({n}){ending}")
}

/// Tell the system that a file came from the internet, so that it warns before it runs anything in it.
/// Not every disk can store this.
pub(super) fn mark(path: &Path) {
    if cfg!(windows) {
        let mut stream = path.as_os_str().to_owned();
        stream.push(":Zone.Identifier");
        let _ = std::fs::write(stream, "[ZoneTransfer]\r\nZoneId=3\r\n");
    }
    #[cfg(target_os = "macos")]
    quarantine(path, "com.apple.quarantine");
}

/// As browsers do it: what kind of mark, when, and by whom.
#[cfg(any(target_os = "macos", all(unix, test)))]
fn quarantine(path: &Path, attribute: &str) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let value = format!("0081;{now:08x};Postrider;");
    let _ = rustix::fs::setxattr(
        path,
        attribute,
        value.as_bytes(),
        rustix::fs::XattrFlags::empty(),
    );
}

/// Writes to a file and shows its beginning to somebody who may object.
pub(super) struct Inspected<W, F> {
    pub out: W,
    /// The first bytes, up to [`START`](Self::START).
    pub start: Vec<u8>,
    /// Whether to go on.
    pub accept: F,
    pub refused: bool,
}

impl<W, F: Fn(&[u8]) -> bool> Inspected<W, F> {
    const START: usize = 64;

    pub fn new(out: W, accept: F) -> Self {
        Self {
            out,
            start: Vec::with_capacity(Self::START),
            accept,
            refused: false,
        }
    }
}

impl<W: AsyncWrite + Unpin, F: Fn(&[u8]) -> bool + Unpin> AsyncWrite for Inspected<W, F> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<io::Result<usize>> {
        let missing = Self::START.saturating_sub(self.start.len());
        if missing > 0 {
            // Written once, looked at twice if the disk is not ready: `start` only grows with what was
            // taken.
            let mut start = self.start.clone();
            start.extend(buf.iter().take(missing));
            if !(self.accept)(&start) {
                self.refused = true;
                return std::task::Poll::Ready(Err(io::Error::other("refused")));
            }
        }
        let result = std::pin::Pin::new(&mut self.out).poll_write(cx, buf);
        if let std::task::Poll::Ready(Ok(n)) = &result {
            self.start.extend(buf.iter().take(missing.min(*n)));
        }
        result
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.out).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.out).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_goes_before_the_ending() {
        for (name, expected) in [
            ("report.pdf", "report (1).pdf"),
            ("backup.tar.gz", "backup (1).tar.gz"),
            (".tar.gz", ".tar (1).gz"),
            ("README", "README (1)"),
            (".profile", ".profile (1)"),
            ("Dr. Smith and others", "Dr. Smith and others (1)"),
            (
                "v1.2.3-notes.final version",
                "v1.2.3-notes.final version (1)",
            ),
            ("ends with.", "ends with. (1)"),
        ] {
            assert_eq!(numbered(name, 1), expected);
        }
        assert_eq!(numbered("report.pdf", 0), "report.pdf");
    }

    #[test]
    fn what_is_there_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        std::fs::write(at("a.txt"), "old").unwrap();
        std::fs::create_dir(at("a (1).txt")).unwrap();
        std::fs::write(at("new"), "new").unwrap();
        assert_eq!(
            rename_free(&at("new"), dir.path(), "a.txt").unwrap(),
            at("a (2).txt")
        );
        assert_eq!(std::fs::read_to_string(at("a.txt")).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(at("a (2).txt")).unwrap(), "new");
        // A folder, too.
        std::fs::create_dir(at("folder")).unwrap();
        std::fs::write(at("folder").join("x"), "x").unwrap();
        assert_eq!(
            rename_free(&at("folder"), dir.path(), "a.txt").unwrap(),
            at("a (3).txt")
        );
        assert!(at("a (3).txt").join("x").exists());
        // What is not there cannot take a name.
        assert!(rename_free(&at("nothing"), dir.path(), "b.txt").is_err());
        assert!(!at("b.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_mark_of_macos_is_stored_with_the_file() {
        let file = tempfile::NamedTempFile::new_in(std::env::temp_dir()).unwrap();
        quarantine(file.path(), "user.quarantine");
        let mut value = [0u8; 100];
        match rustix::fs::getxattr(file.path(), "user.quarantine", &mut value[..]) {
            Ok(n) => {
                let text = std::str::from_utf8(&value[..n]).unwrap();
                let fields: Vec<&str> = text.split(';').collect();
                assert_eq!(
                    (fields[0], fields[2], fields.len()),
                    ("0081", "Postrider", 4)
                );
                assert!(i64::from_str_radix(fields[1], 16).unwrap() > 1_700_000_000);
            }
            // Not every disk has attributes, and then there is no mark.
            Err(e) => assert!(
                [rustix::io::Errno::NOTSUP, rustix::io::Errno::OPNOTSUPP].contains(&e),
                "{e}"
            ),
        }
    }
}
