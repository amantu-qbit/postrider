//! Sending: undo, schedule, retries, and the copy in Sent.
//!
//! The store holds the messages, and knows for each copy whether somebody may have it. This part decides
//! when something is tried, and what follows from how it went.
//!
//! * [`send`] makes a message of a draft and puts it into the outbox. [`post`] does so with letters of the
//!   program itself.
//! * [`sender`] waits until something is due and hands it to the server, one message at a time for each
//!   account, and [`answers`] is what follows from how it went. [`road`] knows which servers can be reached at
//!   the moment, and when to ask again.
//! * [`filing`] sees to it that there is one copy in Sent, whoever puts it there. [`habits`] knows which servers
//!   do that, and [`own`] sees to it that the copy says to whom the message went.
//! * [`diary`] remembers what outlives the program: since when a message has been failing, what the user was told
//!   about it, and whether somebody has it already.
//! * [`early`] sends a message now that was to go out much later.
//! * [`idle`] is about mail of accounts that are switched off.
//! * [`quit`] sends what can still be sent before the program ends.
//!
//! # Who has a message
//!
//! Either the user, who can take it back, or the server. It changes hands in one transaction of the store,
//! [`next_sending`](pr_store::Store::next_sending). Afterwards nobody can take it back any more, until the
//! server has said that it does not have it. So there is no moment at which both have it, and none at which
//! [`cancel`] would not know.
//!
//! The store shows only this way what is due. So the sender also gets messages that it cannot do anything
//! with, because there is no connection, and gives them back at once. Nobody should be told in that moment
//! that it is too late: whoever moves messages between the two holds the [`desk`](Memory::desk).
//!
//! # What an answer means
//!
//! | The server | The message |
//! | --- | --- |
//! | accepts it | is sent. If it refuses some of the recipients, the user hears of it. |
//! | refuses it for good | has failed. The user decides. |
//! | cannot be reached, or does not let us in | waits, like all others of the account, until it does. |
//! | is busy, or wants to see it again later | waits, longer each time. |
//! | does not say whether it has it | is in doubt, and is never sent again by itself. |

mod answers;
mod copies;
mod diary;
mod early;
mod filing;
mod habits;
mod idle;
mod letters;
mod limits;
mod own;
mod quit;
mod road;
mod send;
mod sender;
#[cfg(test)]
mod tests;

pub(crate) use letters::post;
pub(crate) use quit::finish;
pub(crate) use send::send;

