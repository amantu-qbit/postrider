//! What the user did, on its way to the server: what can be tried now, and what rests.
//!
//! A change that does not work must not hold up the others. It rests, longer each time, and whatever has not failed
//! before goes first. Only if several fail in a row at their first attempt is it probably not about them: the server
//! does not want to change anything at the moment. Then the whole queue pauses, longer each time, and goes by age
//! again: what has been tried most often is the first about which something can be said.

use super::Plan;
use super::trouble::{Losses, Trouble};
use crate::account::backoff::Patience;
use pr_types::Error;
use std::collections::HashSet;
use tokio::time::Instant;

/// Within a few minutes it has to be clear what becomes of a change, because the user sees it as done.
const PATIENCE: Patience = Patience::seconds(1, 20, 5 * 60);
/// So many failures in a row at the first attempt are no coincidence.
const NOTHING_WORKS: u32 = 3;
/// If more have failed, the first ones count as new again.
const REMEMBERED: usize = 10_000;

#[derive(Debug)]
pub(super) struct Operations {
    /// The queue may have something that can be sent, apart from what has failed before.
    open: bool,
    /// Several have failed in a row at their first attempt.
    pub(super) stuck: Trouble,
    failed: Vec<Failed>,
    /// Then it makes sense to look at the queue again, although nothing new is in there.
    look_at: Option<Instant>,
}

/// Operations that have failed together.
#[derive(Debug)]
struct Failed {
    /// Numbers of the queue. Some of them may be done or taken back meanwhile.
    ids: Vec<i64>,
    /// So many were tried at once.
    size: usize,
    trouble: Trouble,
    /// It was to be tried again, but first something else has to happen, such as a sync.
    waits: bool,
}

impl Failed {
    fn rests(&self, now: Instant, losses: &Losses) -> bool {
        losses.after(self.trouble.after(now)) > now
    }
}

impl Operations {
    pub fn new() -> Self {
        Self {
            open: true,
            stuck: Trouble::default(),
            failed: Vec::new(),
            look_at: None,
        }
    }

    /// There may be something new to send, or what was missing for it is there.
    pub fn open(&mut self) {
        self.open = true;
    }

    /// When to try the next one. What has failed before waits until another lost connection can be afforded.
    pub fn next_at(&self, now: Instant, losses: &Losses) -> Option<Instant> {
        let again = self
            .failed
            .iter()
            .filter(|f| !f.waits)
            .map(|f| losses.after(f.trouble.after(now)));
        let look = self.look_at.map(|at| at.max(now));
        let at = self
            .open
            .then_some(now)
            .into_iter()
            .chain(look)
            .chain(again)
            .min()?;
        Some(self.stuck.after(at))
    }

    /// The reason for a pause may be gone.
    pub fn retry(&mut self) {
        self.stuck.retry();
        for f in &mut self.failed {
            f.trouble.retry();
            f.waits = false;
        }
    }

    /// Forget these. Returns which of them have failed before, how many were tried together then, and the trouble.
    fn take(&mut self, ids: &[i64]) -> Option<(HashSet<i64>, usize, Trouble)> {
        let ids: HashSet<i64> = ids.iter().copied().collect();
        let (mut taken, mut past) = (HashSet::new(), None::<(usize, Trouble)>);
        for f in &mut self.failed {
            let (of_these, left): (Vec<i64>, Vec<i64>) =
                f.ids.iter().partition(|id| ids.contains(*id));
            if !of_these.is_empty()
                && past
                    .as_ref()
                    .is_none_or(|(_, t)| t.times() < f.trouble.times())
            {
                past = Some((f.size, f.trouble.clone()));
            }
            taken.extend(of_these);
            f.ids = left;
        }
        self.failed.retain(|f| !f.ids.is_empty());
        past.map(|(size, trouble)| (taken, size, trouble))
    }
}

impl Plan {
    /// The next operation is the first one without these, or if there is none, without the next of these.
    pub fn left_out(&self, now: Instant) -> Vec<Vec<i64>> {
        let failed = || self.operations.failed.iter();
        let ids = |f: &Failed| f.ids.clone();
        let resting: Vec<i64> = failed()
            .filter(|f| f.rests(now, &self.losses))
            .flat_map(ids)
            .collect();
        let all: Vec<i64> = failed().flat_map(ids).collect();
        if all.len() == resting.len() || self.operations.stuck.times() >= NOTHING_WORKS {
            return vec![resting];
        }
        vec![all, resting]
    }

