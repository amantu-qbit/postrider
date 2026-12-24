//! What happens because time passes: snoozed conversations return, and the store gets done what it has
//! left for later.
//!
//! One task with two halves, because the second can be in the middle of a long step when the first has to
//! be on time.
//!
//! * The *alarm* brings snoozed conversations back. It sleeps until the next one is due, but never longer
//!   than a minute, because not everything that moves the clock says so.
//! * The *chores* are work of the store that nobody waits for. What it has to catch up with (conversations
//!   to be grouped anew, an account whose removal was interrupted) is done at once, step by step. When that
//!   is over, lists hear of it, because a search says until then that something may be missing. Tidying
//!   up takes place a few times a day, in small steps with pauses, while no account has anything to do.
//!   Before the first time, and in the same way, the store is checked if it was not closed properly.
//!
//! When there is nothing to do, all of this wakes up once a minute.

use crate::notify;
use crate::session::Session;
use pr_store::Checkup;
use pr_types::api::{AppEvent, SyncPhase};
use pr_types::{Result, Timestamp};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;
use tokio::time::{Instant, sleep, sleep_until};

const MINUTE: Duration = Duration::from_secs(60);
/// A deadline that has passed while we were looking at it.
const AT_ONCE: Duration = Duration::from_millis(5);

/// Before tidying up for the first time: there is enough to do after the start. It is also the time that
/// always remains for changing one's mind about how much is kept on this device. Whoever has picked the
/// wrong line of a menu would otherwise have to download everything again.
const TIDY_FIRST: Duration = Duration::from_secs(5 * 60);
const TIDY_EVERY: Duration = Duration::from_secs(6 * 60 * 60);
/// One step, and the pause after it.
const TIDY_STEP: Duration = Duration::from_millis(50);
const TIDY_PAUSE: Duration = Duration::from_millis(200);
/// What a check has found is shown up to this many. One mistake can concern every conversation.
const MAX_PROBLEMS: usize = 20;

/// Before trying again after an error of the store. Doubled each time, up to the longest.
const RETRY: Duration = MINUTE;
const RETRY_LONGEST: Duration = Duration::from_secs(60 * 60);

/// What this part keeps in memory while the data is open.
#[derive(Default)]
pub(crate) struct Memory {
    /// The store may have new chores.
    chores: Notify,
    /// What a check of the store has found, in words for a developer.
    problems: Mutex<Vec<String>>,
    /// How many times everything has been tidied up.
    #[cfg(test)]
    tidied: std::sync::atomic::AtomicU32,
    /// How many times somebody has said that there may be chores.
    #[cfg(test)]
    pub called: std::sync::atomic::AtomicU32,
}

impl Memory {
    /// The settings that decide how the store keeps things have changed.
    pub fn settings_changed(&self) {
        #[cfg(test)]
        self.called
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.chores.notify_one();
    }

