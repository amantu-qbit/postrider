//! Drafts in the trash of this device, because their copies have disappeared from the server.
//!
//! What lies in the trash of a server is deleted there after a while. Nobody does that here, and with every draft
//! that was sent or thrown away on another device, a text and its files would stay for ever. So it is noted in the
//! store when a draft was put there, and after a month it is deleted.

use super::elsewhere::is_being_written;
use crate::session::Session;
use crate::writing::drafts;
use pr_store::Changes;
use pr_types::api::{Action, AppEvent, Draft, Mailbox, Target, View};
use pr_types::{DraftId, MailboxRole, MessageId, Result, Timestamp};
use std::sync::Arc;

/// As long as with most servers.
const KEEP: Timestamp = 30 * 24 * 3600;
/// The name of the note.
const NOTE: &str = "drafts_in_trash";
/// The message that shows a draft here is made when the copy is lost. Since then not many more have come.
const RECENT: i64 = 10_000;

/// Which ones there are, and since when.
type Noted = Vec<(DraftId, Timestamp)>;

/// Move a draft to the trash. `None` if that is not possible.
pub(super) async fn put(s: &Session, draft: &Draft) -> Result<Option<Changes>> {
    let Some(message) = shown_as(s, draft).await? else {
        return Ok(None);
    };
    let mut all = noted(s).await?;
    all.retain(|(id, _)| *id != draft.id);
    all.push((draft.id, s.now()));
    note(s, &all).await?;
    let target = Target::Messages { ids: vec![message] };
    let done = s.store.act(target, Action::Trash).await?;
    done.error.map_or(Ok(Some(done.changes)), Err)
}

/// Delete those that have been there for long.
pub(super) async fn empty(s: &Arc<Session>) -> Result<()> {
    let long_ago = s.now() - KEEP;
    let all = noted(s).await?;
    let (old, rest): (Noted, Noted) = all.into_iter().partition(|(_, at)| *at < long_ago);
    if old.is_empty() {
        return Ok(());
    }
    for (id, _) in old {
        // From here on nobody may save it.
        let _order = s.writing.order.lock().await;
        let Some(draft) = drafts::stored(s, id).await? else {
            continue;
        };
        if is_being_written(s, &draft).await? {
            // The user has taken it out.
            continue;
        }
        let (_, changes) = s.store.discard_draft(id).await?;
        s.writing.uploads.forget(id);
        s.tell(changes);
        s.send(AppEvent::DraftChanged {
            draft_id: id,
            gone: true,
        });
    }
    note(s, &rest).await
}

async fn noted(s: &Session) -> Result<Noted> {
    let note = s.store.note(None, NOTE).await?;
    Ok(note
        .and_then(|n| serde_json::from_str(&n).ok())
        .unwrap_or_default())
}

async fn note(s: &Session, all: &Noted) -> Result<()> {
    let text = serde_json::to_string(all).ok().filter(|_| !all.is_empty());
    s.store.set_note(None, NOTE, text.as_deref()).await
}

/// The message that shows this draft in lists.
async fn shown_as(s: &Session, draft: &Draft) -> Result<Option<MessageId>> {
    let (account, role) = (draft.account_id, MailboxRole::Drafts);
    let is_drafts = |m: &&Mailbox| m.account_id == account && m.role == Some(role);
    let boxes = s.store.mailboxes().await?;
    let Some(mailbox) = boxes.iter().find(is_drafts) else {
        return Ok(None);
    };
    let view = View::Mailbox {
        mailbox_id: mailbox.id,
    };
    let newest = s.store.list(view, 0, 1).await?.up_to;
    let mut after = MessageId(newest.0.saturating_sub(RECENT));
    loop {
        let page = s
            .store
            .messages_after(Some(account), Some(mailbox.id), after, 500)
            .await?;
        let Some(last) = page.last() else {
            return Ok(None);
        };
        after = *last;
        for id in page {
            if s.store.draft_of(id).await? == Some(draft.id) {
                return Ok(Some(id));
            }
        }
    }
}
