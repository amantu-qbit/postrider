//! Points in time on two clocks.
//!
//! The clock for durations stands still while the computer sleeps, on Linux and on macOS. To it, a
//! connection from last evening was used a minute ago. The clock on the wall goes on, but somebody
//! may set it.

use std::time::{Duration, Instant, SystemTime};

/// Clocks may drift apart this far before it means anything.
const TOLERANCE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy)]
pub(crate) struct Moment {
    awake: Instant,
    wall: SystemTime,
}

impl Moment {
    pub fn now() -> Self {
        Self {
            awake: Instant::now(),
            wall: SystemTime::now(),
        }
    }

    /// How long ago that was, by the clock that says more. One that was set back says nothing.
    pub fn elapsed(&self) -> Duration {
        self.wall
            .elapsed()
            .unwrap_or_default()
            .max(self.awake.elapsed())
    }

    /// Whether the computer has slept since. To set the clock forward looks the same.
    pub fn has_slept(&self) -> bool {
        self.elapsed().saturating_sub(self.awake.elapsed()) >= TOLERANCE
    }
}

/// Returns after the computer has slept.
pub(crate) async fn sleep_of_the_computer() {
    const LOOK: Duration = Duration::from_secs(10);
    loop {
        let before = Moment::now();
        tokio::time::sleep(LOOK).await;
        if before.has_slept() {
            return;
        }
    }
}

#[cfg(test)]
impl Moment {
    /// As if the computer had slept for so long just now.
    pub fn after_sleep(self, asleep: Duration) -> Self {
        Self {
            wall: self.wall - asleep,
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep_counts_and_a_wrong_clock_does_not() {
        let s = Duration::from_secs;
        let now = Moment::now();
        assert!(now.elapsed() < s(5) && !now.has_slept());
        let hour = now.after_sleep(s(3600));
        assert!(hour.elapsed() >= s(3600) && hour.has_slept());
        let blink = now.after_sleep(s(5));
        assert!(blink.elapsed() >= s(5) && !blink.has_slept());
        // The clock was set back by an hour.
        let ahead = Moment {
            wall: now.wall + s(3600),
            ..now
        };
        assert!(ahead.elapsed() < s(5) && !ahead.has_slept());
    }
}
