//! A connection that stays open for a moment.
//!
//! Messages come in groups: with encryption every Bcc recipient gets a copy of their own, and an
//! outbox that has been waiting for the network has more than one message in it. Signing in for
//! each of them is slow, and some providers block accounts that sign in too often.

use crate::session::Session;
use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

/// Long enough for the next message of a group. Short, because an open connection keeps the
/// network of a laptop awake.
const KEEP: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(crate) struct Kept(Arc<Mutex<Slot>>);

#[derive(Default)]
struct Slot {
    session: Option<Session>,
    /// Counts what has been put here, so that a timer does not close somebody else's connection.
    turn: u64,
}

impl Kept {
    pub fn take(&self) -> Option<Session> {
        lock(&self.0).session.take()
    }

    /// Keeps the session until it is taken, or closes it after a while.
    pub fn put(&self, session: Session) {
        let (previous, turn) = {
            let mut slot = lock(&self.0);
            slot.turn = slot.turn.wrapping_add(1);
            (slot.session.replace(session), slot.turn)
        };
        // Does not keep the slot alive: when the submitter is gone, so is the connection.
        let slot = Arc::downgrade(&self.0);
        tokio::spawn(async move {
            if let Some(previous) = previous {
                previous.quit().await;
            }
            tokio::time::sleep(KEEP).await;
            let expired = slot.upgrade().and_then(|slot| {
                let mut slot = lock(&slot);
                (slot.turn == turn).then(|| slot.session.take()).flatten()
            });
            if let Some(session) = expired {
                session.quit().await;
            }
        });
    }
}

/// Nothing can go wrong half-way while the lock is held.
fn lock(slot: &Mutex<Slot>) -> MutexGuard<'_, Slot> {
    slot.lock().unwrap_or_else(PoisonError::into_inner)
}
