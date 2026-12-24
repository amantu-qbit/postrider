//! The end of the program: what can still go out does.

use super::{list, sender};
use crate::session::Session;
use pr_types::Result;
use pr_types::api::{OutboxItem, OutboxState};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{Instant, timeout_at};

/// Tells when the sender has nothing left that it could do at the moment.
#[derive(Default)]
pub(super) struct Rest {
    asked: AtomicU64,
    reached: watch::Sender<u64>,
}

/// Number of a question. What was there when it was asked has been seen to when it is answered.
pub(super) type Ticket = u64;

impl Rest {
    pub fn ask(&self) -> Ticket {
        self.asked.fetch_add(1, Ordering::SeqCst) + 1
    }
    /// Everything that was asked until now.
    pub fn ticket(&self) -> Ticket {
        self.asked.load(Ordering::SeqCst)
    }
    pub fn reached(&self, ticket: Ticket) {
        self.reached.send_replace(ticket);
    }
    async fn wait(&self, ticket: Ticket) {
        // Fails only without a sender, and that is in here.
        let _ = self.reached.subscribe().wait_for(|r| *r >= ticket).await;
    }
}

/// Before the program ends: end undo periods, send what is due for at most `wait`, and return what is
/// still unsent. What is scheduled for later is not part of it.
pub(crate) async fn finish(s: &Arc<Session>, wait: Duration) -> Result<Vec<OutboxItem>> {
    let end = Instant::now() + wait;
    loop {
        // Somebody may have pressed Send a moment ago.
        let waits = timeout_at(end, s.outbox.presses.over()).await;
        s.store.end_undo_periods(s.now()).await?;
        let ticket = sender::hurry(s);
        let rests = timeout_at(end, s.outbox.rest.wait(ticket)).await;
        if waits.is_err() || rests.is_err() || s.outbox.presses.none() {
            break;
        }
    }
    let now = s.now();
    let mut left = list(s).await?;
    left.retain(|i| match i.state {
        OutboxState::Scheduled => i.send_at <= now,
        OutboxState::Sent | OutboxState::Cancelled => false,
        _ => true,
    });
    Ok(left)
}
