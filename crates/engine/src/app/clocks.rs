//! Whether time has passed as it should.
//!
//! There are two clocks. `Instant` counts the time that passes, on Linux and macOS without the time the
//! computer sleeps. The clock of the system says what time it is, and can be set to anything. Whatever
//! waits for a time of day sleeps by the first and is due by the second, so it has to know when they
//! disagree.

use std::time::{Duration, Instant, SystemTime};

/// If the next look comes so much later than it should, the computer was asleep.
const ASLEEP: Duration = Duration::from_secs(30);
/// Nobody notices less than this.
const TOLERATED: Duration = Duration::from_secs(1);

/// What both of them say at one moment.
pub(super) type Moment = (Instant, SystemTime);

pub(super) fn now() -> Moment {
    (Instant::now(), SystemTime::now())
}

pub(super) struct Clocks {
    /// The last look.
    pub seen: Moment,
    /// The last time they were compared and found to disagree. Small deviations since then add up.
    pub agreed: Moment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Passed {
    /// They go on together.
    Evenly,
    /// It is suddenly later than it was, or earlier.
    WithAJump,
    /// The computer was asleep, or nobody else could do anything either.
    Asleep,
}

impl Clocks {
    pub fn new(now: Moment) -> Self {
        Self {
            seen: now,
            agreed: now,
        }
    }

    /// What has happened since the last look, which should have been `every` ago or less.
    pub fn look(&mut self, now: Moment, every: Duration) -> Passed {
        // On Windows both go on during sleep, and the look itself comes late.
        let by_clock = now.1.duration_since(self.seen.1).unwrap_or_default();
        let passed = now.0.saturating_duration_since(self.agreed.0);
        let deviation = match now.1.duration_since(self.agreed.1) {
            Ok(d) => d.abs_diff(passed),
            Err(earlier) => earlier.duration().saturating_add(passed),
        };
        self.seen = now;
        if deviation > TOLERATED {
            self.agreed = now;
        }
        if by_clock > every + ASLEEP {
            Passed::Asleep
        } else if deviation > TOLERATED {
            Passed::WithAJump
        } else {
            Passed::Evenly
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Passed::*;
    use super::*;

    const EVERY: Duration = Duration::from_secs(10);

    /// Milliseconds that pass between two looks, by either clock, and what follows from it.
    fn looks(all: &[(u64, i64, Passed)]) {
        let mut at = now();
        let mut clocks = Clocks::new(at);
        for (n, (passes, clock, expected)) in all.iter().enumerate() {
            at.0 += Duration::from_millis(*passes);
            let by = Duration::from_millis(clock.unsigned_abs());
            at.1 = if *clock < 0 { at.1 - by } else { at.1 + by };
            assert_eq!(
                clocks.look(at, EVERY),
                *expected,
                "look {n}: {passes} ms, {clock} ms by the clock"
            );
        }
    }

    #[test]
    fn a_clock_that_is_set_is_noticed_once_in_both_directions() {
        looks(&[
            (10_000, 10_000, Evenly),
            (10_000, 10_900, Evenly),
            (10_000, 12_000, WithAJump),
            (10_000, 10_000, Evenly),
            (10_000, 7_000, WithAJump),
            (10_000, 10_000, Evenly),
            (3, -3_600_000, WithAJump),
            (10_000, 10_000, Evenly),
        ]);
    }

    #[test]
    fn small_deviations_add_up() {
        looks(&[
            (10_000, 10_400, Evenly),
            (10_000, 10_400, Evenly),
            (10_000, 10_400, WithAJump),
            (10_000, 10_400, Evenly),
            (10_000, 9_600, Evenly),
            (10_000, 9_600, Evenly),
            (10_000, 9_600, Evenly),
            (10_000, 9_600, WithAJump),
        ]);
    }

    #[test]
    fn sleep_is_more_than_a_jump_of_the_clock() {
        looks(&[
            // Linux and macOS, then Windows.
            (10_000, 8 * 3_600_000, Asleep),
            (10_000, 10_000, Evenly),
            (8 * 3_600_000, 8 * 3_600_000, Asleep),
            (10_000, 10_000, Evenly),
            // A nap that no connection notices, and a computer that has too much to do.
            (10_000, 30_000, WithAJump),
            (35_000, 35_000, Evenly),
        ]);
    }
}
