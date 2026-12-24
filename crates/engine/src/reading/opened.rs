//! Attachments that the user opens with other programs.
//!
//! The program gets a copy in a folder that nobody else can look into. The copy is read-only, so that an
//! editor asks where to save changes. Some do not ask, or suggest this very folder. What they leave
//! there is moved to the downloads before the copies are deleted, since it is the user's work.
//!
//! The name of the folder tells how long the copy was and when it was made. That way a change is noticed
//! after a crash, too, and there is no file next to the copy that would puzzle anybody.

use super::decoded::decoded;
use super::files::{Inspected, in_one_go, mark, rename_free};
use super::{attached, attachments, parts};
use crate::session::Session;
use pr_types::api::{OpenAttachmentReq, OpenAttachmentRes};
use pr_types::{Error, Result, Timestamp};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::AsyncWriteExt;

/// Ending of a folder whose copy is not complete yet.
const PART: &str = ".part";
/// How deep folders are followed that another program has made.
const DEPTH: u32 = 20;

/// `attachments.open`
pub(super) async fn open(s: &Arc<Session>, req: OpenAttachmentReq) -> Result<OpenAttachmentRes> {
    let d = decoded(s, req.message_id).await?;
    let part = d.part(&req.part).ok_or_else(parts::gone)?;
    if let Some(message) = attached::read(s, &d, part).await? {
        return Ok(OpenAttachmentRes {
            opened: false,
            warning: None,
            message: Some(message),
        });
    }
    let name = attachments::file_name(part);
    let is_fine = |start: &[u8]| req.confirmed || !pr_mime::is_dangerous(&name, &part.mime, start);
    let refused = || {
        // The interface adds what to do about it.
        let warning = format!(
            "\u{201c}{name}\u{201d} can run programs on this computer. Programs from mail are a common way to attack \
             computers."
        );
        Ok(OpenAttachmentRes {
            opened: false,
            warning: Some(warning),
            message: None,
        })
    };
    // Before anything is downloaded, if the name says it all.
    if !is_fine(&[]) {
        return refused();
    }
    let (base, file_name) = (s.options.opened_dir.clone(), name.clone());
    let (file, room) = in_one_go(move || Room::create(&base, &file_name)).await?;
    let mut out = Inspected::new(tokio::fs::File::from_std(file), is_fine);
    let copied = parts::copy(s, &d, part, &mut out).await;
    if out.refused {
        return refused();
    }
    copied?;
    out.out.flush().await.map_err(parts::disk)?;
    let (file, received_at) = (out.out.into_std().await, d.received_at);
    let (room, path) = in_one_go(move || room.finish(&name, file, received_at)).await?;
    // Everything in there was deleted when the interface was locked, except this.
    if s.is_shut() {
        return Err(Error::locked("Postrider is locked"));
    }
    hand_over(s, &path).await?;
    room.keep();
    Ok(OpenAttachmentRes {
        opened: true,
        warning: None,
        message: None,
    })
}

#[cfg(not(test))]
async fn hand_over(s: &Session, path: &Path) -> Result<()> {
    s.host.open_file(path).await
}

#[cfg(test)]
async fn hand_over(s: &Session, path: &Path) -> Result<()> {
    super::tests::Hands::take(s, path)
}

/// The folder of one copy. Dropping it deletes both.
struct Room(PathBuf);

impl Room {
    /// With an empty file in it.
    fn create(base: &Path, name: &str) -> io::Result<(fs::File, Self)> {
        let mut private = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut private, 0o700);
        private.recursive(true).create(base)?;
        let room = Self(base.join(format!("{:016x}{PART}", rand::random::<u64>())));
        private.recursive(false).create(&room.0)?;
        let mut new = fs::OpenOptions::new();
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut new, 0o600);
        let file = new.write(true).create_new(true).open(room.0.join(name))?;
        Ok((file, room))
    }

    /// The copy is complete.
    fn finish(
        mut self,
        name: &str,
        file: fs::File,
        received_at: Timestamp,
    ) -> io::Result<(Self, PathBuf)> {
        let path = self.0.join(name);
        mark(&path);
        // Some disks count in steps of two seconds, and some cannot do this at all.
        let time = u64::try_from(received_at).unwrap_or(0) & !1;
        let _ = file.set_modified(UNIX_EPOCH + Duration::from_secs(time));
        let mut rights = file.metadata()?.permissions();
        rights.set_readonly(true);
        file.set_permissions(rights)?;
        let state = file.metadata()?;
        drop(file);
        let folder = self
            .0
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .trim_end_matches(PART)
            .to_owned();
        let done = self
            .0
            .with_file_name(format!("{folder}-{}-{}", state.len(), seconds(&state)));
        fs::rename(&self.0, &done)?;
        self.0 = done;
        let path = self.0.join(name);
        Ok((self, path))
    }

    fn keep(mut self) {
        self.0 = PathBuf::new();
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

/// When it was changed last.
fn seconds(m: &fs::Metadata) -> u64 {
    m.modified()
        .ok()
        .and_then(|t: SystemTime| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs())
}

/// Delete all copies in `opened`. Whatever somebody has changed or added goes to `downloads` first, and
/// stays where it is if that fails.
///
/// For the start, the end and the lock of the program. It may take a while and has to be called where
/// this does not matter.
pub(crate) fn clear(opened: &Path, downloads: &Path) -> io::Result<()> {
    let rooms = match fs::read_dir(opened) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        rooms => rooms?,
    };
    let mut result = Ok(());
    for room in rooms {
        // One that is still open in another program must not save the others.
        let cleared = room.and_then(|room| {
            if room.file_type()?.is_dir() {
                clear_room(&room.path(), downloads)
            } else {
                // Somebody has saved it one folder above.
                rescue(&room.path(), downloads)
            }
        });
        if let Err(e) = cleared {
            result = Err(e);
        }
    }
    if result.is_ok() {
        fs::remove_dir(opened)?;
    }
    result
}

