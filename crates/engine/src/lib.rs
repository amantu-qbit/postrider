//! Everything Postrider does, without a window: accounts, synchronisation, storage, sending.
//!
//! [`Engine`] implements [`Api`], the methods of the interface. The program around it (the desktop
//! shell, the test bridge) provides a [`Host`], passes calls to [`dispatch`](pr_types::api::dispatch),
//! passes [`events`](Engine::events) back, and serves pictures from [`Engine::resource`].

mod account;
mod accounts;
mod actions;
mod api;
mod app;
mod arrivals;
mod calendar;
mod compute;
mod diagnostics;
mod events;
mod filters;
mod host;
mod keyring;
mod keys;
mod links;
mod lists;
mod mailboxes;
mod notify;
mod outbox;
mod paths;
mod people;
mod reading;
mod rules;
mod search;
mod session;
mod settings;
mod setup;
mod tasks;
#[cfg(test)]
mod testing;
mod timers;
mod writing;

pub use events::Events;
pub use host::Host;

use app::Inner;
use pr_types::Result;
use pr_types::api::{OAuthClient, Platform, Settings};
use std::path::PathBuf;
use std::sync::Arc;

/// Fixed for the life of the program.
#[derive(Debug, Clone)]
pub struct EngineOptions {
    /// Database, files and, with a passphrase, the encrypted key. Created, readable for this user
    /// only. Never on a network drive.
    pub data_dir: PathBuf,
    /// Copies of attachments the user opens. Emptied on lock, exit and start, so nothing else may be
    /// in there. Best where it does not survive a restart, `$XDG_RUNTIME_DIR` on Linux.
    pub opened_dir: PathBuf,
    /// Where attachments go when the user does not choose.
    pub downloads_dir: PathBuf,
    /// Prefix of the addresses under which the program serves [`Engine::resource`], without a
    /// trailing slash.
    pub resource_base: String,
    pub platform: Platform,
    pub version: String,
    /// Client ids this build is registered with. The user's own in the settings come first.
    pub oauth_clients: Vec<OAuthClient>,
    /// Certificate authorities to trust besides those of the system, in PEM. For tests.
    pub extra_roots: Vec<u8>,
}

/// Cheap to clone; every clone is the same engine.
#[derive(Clone)]
pub struct Engine(Arc<Inner>);

/// A picture for the webview, or the reason why there is none.
#[derive(Debug, Clone)]
pub struct Resource {
    /// 200, 403 while locked, or 404 for everything that cannot be shown.
    pub status: u16,
    /// Decided by the first bytes, not by the sender. `application/octet-stream` unless it is one of
    /// the picture formats a webview can show without risk.
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl Engine {
    /// Start working at once if the data can be opened without the user: mail arrives and leaves also
    /// while no window is open. Needs a Tokio runtime.
    ///
    /// Problems with the data do not show here but in `app.bootstrap`, which tries again.
    pub async fn start(options: EngineOptions, host: Arc<dyn Host>) -> Result<Self> {
        Ok(Self(
            Inner::start(options, host, Arc::new(account::Servers), 1).await?,
        ))
    }

    /// Everything the interface has to know, from now on. Every caller gets all events.
    pub fn events(&self) -> Events {
        self.0.bus.subscribe()
    }

    /// The current settings for the program's own use, such as `close_to_tray`. Defaults while the
    /// data is closed. [`SettingsChanged`](pr_types::api::AppEvent::SettingsChanged) says when to ask
    /// again.
    pub fn settings(&self) -> Settings {
        self.0.settings()
    }

    /// The user has chosen this file or folder in a dialog of the system, or dropped it onto the
    /// window. Paths in requests that were not announced here are refused, so that an attack on the
    /// interface cannot read or write files.
    pub fn allow_path(&self, path: impl Into<PathBuf>) {
        self.0.paths.allow(path.into());
    }

    /// Answer a request of the webview. `path` is what follows `resource_base` in the address, still
    /// percent-encoded, with its query. The program adds the headers listed in the architecture
    /// document.
    pub async fn resource(&self, path: &str) -> Resource {
        self.0.resource(path).await
    }

    /// Somebody is using the interface. Puts off automatic locking, and servers that do not announce new
    /// mail are asked more often. Call it when the window comes to the front and for keys, clicks and
    /// scrolling, at most every few seconds.
    pub fn active(&self) {
        self.0.active();
    }

    /// The computer woke up or the network came back: try again now instead of waiting. The engine
    /// notices both by itself after a while; this makes it instant.
    pub fn wake(&self) {
        self.0.wake();
    }

    /// No window is open any more, so give back the memory that only made things quicker.
    pub fn trim(&self) {
        self.0.trim();
    }

    /// Finish what is being written and close everything. Ask `app.prepare_quit` first.
    pub async fn stop(&self) {
        self.0.stop().await;
    }
}
