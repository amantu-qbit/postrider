//! What the interface may ask of the shell. `build.rs` declares them, `capabilities/main.json` allows
//! them for the main window.

use crate::flow::Input;
use crate::shell::Shell;
use crate::{dialogs, window};
use pr_types::{ApiError, Error, Result, api};
use std::path::Path;
use std::sync::Arc;
use tauri::ipc::Response;
use tauri::{AppHandle, State};
use zeroize::Zeroizing;

type Answer<T> = std::result::Result<T, ApiError>;

/// `params` and the answer stay JSON text: the types that say what is in there belong to the engine.
/// Parameters contain passwords and mail, so nothing here may end up in a message or a log.
#[tauri::command]
pub async fn rpc(shell: State<'_, Arc<Shell>>, method: String, params: String) -> Answer<Response> {
    let params = Zeroizing::new(params);
    let engine = shell.engine().await?;
    let answer = api::dispatch(&engine, &method, &params).await;
    if method == "app.bootstrap" {
        // The interface has drawn nothing yet, but from now on it knows what an event is about. If this
        // was an error, it shows that.
        shell.send(Input::PageReady);
        window::reveal_soon(&shell);
    }
    Ok(Response::new(String::from(Box::<str>::from(answer?))))
}

#[tauri::command]
pub async fn pick_files(
    shell: State<'_, Arc<Shell>>,
    title: String,
    multiple: bool,
    extensions: Option<Vec<String>>,
) -> Answer<Vec<String>> {
    let paths =
        dialogs::pick_files(shell.app(), title, multiple, extensions.unwrap_or_default()).await?;
    Ok(shell.allow(paths).await?)
}

#[tauri::command]
pub async fn pick_folder(shell: State<'_, Arc<Shell>>, title: String) -> Answer<Option<String>> {
    let path = dialogs::pick_folder(shell.app(), title, shell.folder()).await?;
    shell.saved_in(path.as_deref());
    Ok(shell.allow(path).await?.pop())
}

#[tauri::command]
pub async fn pick_save(
    shell: State<'_, Arc<Shell>>,
    title: String,
    name: String,
) -> Answer<Option<String>> {
    let path = dialogs::pick_save(shell.app(), title, name, shell.folder()).await?;
    shell.saved_in(path.as_deref().and_then(Path::parent));
    Ok(shell.allow(path).await?.pop())
}

#[tauri::command]
pub async fn user_active(shell: State<'_, Arc<Shell>>) -> Answer<()> {
    shell.engine().await?.active();
    Ok(())
}

#[tauri::command]
pub async fn copy_text(app: AppHandle, text: String) -> Answer<()> {
    Ok(crate::clipboard::set(&app, text).await?)
}

#[tauri::command]
pub async fn set_badge(shell: State<'_, Arc<Shell>>, count: u32) -> Answer<()> {
    shell.show_unread(count).await;
    Ok(())
}

/// Show everything in this size, in percent. The answer is the size it has, also if no other was asked for.
#[tauri::command]
pub async fn zoom(shell: State<'_, Arc<Shell>>, percent: Option<u32>) -> Answer<u32> {
    if let Some(percent) = percent {
        window::magnify(&shell, percent).await;
    }
    Ok(shell.frame.zoom())
}

#[tauri::command]
pub async fn window_close(shell: State<'_, Arc<Shell>>) -> Answer<()> {
    shell.send(Input::Saved);
    Ok(())
}

/// Something cannot be saved, and the user is asked what to do.
#[tauri::command]
pub async fn window_stay(shell: State<'_, Arc<Shell>>) -> Answer<()> {
    shell.send(Input::Stay);
    Ok(())
}

/// The mail was locked, or erased.
#[tauri::command]
pub async fn window_renew(shell: State<'_, Arc<Shell>>) -> Answer<()> {
    window::renew(&shell);
    Ok(())
}

/// Paths travel as text. One that is not Unicode could not be found again under the name the
/// interface knows, so it is better to say so.
pub fn as_text(path: &Path) -> Result<String> {
    path.to_str().map(str::to_owned).ok_or_else(|| {
        Error::invalid("The name of this file has characters that cannot be read. Please rename it")
    })
}

/// A path from the clipboard or a drop, where anything can be written.
pub fn is_real(path: &Path) -> bool {
    path.is_absolute() && path.exists()
}