fn clear_room(room: &Path, downloads: &Path) -> io::Result<()> {
    let name = room.file_name().unwrap_or_default().to_string_lossy();
    // Without an end, nobody has seen it.
    if !name.ends_with(PART) {
        let mut numbers = name.split('-').skip(1).map(|n| n.parse::<u64>().ok());
        let made = numbers.next().flatten().zip(numbers.next().flatten());
        for file in fs::read_dir(room)? {
            let file = file?;
            let state = file.metadata()?;
            let is_ours = state.is_file() && Some((state.len(), seconds(&state))) == made;
            if !is_ours {
                rescue(&file.path(), downloads)?;
            }
        }
    }
    fs::remove_dir_all(room)
}

/// Move a file or folder to the downloads, unless it is nothing anybody would miss.
fn rescue(path: &Path, downloads: &Path) -> io::Result<()> {
    let kind = fs::symlink_metadata(path)?.file_type();
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    if kind.is_symlink() || is_scratch(&name) {
        return if kind.is_dir() {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        };
    }
    fs::create_dir_all(downloads)?;
    let moved = match rename_free(path, downloads, &name) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            // Copied under another name first, so that nobody finds half of it.
            let temp = downloads.join(format!(".postrider-{:016x}.part", rand::random::<u64>()));
            let copied =
                copy(path, &temp, DEPTH).and_then(|()| rename_free(&temp, downloads, &name));
            if copied.is_err() {
                let _ = if kind.is_dir() {
                    fs::remove_dir_all(&temp)
                } else {
                    fs::remove_file(&temp)
                };
            }
            let to = copied?;
            if kind.is_dir() {
                fs::remove_dir_all(path)?
            } else {
                fs::remove_file(path)?
            }
            to
        }
        moved => moved?,
    };
    if kind.is_file() {
        writable(&moved)?;
        mark(&moved);
    }
    Ok(())
}

/// Files that programs keep next to a document while it is open.
fn is_scratch(name: &str) -> bool {
    let lower = name.to_lowercase();
    name.starts_with('.')
        || name.starts_with("~$")
        || name.ends_with('~')
        || [".tmp", ".swp", ".lock", ".part"]
            .iter()
            .any(|e| lower.ends_with(e))
}

fn copy(from: &Path, to: &Path, depth: u32) -> io::Result<()> {
    let kind = fs::symlink_metadata(from)?.file_type();
    if kind.is_file() {
        fs::copy(from, to)?;
    } else if kind.is_dir() && depth > 0 {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy(&entry.path(), &to.join(entry.file_name()), depth - 1)?;
        }
    }
    Ok(())
}