    /// What was wrong with the data on this device, the first of it. Says nothing about any mail.
    pub fn problems(&self) -> Vec<String> {
        self.problems
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Runs for as long as the session lasts. Deadlines are compared with [`Session::now`], again after
/// each `clock_moved`.
pub(crate) async fn run(s: Arc<Session>) {
    tokio::join!(alarm(&s), chores(&s));
}

// ── The alarm ──

async fn alarm(s: &Arc<Session>) {
    loop {
        // Asked for before looking at the deadlines, or a change in between would go unnoticed.
        let moved = s.clock_moved.notified();
        let rest = ring(s).await.unwrap_or_else(|error| {
            tracing::warn!(%error, "snoozed conversations could not be brought back");
            s.pace(MINUTE)
        });
        tokio::select! {
            () = moved => {}
            () = sleep(rest) => {}
        }
    }
}

/// Bring back whatever is due. Returns how long nothing else has to be done.
async fn ring(s: &Arc<Session>) -> Result<Duration> {
    let mut next = s.store.next_wakeup().await?;
    if next.is_some_and(|at| at <= s.now()) {
        let me = s.clone();
        // To its end: they come back only once, so somebody has to hear of it.
        s.finish(async move { bring_back(&me).await }).await?;
        next = s.store.next_wakeup().await?;
    }
    let longest = s.pace(MINUTE);
    Ok(next.map_or(longest, |at| time_until(s, at).min(longest)))
}

async fn bring_back(s: &Session) -> Result<()> {
    let (woken, changes) = s.store.wake(s.now()).await?;
    s.tell(changes);
    // The servers have to learn that these are unread and in the inbox again.
    for id in woken.iter().map(|w| w.account_id).collect::<BTreeSet<_>>() {
        if let Ok(account) = s.account(id) {
            account.operations_queued();
        }
    }
    notify::snoozes_ended(s, woken);
    Ok(())
}

fn time_until(s: &Session, at: Timestamp) -> Duration {
    // In this order. If a second ends in between, we come too early and look again, rather than late.
    let passed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    remaining(at, s.now(), Duration::from_nanos(passed.into()))
}

/// The clock counts whole seconds. `passed` of the current one are over already.
fn remaining(at: Timestamp, now: Timestamp, passed: Duration) -> Duration {
    let whole = Duration::from_secs(u64::try_from(at.saturating_sub(now)).unwrap_or(0));
    whole.saturating_sub(passed).max(AT_ONCE)
}

// ── The chores ──

/// The times for tidying up are real ones in tests, too. Otherwise whatever is old in them would be gone
/// before they are through.
async fn chores(s: &Arc<Session>) {
    let start = Instant::now();
    // Something may have been interrupted when the program ended.
    let mut catch_up_at = Some(start);
    // Until all of it is done, a search does not find everything and says so.
    let mut was_behind = false;
    let mut patience = RETRY;
    let mut check = s.store.needs_check().then(Checkup::default);
    let mut tidy_at = start + TIDY_FIRST;
    loop {
        tokio::select! {
            // This first, whatever else is due. Otherwise a step could follow a change of mind at once.
            biased;
            () = s.timers.chores.notified() => {
                catch_up_at = Some(Instant::now());
                tidy_at = Instant::now() + TIDY_FIRST;
                continue;
            }
            () = sleep_until(catch_up_at.map_or(tidy_at, |at| at.min(tidy_at))) => {}
        }
        if catch_up_at.is_some_and(|at| at <= Instant::now()) {
            match s.store.catch_up().await {
                Ok(Some(changes)) => {
                    s.tell(changes);
                    (was_behind, patience) = (true, RETRY);
                }
                Ok(None) => {
                    (catch_up_at, patience) = (None, RETRY);
                    if std::mem::take(&mut was_behind) {
                        caught_up(s).await;
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "the store could not catch up");
                    catch_up_at = Some(Instant::now() + s.pace(patience));
                    patience = (patience * 2).min(RETRY_LONGEST);
                }
            }
        } else if let Some(some) = &mut check {
            let rest = examine(s, some).await.unwrap_or_else(|error| {
                tracing::warn!(%error, "the store could not be checked");
                None
            });
            if rest.is_none() {
                // What was wrong with the index for searching has emptied it.
                (check, catch_up_at) = (None, Some(Instant::now()));
            }
            tidy_at = Instant::now() + rest.unwrap_or(TIDY_PAUSE);
        } else {
            let rest = tidy(s).await.unwrap_or_else(|error| {
                tracing::warn!(%error, "the store could not be tidied up");
                RETRY_LONGEST
            });
            tidy_at = Instant::now() + rest;
        }
    }
}

/// Look at a part of the store, unless an account has something better to do. Returns how long to wait for the
/// next one, if there is any.
async fn examine(s: &Session, check: &mut Checkup) -> Result<Option<Duration>> {
    if !is_quiet(s).await? {
        return Ok(Some(MINUTE));
    }
    let Some(found) = s.store.verify_step(check).await? else {
        tracing::info!("the store was checked");
        return Ok(None);
    };
    s.tell(found.changes);
    let mut problems = s
        .timers
        .problems
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let room = MAX_PROBLEMS.saturating_sub(problems.len());
    for problem in found.wrong.into_iter().take(room) {
        tracing::warn!(problem, mended = found.mended, "the store was not in order");
        problems.push(if found.mended {
            format!("{problem} (corrected)")
        } else {
            problem
        });
    }
    Ok(Some(TIDY_PAUSE))
}

/// Now the index has everything that is here.
async fn caught_up(s: &Session) {
    // Those that are switched off can be searched, too.
    let accounts = s.store.accounts().await.unwrap_or_default();
    for account_id in accounts.into_iter().map(|a| a.id) {
        // Whatever else is missing is missing for the same reason as before.
        let error = s.account(account_id).ok().and_then(|a| a.status().error);
        s.send(AppEvent::CoverageChanged { account_id, error });
    }
}

/// A small step, unless an account has something better to do. Returns how long to wait for the next one.
async fn tidy(s: &Session) -> Result<Duration> {
    if !is_quiet(s).await? {
        return Ok(MINUTE);
    }
    let more = s.store.tidy(TIDY_STEP).await?;
    #[cfg(test)]
    if !more {
        s.timers
            .tidied
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    Ok(if more { TIDY_PAUSE } else { TIDY_EVERY })
}

async fn is_quiet(s: &Session) -> Result<bool> {
    for account in s.accounts() {
        // The status does not mention what is over in a moment, but the turn is taken then.
        let at_work = matches!(
            account.status().state,
            SyncPhase::Connecting | SyncPhase::Syncing | SyncPhase::Backfilling
        ) || tokio::time::timeout(Duration::ZERO, account.turn())
            .await
            .is_err();
        // What waits for a connection may do so for weeks. That is no reason not to tidy up.
        if at_work || account.is_online() && s.store.queued_operations(Some(account.id)).await? > 0
        {
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests;
