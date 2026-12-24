//! The menu bar of macOS. Without it the keys for copying and pasting would do nothing, and Cmd+Q
//! would end the program without asking about unsent mail. Checked by the compiler, but never run.

use crate::NAME;
use crate::flow::Input;
use crate::shell::Shell;
use std::sync::Arc;
use tauri::menu::{Menu, MenuEvent, MenuItemBuilder, PredefinedMenuItem as Item, SubmenuBuilder};
use tauri::{AppHandle, Manager as _};

/// Tauri tells the handler of the tray menu about this menu, too, so the names must differ.
const QUIT: &str = "menu-bar-quit";

pub fn build(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let quit = MenuItemBuilder::with_id(QUIT, format!("Quit {NAME}"))
        .accelerator("Cmd+Q")
        .build(app)?;
    let program = SubmenuBuilder::new(app, NAME)
        .item(&Item::about(app, None, None)?)
        .separator()
        .item(&Item::services(app, None)?)
        .separator()
        .item(&Item::hide(app, None)?)
        .item(&Item::hide_others(app, None)?)
        .item(&Item::show_all(app, None)?)
        .separator()
        .item(&quit)
        .build()?;
    let edit = SubmenuBuilder::new(app, "Edit")
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all()
        .build()?;
    let window = SubmenuBuilder::new(app, "Window")
        .item(&Item::minimize(app, None)?)
        .item(&Item::maximize(app, None)?)
        .item(&Item::fullscreen(app, None)?)
        .separator()
        .item(&Item::close_window(app, None)?)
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
