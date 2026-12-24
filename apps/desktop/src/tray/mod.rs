//! The icon that stays when the window is closed.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(target_os = "linux"))]
mod native;

#[cfg(target_os = "linux")]
pub use linux::Tray;
#[cfg(not(target_os = "linux"))]
pub use native::Tray;

use crate::NAME;
use crate::language::{fill, say};

/// What the user wants from the icon. The token is the desktop's proof that they clicked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wish {
    Open {
        token: Option<String>,
    },
    Write {
        token: Option<String>,
    },
    Quit,
    /// The icon has become visible, or nobody shows it any more. Elsewhere it is always there.
    #[cfg(target_os = "linux")]
    Changed,
}

const OPEN: &str = "Open Postrider";
const WRITE: &str = "New message";
const QUIT: &str = "Quit";

/// Says how much, never what: anybody who walks by can read it.
fn describe(unread: u32) -> String {
    match unread {
        0 => say("No unread mail").into(),
        1 => say("1 unread conversation").into(),
        n => fill("{n} unread conversations", &[("n", &n.to_string())]),
    }
}
