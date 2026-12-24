//! Who may use the session.
//!
//! There is at most one, because a server hands the mailbox to one session at a time. Whoever needs
//! it waits for a turn. A download in the background gives it up when somebody is waiting whom the
//! user is waiting for, and the session goes from hand to hand.
//!
//! A session that nobody uses is ended, since the user's other devices cannot get at the mailbox as
//! long as it exists. It only survives for a moment where more work is likely to follow: signing
//! in takes longer than most of the work, and some servers do not like it often.

use crate::{plan::Plan, session::Session};
use pr_types::Priority;
use std::{
    sync::{
        Arc, Weak,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, SystemTime},
};
use tokio::sync::{Mutex, OwnedMutexGuard};

/// How long a session waits for the work that is likely to follow.
const GRACE: Duration = Duration::from_secs(2);
/// The same if the server would not let us in again for some minutes.
const LONG_GRACE: Duration = Duration::from_secs(10);

/// A session with what is known about the mailbox. The numbers in the plan are valid in this
/// session only.
pub(crate) struct Open {
    pub session: Session,
    pub plan: Option<Plan>,
}

#[derive(Default)]
struct Slot {
    /// With the time at which it was left here. The other clock stands still while the computer
    /// sleeps, and nobody would notice that the connection has long been given up.
    open: Option<(Open, SystemTime)>,
    /// Counts the turns, so that a timer notices that somebody has been here in the meantime.
    turn: u64,
}

#[derive(Default)]
pub(crate) struct Line {
    slot: Arc<Mutex<Slot>>,
    urgent: Urgent,
}

/// Counts those who are waiting and whom the user is waiting for.
#[derive(Clone, Default)]
pub(crate) struct Urgent(Arc<AtomicUsize>);

impl Urgent {
    /// Background work should make way.
    pub fn is_waiting(&self) -> bool {
        self.0.load(Ordering::Relaxed) > 0
    }
}

/// The right to use the session. When it is dropped while the session is out, the session is gone,
/// which is what has to happen when somebody loses interest in the middle of a command.
pub(crate) struct Turn {
    slot: OwnedMutexGuard<Slot>,
    line: Weak<Mutex<Slot>>,
    pub urgent: Urgent,
}

struct Waiting<'a>(&'a AtomicUsize);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Line {
    /// Waits for a turn. They come in the order in which they were asked for.
    pub async fn turn(&self, priority: Priority) -> Turn {
        let _waiting = (priority == Priority::Interactive).then(|| {
            let count = &*self.urgent.0;
            count.fetch_add(1, Ordering::Relaxed);
            Waiting(count)
        });
        self.begin(self.slot.clone().lock_owned().await)
    }

    /// A turn if nobody has one.
    pub fn idle(&self) -> Option<Turn> {
        let slot = self.slot.clone().try_lock_owned().ok()?;
        Some(self.begin(slot))
    }

    fn begin(&self, mut slot: OwnedMutexGuard<Slot>) -> Turn {
        slot.turn = slot.turn.wrapping_add(1);
        Turn {
            slot,
            line: Arc::downgrade(&self.slot),
            urgent: self.urgent.clone(),
        }
    }
}

impl Turn {
    /// The session that the previous turn has left, if the server has not ended it.
    pub async fn take(&mut self) -> Option<Open> {
        let (mut open, since) = self.slot.open.take()?;
        let is_fresh = since.elapsed().is_ok_and(|time| time < 2 * LONG_GRACE);
        (is_fresh && open.session.is_alive().await).then_some(open)
    }

    /// Leaves the session to the next turn. If there is none soon, the session ends.
    pub fn keep(mut self, open: Open) {
        let grace = match open.session.caps.login_delay {
            Some(_) => LONG_GRACE,
            None => GRACE,
        };
        self.slot.open = Some((open, SystemTime::now()));
        let (turn, line) = (self.slot.turn, self.line.clone());
        drop(self);
        tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            let Some(line) = line.upgrade() else { return };
            let mut slot = line.lock().await;
            if slot.turn == turn
                && let Some((open, _)) = slot.open.take()
            {
                open.session.quit().await;
            }
        });
    }

    /// The work is done. Does not wait for the end of the session, but the next turn begins only
    /// then, because a new session would find the mailbox locked.
    pub fn finish(self, open: Open) {
        if self.urgent.is_waiting() {
            return self.keep(open);
        }
        tokio::spawn(async move {
            open.session.quit().await;
            drop(self);
        });
    }
}
