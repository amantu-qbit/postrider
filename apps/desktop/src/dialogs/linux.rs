//! GTK's own dialogs. Not those of the desktop portal: it refuses programs whose memory other
//! programs cannot read, because it cannot look inside to find out who they are.

use super::{file_name, suffixes, unsent_text};
use crate::NAME;
use crate::language::say;
use crate::main_thread::on_main_later;
use gtk::prelude::*;
use gtk::{
    ButtonsType, DialogFlags, FileChooserAction, FileChooserDialog, FileFilter, FileFilterFlags,
    MessageDialog, MessageType, ResponseType,
};
use pr_types::Result;
use pr_types::api::OutboxItem;
use std::cell::Cell;
use std::path::PathBuf;
use tauri::{AppHandle, Manager as _};

pub async fn pick_files(
    app: &AppHandle,
    title: String,
    multiple: bool,
    extensions: Vec<String>,
) -> Result<Vec<PathBuf>> {
    choose(app, title, FileChooserAction::Open, "Open", move |dialog| {
        dialog.set_select_multiple(multiple);
        let suffixes = suffixes(&extensions);
        if suffixes.is_empty() {
            return;
        }
        let wanted = FileFilter::new();
        let names: Vec<_> = suffixes.iter().map(|s| format!("*.{s}")).collect();
        wanted.set_name(Some(&names.join(", ")));
        wanted.add_custom(FileFilterFlags::DISPLAY_NAME, move |info| {
            let name = info
                .display_name()
                .map(|n| n.to_ascii_lowercase())
                .unwrap_or_default();
            suffixes.iter().any(|s| {
                name.strip_suffix(s.as_str())
                    .is_some_and(|rest| rest.ends_with('.'))
            })
        });
        dialog.add_filter(wanted);
        let all = FileFilter::new();
        all.set_name(Some(say("All files")));
        all.add_pattern("*");
        dialog.add_filter(all);
    })
    .await
}

pub async fn pick_folder(
    app: &AppHandle,
    title: String,
    folder: PathBuf,
) -> Result<Option<PathBuf>> {
    let paths = choose(
        app,
        title,
        FileChooserAction::SelectFolder,
        "Choose",
        move |dialog| {
            // Without one it shows an empty list of recent folders, and nothing can be chosen.
            dialog.set_current_folder(folder);
        },
    );
    paths.await.map(|paths| paths.into_iter().next())
}

pub async fn pick_save(
    app: &AppHandle,
    title: String,
    name: String,
    folder: PathBuf,
) -> Result<Option<PathBuf>> {
    let paths = choose(app, title, FileChooserAction::Save, "Save", move |dialog| {
        dialog.set_current_folder(folder);
        dialog.set_current_name(&file_name(&name));
        // Nothing is ever overwritten: the engine takes another name instead.
        dialog.set_do_overwrite_confirmation(false);
    });
    paths.await.map(|paths| paths.into_iter().next())
}

/// Whether the user wants to quit although this is unsent.
pub async fn ask_to_quit(app: &AppHandle, unsent: Vec<OutboxItem>) -> Result<bool> {
    let handle = app.clone();
    on_main_later(app, move |done| {
        let (headline, text) = unsent_text(&unsent);
        let flags = DialogFlags::MODAL | DialogFlags::DESTROY_WITH_PARENT;
        let dialog = MessageDialog::new(
            parent(&handle).as_ref(),
            flags,
            MessageType::Question,
            ButtonsType::None,
            &headline,
        );
        dialog.set_title(NAME);
        dialog.set_secondary_text(Some(&text));
        dialog.add_button(say("Quit anyway"), ResponseType::Accept);
        dialog.add_button(say("Stay"), ResponseType::Cancel);
        dialog.set_default_response(ResponseType::Cancel);
        let done = Cell::new(Some(done));
        dialog.connect_response(move |dialog, response| {
            if let Some(done) = done.take() {
                let _ = done.send(response == ResponseType::Accept);
            }
            // SAFETY: nobody else holds on to this dialog.
            #[allow(unsafe_code)]
            unsafe {
                dialog.destroy();
            }
        });
        dialog.present();
    })
    .await
}

async fn choose(
    app: &AppHandle,
    title: String,
    action: FileChooserAction,
    accept: &'static str,
    prepare: impl FnOnce(&FileChooserDialog) + Send + 'static,
) -> Result<Vec<PathBuf>> {
    let handle = app.clone();
    on_main_later(app, move |done| {
        let buttons = [
            (say("Cancel"), ResponseType::Cancel),
            (say(accept), ResponseType::Accept),
        ];
        let dialog = FileChooserDialog::with_buttons(
            Some(title.as_str()),
            parent(&handle).as_ref(),
            action,
            &buttons,
        );
        dialog.set_modal(true);
        dialog.set_destroy_with_parent(true);
        dialog.set_default_response(ResponseType::Accept);
        // Files on servers without a path on this computer cannot be read by the engine.
        dialog.set_local_only(true);
        prepare(&dialog);
        let done = Cell::new(Some(done));
        dialog.connect_response(move |dialog, response| {
            let chosen = if response == ResponseType::Accept {
                dialog.filenames()
            } else {
                Vec::new()
            };
            if let Some(done) = done.take() {
                let _ = done.send(chosen);
            }
            // SAFETY: nobody else holds on to this dialog.
            #[allow(unsafe_code)]
            unsafe {
                dialog.destroy();
            }
        });
        dialog.present();
    })
    .await
}

fn parent(app: &AppHandle) -> Option<gtk::ApplicationWindow> {
    app.get_webview_window(crate::window::LABEL)?
        .gtk_window()
        .ok()
}

/// Say why the program cannot start, also to somebody who has no terminal in front of them. Blocks.
pub fn complain(text: &str) {
    eprintln!("{NAME}: {text}");
    if gtk::init().is_ok() {
        let dialog = MessageDialog::new(
            None::<&gtk::Window>,
            DialogFlags::empty(),
            MessageType::Error,
            ButtonsType::Close,
            text,
        );
        dialog.set_title(NAME);
        dialog.run();
    }
}
