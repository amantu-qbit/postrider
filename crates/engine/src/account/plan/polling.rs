//! When the server is asked whether there is anything new, and what that costs it.
//!
//! As long as it announces changes, hardly ever. Otherwise every few minutes, and every few seconds while somebody
//! looks at the window. That is about the inbox and the mailbox on the screen. The others can wait.

use super::{Plan, Scope};
use pr_types::SyncScope;
use std::time::Duration;
use tokio::time::Instant;

/// Where the server announces changes. Announcements get lost, too.
const ASK_ANYWAY: Duration = Duration::from_secs(60 * 60);
/// Where it does not: the inbox and the mailbox on the screen, and the rest.
pub(super) const POLL_INBOX: Duration = Duration::from_secs(2 * 60);
pub(super) const POLL_REST: Duration = Duration::from_secs(10 * 60);
/// The first two while somebody looks at the window. On an open connection it costs some 200 bytes.
pub(super) const POLL_ATTENDED: Duration = Duration::from_secs(20);
/// What is due that soon is asked in the same breath.
const TOGETHER: Duration = Duration::from_secs(30);
/// If there is something to do again within this time, the connection stays open for it. Otherwise asking every two
/// minutes would mean to sign in 720 times a day, and that costs a server far more than a connection on which
/// nothing happens. Here one costs well under 100 KB.
const KEEP_FOR: Duration = Duration::from_secs(5 * 60);

impl Plan {
    /// The server has said that we ask too often. It may have others to look after.
    pub fn ask_less(&mut self) {
        self.asking_is_dear = true;
    }

    /// Whether somebody looks at the window, or has until a moment ago.
    pub fn attend(&mut self, attended: bool) {
        if std::mem::replace(&mut self.attended, attended) || !attended {
            return;
        }
        // They have just come back. If the server was asked long ago, they do not want to wait until it
        // is asked again.
        for i in 0..self.scopes.len() {
            let s = &self.scopes[i];
            if s.scope.rank == 0 || self.is_on_screen(&s.scope) {
                self.ask_in_time(i);
            }
        }
    }

    /// It may have to be asked more often than when the next time was planned.
    pub(super) fn ask_in_time(&mut self, i: usize) {
        let s = &self.scopes[i];
        self.scopes[i].poll_at = s.poll_at.min(self.next_poll(s.asked_at, &s.scope));
    }

    pub(super) fn is_on_screen(&self, s: &SyncScope) -> bool {
        self.screen
            .as_ref()
            .is_some_and(|m| s.mailboxes.contains(m))
    }

    /// Whether the server announces changes at the moment.
    pub(super) fn listens(&mut self, now: Instant, listening: bool) {
        if std::mem::replace(&mut self.listening, listening) == listening {
            return;
        }
        // If from now on nobody tells us, what was planned is too late. The other way round
        // everything is asked once more anyway.
        for i in 0..self.scopes.len() {
            let at = self.next_poll(now, &self.scopes[i].scope);
            self.scopes[i].poll_at = self.scopes[i].poll_at.min(at);
        }
    }

    pub(super) fn next_poll(&self, now: Instant, s: &SyncScope) -> Instant {
        let every = self.poll(s);
        // Whoever looks at another mailbox waits for its mail. It is asked in the same breath as the inbox, if the
        // provider does not mind that one being asked so often.
        let inbox = self
            .scopes
            .first()
            .map(|first| &first.scope)
            .filter(|s| s.rank == 0);
        let every = match inbox.filter(|_| self.is_on_screen(s)) {
            Some(inbox) => every.min(self.poll(inbox).max(if self.attended {
                POLL_ATTENDED
            } else {
                POLL_INBOX
            })),
            None => every,
        };
        self.after(now, every)
    }

    /// How often to ask about a scope for its own sake.
    fn poll(&self, s: &SyncScope) -> Duration {
        let usual = if s.rank == 0 { POLL_INBOX } else { POLL_REST };
        let every = match s.poll {
            // It is this long because the server announces the rest, but it does not.
            Some(d) if self.push && !self.listening => d.min(usual),
            Some(d) => d,
            None if self.listening => ASK_ANYWAY,
            None => usual,
        };
        // If nobody tells us when mail arrives, those who wait for it wait for us. Unless the provider
        // has its reasons to wait longer.
        let is_waited_for = s.rank == 0 && !self.listening && self.attended && every <= POLL_INBOX;
        if is_waited_for && !self.asking_is_dear {
            every.min(POLL_ATTENDED)
        } else {
            every
        }
    }

    /// The scopes to ask about now.
    pub fn to_ask(&self, now: Instant) -> Vec<usize> {
        let soon = self.after(now, TOGETHER);
        let asked = |s: &Scope| {
            s.begun && !s.due && s.stuck.after(now) <= now && (s.ask || s.poll_at <= soon)
        };
        self.scopes
            .iter()
            .enumerate()
            .filter(|(_, s)| asked(s))
            .map(|(i, _)| i)
            .collect()
    }

    /// The answer about `asked` is that `changed` have changed.
    pub fn asked(&mut self, now: Instant, asked: &[usize], changed: &[String]) {
        self.asking_stuck.over();
        for i in asked {
            let Some(s) = self.scopes.get(*i) else {
                continue;
            };
            let at = self.next_poll(now, &s.scope);
            let news = changed.contains(&s.scope.id);
            if let Some(s) = self.scopes.get_mut(*i) {
                (s.ask, s.due, s.asked_at, s.poll_at) = (false, news, now, at);
                s.urgent &= news;
            }
        }
    }

    /// Whether giving the connection back would only mean to sign in again in a moment. A drop box is another matter:
    /// as long as we are signed in, no other device gets in.
    pub fn needs_connection_soon(&self, now: Instant) -> bool {
        let soon = self.after(now, KEEP_FOR);
        self.discard_at.is_none() && self.next_at(now).is_some_and(|at| at <= soon)
    }
}
