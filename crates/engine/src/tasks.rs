//! Background work that ends with whatever it belongs to.

use std::future::Future;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

/// What must not stop halfway gets this long to finish. The operating system does not wait longer
/// when the computer is shut down.
const GRACE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct Tasks {
    tracker: TaskTracker,
    stop: CancellationToken,
}

impl Tasks {
    /// Work that may be dropped at any `await` when the end comes.
    pub fn spawn(&self, work: impl Future<Output = ()> + Send + 'static) {
        let stop = self.stop.clone();
        self.tracker.spawn(async move {
            stop.run_until_cancelled(work).await;
        });
    }

    /// Work that must not stop halfway. The end waits for it, within reason.
    pub fn finish(&self, work: impl Future<Output = ()> + Send + 'static) {
        self.tracker.spawn(work);
    }

    pub fn stopping(&self) -> bool {
        self.stop.is_cancelled()
    }
    /// For work that has something to finish when the end comes.
    pub fn end(&self) -> CancellationToken {
        self.stop.clone()
    }

    /// No new work is started from here on; returns when the old has ended.
    pub async fn stop(&self) {
        self.stop.cancel();
        self.tracker.close();
        if tokio::time::timeout(GRACE, self.tracker.wait())
            .await
            .is_err()
        {
            tracing::warn!(left = self.tracker.len(), "some tasks did not end in time");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[tokio::test]
    async fn the_end_waits_for_what_must_be_finished_and_drops_the_rest() {
        let tasks = Tasks::default();
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        tasks.spawn(std::future::pending());
        tasks.finish(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            flag.store(true, Ordering::SeqCst);
        });
        assert!(!tasks.stopping());
        tokio::time::timeout(Duration::from_secs(1), tasks.stop())
            .await
            .unwrap();
        assert!(done.load(Ordering::SeqCst) && tasks.stopping());
    }
}
