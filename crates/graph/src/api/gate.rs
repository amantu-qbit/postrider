//! How many requests run at a time, and when.
//!
//! `concepts/throttling-limits.md` (Outlook service limits) allows an app four requests at a time
//! per mailbox. Background work gets two of the four places, and none while somebody is waiting for
//! an answer on the screen, so a click finds a free place even during the first sync.
//!
//! When the service asks to slow down, it means the account and not the one request that was
//! refused. So everybody waits here until the time is over, or fails at once if that takes longer
//! than anybody should wait.

use pr_types::{Error, Priority, Result};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::oneshot;
use tokio::time::Instant;

const PLACES: usize = 4;
const BACKGROUND: usize = 2;
/// Whoever would have to wait longer gets an error, so that the engine can do something else and tell
/// the user.
const PATIENCE: Duration = Duration::from_secs(10);
/// `concepts/throttling.md`: without `Retry-After`, back off exponentially.
const FIRST_PAUSE: Duration = Duration::from_secs(1);
const LONGEST_PAUSE: Duration = Duration::from_secs(120);

/// Who asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lane {
    /// The user is waiting for it.
    Interactive,
    Background,
}

impl From<Priority> for Lane {
    fn from(p: Priority) -> Self {
        match p {
            Priority::Interactive => Self::Interactive,
            Priority::Background => Self::Background,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Gate(Mutex<State>);

#[derive(Debug, Default)]
struct State {
    interactive: usize,
    background: usize,
    urgent: VecDeque<oneshot::Sender<Place>>,
    patient: VecDeque<oneshot::Sender<Place>>,
    closed_until: Option<Instant>,
    /// Refusals without a success in between.
    refusals: u32,
}

impl State {
    fn has_place(&self, lane: Lane) -> bool {
        let taken = self.interactive + self.background;
        taken < PLACES
            && match lane {
                Lane::Interactive => true,
                Lane::Background => self.background < BACKGROUND && self.urgent.is_empty(),
            }
    }
    fn count(&mut self, lane: Lane) -> &mut usize {
        match lane {
            Lane::Interactive => &mut self.interactive,
            Lane::Background => &mut self.background,
        }
    }
}

/// The right to run one request, until its answer has been read. Given back when dropped.
#[derive(Debug)]
pub(crate) struct Place {
    gate: Arc<Gate>,
    lane: Lane,
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut state = self.gate.state();
        let count = state.count(self.lane);
        *count = count.saturating_sub(1);
        drop(state);
        self.gate.let_in();
    }
}

impl Gate {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wait for a place. Can be dropped at any time.
    pub async fn enter(self: &Arc<Self>, lane: Lane) -> Result<Place> {
        loop {
            self.opened().await?;
            let waiting = {
                let mut state = self.state();
                let first = match lane {
                    Lane::Interactive => state.urgent.is_empty(),
                    Lane::Background => state.patient.is_empty(),
                };
                if first && state.has_place(lane) {
                    *state.count(lane) += 1;
                    return Ok(Place {
                        gate: self.clone(),
                        lane,
                    });
                }
                // If the receiver is dropped, so is a place that has been sent to it.
                let (tx, rx) = oneshot::channel();
                match lane {
                    Lane::Interactive => state.urgent.push_back(tx),
                    Lane::Background => state.patient.push_back(tx),
                }
                rx
            };
            let place = waiting
                .await
                .map_err(|_| Error::cancelled("The account is being closed"))?;
            if self.remaining().is_none() {
                return Ok(place);
            }
        }
    }

    /// Give free places to those who wait.
    fn let_in(self: &Arc<Self>) {
        loop {
            let (tx, place) = {
                let mut state = self.state();
                // Also those who have given up count as waiting, until they are found here.
                state.urgent.retain(|tx| !tx.is_closed());
                state.patient.retain(|tx| !tx.is_closed());
                let lane = if state.urgent.is_empty() {
                    Lane::Background
                } else {
                    Lane::Interactive
                };
                if !state.has_place(lane) {
                    return;
                }
                let next = match lane {
                    Lane::Interactive => state.urgent.pop_front(),
                    Lane::Background => state.patient.pop_front(),
                };
                let Some(tx) = next else { return };
                *state.count(lane) += 1;
                (
                    tx,
                    Place {
                        gate: self.clone(),
                        lane,
                    },
                )
            };
            // Given up just now: dropping the place continues with the next one.
            if tx.send(place).is_err() {
                return;
            }
        }
    }

    fn remaining(&self) -> Option<Duration> {
        let until = self.state().closed_until?;
        until
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
    }

    async fn opened(&self) -> Result<()> {
        while let Some(wait) = self.remaining() {
            if wait > PATIENCE {
                return Err(
                    Error::rate_limited("Microsoft asks to slow down").with_retry_after(wait)
                );
            }
            tokio::time::sleep(wait).await;
        }
        Ok(())
    }

    /// The service refused a request because there were too many.
    pub fn refused(&self, retry_after: Option<Duration>) {
        let mut state = self.state();
        let doubled = FIRST_PAUSE.saturating_mul(1 << state.refusals.min(10));
        state.refusals = state.refusals.saturating_add(1);
        let pause = retry_after
            .unwrap_or(doubled.min(LONGEST_PAUSE))
            .max(Duration::from_millis(100));
        // `None` cannot happen: `retry_after` is at most a day.
        let until = Instant::now().checked_add(pause);
        state.closed_until = state.closed_until.max(until);
    }

    pub fn accepted(&self) {
        self.state().refusals = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    fn now<F: Future>(f: F) -> Option<F::Output> {
        match pin!(f).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(v) => Some(v),
            Poll::Pending => None,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn background_work_leaves_room() {
        let gate = Arc::new(Gate::default());
        let a = gate.enter(Lane::Background).await.unwrap();
        let _b = gate.enter(Lane::Background).await.unwrap();
        assert!(now(gate.enter(Lane::Background)).is_none());
        let c = gate.enter(Lane::Interactive).await.unwrap();
        let _d = gate.enter(Lane::Interactive).await.unwrap();
        // Four in all, whoever they are.
        let mut urgent = Box::pin(gate.enter(Lane::Interactive));
        let mut patient = Box::pin(gate.enter(Lane::Background));
        assert!(now(patient.as_mut()).is_none());
        assert!(now(urgent.as_mut()).is_none());
        // The place of a background request goes to the one who is waited for.
        drop(a);
        let urgent = now(urgent.as_mut()).expect("a place").unwrap();
        assert!(now(patient.as_mut()).is_none());
        drop(urgent);
        assert!(now(patient.as_mut()).is_some());
        drop(c);
    }

    #[tokio::test(start_paused = true)]
    async fn who_gives_up_loses_nothing_for_others() {
        let gate = Arc::new(Gate::default());
        let held: Vec<_> =
            futures_util::future::join_all((0..4).map(|_| gate.enter(Lane::Interactive))).await;
        let mut given_up: Vec<_> = (0..50)
            .map(|_| Box::pin(gate.enter(Lane::Interactive)))
            .collect();
        for f in &mut given_up {
            assert!(now(f.as_mut()).is_none());
        }
        let mut stays = Box::pin(gate.enter(Lane::Background));
        assert!(now(stays.as_mut()).is_none());
        // Half of them go before a place is free, the others with a place on its way to them.
        given_up.truncate(25);
        drop(held);
        drop(given_up);
        assert!(now(stays.as_mut()).is_some());
        drop(stays);
        let state = gate.state();
        assert_eq!((state.interactive, state.background), (0, 0));
        assert!(state.urgent.is_empty() && state.patient.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn everybody_waits_when_asked_to() {
        let gate = Arc::new(Gate::default());
        let begun = Instant::now();
        gate.refused(Some(Duration::from_secs(5)));
        drop(gate.enter(Lane::Interactive).await.unwrap());
        assert_eq!(begun.elapsed().as_secs(), 5);
        // A shorter pause does not end a longer one.
        gate.refused(Some(Duration::from_secs(300)));
        gate.refused(Some(Duration::from_secs(1)));
        let e = gate.enter(Lane::Background).await.unwrap_err();
        assert_eq!(e.kind, pr_types::ErrorKind::RateLimited);
        assert_eq!(e.retry_after.map(|d| d.as_secs()), Some(300));
    }

    #[tokio::test(start_paused = true)]
    async fn who_waited_for_a_place_also_waits_for_the_pause() {
        let gate = Arc::new(Gate::default());
        let held: Vec<_> =
            futures_util::future::join_all((0..4).map(|_| gate.enter(Lane::Interactive))).await;
        let mut next = Box::pin(gate.enter(Lane::Interactive));
        assert!(now(next.as_mut()).is_none());
        gate.refused(Some(Duration::from_secs(3)));
        let begun = Instant::now();
        drop(held);
        next.await.unwrap();
        assert_eq!(begun.elapsed().as_secs(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn pauses_grow_without_advice() {
        let gate = Arc::new(Gate::default());
        let mut waits = Vec::new();
        for _ in 0..4 {
            let begun = Instant::now();
            gate.refused(None);
            drop(gate.enter(Lane::Background).await.unwrap());
            waits.push(begun.elapsed().as_secs());
        }
        assert_eq!(waits, [1, 2, 4, 8]);
        gate.accepted();
        gate.refused(None);
        assert_eq!(gate.remaining().map(|d| d.as_secs()), Some(1));
    }
}
