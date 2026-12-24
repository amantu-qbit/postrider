//! Time limits that do not depend on what else the machine is doing.

use std::time::{Duration, Instant};

/// How long `f` keeps this thread busy. Where the system does not say, the clock has to do.
pub fn busy(f: impl FnOnce()) -> Duration {
    let start = Instant::now();
    let before = computing();
    f();
    match (before, computing()) {
        (Some(before), Some(after)) => after.saturating_sub(before),
        _ => start.elapsed(),
    }
}

/// Time this thread has spent on a processor.
fn computing() -> Option<Duration> {
    let status = std::fs::read_to_string("/proc/thread-self/schedstat").ok()?;
    Some(Duration::from_nanos(
        status.split(' ').next()?.parse().ok()?,
    ))
}
