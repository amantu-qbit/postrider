//! "Send now" for a message that was to go out much later.
//!
//! It bears the date the user has chosen. A message from the future is shown in the wrong place, and many
//! servers take it for spam. So it is taken back and made anew with the right date.
//!
//! If the program ends between the two, there is a draft that nobody has asked for, and no message. So a
//! [`Plan`] is written down before, and the next start goes on from there.

use super::send::{enqueue, make};
use super::{forget, is_gone, lock, operations_queued};
use crate::compute::compute;
use crate::notify;
use crate::session::Session;
use pr_types::api::{Draft, OutboxItem, OutboxState};
use pr_types::{
    DraftId, Error, MailboxId, MailboxRole, MessageId, OutboxId, Result, ThreadId, Timestamp,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::Arc;
use tokio::sync::MutexGuard;

/// Clocks differ more than this.
const SOON: Timestamp = 120;

pub(super) fn is_early(s: &Session, item: &OutboxItem) -> bool {
    item.state == OutboxState::Scheduled && item.send_at > s.now().saturating_add(SOON)
}

/// Nobody else moves a message while somebody has this. See [`Memory`](super::Memory).
type Desk<'a> = MutexGuard<'a, ()>;

/// What is happening to a message, for whoever has to go on with it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Plan {
    item: OutboxItem,
    /// Its conversation, before it is taken back.
    before: Conversation,
    /// The draft it has become, and its version.
    draft: Option<(DraftId, u32)>,
}

impl Plan {
    /// Whether it is about a message that has become this draft.
    pub fn is_about(&self, draft: DraftId) -> bool {
        self.draft.is_some_and(|(id, _)| id == draft)
    }
}

pub(super) async fn send(s: &Arc<Session>, item: OutboxItem) -> Result<()> {
    // The program does not end before it is in the outbox again, if there is time.
    let _under_way = s.outbox.presses.begin();
    let me = s.clone();
    s.finish(async move {
        let desk = me.outbox.desk.lock().await;
        if me.outbox.diary.planned(&me, item.id).await.is_some() {
            // The user has pressed it twice, and the first time is still being dealt with.
            return Ok(());
        }
        anew(&me, desk, item).await
    })
    .await
}

async fn anew(s: &Arc<Session>, desk: Desk<'_>, item: OutboxItem) -> Result<()> {
    let (account, id) = (item.account_id, item.id);
    let sent = match take_back(s, desk, item).await {
        Ok((before, draft)) => again(s, &before, &draft).await,
        Err(e) => Err(e),
    };
    if sent.is_err() && is_over(s).await {
        return Err(Error::cancelled(
            "Postrider was closed before this message went out. It goes out at the next start.",
        ));
    }
    // It has a new number now, or it is a draft and the user knows.
    forget(s, account, id).await;
    sent
}

/// Whether the program is about to end. Then that is why something has failed, and nobody hears of it any
/// more. So the plan has to stay.
async fn is_over(s: &Session) -> bool {
    s.tasks.stopping() || compute(|| ()).await.is_err()
}

/// Make a draft of it. If the program ends after this, the next start goes on from here.
pub(super) async fn take_back(
    s: &Session,
    _desk: Desk<'_>,
    item: OutboxItem,
) -> Result<(Conversation, Draft)> {
    let diary = &s.outbox.diary;
    let id = item.id;
    let before = conversation(s, item.thread_id).await?;
    let mut plan = Plan {
        item,
        before,
        draft: None,
    };
    diary.plan(s, id, plan.clone()).await;
    let (draft, changes) = s.store.cancel_sending(id).await?;
    plan.draft = Some((draft.id, draft.rev));
    diary.plan(s, id, plan.clone()).await;
    s.tell(changes);
    Ok((plan.before, draft))
}

/// Into the outbox with the draft that it is now.
async fn again(s: &Arc<Session>, before: &Conversation, draft: &Draft) -> Result<()> {
    let sent = async {
        // What is in the inbox again is there because the user had archived it with this message, unless it has
        // come since then.
        let after = conversation(s, before.id).await?.inbox;
        let is_old = after.is_subset(&before.messages);
        let archive = before.inbox.is_empty() && !after.is_empty() && is_old;
        let when = (s.now(), false);
        // Whether its files may go out readable was decided when it was scheduled.
        let made = make(s, draft.id, draft.rev, true, when).await?;
        enqueue(s, made, archive, when).await
    };
    let sent = sent.await;
    operations_queued(s, draft.account_id);
    lock(&s.outbox.roads).insist(draft.account_id);
    s.outbox.bell.notify_one();
    sent.map(drop).map_err(|e| Error {
        message: format!(
            "{}. The message was not sent and is in Drafts now.",
            e.message.trim_end_matches('.')
        ),
        ..e
    })
}

