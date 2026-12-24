//! Windows, menus and dialogs belong to the thread that runs the user interface.

use pr_types::{Error, Result};
use tauri::AppHandle;
use tokio::sync::oneshot;

/// Run something there and wait for it. Must not be called from there.
pub async fn on_main<T: Send + 'static>(
    app: &AppHandle,
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    on_main_later(app, move |done| {
        let _ = done.send(work());
    })
    .await
}

/// The same for work that ends later, for example when a dialog is closed.
pub async fn on_main_later<T: Send + 'static>(
    app: &AppHandle,
    work: impl FnOnce(oneshot::Sender<T>) + Send + 'static,
) -> Result<T> {
    let gone = || Error::new(pr_types::ErrorKind::Cancelled, "The program is closing");
    let (tx, rx) = oneshot::channel();
    app.run_on_main_thread(move || work(tx))
        .map_err(|_| gone())?;
    rx.await.map_err(|_| gone())
}
