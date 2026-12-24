//! What several callers want at the same moment is done once.

use crate::tasks::Tasks;
use pr_types::{Error, Result};
use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::watch as channel;

type Done<V> = channel::Sender<Option<Result<V>>>;
type Jobs<K, V> = Mutex<HashMap<K, Arc<Done<V>>>>;

/// Work under way, by what it is about.
pub(super) struct Shared<K, V> {
    jobs: Arc<Jobs<K, V>>,
}

impl<K, V> Default for Shared<K, V> {
    fn default() -> Self {
        Self {
            jobs: Arc::default(),
        }
    }
}

/// The duty to deliver. However the work ends, whoever waits for it hears of that.
struct Claim<K: Eq + Hash, V> {
    jobs: Arc<Jobs<K, V>>,
    key: K,
    done: Arc<Done<V>>,
}

impl<K: Eq + Hash, V> Drop for Claim<K, V> {
    fn drop(&mut self) {
        self.make_room();
    }
}

impl<K: Eq + Hash, V> Claim<K, V> {
    /// Whoever asks from now on gets a new answer.
    fn make_room(&self) {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        if jobs
            .get(&self.key)
            .is_some_and(|d| Arc::ptr_eq(d, &self.done))
        {
            jobs.remove(&self.key);
        }
    }

    fn deliver(&self, result: Result<V>) {
        // In this order, because whoever hears of a failure may try again at once.
        self.make_room();
        self.done.send_replace(Some(result));
    }

    /// Nobody waits any more, and nobody will.
    fn give_up(&self) -> bool {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        // New ones join while they hold the lock.
        let alone = self.done.receiver_count() == 0;
        if alone {
            jobs.remove(&self.key);
        }
        alone
    }
}

/// Whether work goes on when everybody who asked for it has gone away.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Alone {
    /// Because the result is kept for next time.
    Finish,
    Stop,
}

impl<K, V> Shared<K, V>
where
    K: Eq + Hash + Clone + Send + 'static,
    V: Clone + Send + Sync + 'static,
{
    /// The result of `work`, or of the same that somebody else has begun.
    pub async fn get<F>(&self, tasks: &Tasks, key: K, alone: Alone, work: F) -> Result<V>
    where
        F: Future<Output = Result<V>> + Send + 'static,
    {
        let (mut result, claim) = {
            let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
            match jobs.get(&key) {
                Some(done) => (done.subscribe(), None),
                None => {
                    let (done, result) = channel::channel(None);
                    let done = Arc::new(done);
                    jobs.insert(key.clone(), done.clone());
                    (
                        result,
                        Some(Claim {
                            jobs: self.jobs.clone(),
                            key,
                            done,
                        }),
                    )
                }
            }
        };
        // Outside of the lock: if the end has begun, the claim is dropped right here.
        if let Some(claim) = claim {
            tasks.spawn(async move {
                let mut work = pin!(work);
                loop {
                    tokio::select! {
                        r = &mut work => return claim.deliver(r),
                        () = claim.done.closed(), if alone == Alone::Stop => {
                            if claim.give_up() {
                                return;
                            }
                        }
                    }
                }
            });
        }
        match result.wait_for(Option::is_some).await {
            Ok(r) => r.clone().unwrap_or_else(|| Err(ended())),
            Err(_) => Err(ended()),
        }
    }

    #[cfg(test)]
    pub fn under_way(&self) -> usize {
        self.jobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

fn ended() -> Error {
    Error::cancelled("The program is about to end")
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::ErrorKind;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::sync::Notify;

    #[tokio::test]
    async fn whoever_comes_while_it_runs_gets_the_same_result() {
        let (tasks, shared) = (Tasks::default(), Shared::<u8, usize>::default());
        let (runs, go) = (Arc::new(AtomicUsize::new(0)), Arc::new(Notify::new()));
        let ask = |key: u8| {
            let (runs, go) = (runs.clone(), go.clone());
            shared.get(&tasks, key, Alone::Finish, async move {
                go.notified().await;
                Ok(runs.fetch_add(1, Ordering::SeqCst))
            })
        };
        let (a, b, c, ()) = tokio::join!(ask(1), ask(1), ask(2), async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            go.notify_waiters();
        });
        assert_eq!(a.unwrap(), b.unwrap());
        assert!(c.is_ok());
        assert_eq!(runs.load(Ordering::SeqCst), 2);
        // Nothing is remembered: the next one asks again.
        go.notify_one();
        assert_eq!(ask(1).await.unwrap(), 2);
        assert_eq!(shared.under_way(), 0);
    }

    #[tokio::test]
    async fn work_goes_on_without_an_audience_only_if_its_result_is_kept() {
        let (tasks, shared) = (Tasks::default(), Shared::<u8, ()>::default());
        for (alone, finished) in [(Alone::Finish, 1), (Alone::Stop, 0)] {
            let (done, go) = (Arc::new(AtomicUsize::new(0)), Arc::new(Notify::new()));
            let (d, g) = (done.clone(), go.clone());
            let asked = shared.get(&tasks, 1, alone, async move {
                g.notified().await;
                d.fetch_add(1, Ordering::SeqCst);
                Ok(())
            });
            assert!(
                tokio::time::timeout(Duration::from_millis(20), asked)
                    .await
                    .is_err()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert_eq!(shared.under_way(), finished);
            go.notify_one();
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert_eq!(done.load(Ordering::SeqCst), finished);
            assert_eq!(shared.under_way(), 0);
        }
    }

    #[tokio::test]
    async fn the_end_and_a_panic_are_told_to_those_who_wait() {
        let (tasks, shared) = (Tasks::default(), Shared::<u8, ()>::default());
        let (a, ()) = tokio::join!(
            shared.get(&tasks, 1, Alone::Finish, std::future::pending()),
            async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                tasks.stop().await;
            }
        );
        assert_eq!(a.unwrap_err().kind, ErrorKind::Cancelled);
        // Afterwards nothing begins any more, and nobody waits for ever.
        assert!(
            shared
                .get(&tasks, 2, Alone::Finish, async { Ok(()) })
                .await
                .is_err()
        );
        let tasks = Tasks::default();
        assert!(
            shared
                .get(&tasks, 3, Alone::Stop, async { panic!("on purpose") })
                .await
                .is_err()
        );
        assert_eq!(shared.under_way(), 0);
    }
}
