//! The dialogs of macOS and Windows.

use super::{file_name, suffixes, unsent_text};
use crate::NAME;
use crate::language::say;
use crate::main_thread::on_main;
use pr_types::Result;
use pr_types::api::OutboxItem;
use rfd::{
    AsyncFileDialog, AsyncMessageDialog, FileHandle, MessageButtons, MessageDialogResult,
    MessageLevel,
};
use std::path::PathBuf;
use tauri::{AppHandle, Manager as _};

const QUIT: &str = "Quit anyway";
const STAY: &str = "Stay";

pub async fn pick_files(
    app: &AppHandle,
    title: String,
    multiple: bool,
    extensions: Vec<String>,
) -> Result<Vec<PathBuf>> {
    let handle = app.clone();
    // Dialogs have to be made on the main thread; waiting for them can happen anywhere.
    let chosen = on_main(app, move || {
        let mut dialog = files(&handle, &title);
        let suffixes = suffixes(&extensions);
        if !suffixes.is_empty() {
            dialog = dialog
                .add_filter(suffixes.join(", "), &suffixes)
                .add_filter(say("All files"), &["*"]);
        }
        async move {
            if multiple {
                dialog.pick_files().await.unwrap_or_default()
            } else {
                dialog.pick_file().await.into_iter().collect()
            }
        }
    });
    Ok(chosen.await?.await.iter().map(path).collect())
}

pub async fn pick_folder(
    app: &AppHandle,
    title: String,
    folder: PathBuf,
) -> Result<Option<PathBuf>> {
    let handle = app.clone();
    let dialog = move || files(&handle, &title).set_directory(folder).pick_folder();
    Ok(on_main(app, dialog).await?.await.as_ref().map(path))
}

pub async fn pick_save(
    app: &AppHandle,
    title: String,
    name: String,
    folder: PathBuf,
) -> Result<Option<PathBuf>> {
    let handle = app.clone();
    let dialog = move || {
        files(&handle, &title)
            .set_directory(folder)
            .set_file_name(file_name(&name))
            .save_file()
    };
    Ok(on_main(app, dialog).await?.await.as_ref().map(path))
}

/// Whether the user wants to quit although this is unsent.
pub async fn ask_to_quit(app: &AppHandle, unsent: Vec<OutboxItem>) -> Result<bool> {
    let handle = app.clone();
    let answer = on_main(app, move || {
        let (headline, text) = unsent_text(&unsent);
        let mut dialog = AsyncMessageDialog::new()
            .set_title(NAME)
            .set_level(MessageLevel::Warning)
            .set_description(format!("{headline}\n\n{text}"))
            .set_buttons(MessageButtons::OkCancelCustom(
                say(QUIT).into(),
                say(STAY).into(),
            ));
        if let Some(window) = handle.get_webview_window(crate::window::LABEL) {
            dialog = dialog.set_parent(&window);
        }
        dialog.show()
    });
    Ok(match answer.await?.await {
        MessageDialogResult::Custom(button) => button == say(QUIT),
        other => other == MessageDialogResult::Ok,
    })
}

fn files(app: &AppHandle, title: &str) -> AsyncFileDialog {
    let dialog = AsyncFileDialog::new().set_title(title);
    match app.get_webview_window(crate::window::LABEL) {
        Some(window) => dialog.set_parent(&window),
        None => dialog,
    }
}

fn path(file: &FileHandle) -> PathBuf {
    file.path().to_owned()
}

/// Say why the program cannot start, also to somebody who has no terminal in front of them. Blocks.
pub fn complain(text: &str) {
    eprintln!("{NAME}: {text}");
    rfd::MessageDialog::new()
        .set_title(NAME)
        .set_level(MessageLevel::Error)
        .set_description(text)
        .show();
}
