//! The menu bar of macOS and the notification area of Windows, where an icon is always visible.

use super::{NAME, OPEN, QUIT, WRITE, Wish, describe};
use crate::language::say;
use crate::main_thread::on_main;
use std::sync::Arc;
use tauri::image::Image;
use tauri::menu::{Menu, MenuBuilder, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, include_image};

#[cfg(target_os = "macos")]
const PLAIN: Image<'_> = include_image!("icons/tray/template-44.png");
#[cfg(target_os = "macos")]
const DOTTED: Image<'_> = include_image!("icons/tray/template-unread-44.png");
#[cfg(windows)]
const PLAIN: Image<'_> = include_image!("icons/tray/colour-32.png");
#[cfg(windows)]
const DOTTED: Image<'_> = include_image!("icons/tray/colour-unread-32.png");

const ID: &str = "main";

pub struct Tray(AppHandle);

impl Tray {
    /// `tell` must not block.
    pub async fn new(app: &AppHandle, tell: impl Fn(Wish) + Send + Sync + 'static) -> Option<Self> {
        let handle = app.clone();
        let made = on_main(app, move || build(&handle, Arc::new(tell))).await;
        made.ok()?.is_ok().then(|| Self(app.clone()))
    }

    pub async fn is_visible(&self) -> bool {
        true
    }

    pub async fn set_unread(&self, unread: u32) {
        let app = self.0.clone();
        let _ = on_main(&self.0, move || {
            if let Some(tray) = app.tray_by_id(ID) {
                // As a template, macOS draws it in the colour of the menu bar.
                let _ = tray.set_icon_templated(Some(if unread > 0 { DOTTED } else { PLAIN }));
                let _ = tray.set_tooltip(Some(format!("{NAME}\n{}", describe(unread))));
            }
        })
        .await;
    }

    /// It speaks another language now. The number of unread mail is told once more after this.
    pub async fn reword(&self) {
        let app = self.0.clone();
        let _ = on_main(&self.0, move || {
            if let (Some(tray), Ok(menu)) = (app.tray_by_id(ID), menu(&app)) {
                let _ = tray.set_menu(Some(menu));
            }
        })
        .await;
    }

    pub async fn close(&self) {
        let app = self.0.clone();
        let _ = on_main(&self.0, move || drop(app.remove_tray_by_id(ID))).await;
    }
}

fn menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let entry = |id: &str, text: &'static str| MenuItemBuilder::with_id(id, say(text)).build(app);
    MenuBuilder::new(app)
        .item(&entry("open", OPEN)?)
        .item(&entry("write", WRITE)?)
        .separator()
        .item(&entry("quit", QUIT)?)
        .build()
}

fn build(app: &AppHandle, tell: Arc<impl Fn(Wish) + Send + Sync + 'static>) -> tauri::Result<()> {
    let menu = menu(app)?;
    let clicked = tell.clone();
    TrayIconBuilder::with_id(ID)
        .icon_templated(PLAIN)
        .tooltip(NAME)
        .menu(&menu)
        // On Windows a left click opens the window, on macOS every click opens the menu.
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(move |_, event| match event.id().as_ref() {
            "open" => tell(Wish::Open { token: None }),
            "write" => tell(Wish::Write { token: None }),
            "quit" => tell(Wish::Quit),
            _ => {}
        })
        .on_tray_icon_event(move |_, event| {
            if cfg!(windows)
                && let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
            {
                clicked(Wish::Open { token: None });
            }
        })
        .build(app)?;
    Ok(())
}
