//! Through `open`, which asks Launch Services.

use super::{failed, no_program};
use pr_types::Result;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::Stdio;
use tauri::AppHandle;
use url::Url;

pub async fn url(_: &AppHandle, url: Url) -> Result<()> {
    open(url.as_str().as_ref()).await
}

pub async fn file(_: &AppHandle, path: PathBuf) -> Result<()> {
    open(path.as_os_str()).await
}

/// Both begin with a scheme or a slash, so they cannot be options.
async fn open(what: &OsStr) -> Result<()> {
    let mut command = std::process::Command::new("/usr/bin/open");
    command
        .arg(what)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let status = tokio::task::spawn_blocking(move || command.status()).await;
    let status = status.map_err(|_| failed())?.map_err(|_| failed())?;
    if status.success() {
        Ok(())
    } else {
        Err(no_program())
    }
}