    /// Whether at least one of these has failed before.
    pub fn have_failed(&self, ids: &[i64]) -> bool {
        self.operations
            .failed
            .iter()
            .any(|f| f.ids.iter().any(|id| ids.contains(id)))
    }

    /// These have failed together and are to be tried again. Returns how often in a row that has happened, to them
    /// or to one after the other. `some_worked`: others that were tried with them.
    pub fn operations_failed(
        &mut self,
        now: Instant,
        ids: Vec<i64>,
        error: &Error,
        some_worked: bool,
    ) -> u32 {
        let known = self.operations.take(&ids);
        let is_new = known.is_none();
        let (which, past) = known.map_or_else(Default::default, |(which, size, t)| {
            (which, Some((size, t)))
        });
        let (old, new): (Vec<i64>, Vec<i64>) = ids.into_iter().partition(|id| which.contains(id));
        let mut times = 0;
        // Something of the same kind may have come while the next attempt was prepared, and was tried with them. It
        // is not to blame for their past, and must not share their future.
        for (ids, past) in [(old, past), (new, None)] {
            let size = ids.len();
            if size == 0 {
                continue;
            }
            // If there were more of them the last time, the search for the one that does not work is getting somewhere.
            let mut trouble = past
                .filter(|(before, _)| *before <= size)
                .map(|(_, t)| t)
                .unwrap_or_default();
            trouble.add(now, error.clone(), PATIENCE, self.hurry);
            times = times.max(trouble.times());
            self.operations.failed.push(Failed {
                ids,
                size,
                trouble,
                waits: false,
            });
        }
        let mut all: usize = self.operations.failed.iter().map(|f| f.ids.len()).sum();
        while all > REMEMBERED && self.operations.failed.len() > 1 {
            all -= self.operations.failed.remove(0).ids.len();
        }
        if some_worked {
            self.operations.stuck.over();
            self.operations.open();
        }
        if !is_new {
            return times.max(2);
        }
        self.operations
            .stuck
            .add(now, error.clone(), Patience::SHORT, self.hurry);
        self.operations.stuck.times()
    }

    /// The server has given a clear answer about these, whatever it was. The next change of the same message was
    /// waiting for that, and may have been looked for in vain while they rested.
    pub fn operations_over(&mut self, ids: &[i64]) {
        self.operations.take(ids);
        self.operations.stuck.over();
        self.operations.open();
    }

    /// Nothing can be sent now, apart from what rests. The scopes of these mailboxes (`remote_id`) may change that.
    /// `now`: the time of [`Plan::left_out`]. A pause that has ended since is over, and nobody was asked about it.
    pub fn operations_wait_for(&mut self, now: Instant, mailboxes: &[String]) {
        self.operations.open = false;
        // Then those that wait for a mailbox which does not work have waited long enough.
        let troubles = self.scopes.iter().flat_map(|s| [&s.stuck, &s.older_stuck]);
        let hopeless = troubles.filter_map(|t| t.hopeless_at(self.hurry));
        self.operations.look_at = hopeless.filter(|at| *at > now).min();
        if mailboxes.is_empty()
            && !self
                .operations
                .failed
                .iter()
                .any(|f| f.rests(now, &self.losses))
        {
            // They are not in the queue any more.
            self.operations.failed.clear();
        }
        for f in &mut self.operations.failed {
            f.waits |= !f.rests(now, &self.losses);
        }
        for s in &mut self.scopes {
            if s.scope.mailboxes.iter().any(|m| mailboxes.contains(m)) {
                (s.due, s.urgent) = (true, true);
            }
        }
    }

    /// Any sync can bring the address that a change has been waiting for, or the certainty that a message is still
    /// where it was.
    pub fn may_send(&mut self) {
        self.operations.open();
    }
    /// The same at a later moment, unless [`Plan::operations_wait_for`] is called before.
    pub fn may_send_at(&mut self, at: Instant) {
        let look = &mut self.operations.look_at;
        *look = Some(look.map_or(at, |l| l.min(at)));
    }
}
