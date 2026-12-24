//! What follows from how it went with a message, or with one of its copies.

use super::own::{self, Own};
use super::road::{Next, Now, is_refused};
use super::{diary, filing, is_gone, lock, operations_queued};
use crate::account::Account;
use crate::session::Session;
use pr_store::{Sending, Sent};
use pr_types::api::{OutboxItem, OutboxState};
use pr_types::{
    Address, Error, ErrorKind, OutboxId, RejectedRecipient, Result, SubmitReceipt, Timestamp,
};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::MutexGuard;

/// A message that waits for the connection is made due as soon as that is back. If that should be missed
/// for whatever reason, it is looked at again after this many seconds.
const AT_THE_LATEST: Timestamp = 3600;
/// After one copy was refused for good, the others have so long to arrive before the message has failed.
pub(super) const OTHERS: Duration = Duration::from_secs(20);
/// Between attempts to store an answer. The last one is repeated.
const PAUSES: [Duration; 4] = [
    Duration::from_millis(200),
    Duration::from_secs(2),
    Duration::from_secs(15),
    Duration::from_secs(60),
];

/// Only the user may send all of it again: they have to decide about one of its copies, or about some of
/// the recipients.
pub(super) fn is_divided(item: &OutboxItem) -> bool {
    matches!(item.state, OutboxState::Uncertain | OutboxState::Failed) || !item.rejected.is_empty()
}

/// Copies that were refused for good before anybody had the message, and why. If somebody gets another one,
/// the message has not failed: these are for recipients who do not get it.
#[derive(Default)]
pub(super) struct Refused(Mutex<HashMap<OutboxId, Vec<(Sending, String)>>>);

impl Refused {
    /// Returns whether there is nobody else who could get the message.
    fn add(&self, item: &OutboxItem, sending: Sending, words: String) -> bool {
        let mut all = lock(&self.0);
        let its = all.entry(item.id).or_default();
        its.push((sending, words));
        let is_refused = |a: &Address| {
            let mut who = its.iter().flat_map(|(s, _)| &s.envelope.rcpt_to);
            who.any(|r| r.eq_ignore_ascii_case(&a.email))
        };
        let is_everybody = item.to.iter().all(is_refused);
        if is_everybody {
            all.remove(&item.id);
        }
        is_everybody
    }

    fn take(&self, id: OutboxId) -> Vec<(Sending, String)> {
        lock(&self.0).remove(&id).unwrap_or_default()
    }

    /// All of them are tried again, or none.
    pub fn forget(&self, id: OutboxId) {
        self.take(id);
    }
}

/// At least one of the recipients gets it.
pub(super) async fn accepted(
    s: &Arc<Session>,
    account: &Arc<Account>,
    sending: &Sending,
    receipt: SubmitReceipt,
    own: Option<Own>,
) {
    lock(&s.outbox.roads).passed(account.id, Now::in_session(s));
    let is_all = has_arrived(s, sending, &receipt).await;
    if let (Some(is_all), Some(own)) = (is_all, own) {
        own::put(s, account, sending.outbox_id, own, &receipt, !is_all).await;
    }
}

/// Store that the message has arrived, and who does not get it. Returns whether that was all of it.
async fn has_arrived(s: &Arc<Session>, sending: &Sending, receipt: &SubmitReceipt) -> Option<bool> {
    let (account, id) = (sending.account_id, sending.outbox_id);
    let mut sent = persist(s, None, || s.store.sent(sending, receipt.clone())).await;
    if let Some(sent) = &mut sent {
        some_were_refused(s, sent).await;
    }
    lock(&s.outbox.roads).forget(account, id);
    let Sent {
        mut item,
        finished,
        changes,
    } = sent?;
    s.tell(changes);
    // The message it answers has got a flag, and its draft can go.
    operations_queued(s, account);
    if finished {
        s.outbox.filing.notify_one();
    }
    if finished && item.rejected.is_empty() {
        s.outbox.diary.done(s, id).await;
    } else if receipt.rejected.len() < sending.envelope.rcpt_to.len() {
        s.outbox.diary.arrived(s, id).await;
    }
    if item.state == OutboxState::Failed {
        item = ask_again(s, item).await;
    }
    if !finished && is_divided(&item) {
        lock(&s.outbox.roads).divide(id);
    }
    tell(s, &item).await;
    Some(finished)
}

