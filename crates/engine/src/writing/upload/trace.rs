//! Whether there is a message that was made of a draft on another device.
//!
//! Nothing in the message says so. It is a later one by the user, in Drafts or in Sent, with the same subject and for
//! one of the same people. One that was given another subject is not recognised. Then the old version lies in the
//! trash for nothing, where it does no harm.

use crate::session::Session;
use crate::writing::original::Original;
use crate::writing::people::{Own, key};
use pr_store::{StoredMessage, says_nothing};
use pr_types::api::{Draft, View};
use pr_types::{AccountId, MailboxRole, Result, Timestamp};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

const PLACES: [MailboxRole; 2] = [MailboxRole::Drafts, MailboxRole::Sent];
/// In seconds. The clocks of two devices do not differ by more than this.
const CLOCKS: Timestamp = 600;
/// It is among so many conversations at the top of the list.
const NEWEST: u32 = 20;
/// For a message that has to be fetched and opened first.
const PATIENCE: Duration = Duration::from_secs(10);

pub(super) async fn goes_on(s: &Arc<Session>, draft: &Draft) -> Result<bool> {
    let subject = draft.subject.trim();
    let people = draft.to.iter().chain(&draft.cc).chain(&draft.bcc);
    let people: HashSet<String> = people.map(|a| key(&a.email)).collect();
    if subject.is_empty() && people.is_empty() {
        return Ok(false);
    }
    let account = [s.store.account(draft.account_id).await?];
    let own = Own::of(&account);
    let since = draft.updated_at - CLOCKS;
    let can_be_it = |m: &&StoredMessage| {
        let h = &m.headers;
        let mut to = h.to.iter().chain(&h.cc).chain(&h.bcc);
        h.from.iter().any(|a| own.has(a))
            && m.received_at.max(h.date.unwrap_or_default()) >= since
            && (people.is_empty() || to.any(|a| people.contains(&key(&a.email))))
    };
    for role in PLACES {
        let view = View::Role {
            role,
            account_id: Some(draft.account_id),
            category: None,
        };
        let rows = s.store.list(view, 0, NEWEST).await?.items;
        for row in rows.iter().take_while(|r| r.date >= since) {
            // Without the drafts of this device.
            let messages = s.store.thread(row.id).await?.messages;
            for m in messages.iter().filter(can_be_it) {
                if subject_of(s, m).await.trim() == subject {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// Have the server asked for it. Many announce only what is new in the inbox, and the others are looked at every few
/// minutes.
pub(super) async fn ask(s: &Session, account: AccountId) -> Result<()> {
    // Switched off or removed a moment ago.
    let Ok(server) = s.account(account) else {
        return Ok(());
    };
    for m in s.store.stored_mailboxes(account).await? {
        if m.remote.role.is_some_and(|r| PLACES.contains(&r)) {
            server.mailbox_changed(&m.remote.remote_id);
        }
    }
    Ok(())
}

/// Also if it is encrypted.
async fn subject_of(s: &Arc<Session>, m: &StoredMessage) -> String {
    if let Some(subject) = &m.inner_subject {
        return subject.clone();
    }
    let outside = &m.headers.subject;
    if says_nothing(outside)
        && let Ok(Ok(opened)) = tokio::time::timeout(PATIENCE, Original::load(s, m.id)).await
    {
        return opened.subject().to_owned();
    }
    outside.clone()
}