/// It belongs to the user now.
fn writable(path: &Path) -> io::Result<()> {
    let mut rights = fs::metadata(path)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        rights.set_mode((rights.mode() | 0o600) & !0o111);
    }
    #[cfg(not(unix))]
    rights.set_readonly(false);
    fs::set_permissions(path, rights)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folders {
        _dir: tempfile::TempDir,
        opened: PathBuf,
        downloads: PathBuf,
    }

    fn folders() -> Folders {
        let dir = tempfile::tempdir().unwrap();
        let (opened, downloads) = (dir.path().join("opened"), dir.path().join("downloads"));
        fs::create_dir(&opened).unwrap();
        Folders {
            _dir: dir,
            opened,
            downloads,
        }
    }

    /// A finished copy, as `open` makes it.
    fn copy_of(f: &Folders, name: &str, content: &str) -> PathBuf {
        let (mut file, room) = Room::create(&f.opened, name).unwrap();
        std::io::Write::write_all(&mut file, content.as_bytes()).unwrap();
        let (room, path) = room.finish(name, file, 1_700_000_001).unwrap();
        room.keep();
        path
    }

    fn names(dir: &Path) -> Vec<String> {
        let all = fs::read_dir(dir).map(|d| {
            d.map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect()
        });
        let mut all: Vec<String> = all.unwrap_or_default();
        all.sort();
        all
    }

    #[test]
    fn copies_that_nobody_has_touched_are_deleted() {
        let f = folders();
        let path = copy_of(&f, "a.pdf", "content");
        assert!(fs::metadata(&path).unwrap().permissions().readonly());
        copy_of(&f, "b.pdf", "");
        // One that was never finished.
        let unfinished = f.opened.join(format!("0123456789abcdef{PART}"));
        fs::create_dir(&unfinished).unwrap();
        fs::write(unfinished.join("film.mp4"), "half of it").unwrap();
        clear(&f.opened, &f.downloads).unwrap();
        assert!(!f.opened.exists() && !f.downloads.exists());
        // Nothing to do is no error.
        clear(&f.opened, &f.downloads).unwrap();
    }

    #[test]
    fn what_somebody_has_changed_or_added_is_moved_to_the_downloads() {
        let f = folders();
        fs::create_dir(&f.downloads).unwrap();
        fs::write(f.downloads.join("letter.odt"), "something else").unwrap();
        // As most editors save: a new file takes the place of the old one.
        let path = copy_of(&f, "letter.odt", "Dear Ann");
        fs::remove_file(&path).unwrap();
        fs::write(&path, "Dear Bob").unwrap();
        let room = path.parent().unwrap();
        for scratch in [
            ".~lock.letter.odt#",
            "~$letter.odt",
            "letter.odt~",
            "x.tmp",
            ".letter.swp",
        ] {
            fs::write(room.join(scratch), "scratch").unwrap();
        }
        fs::write(room.join("letter new.odt"), "saved as").unwrap();
        fs::create_dir(room.join("pictures")).unwrap();
        fs::write(room.join("pictures").join("1.png"), "png").unwrap();
        // Same length, other content.
        let other = copy_of(&f, "table.csv", "1;2;3");
        fs::remove_file(&other).unwrap();
        fs::write(&other, "1;2;4").unwrap();
        fs::write(f.opened.join("one above.txt"), "x").unwrap();

        clear(&f.opened, &f.downloads).unwrap();
        assert!(!f.opened.exists());
        assert_eq!(
            names(&f.downloads),
            [
                "letter (1).odt",
                "letter new.odt",
                "letter.odt",
                "one above.txt",
                "pictures",
                "table.csv"
            ]
        );
        let read = |name: &str| fs::read_to_string(f.downloads.join(name)).unwrap();
        assert_eq!(
            (read("letter (1).odt").as_str(), read("letter.odt").as_str()),
            ("Dear Bob", "something else")
        );
        assert_eq!(
            (read("table.csv").as_str(), read("letter new.odt").as_str()),
            ("1;2;4", "saved as")
        );
        assert_eq!(names(&f.downloads.join("pictures")), ["1.png"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_rescued_file_can_be_written_and_not_run() {
        use std::os::unix::fs::PermissionsExt;
        let f = folders();
        let path = copy_of(&f, "a.txt", "old");
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path) & 0o377, 0);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(&path, "changed").unwrap();
        clear(&f.opened, &f.downloads).unwrap();
        let saved = f.downloads.join("a.txt");
        assert_eq!(mode(&saved) & 0o711, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed() {
        let f = folders();
        let secret = f.opened.parent().unwrap().join("secret");
        fs::create_dir(&secret).unwrap();
        fs::write(secret.join("key"), "key").unwrap();
        let path = copy_of(&f, "a.txt", "x");
        let room = path.parent().unwrap();
        std::os::unix::fs::symlink(&secret, room.join("link")).unwrap();
        std::os::unix::fs::symlink(secret.join("key"), f.opened.join("other")).unwrap();
        clear(&f.opened, &f.downloads).unwrap();
        assert!(!f.opened.exists() && !f.downloads.exists());
        assert_eq!(fs::read_to_string(secret.join("key")).unwrap(), "key");
    }

    #[test]
    fn what_cannot_be_moved_stays() {
        let f = folders();
        let path = copy_of(&f, "a.txt", "old");
        fs::remove_file(&path).unwrap();
        fs::write(&path, "changed").unwrap();
        let untouched = copy_of(&f, "b.txt", "b");
        // Where the downloads should be is something else.
        fs::write(&f.downloads, "a file").unwrap();
        assert!(clear(&f.opened, &f.downloads).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "changed");
        assert!(!untouched.exists());
        // Next time it works.
        fs::remove_file(&f.downloads).unwrap();
        clear(&f.opened, &f.downloads).unwrap();
        assert_eq!(names(&f.downloads), ["a.txt"]);
    }
}
