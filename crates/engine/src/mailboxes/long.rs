//! Work with files that can take hours: there is one of a kind at a time, everybody can see how far it is and stop
//! it, and it waits for a connection that is lost.

use super::Memory;
use crate::account::Account;
use crate::session::Session;
use pr_types::api::{AppEvent, Waits};
use pr_types::{AccountId, Error, ErrorKind, Result, Timestamp};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// Between two events that say how far it is.
const TELL_EVERY: Duration = Duration::from_millis(250);
/// How often the same thing is tried if the connection breaks, or the server is busy.
const ATTEMPTS: u32 = 5;
const PAUSE: Duration = Duration::from_secs(2);
/// Some servers take so much mail in an hour and no more. One that wants to be left alone for longer than this
/// has had enough for the day, and nobody keeps a computer running for that.
const LONGEST_PAUSE: Duration = Duration::from_secs(2 * 60 * 60);
/// Whoever looks at it would think that it hangs.
const WORTH_SAYING: Duration = Duration::from_secs(4);
const LOOK_AT_THE_CLOCK: Duration = Duration::from_secs(60);
/// How long to wait for a connection that was there before …
const RECONNECTED_WITHIN: Duration = Duration::from_secs(10 * 60);
/// … and for the first one, while the user looks at it.
const CONNECTED_WITHIN: Duration = Duration::from_secs(20);

/// There can only be one of a kind at a time.
#[derive(Default)]
pub(crate) struct Slot(Mutex<Option<Running>>);

#[derive(Clone, Default)]
struct Running {
    stop: CancellationToken,
    /// Everything that is not complete has been removed.
    ended: CancellationToken,
}

impl Slot {
    fn lock(&self) -> MutexGuard<'_, Option<Running>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns when nothing of it is left.
    pub async fn stop(&self) {
        let running = self.lock().clone();
        if let Some(r) = running {
            r.stop.cancel();
            r.ended.cancelled().await;
        }
    }
}

/// As long as this exists, no other can begin.
struct Taken {
    s: Arc<Session>,
    of: fn(&Memory) -> &Slot,
    running: Running,
}

impl Drop for Taken {
    fn drop(&mut self) {
        *(self.of)(&self.s.mailboxes).lock() = None;
        self.running.ended.cancel();
    }
}

/// Run this to its end, unless somebody stops it or nobody waits for the answer any more. `None` if it was stopped.
/// `busy` is the answer if there is another one already.
pub(super) async fn run<T, F>(
    s: &Arc<Session>,
    of: fn(&Memory) -> &Slot,
    busy: &str,
    work: impl FnOnce(CancellationToken) -> F,
) -> Result<Option<T>>
where
    T: Send + 'static,
    F: Future<Output = Result<T>> + Send + 'static,
{
    let running = Running::default();
    {
        let mut slot = of(&s.mailboxes).lock();
        if slot.is_some() {
            return Err(Error::conflict(busy));
        }
        *slot = Some(running.clone());
    }
    let stop = running.stop.clone();
    let taken = Taken {
        s: s.clone(),
        of,
        running,
    };
    // Whoever does not wait for the answer any more does not want it either.
    let _given_up = stop.clone().drop_guard();
    let (tell, told) = oneshot::channel();
    let work = work(stop.clone());
    s.tasks.spawn(async move {
        let taken = taken;
        let result = stop.run_until_cancelled(work).await;
        // Whoever hears of the end can begin the next one at once.
        drop(taken);
        if let Some(result) = result {
            let _ = tell.send(result);
        }
    });
    told.await.map_or(Ok(None), |result| result.map(Some))
}

/// The server of an account, for as long as something takes.
pub(super) struct Server {
    s: Arc<Session>,
    account: AccountId,
    /// It has answered at least once.
    answered: bool,
    /// Why it is needed, as the beginning of a sentence.
    why: &'static str,
}

impl Server {
    pub fn new(s: &Arc<Session>, account: AccountId, why: &'static str) -> Self {
        Self {
            s: s.clone(),
            account,
            answered: false,
            why,
        }
    }

    pub fn answered(&mut self, a: &Account) {
        // Its connection is to be given back one day.
        a.heard(None);
        self.answered = true;
    }

