//! The menu bar of macOS. Without it the keys for copying and pasting would do nothing, and Cmd+Q
//! would end the program without asking about unsent mail. Checked by the compiler, but never run.

use crate::NAME;
use crate::flow::Input;
use crate::language::say;
use crate::shell::Shell;
use std::sync::Arc;
use tauri::menu::{Menu, MenuEvent, MenuItemBuilder, PredefinedMenuItem as Item, SubmenuBuilder};
use tauri::{AppHandle, Manager as _};

/// Tauri tells the handler of the tray menu about this menu, too, so the names must differ.
const QUIT: &str = "menu-bar-quit";

/// `None` leaves an entry as Tauri calls it, which is in English.
fn own(english: &'static str) -> Option<&'static str> {
    Some(say(english)).filter(|text| *text != english)
}

pub fn build(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let quit = MenuItemBuilder::with_id(QUIT, say("Quit Postrider"))
        .accelerator("Cmd+Q")
        .build(app)?;
    let program = SubmenuBuilder::new(app, NAME)
        .item(&Item::about(app, own("About Postrider"), None)?)
        .separator()
        .item(&Item::services(app, own("Services"))?)
        .separator()
        .item(&Item::hide(app, own("Hide Postrider"))?)
        .item(&Item::hide_others(app, own("Hide Others"))?)
        .item(&Item::show_all(app, own("Show All"))?)
        .separator()
        .item(&quit)
        .build()?;
    let edit = SubmenuBuilder::new(app, say("Edit"))
        .item(&Item::undo(app, own("Undo"))?)
        .item(&Item::redo(app, own("Redo"))?)
        .separator()
        .item(&Item::cut(app, own("Cut"))?)
        .item(&Item::copy(app, own("Copy"))?)
        .item(&Item::paste(app, own("Paste"))?)
        .item(&Item::select_all(app, own("Select All"))?)
        .build()?;
    let window = SubmenuBuilder::new(app, say("Window"))
        .item(&Item::minimize(app, own("Minimize"))?)
        .item(&Item::maximize(app, own("Maximize"))?)
        .item(&Item::fullscreen(app, own("Full Screen"))?)
        .separator()
        .item(&Item::close_window(app, own("Close Window"))?)
        .build()?;
    Menu::with_items(app, &[&program, &edit, &window])
}

pub fn chosen(app: &AppHandle, event: &MenuEvent) {
    if event.id().as_ref() == QUIT
        && let Some(shell) = app.try_state::<Arc<Shell>>()
    {
        shell.send(Input::Quit { ask: true });
    }
}
