//! What happens to the computer: it wakes up, the network comes back, the screen is locked, the session
//! ends.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use linux::watch;
#[cfg(target_os = "macos")]
pub use macos::watch;
#[cfg(windows)]
pub use windows::watch;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Connections that were open are probably dead, and mail may be waiting.
    Awake,
    /// The screen is locked: the user has left. Windows does not tell us.
    #[cfg_attr(
        windows,
        expect(dead_code, reason = "it would need a window that listens")
    )]
    Away,
    /// Leave now, without questions.
    End,
}

/// The polite signals. The second one ends the program at once, for a user who has pressed Ctrl+C
/// twice because the first took too long.
#[cfg(unix)]
async fn signals(tell: impl Fn(Event)) {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut term), Ok(mut int), Ok(mut hup)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
        signal(SignalKind::hangup()),
    ) else {
        return;
    };
    let mut asked = false;
    loop {
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
            _ = hup.recv() => {}
        }
        if asked {
            std::process::exit(1);
        }
        asked = true;
        tell(Event::End);
    }
}