/// Somebody has the message now, or may have it. Then those whose copies were refused before are recipients
/// who do not get it.
async fn some_were_refused(s: &Session, sent: &mut Sent) {
    for (sending, words) in s.outbox.refused.take(sent.item.id) {
        let receipt = all_refused(&sending, &words);
        if let Some(now) = persist(s, None, || s.store.sent(&sending, receipt.clone())).await {
            sent.changes.merge(now.changes);
            (sent.item, sent.finished) = (now.item, now.finished);
        }
    }
}

/// Before the program was started the last time, other copies were refused, and nobody had the message then.
/// So it counts as failed, which is not true any more. The server is asked about them once again, and then
/// they are for those who do not get it.
async fn ask_again(s: &Session, item: OutboxItem) -> OutboxItem {
    match s.store.send_now(item.id, s.now()).await {
        Ok(sent) => {
            s.tell(sent.changes);
            sent.item
        }
        Err(error) => {
            tracing::warn!(%error, "a message counts as failed that somebody has");
            item
        }
    }
}

/// Tell the user what they have to know now. Whoever is still looking for a message in doubt does that
/// themselves when they are done.
async fn tell(s: &Session, item: &OutboxItem) {
    if item.state == OutboxState::Uncertain && s.outbox.searches.are_on(item.id) {
        diary::tell_refused(s, item).await;
    } else {
        diary::tell(s, item).await;
    }
}

/// What the server would have answered if somebody who has it already had been in the same envelope.
fn all_refused(sending: &Sending, words: &str) -> SubmitReceipt {
    let refused = |email: &String| RejectedRecipient {
        email: email.clone(),
        code: None,
        message: words.into(),
    };
    SubmitReceipt {
        rejected: sending.envelope.rcpt_to.iter().map(refused).collect(),
        ..Default::default()
    }
}

/// Nobody knows whether the server has it.
pub(super) async fn in_doubt(
    s: &Arc<Session>,
    account: &Arc<Account>,
    sending: &Sending,
    error: Error,
) {
    let desk = s.outbox.desk.lock().await;
    // Whoever has clicked on "Send now" a moment ago did not know this.
    lock(&s.outbox.doubts).insert(sending.outbox_id, Some(Instant::now()));
    let write = || s.store.sending_uncertain(sending, &error);
    let mut put = persist(s, Some(desk), write).await;
    if let Some(put) = &mut put {
        some_were_refused(s, put).await;
    }
    {
        let mut roads = lock(&s.outbox.roads);
        roads.lost(account, Now::in_session(s));
        roads.forget(account.id, sending.outbox_id);
        roads.divide(sending.outbox_id);
    }
    let Some(put) = put else { return };
    s.tell(put.changes);
    filing::look_for(s, &put.item);
    diary::tell_refused(s, &put.item).await;
}

