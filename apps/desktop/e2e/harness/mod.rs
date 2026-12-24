//! Runs the real program on a desktop of its own: a virtual screen, private message buses, folders that
//! are gone afterwards. Nothing of the computer it runs on is touched, and tests can run side by side.
//!
//! ```ignore
//! let Some(desk) = Desk::new() else { return };      // says so if a tool is missing
//! let app = desk.driven(&[]);                        // with script access to the page
//! app.page.wait("the first screen", "document.querySelector('h1')");
//! app.page.click("button");
//! app.page.screenshot("first");
//! ```
//!
//! [`Desk::driven`] lets WebKit's own driver start the program. The page can then be read, clicked and
//! typed into, but WebKit keeps some processes for the driver. [`Desk::start`] starts it like a user
//! would, to be handled through the screen and the message bus.
//!
//! Set `POSTRIDER_BIN` to test another build, `E2E_KEEP=1` to keep the folders with the logs and
//! screenshots, and `E2E_SHOTS=<folder>` to collect the screenshots.

#![allow(dead_code)]

mod bus;
mod desk;
mod driver;
mod keyring;
mod mail;
mod net;
mod process;
mod screen;
mod spy;

pub use desk::{Desk, Program, data_dir, signal_to};
pub use driver::{Driven, Page};
pub use mail::{MAIL, Servers, on_server};
pub use net::Listener;
pub use process::{page_of, started, usage};
pub use spy::{Contacts, find_in_files, find_in_memory};

use std::time::{Duration, Instant};

/// Longer than anything takes, also while other builds run on the same computer.
pub const PATIENCE: Duration = Duration::from_secs(40);

/// Ask again and again until there is an answer.
#[track_caller]
pub fn until<T>(what: &str, mut ask: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        if let Some(answer) = ask() {
            return answer;
        }
        assert!(start.elapsed() < PATIENCE, "waited too long for: {what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// For what must not happen. Long enough that it would have.
pub fn a_moment() {
    std::thread::sleep(Duration::from_millis(700));
}
