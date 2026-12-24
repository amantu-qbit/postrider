//! Work that keeps a processor busy: parsing, rendering, cryptography.

use pr_types::{Error, Result};
use std::cell::Cell;
use std::sync::LazyLock;
use tokio::sync::Semaphore;

/// More at once would hardly be faster, and each of them may hold a large message in memory.
static SLOTS: LazyLock<Semaphore> = LazyLock::new(|| {
    Semaphore::new(std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 4)))
});

thread_local! {
    /// Whether this thread computes something at the moment.
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

/// Ends when it is dropped, also by a panic.
struct Busy;

impl Busy {
    fn begin() -> Self {
        BUSY.set(true);
        Self
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.set(false);
    }
}

/// Run `f` on a thread where it may take its time.
///
/// A panic becomes an [`Internal`](pr_types::ErrorKind::Internal) error: messages are written by
/// strangers, and none of them may take the program down. `f` runs to its end even if the caller has
/// lost interest.
///
/// `f` may wait for something that calls this in its turn: whoever encrypts an answer reads its pictures
/// meanwhile, and some have to be cut out of the original. Such an inner call gets no slot of its own. The outer
/// one does nothing but wait, and if everybody who has a slot waited for another one, nobody would ever get on.
pub(crate) async fn compute<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T> {
    let slot = match BUSY.get() {
        true => None,
        false => Some(
            SLOTS
                .acquire()
                .await
                .map_err(|_| Error::cancelled("The program is about to end"))?,
        ),
    };
    let run = move || {
        let _slot = slot;
        let _busy = Busy::begin();
        f()
    };
    tokio::task::spawn_blocking(run).await.map_err(|e| {
        if e.is_panic() {
            // The panic itself has been printed by its hook, with the place but without content.
            Error::internal("This could not be processed, because of a mistake in Postrider")
        } else {
            Error::cancelled("The program is about to end")
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::ErrorKind;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn a_panic_is_an_error_and_frees_its_slot() {
        for _ in 0..20 {
            let e = compute(|| panic!("on purpose")).await.unwrap_err();
            assert_eq!(e.kind, ErrorKind::Internal);
        }
        assert_eq!(compute(|| 7).await.unwrap(), 7);
    }

    #[tokio::test]
    async fn those_who_wait_for_a_computation_in_theirs_do_not_wait_for_each_other() {
        let mut all = Vec::new();
        for n in 0..20 {
            let runtime = tokio::runtime::Handle::current();
            all.push(tokio::spawn(compute(move || {
                // Until all slots are taken, and everybody else is waiting for one.
                std::thread::sleep(std::time::Duration::from_millis(20));
                runtime.block_on(compute(move || n))
            })));
        }
        for (n, task) in all.into_iter().enumerate() {
            let found = tokio::time::timeout(std::time::Duration::from_secs(30), task).await;
            assert_eq!(
                found
                    .expect("they wait for each other")
                    .unwrap()
                    .unwrap()
                    .unwrap(),
                n
            );
        }
    }

    #[tokio::test]
    async fn whoever_loses_interest_does_not_open_the_door_for_more() {
        let (now, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let mut all = Vec::new();
        for i in 0..40 {
            let (now, most) = (now.clone(), most.clone());
            let job = compute(move || {
                most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(5));
                now.fetch_sub(1, Ordering::SeqCst);
            });
            let task = tokio::spawn(job);
            if i % 2 == 0 {
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
                task.abort();
            }
            all.push(task);
        }
        for t in all {
            let _ = t.await;
        }
        assert!(most.load(Ordering::SeqCst) <= 4, "{most:?}");
    }
}
