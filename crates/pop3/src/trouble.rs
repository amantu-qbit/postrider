//! Messages at which the connection breaks.
//!
//! Now and then a server has a message that it cannot read, and it hangs up, falls silent or asks
//! for patience whenever somebody wants to have it. Messages are fetched one after the other, so
//! that all others would wait for this one for ever. After a few attempts it is left out for an
//! hour.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::time::Instant;

/// A bad line breaks at one message or another, but not that often at the same one.
const ENOUGH: u8 = 3;
/// Until the next attempt. A message that is left out is looked for when everything is compared,
/// which happens as often.
pub(crate) const PAUSE: Duration = Duration::from_secs(60 * 60);
/// More are not remembered.
const MAX: usize = 1000;

/// Shared by the sessions of an account.
#[derive(Debug, Default)]
pub(crate) struct Trouble(Mutex<Attempts>);

#[derive(Debug, Default)]
struct Attempts {
    /// How many messages the mailbox had. When there are fewer, the numbers are not the same.
    count: u32,
    /// By the number of the message: how often it was asked for without an answer, and when.
    failed: HashMap<u32, (u8, Instant)>,
}

impl Trouble {
    fn attempts(&self) -> MutexGuard<'_, Attempts> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A session begins with this many messages.
    pub fn begin(&self, count: u32) {
        let mut attempts = self.attempts();
        if count < attempts.count {
            attempts.failed.clear();
        }
        attempts.count = count;
    }

    /// From now on the message is waited for. If nothing is heard any more, not even that somebody
    /// has lost patience, this was one attempt too many.
    pub fn wait_for(&self, number: u32) {
        let failed = &mut self.attempts().failed;
        if failed.len() >= MAX {
            failed.clear();
        }
        let (times, at) = failed.entry(number).or_insert((0, Instant::now()));
        *times = times.saturating_add(1);
        *at = Instant::now();
    }

    /// The server has answered, whatever it said.
    pub fn is_over(&self, number: u32) {
        self.attempts().failed.remove(&number);
    }

    pub fn is_left_out(&self, number: u32) -> bool {
        let attempts = self.attempts();
        let failed = attempts.failed.get(&number);
        failed.is_some_and(|(times, at)| *times >= ENOUGH && at.elapsed() < PAUSE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn three_times_is_enough() {
        let trouble = Trouble::default();
        trouble.begin(10);
        for _ in 0..2 {
            trouble.wait_for(7);
            assert!(!trouble.is_left_out(7));
        }
        trouble.is_over(7);
        for _ in 0..3 {
            assert!(!trouble.is_left_out(7));
            trouble.wait_for(7);
        }
        assert!(trouble.is_left_out(7) && !trouble.is_left_out(8));
        // More messages change nothing.
        trouble.begin(11);
        assert!(trouble.is_left_out(7));
        // One attempt later on.
        tokio::time::advance(PAUSE).await;
        assert!(!trouble.is_left_out(7));
        trouble.wait_for(7);
        assert!(trouble.is_left_out(7));
        // Now it is another message.
        trouble.begin(10);
        assert!(!trouble.is_left_out(7));
    }
}