    /// The account, as soon as it has a connection.
    pub async fn connected(&self, progress: &mut Progress) -> Result<Arc<Account>> {
        let start = Instant::now();
        let patience = if self.answered {
            RECONNECTED_WITHIN
        } else {
            CONNECTED_WITHIN
        };
        loop {
            // After its settings have changed, the account is another one.
            if let Ok(a) = self.s.account(self.account) {
                if a.is_online() {
                    return Ok(a);
                }
                if let Some(e) = a.status().error.filter(|e| e.kind.needs_user()) {
                    return Err(Error {
                        detail: e.detail,
                        ..Error::new(e.kind, e.message)
                    });
                }
            }
            if !self.s.store.account(self.account).await?.enabled {
                return Err(Error::network(format!(
                    "{}, and the account is switched off",
                    self.why
                )));
            }
            if start.elapsed() >= self.s.pace(patience) {
                return Err(Error::network(if self.answered {
                    "The connection was lost and has not come back".to_owned()
                } else {
                    format!("{}, and the mail server cannot be reached", self.why)
                }));
            }
            if start.elapsed() >= self.s.pace(WORTH_SAYING) {
                progress.stands(Error::network("The mail server cannot be reached"), None);
            }
            tokio::time::sleep(self.s.pace(Duration::from_secs(1))).await;
        }
    }

    /// Wait until it is time for the next attempt. Returns the error if there is no point in one.
    pub async fn again(
        &self,
        progress: &mut Progress,
        a: &Account,
        tries: &mut u32,
        e: Error,
    ) -> Result<()> {
        a.heard(Some(&e));
        *tries += 1;
        // Its connections are closed when the settings of an account change.
        let may_pass = e.is_transient() || e.kind == ErrorKind::Cancelled;
        // What the server says about it is better than any guess, and trying before that is no use.
        let asked = e.retry_after;
        if !may_pass || *tries >= ATTEMPTS || asked.is_some_and(|d| d > LONGEST_PAUSE) {
            return Err(e);
        }
        let pause = asked.unwrap_or(PAUSE.saturating_mul(1 << (*tries).min(8)));
        let until = self
            .s
            .now()
            .saturating_add(Timestamp::try_from(pause.as_secs()).unwrap_or(0));
        if pause >= WORTH_SAYING {
            progress.stands(e, asked.map(|_| until));
        }
        // A computer that was asleep has waited as well, and only the clock on the wall knows that.
        let start = Instant::now();
        while self.s.now() <= until {
            let left = self.s.pace(pause).saturating_sub(start.elapsed());
            if left.is_zero() {
                break;
            }
            tokio::time::sleep(left.min(self.s.pace(LOOK_AT_THE_CLOCK))).await;
        }
        Ok(())
    }
}

/// How far it is.
pub(super) struct Progress {
    s: Arc<Session>,
    event: fn(u32, u32, Option<Waits>) -> AppEvent,
    pub done: u32,
    pub total: u32,
    waits: Option<Waits>,
    told: Option<Instant>,
}

impl Progress {
    /// `event` tells `done` and `total`, and why nothing moves.
    pub fn new(s: &Arc<Session>, event: fn(u32, u32, Option<Waits>) -> AppEvent) -> Self {
        Self {
            s: s.clone(),
            event,
            done: 0,
            total: 0,
            waits: None,
            told: None,
        }
    }

    /// More of them than were counted before.
    pub fn expect(&mut self, more: usize) {
        self.total = self
            .total
            .saturating_add(u32::try_from(more).unwrap_or(u32::MAX));
    }

    /// One more has been dealt with.
    pub fn one(&mut self) {
        self.done = self.done.saturating_add(1);
        self.total = self.total.max(self.done);
        self.moves();
        if self
            .told
            .is_none_or(|t| t.elapsed() >= self.s.pace(TELL_EVERY))
        {
            self.tell();
        }
    }

    /// Nothing moves for this reason, and it goes on at this time, if somebody knows it.
    fn stands(&mut self, why: Error, until: Option<Timestamp>) {
        let waits = Some(Waits {
            why: why.into(),
            until,
        });
        if self.waits != waits {
            self.waits = waits;
            self.tell();
        }
    }

    /// The server is there again.
    pub fn moves(&mut self) {
        if self.waits.take().is_some() {
            self.tell();
        }
    }

    pub fn tell(&mut self) {
        self.told = Some(Instant::now());
        self.s
            .send((self.event)(self.done, self.total, self.waits.clone()));
    }
}
