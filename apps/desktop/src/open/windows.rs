//! Through `ShellExecuteW`, which looks up the program for the scheme or the extension.

use super::{failed, no_program};
use crate::main_thread::on_main;
use pr_types::Result;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt as _;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use tauri::AppHandle;
use url::Url;
use windows_sys::Win32::UI::Shell::{SE_ERR_NOASSOC, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub async fn url(app: &AppHandle, url: Url) -> Result<()> {
    on_main(app, move || open(url.as_str().as_ref())).await?
}

pub async fn file(app: &AppHandle, path: PathBuf) -> Result<()> {
    on_main(app, move || open(path.as_os_str())).await?
}

/// On the main thread, because it needs COM, which is set up there.
#[expect(unsafe_code)]
fn open(what: &OsStr) -> Result<()> {
    let what: Vec<u16> = what.encode_wide().chain([0]).collect();
    // SAFETY: `what` ends with a zero and lives until the call returns; everything else may be null.
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            null(),
            what.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    // It pretends to return a handle, which for historical reasons is an error up to 32.
    match result as usize {
        0..=32 if result as usize == SE_ERR_NOASSOC as usize => Err(no_program()),
        0..=32 => Err(failed()),
        _ => Ok(()),
    }
}
