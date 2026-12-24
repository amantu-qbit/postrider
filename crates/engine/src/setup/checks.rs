//! Checks that the user can give up: a search for settings, or the trial of an account.

use pr_types::{Error, Result};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use tokio_util::sync::CancellationToken;

/// The ones that are running.
#[derive(Default)]
pub(super) struct Running {
    all: Mutex<Vec<(u64, CancellationToken)>>,
    next: AtomicU64,
}

/// One of them. It has ended when this is dropped.
pub(super) struct Check<'a> {
    running: &'a Running,
    id: u64,
    given_up: CancellationToken,
}

fn cancelled() -> Error {
    Error::cancelled("This was cancelled")
}

impl Running {
    pub fn begin(&self) -> Check<'_> {
        let (id, given_up) = (
            self.next.fetch_add(1, Ordering::Relaxed),
            CancellationToken::new(),
        );
        self.all
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((id, given_up.clone()));
        Check {
            running: self,
            id,
            given_up,
        }
    }

    /// Give up everything that has not come to its end.
    pub fn cancel(&self) {
        for (_, check) in self
            .all
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            check.cancel();
        }
    }
}

impl Check<'_> {
    /// Do this unless the user gives up: then it is dropped where it is.
    pub async fn run<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        self.given_up
            .run_until_cancelled(work)
            .await
            .unwrap_or_else(|| Err(cancelled()))
    }

    /// The check is over and its result will be stored. Now it is either too late to give up, or it was
    /// given up already and this fails. There is nothing in between.
    pub fn passed(self) -> Result<()> {
        let given_up = {
            let mut all = self
                .running
                .all
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            all.retain(|(id, _)| *id != self.id);
            self.given_up.is_cancelled()
        };
        if given_up { Err(cancelled()) } else { Ok(()) }
    }
}

impl Drop for Check<'_> {
    fn drop(&mut self) {
        self.running
            .all
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(id, _)| *id != self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::ErrorKind;

    #[tokio::test]
    async fn giving_up_ends_all_that_run_and_none_that_come_later() {
        let running = Running::default();
        let wait = async || {
            let check = running.begin();
            check
                .run(std::future::pending::<Result<()>>())
                .await
                .unwrap_err()
                .kind
        };
        let (a, b, ()) = tokio::join!(wait(), wait(), async { running.cancel() });
        assert_eq!([a, b], [ErrorKind::Cancelled; 2]);
        running.begin().run(async { Ok(()) }).await.unwrap();
        assert!(running.all.lock().unwrap().is_empty());
    }

    #[test]
    fn it_is_too_late_once_the_check_has_passed() {
        let running = Running::default();
        let (early, late) = (running.begin(), running.begin());
        late.passed().unwrap();
        running.cancel();
        assert_eq!(early.passed().unwrap_err().kind, ErrorKind::Cancelled);
    }
}
