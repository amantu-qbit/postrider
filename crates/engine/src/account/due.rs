//! What an account's worker has been asked to do.

use pr_types::MessageId;
use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};
use tokio::sync::Notify;

/// Collected until the worker looks, so asking twice costs nothing.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Wanted {
    /// The user did something that the server does not know yet.
    pub operations: bool,
    /// The list of mailboxes may have changed.
    pub mailboxes: bool,
    /// Others are kept here than before, one has turned up, or they are to be asked at other intervals.
    pub selection: bool,
    /// Something changed in these scopes.
    pub scopes: BTreeSet<String>,
    /// Something may have changed in these; the server should be asked.
    pub ask: BTreeSet<String>,
    /// The same for all of them.
    pub ask_all: bool,
    /// Do not only ask about the inbox and what is on the screen, but look.
    pub look: bool,
    /// The user looks at this mailbox (`remote_id`).
    pub visit: Option<String>,
    /// Somebody waits for the texts of these messages, but there was no connection.
    pub texts: BTreeSet<MessageId>,
    /// Try now what would otherwise wait for a better moment.
    pub wake: bool,
    /// Another connection of this account has ended. Whether ours still works is not known.
    pub check: bool,
    /// Whether the server announces changes at the moment.
    pub listening: Option<bool>,
    /// More texts are to be kept on this device than before.
    pub window: bool,
    /// The server has said that we ask too often.
    pub limited: bool,
    /// Somebody was refused as if the password were wrong. Whether it is, only a new connection can tell.
    pub doubt: bool,
}

#[derive(Default)]
pub(super) struct Due {
    wanted: Mutex<Wanted>,
    bell: Notify,
}

impl Due {
    pub fn ask(&self, f: impl FnOnce(&mut Wanted)) {
        f(&mut self.wanted.lock().unwrap_or_else(PoisonError::into_inner));
        self.bell.notify_one();
    }
    pub fn take(&self) -> Wanted {
        std::mem::take(&mut self.wanted.lock().unwrap_or_else(PoisonError::into_inner))
    }
    /// Returns at once if something was asked since the last call.
    pub async fn rang(&self) {
        self.bell.notified().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn nothing_that_was_asked_is_forgotten() {
        let due = Due::default();
        due.ask(|w| w.operations = true);
        due.ask(|w| w.scopes.extend(["INBOX".into()]));
        due.rang().await;
        let w = due.take();
        assert!(w.operations && w.scopes.contains("INBOX"));
        assert_eq!(due.take(), Wanted::default());
        due.ask(|w| w.wake = true);
        tokio::time::timeout(std::time::Duration::from_secs(1), due.rang())
            .await
            .unwrap();
    }
}
