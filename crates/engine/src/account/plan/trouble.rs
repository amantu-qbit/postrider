//! What does not work, and when to try it again.

use super::Piece;
use crate::account::backoff::{Backoff, Patience, refuses_us};
use pr_types::Error;
use std::time::Duration;
use tokio::time::Instant;

const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;
/// So many lost connections within [`LOSS_COUNTS`] are enough.
const ENOUGH_LOSSES: usize = 5;
const LOSS_COUNTS: Duration = Duration::from_secs(5 * MINUTE);
/// Whoever waits for something that has not worked for so long waits in vain.
const HOPELESS_AFTER: Duration = Duration::from_secs(5 * MINUTE);
/// A server that keeps us waiting before it is given up costs more than one that hangs up. Everything
/// else had to wait, too, so this many times longer.
const LOSS_WEIGHT: u32 = 50;

/// How long a piece rests when only this piece does not work.
pub(super) fn patience(piece: Piece, inbox: bool, error: &Error) -> Patience {
    match piece {
        // This is about the queue as a whole. Single ones have more of it.
        Piece::Operation => Patience::SHORT,
        Piece::Discard => Patience::seconds(HOUR, HOUR, HOUR),
        _ if refuses_us(error.kind) => Patience::SIGN_IN,
        Piece::Mailboxes if error.is_transient() => Patience::seconds(1, MINUTE, 15 * MINUTE),
        Piece::Mailboxes => Patience::seconds(MINUTE, 5 * MINUTE, 15 * MINUTE),
        Piece::Sync(_) if inbox && error.is_transient() => Patience::SHORT,
        // The first time it was probably a coincidence. After that nothing is urgent any more.
        _ if error.is_transient() => Patience::seconds(1, MINUTE, HOUR),
        _ => Patience::STUBBORN,
    }
}

/// One piece of work that has not worked, maybe several times in a row.
#[derive(Debug, Default, Clone)]
pub(super) struct Trouble {
    backoff: Backoff,
    since: Option<Instant>,
    until: Option<Instant>,
    error: Option<Error>,
}

impl Trouble {
    /// Rest until `now` and what the backoff says. Everything waits `hurry` times shorter.
    pub fn add(&mut self, now: Instant, error: Error, patience: Patience, hurry: u32) {
        self.since.get_or_insert(now);
        self.until = Some(now + self.backoff.failed(&error, patience) / hurry);
        self.error = Some(error);
    }
    /// It works.
    pub fn over(&mut self) {
        *self = Self::default();
    }
    /// The next attempt may be made at once, but if it fails, it was not the first one.
    pub fn retry(&mut self) {
        self.until = None;
    }

    /// The first moment from `at` on at which it may be tried.
    pub fn after(&self, at: Instant) -> Instant {
        self.until.map_or(at, |until| until.max(at))
    }
    /// It has failed at least once since it has worked the last time.
    pub fn is_there(&self) -> bool {
        self.backoff.times() > 0
    }
    pub fn times(&self) -> u32 {
        self.backoff.times()
    }
    /// The reason, unless it may have been a coincidence: a connection can be lost at any moment, but
    /// not twice in a row during the same work.
    pub fn lasting(&self) -> Option<&Error> {
        self.error
            .as_ref()
            .filter(|e| self.times() > 1 || !e.is_transient())
    }
    pub fn error(&self) -> Option<&Error> {
        self.error.as_ref()
    }
    /// From then on it has not worked for minutes, unless it works before. An hour without a network in between is no
    /// attempt, so they count, too. After [`Trouble::retry`] there is hope again until the next attempt has failed.
    pub fn hopeless_at(&self, hurry: u32) -> Option<Instant> {
        let enough = if self.error.as_ref().is_some_and(Error::is_transient) {
            3
        } else {
            2
        };
        let is_hopeless = self.until.is_some() && self.times() >= enough;
        self.since
            .filter(|_| is_hopeless)
            .map(|since| since + HOPELESS_AFTER / hurry)
    }
}

/// Connections that were lost because of a single piece of work.
///
/// One mailbox that cannot be read is tried less and less often. A hundred of them would still keep the
/// account busy with nothing else, and signing in all the time. So together they get no more than a
/// share: when they have used it up, whatever has failed before and is not urgent has to wait.
#[derive(Debug, Default)]
pub(super) struct Losses(Vec<Instant>);

impl Losses {
    /// `took`: until it was noticed.
    pub fn add(&mut self, now: Instant, took: Duration, hurry: u32) {
        self.0
            .push(now + LOSS_COUNTS.max(took.saturating_mul(LOSS_WEIGHT)) / hurry);
        self.0.sort_unstable();
        // Those that count longest decide.
        let old = self.0.len().saturating_sub(ENOUGH_LOSSES);
        self.0.drain(..old);
    }
    pub fn forget(&mut self) {
        self.0.clear();
    }
    /// From when on another one can be afforded.
    pub fn after(&self, at: Instant) -> Instant {
        match self.0.first() {
            Some(first) if self.0.len() >= ENOUGH_LOSSES => at.max(*first),
            _ => at,
        }
    }
}
