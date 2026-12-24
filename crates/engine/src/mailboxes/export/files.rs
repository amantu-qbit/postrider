//! Files and folders for an export: names that are safe everywhere, nothing that is replaced, and nothing left
//! behind that is not complete.

use super::mbox::Mbox;
use pr_mime::safe_file_name;
use pr_types::{Error, Result};
use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};

const ENDING: &str = ".mbox";
/// After so many with the same name something else is wrong.
const MOST: u32 = 10_000;
/// Left free for everything else on this computer, which includes the data of Postrider.
const RESERVE: u64 = 100 << 20;

/// A file that is being written. Dropping it removes it.
pub(super) struct Unfinished {
    pub mbox: Mbox,
    // After the open file, because Windows does not like to delete it before.
    temp: Temp,
}

/// A path that is deleted when this is dropped.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl Unfinished {
    pub async fn create(folder: &Path) -> Result<Self> {
        let temp = Temp(folder.join(format!(".postrider-{:016x}.part", rand::random::<u64>())));
        let (file, temp) = in_one_go(move || {
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp.0)?;
            Ok((file, temp))
        })
        .await?;
        Ok(Self {
            mbox: Mbox::new(tokio::fs::File::from_std(file)),
            temp,
        })
    }

    /// Give it a name of its own in this folder. The file stays from here on, whoever is still interested.
    pub async fn complete(self, folder: PathBuf, name: &str) -> Result<PathBuf> {
        let Self { mbox, temp } = self;
        mbox.finish().await.map_err(disk)?;
        let stem = plain(name);
        in_one_go(move || place(&temp.0, &folder, &stem)).await
    }
}

/// Do something on the disk that runs to its end. If nobody waits for it any more, its result is dropped, and with
/// it whatever deletes itself.
async fn in_one_go<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> Result<T> {
    let result = tokio::task::spawn_blocking(work).await;
    result
        .map_err(|_| Error::cancelled("The program is about to end"))?
        .map_err(disk)
}

/// Rename a file. Whatever has that name already stays, and the new one gets a number.
fn place(from: &Path, folder: &Path, stem: &str) -> io::Result<PathBuf> {
    let path = first_free(folder, stem, ENDING, |path| {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map(drop)
    })?;
    // It is ours now, so nobody else's is replaced.
    std::fs::rename(from, &path).inspect_err(|_| {
        let _ = std::fs::remove_file(&path);
    })?;
    Ok(path)
}

/// Make a new folder, for a mailbox or an account.
pub(super) async fn new_folder(inside: PathBuf, name: &str) -> Result<PathBuf> {
    let name = plain(name);
    in_one_go(move || first_free(&inside, &name, "", |path| std::fs::create_dir(path))).await
}

/// Take the first name that nobody has: whoever creates it has it.
fn first_free(
    folder: &Path,
    stem: &str,
    ending: &str,
    create: impl Fn(&Path) -> io::Result<()>,
) -> io::Result<PathBuf> {
    for n in 0..MOST {
        let path = folder.join(if n == 0 {
            format!("{stem}{ending}")
        } else {
            format!("{stem} ({n}){ending}")
        });
        match create(&path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            // Windows says this if a folder has the name.
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && path.is_dir() => {}
            other => return other.map(|()| path),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// The name of a mailbox, as part of a path. Some servers allow every character in it.
fn plain(name: &str) -> String {
    let one = name.replace(['/', '\\'], "_");
    // Files whose names begin with a dot are not shown on most systems.
    let visible = one.trim_start_matches(['.', ' ']);
    safe_file_name(if visible.is_empty() {
        "Mailbox"
    } else {
        visible
    })
}

/// Whether so much can be written without filling the disk, as far as the system tells.
pub(super) async fn check_room(folder: &Path, bytes: u64) -> Result<()> {
    let folder = folder.to_owned();
    let room = tokio::task::spawn_blocking(move || fs4::statvfs(folder)).await;
    match room {
        // Some file systems do not know, and say that they have no room at all.
        Ok(Ok(r)) if r.total_space() > 0 && r.available_space() < bytes.saturating_add(RESERVE) => {
            Err(disk(io::ErrorKind::StorageFull.into()))
        }
        _ => Ok(()),
    }
}

/// What went wrong with the files, and what to do. The path stays out of it.
pub(super) fn disk(e: io::Error) -> Error {
    use io::ErrorKind as K;
    let message = match e.kind() {
        K::StorageFull | K::QuotaExceeded => {
            "There is not enough room on the disk. Free some space or choose another folder."
        }
        K::PermissionDenied | K::ReadOnlyFilesystem => {
            "Files cannot be written to this folder. Choose another one."
        }
        K::NotFound | K::NotADirectory => {
            "This folder does not exist any more. Choose another one."
        }
        _ => "The file could not be written. Choose another folder.",
    };
    Error::storage(message).with_detail(e.kind().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::Flags;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn a_name_becomes_part_of_a_path_and_nothing_more() {
        for (name, expected) in [
            ("Work", "Work"),
            ("Kunden/2024", "Kunden_2024"),
            ("..", "Mailbox"),
            ("../../etc/passwd", "_.._etc_passwd"),
            (".hidden", "hidden"),
            ("a\\b", "a_b"),
            ("C:", "C_"),
            ("CON", "_CON"),
            ("Архив", "Архив"),
            ("受信箱", "受信箱"),
            ("  spaces  ", "spaces"),
            ("v1.2.", "v1.2"),
            ("", "Mailbox"),
            (" . ", "Mailbox"),
        ] {
            assert_eq!(plain(name), expected, "{name:?}");
        }
        let long = plain(&"ü".repeat(500));
        assert!(long.len() <= 200 && long.starts_with("üü"));
    }

    #[tokio::test]
    async fn what_is_there_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        std::fs::write(at("Work.mbox"), "old").unwrap();
        std::fs::create_dir(at("Work (1).mbox")).unwrap();
        let mut new = Unfinished::create(dir.path()).await.unwrap();
        new.mbox.begin("", 0, Flags::default()).await.unwrap();
        new.mbox.write_all(b"new").await.unwrap();
        new.mbox.end().await.unwrap();
        assert_eq!(
            new.complete(dir.path().to_owned(), "Work").await.unwrap(),
            at("Work (2).mbox")
        );
        assert_eq!(std::fs::read(at("Work.mbox")).unwrap(), b"old");
        assert!(
            std::fs::read_to_string(at("Work (2).mbox"))
                .unwrap()
                .contains("\nnew")
        );

        // Folders likewise.
        assert_eq!(
            new_folder(dir.path().to_owned(), "Work").await.unwrap(),
            at("Work")
        );
        assert_eq!(
            new_folder(dir.path().to_owned(), "Work").await.unwrap(),
            at("Work (1)")
        );

        // Nothing stays of what is given up, or cannot get its name.
        drop(Unfinished::create(dir.path()).await.unwrap());
        let lost = Unfinished::create(dir.path()).await.unwrap();
        let e = lost.complete(at("nowhere"), "Work").await.unwrap_err();
        assert_eq!(e.kind, pr_types::ErrorKind::Storage);
        assert!(!e.message.contains("nowhere"));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 5);
    }

    #[tokio::test]
    async fn room_is_checked_before_the_disk_is_full() {
        let dir = tempfile::tempdir().unwrap();
        check_room(dir.path(), 1).await.unwrap();
        let e = check_room(dir.path(), u64::MAX).await.unwrap_err();
        assert!(e.message.contains("room"), "{e:?}");
        // The attempt to write will tell.
        check_room(&dir.path().join("nowhere"), 1).await.unwrap();
    }
}
