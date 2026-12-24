//! macOS and Windows tell the window, which passes it on to the page.

use pr_types::api::Theme;
use tauri::{AppHandle, Manager as _};

pub fn is_dark(choice: Theme) -> bool {
    match choice {
        Theme::Light => false,
        Theme::Dark => true,
        Theme::System => system_is_dark(),
    }
}

#[cfg(windows)]
fn system_is_dark() -> bool {
    let key = windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    key.and_then(|k| k.get_u32("AppsUseLightTheme"))
        .is_ok_and(|light| light == 0)
}

#[cfg(target_os = "macos")]
fn system_is_dark() -> bool {
    // There is no value in light mode.
    let mut read = std::process::Command::new("/usr/bin/defaults");
    read.args(["read", "-g", "AppleInterfaceStyle"])
        .stderr(std::process::Stdio::null());
    read.output().is_ok_and(|o| o.stdout.starts_with(b"Dark"))
}

pub fn apply(app: &AppHandle, choice: Theme) {
    let theme = match choice {
        Theme::Light => Some(tauri::Theme::Light),
        Theme::Dark => Some(tauri::Theme::Dark),
        Theme::System => None,
    };
    if let Some(window) = app.get_webview_window(crate::window::LABEL) {
        let _ = window.set_theme(theme);
    }
}

/// The window hears of it itself (`WindowEvent::ThemeChanged`).
pub fn watch(_: impl Fn() + 'static) {}