// ── After the program has ended in the middle ──

/// Go on with this message.
pub(super) fn resume(s: &Arc<Session>, id: OutboxId) {
    let me = s.clone();
    s.tasks.finish(async move {
        let s = &me;
        let desk = s.outbox.desk.lock().await;
        // If the user has just taken it back, there is no plan any more.
        let Some(plan) = s.outbox.diary.planned(s, id).await else {
            return;
        };
        if let Err(e) = go_on(s, desk, &plan).await {
            if is_over(s).await {
                return;
            }
            // Nobody waits for an answer any more.
            let failed = OutboxItem {
                state: OutboxState::Failed,
                error: Some(e.into()),
                ..plan.item
            };
            notify::send_failed(s, &failed);
        }
        // Not at the next start again: by then the user may have found the draft, and gone on writing.
        s.outbox.diary.done(s, id).await;
    });
}

async fn go_on(s: &Arc<Session>, desk: Desk<'_>, plan: &Plan) -> Result<()> {
    let all = s.store.outbox().await?;
    if let Some(item) = all.into_iter().find(|i| i.id == plan.item.id) {
        // Nothing has happened to it yet. If its time has come meanwhile, it goes out by itself.
        return match is_early(s, &item) {
            true => anew(s, desk, item).await,
            false => Ok(()),
        };
    }
    let draft = made_of_it(s, plan).await?;
    drop(desk);
    match draft {
        Some(draft) => again(s, &plan.before, &draft).await,
        None => Ok(()),
    }
}

/// The draft that it has become. `None` if it is in the outbox again.
async fn made_of_it(s: &Session, plan: &Plan) -> Result<Option<Draft>> {
    let closed = || {
        Error::conflict("Postrider was closed before this message went out. It is in Drafts now.")
    };
    if let Some((id, rev)) = plan.draft {
        return match s.store.draft(id).await {
            Ok(draft) if draft.rev == rev => Ok(Some(draft)),
            // It is not what the user wanted to send any more.
            Ok(_) => Err(closed()),
            Err(e) if is_gone(&e) => Ok(None),
            Err(e) => Err(e),
        };
    }
    // The program has ended before that was noted. It is the one that was not there before.
    let mut new = match s.store.thread(plan.before.id).await {
        Ok(thread) => thread.detail.drafts,
        Err(e) if is_gone(&e) => Vec::new(),
        Err(e) => return Err(e),
    };
    new.retain(|d| !plan.before.drafts.contains(&d.id));
    match new.pop().filter(|_| new.is_empty()) {
        Some(draft) => Ok(Some(draft)),
        None => Err(closed()),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(super) struct Conversation {
    id: ThreadId,
    messages: BTreeSet<MessageId>,
    /// Those of them that are in the inbox.
    inbox: BTreeSet<MessageId>,
    drafts: BTreeSet<DraftId>,
}

async fn conversation(s: &Session, id: ThreadId) -> Result<Conversation> {
    let thread = match s.store.thread(id).await {
        Ok(found) => found.detail,
        // It consisted of this message alone.
        Err(e) if is_gone(&e) => {
            return Ok(Conversation {
                id,
                messages: BTreeSet::new(),
                inbox: BTreeSet::new(),
                drafts: BTreeSet::new(),
            });
        }
        Err(e) => return Err(e),
    };
    let boxes = s.store.stored_mailboxes(thread.account_id).await?;
    let is_inbox = |id: &MailboxId| {
        let mut its = boxes.iter().filter(|b| b.id == *id);
        its.any(|b| b.remote.role == Some(MailboxRole::Inbox))
    };
    let in_inbox = thread
        .messages
        .iter()
        .filter(|m| m.mailbox_ids.iter().any(is_inbox));
    Ok(Conversation {
        id,
        messages: thread.messages.iter().map(|m| m.id).collect(),
        inbox: in_inbox.map(|m| m.id).collect(),
        drafts: thread.drafts.iter().map(|d| d.id).collect(),
    })
}
