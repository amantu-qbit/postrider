//! Time by two clocks, of which one stands still while the computer sleeps.

use std::time::{Duration, Instant, SystemTime};

/// Differences up to this size are only somebody setting the clock.
const TOLERANCE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy)]
pub(crate) struct Moment {
    monotonic: Instant,
    wall: SystemTime,
}

impl Moment {
    pub fn now() -> Self {
        Self {
            monotonic: Instant::now(),
            wall: SystemTime::now(),
        }
    }

    /// How long ago that was, and whether the computer has slept in between.
    pub fn elapsed(&self) -> (Duration, bool) {
        let awake = self.monotonic.elapsed();
        // A clock that was set back says nothing.
        let wall = self.wall.elapsed().unwrap_or(awake);
        (wall.max(awake), wall.saturating_sub(awake) >= TOLERANCE)
    }
}

/// For deadlines. Those of ours are never so far away that a clock could not reach them.
pub(crate) fn after(now: tokio::time::Instant, time: Duration) -> tokio::time::Instant {
    now.checked_add(time).unwrap_or(now)
}

#[cfg(test)]
impl Moment {
    /// So long ago, of which the computer was asleep for the second time.
    pub fn before(ago: Duration, asleep: Duration) -> Self {
        let now = Self::now();
        Self {
            monotonic: now.monotonic.checked_sub(ago - asleep).unwrap(),
            wall: now.wall - ago,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_is_noticed() {
        let s = Duration::from_secs;
        let (ago, slept) = Moment::before(s(100), s(0)).elapsed();
        assert!((s(100)..s(101)).contains(&ago) && !slept);
        assert!(Moment::before(s(100), s(80)).elapsed().1);
        // The clock was set back.
        let later = Moment {
            wall: SystemTime::now() + s(1000),
            ..Moment::now()
        };
        assert!(later.elapsed().0 < s(1) && !later.elapsed().1);
    }
}
