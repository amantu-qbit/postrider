//! Writing text to the clipboard. The interface never reads it.

use pr_types::Result;
use tauri::AppHandle;

#[cfg(target_os = "linux")]
pub async fn set(app: &AppHandle, text: String) -> Result<()> {
    use glib::translate::ToGlibPtr as _;
    crate::main_thread::on_main(app, move || {
        let clipboard = gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD);
        clipboard.set_text(&text);
        // SAFETY: a null list with no entries means "in every format".
        #[allow(unsafe_code)]
        unsafe {
            gtk::ffi::gtk_clipboard_set_can_store(clipboard.to_glib_none().0, std::ptr::null(), 0);
        }
    })
    .await
}

#[cfg(not(target_os = "linux"))]
pub async fn set(app: &AppHandle, text: String) -> Result<()> {
    let done =
        crate::main_thread::on_main(app, move || arboard::Clipboard::new()?.set_text(text)).await?;
    done.map_err(|_: arboard::Error| pr_types::Error::internal("The clipboard is not available"))
}

/// Ask the desktop to keep what was copied after the program has ended. On the main thread.
pub fn keep() {
    #[cfg(target_os = "linux")]
    gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD).store();
}
