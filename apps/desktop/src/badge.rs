//! The number on the icon in the dock or task bar.

use tauri::AppHandle;

/// `0` takes it away. Does nothing where the desktop has no such thing.
#[cfg(target_os = "linux")]
pub async fn set(_: &AppHandle, count: u32) {
    use std::collections::HashMap;
    use zbus::zvariant::Value;
    // Invented for Unity's launcher, today understood by Plasma, Ubuntu's dock, Dash to Dock and Plank.
    let Ok(bus) = crate::bus::session().await else {
        return;
    };
    let app = format!("application://{}.desktop", crate::DESKTOP_ENTRY);
    let what = HashMap::from([
        ("count", Value::from(i64::from(count))),
        ("count-visible", Value::from(count > 0)),
    ]);
    let sent = bus
        .emit_signal(
            None::<&str>,
            "/org/postrider/badge",
            "com.canonical.Unity.LauncherEntry",
            "Update",
            &(app, what),
        )
        .await;
    if sent.is_err() {
        tracing::debug!("the badge could not be set");
    }
}

#[cfg(target_os = "macos")]
pub async fn set(app: &AppHandle, count: u32) {
    use tauri::Manager as _;
    // Belongs to the program, but Tauri offers it only on a window.
    if let Some(window) = app.get_webview_window(crate::window::LABEL) {
        let _ = window.set_badge_count((count > 0).then_some(i64::from(count)));
    }
}

/// A dot, because Windows shows pictures of 16 pixels there, and the number would not be readable.
#[cfg(windows)]
pub async fn set(app: &AppHandle, count: u32) {
    use tauri::{Manager as _, image::Image};
    if let Some(window) = app.get_webview_window(crate::window::LABEL) {
        let _ = window.set_overlay_icon((count > 0).then(dot));
    }
    fn dot() -> Image<'static> {
        const SIZE: i32 = 32;
        let pixel = |i: i32| {
            let (x, y) = (2 * (i % SIZE) - SIZE + 1, 2 * (i / SIZE) - SIZE + 1);
            let inside = x * x + y * y <= SIZE * SIZE;
            [0xc8, 0x8a, 0x2b, if inside { 0xff } else { 0 }]
        };
        Image::new_owned(
            (0..SIZE * SIZE).flat_map(pixel).collect(),
            SIZE as u32,
            SIZE as u32,
        )
    }
}
