//! The files of an address book, which the user has chosen.

use pr_types::{Error, Result};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

/// Pictures make some address books large, but not that large.
const MOST: u64 = 20 << 20;

pub(super) async fn read(path: PathBuf) -> Result<Vec<u8>> {
    let data = blocking(move || {
        // Something like a pipe would keep us waiting for ever.
        if !fs::metadata(&path)?.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut data = Vec::new();
        File::open(&path)?.take(MOST + 1).read_to_end(&mut data)?;
        Ok(data)
    });
    let data = data.await?.map_err(|e: io::Error| match e.kind() {
        io::ErrorKind::NotFound => Error::not_found("This file does not exist any more"),
        io::ErrorKind::PermissionDenied => {
            Error::permission("You are not allowed to read this file")
        }
        io::ErrorKind::InvalidInput => Error::invalid("This is not a file"),
        other => Error::storage("The file could not be read").with_detail(other.to_string()),
    })?;
    if data.len() as u64 > MOST {
        return Err(Error::invalid(
            "This file is too large. Address books of up to 20 MB can be imported.",
        ));
    }
    Ok(data)
}

/// All of it or nothing. The user has chosen the name, so what has it is replaced.
pub(super) async fn write(path: PathBuf, data: Vec<u8>) -> Result<()> {
    blocking(move || replace(&path, &data)).await?.map_err(|e| {
        use io::ErrorKind as K;
        let message = match e.kind() {
            K::StorageFull | K::QuotaExceeded => "There is not enough room on the disk",
            K::PermissionDenied | K::ReadOnlyFilesystem => {
                "You are not allowed to write there. Choose another folder."
            }
            K::NotFound | K::NotADirectory => {
                "This folder does not exist any more. Choose another one."
            }
            _ => "The file could not be written. Choose another name or folder.",
        };
        Error::storage(message).with_detail(e.kind().to_string())
    })
}

fn replace(path: &Path, data: &[u8]) -> io::Result<()> {
    let temporary = path.with_file_name(format!(".postrider-{:016x}.part", rand::random::<u64>()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let written = file.write_all(data).and_then(|()| file.sync_all());
    // Windows neither renames nor deletes an open file.
    drop(file);
    written
        .and_then(|()| fs::rename(&temporary, path))
        .inspect_err(|_| {
            let _ = fs::remove_file(&temporary);
        })
}

/// Runs to its end, whoever still waits for it.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| Error::cancelled("The program is about to end"))
}