use crate::session::Session;
use crate::writing;
use pr_types::api::{Draft, DraftRef, OutboxItem, OutboxRef, OutboxState};
use pr_types::{
    AccountId, Envelope, Error, ErrorKind, Flags, MessageId, MessageSource, OutboxId, Result,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// Whoever clicks within this time has seen something else than what is there now.
const BLINK: Duration = Duration::from_millis(500);

/// What this part keeps in memory while the data is open.
#[derive(Default)]
pub(crate) struct Memory {
    /// Letters, for tests of the parts that write them.
    #[cfg(test)]
    pub posted: Mutex<Vec<Letter>>,
    /// Held by whoever moves a message between the user and the server.
    desk: tokio::sync::Mutex<()>,
    /// Something may be due.
    bell: Notify,
    /// Something was sent, and its copy has to be filed.
    filing: Notify,
    roads: Mutex<road::Roads>,
    diary: diary::Diary,
    refused: answers::Refused,
    /// Messages that somebody may have, and when that turned out. `None`: before the program was started.
    doubts: Mutex<HashMap<OutboxId, Option<Instant>>>,
    searches: filing::Searches,
    ours: habits::Ours,
    filed: own::Filed,
    limits: limits::Limits,
    presses: send::Presses,
    rest: quit::Rest,
}

/// A message that the program sends without a composer and without an undo period: an answer to an
/// invitation, a read receipt, a request to leave a mailing list, or mail that a rule forwards.
#[derive(Clone)]
pub(crate) struct Letter {
    pub account_id: AccountId,
    /// `mail_from` is empty for receipts, so that nothing ever answers them. Where the server insists on one, it
    /// is the address of the account.
    pub envelope: Envelope,
    /// Complete, and without a Bcc line. By its Message-ID a letter is recognised that is posted again.
    pub message: Arc<dyn MessageSource>,
    /// Whether it belongs into Sent, like something the user has written.
    pub keep: bool,
    /// The message it is about, and the flag to set there once it is sent.
    pub related: Option<(MessageId, Flags)>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// There may be something to do for the server of this account.
fn operations_queued(s: &Session, account: AccountId) {
    if let Ok(a) = s.account(account) {
        a.operations_queued();
    }
}

/// Outgoing mail of the account takes another way from now on, or its mailboxes are somewhere else. What was
/// learned about the old server is wrong for the new one.
pub(crate) async fn forget_server(s: &Session, account: AccountId) -> Result<()> {
    habits::forget(s, account).await?;
    limits::forget(s, account).await
}

/// Sends what is due and files what was sent, for as long as the session lasts.
pub(crate) async fn run(s: Arc<Session>) {
    tokio::join!(sender::run(&s), filing::run(&s));
}

/// `outbox.list`
pub(crate) async fn list(s: &Arc<Session>) -> Result<Vec<OutboxItem>> {
    let mut all = s.store.outbox().await?;
    idle::show(s, &mut all).await?;
    Ok(all)
}

/// `outbox.cancel`
pub(crate) async fn cancel(s: &Arc<Session>, req: OutboxRef) -> Result<Draft> {
    let id = req.outbox_id;
    let me = s.clone();
    let draft = s
        .finish(async move {
            let s = &me;
            let desk = s.outbox.desk.lock().await;
            let (draft, changes) = s.store.cancel_sending(id).await?;
            forget(s, draft.account_id, id).await;
            s.outbox.diary.is_taken_back(s, draft.id).await;
            drop(desk);
            s.tell(changes);
            // The conversation is where it was before.
            operations_queued(s, draft.account_id);
            Ok(draft)
        })
        .await?;
    // With pictures of the attachments. It is not worth an error if they cannot be had.
    let shown = writing::draft_get(s, DraftRef { draft_id: draft.id }).await;
    Ok(shown.unwrap_or(draft))
}

/// `outbox.send_now`
pub(crate) async fn send_now(s: &Arc<Session>, req: OutboxRef) -> Result<()> {
    let id = req.outbox_id;
    let all = s.store.outbox().await?;
    if let Some(item) = all.into_iter().find(|i| i.id == id) {
        send::sender(s, item.account_id).await?;
        if early::is_early(s, &item) {
            return early::send(s, item).await;
        }
        // Another of its copies may be in doubt. The user does not see that before this one is done.
        if item.state == OutboxState::Sending {
            return Ok(());
        }
    }
    let me = s.clone();
    s.finish(async move {
        let s = &me;
        // If the sender is giving it back at this moment, that must not come after this.
        let desk = s.outbox.desk.lock().await;
        let doubt = lock(&s.outbox.doubts).get(&id).copied().flatten();
        if doubt.is_some_and(|since| since.elapsed() < BLINK) {
            return Err(Error::conflict(
                "The connection has just been lost, and this message may have been sent. Look at it again before you send it twice.",
            ));
        }
        let sent = s.store.send_now(id, s.now()).await?;
        let account = sent.item.account_id;
        forget(s, account, id).await;
        lock(&s.outbox.roads).insist(account);
        drop(desk);
        s.tell(sent.changes);
        s.outbox.bell.notify_one();
        Ok(())
    })
    .await
}

/// `outbox.settle`
pub(crate) async fn settle(s: &Arc<Session>, req: OutboxRef) -> Result<()> {
    let id = req.outbox_id;
    let me = s.clone();
    s.finish(async move {
        let s = &me;
        let desk = s.outbox.desk.lock().await;
        let find = |all: Vec<OutboxItem>| all.into_iter().find(|i| i.id == id);
        let before = find(s.store.outbox().await?);
        let changes = s.store.settle_sending(id).await?;
        s.tell(changes.clone());
        if let Some(item) = before {
            // The others may still be on their way. Even if they are refused, the message has not failed.
            match find(changes.outbox).map(|i| i.state) {
                None | Some(OutboxState::Sent) => s.outbox.diary.done(s, id).await,
                Some(OutboxState::Sending) => s.outbox.diary.arrived(s, id).await,
                Some(now) if now != item.state => s.outbox.diary.arrived(s, id).await,
                // There was nothing to settle.
                _ => {}
            }
            forget(s, item.account_id, id).await;
            own::forget(s, id);
            operations_queued(s, item.account_id);
        }
        drop(desk);
        // It counts as sent now, so there should be a copy.
        s.outbox.diary.is_settled(s, id).await;
        s.outbox.filing.notify_one();
        Ok(())
    })
    .await
}

/// The user has decided something about a message, so what we thought of it does not count any more.
async fn forget(s: &Session, account: AccountId, id: OutboxId) {
    lock(&s.outbox.doubts).remove(&id);
    s.outbox.refused.forget(id);
    lock(&s.outbox.roads).forget(account, id);
    s.outbox.diary.forget(s, id).await;
}

/// It is not there any more, because the user has taken it back or removed its account.
fn is_gone(e: &Error) -> bool {
    matches!(e.kind, ErrorKind::NotFound | ErrorKind::Conflict)
}