/// For certain nobody has it. Decide what happens to it. `desk`: held by whoever has not even tried, so that
/// nobody who takes the message back in this moment hears that it is too late.
pub(super) async fn put_back(
    s: &Arc<Session>,
    mut sending: Sending,
    mut error: Error,
    next: Next,
    desk: Option<MutexGuard<'_, ()>>,
) {
    let (account, id, now) = (sending.account_id, sending.outbox_id, s.now());
    // Rounded up, or a short wait would be none.
    let after = |wait: Duration| now.saturating_add(wait.as_secs_f64().ceil() as Timestamp);
    let mut retry_at = match next {
        Next::Never => None,
        Next::WhenOpen => {
            let back = lock(&s.outbox.roads).returns(account, id, Now::in_session(s));
            let back = back.map(|wait| after(wait.max(Duration::from_secs(1))));
            Some(back.unwrap_or(now.saturating_add(AT_THE_LATEST)))
        }
        Next::After(wait) => Some(after(s.pace(wait))),
    };
    // Without any connection nothing was tried, and what waits for the user can wait.
    let counts = !is_refused(error.kind)
        && error.kind != ErrorKind::Cancelled
        && s.accounts().iter().any(|a| a.is_online());
    if retry_at.is_some() && counts && s.outbox.diary.failed(s, id, now).await {
        error.message = format!(
            "Postrider has tried to send this message for two days. The last time: {}.",
            error.message.trim_end_matches('.')
        );
        retry_at = None;
    }
    // What the server says about the recipients, unless it has only kept us waiting.
    let words = error.detail.clone().filter(|_| next == Next::Never);
    let words = words.unwrap_or_else(|| error.message.clone());
    // If others have it, or may have it, it has not failed. Behind a doubt nobody would see that this copy has.
    let is_in_doubt = lock(&s.outbox.doubts).contains_key(&id);
    if retry_at.is_none() && (is_in_doubt || s.outbox.diary.has_arrived(s, id).await) {
        s.tell(sending.changes.clone());
        has_arrived(s, &sending, &all_refused(&sending, &words)).await;
        return;
    }
    let write = || s.store.sending_failed(&sending, &error, retry_at);
    let put = persist(s, desk, write).await;
    let Some(Sent { item, changes, .. }) = put else {
        return;
    };
    let mut all = std::mem::take(&mut sending.changes);
    all.merge(changes);
    s.tell(all);
    {
        let mut roads = lock(&s.outbox.roads);
        if retry_at.is_none() {
            roads.forget(account, id);
        }
        if is_divided(&item) {
            roads.divide(id);
        } else if next == Next::WhenOpen && item.state == OutboxState::Waiting {
            roads.rests(account, id, error.kind);
        }
    }
    if item.state != OutboxState::Failed {
        tell(s, &item).await;
    } else if retry_at.is_none() {
        match s.outbox.refused.add(&item, sending, words) {
            true => tell(s, &item).await,
            false => tell_later(s, id),
        }
    }
}

/// Tell the user that a message has failed, unless somebody gets it after all. If the program ends before that,
/// the next start tells it.
fn tell_later(s: &Arc<Session>, id: OutboxId) {
    let me = s.clone();
    s.tasks.spawn(async move {
        tokio::time::sleep(me.pace(OTHERS)).await;
        let all = me.store.outbox().await.unwrap_or_default();
        if let Some(item) = all.iter().find(|i| i.id == id) {
            tell(&me, item).await;
        }
    });
}

/// Store an answer. If it was lost, the message would count as uncertain at the next start, and nobody could do
/// anything with it before. So this goes on until it has worked, or the session ends: a full disk is not full for
/// ever. `desk` is held until then, but not by somebody who has to wait, because others need it, too.
pub(super) async fn persist<F>(
    s: &Session,
    mut desk: Option<MutexGuard<'_, ()>>,
    mut write: impl FnMut() -> F,
) -> Option<Sent>
where
    F: Future<Output = Result<Sent>>,
{
    let end = s.tasks.end();
    let mut pauses = PAUSES.iter();
    let mut pause = Duration::ZERO;
    loop {
        match write().await {
            Ok(sent) => return Some(sent),
            // Its account was removed meanwhile.
            Err(e) if is_gone(&e) => return None,
            Err(error) => tracing::error!(%error, "what became of a message could not be stored"),
        }
        drop(desk.take());
        pause = pauses.next().copied().unwrap_or(pause);
        if s.tasks.stopping() {
            return None;
        }
        let wait = tokio::time::sleep(s.pace(pause));
        // The next attempt is the last one if it is over.
        end.run_until_cancelled(wait).await;
    }
}
