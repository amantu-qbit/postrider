//! Mail of accounts that are switched off.
//!
//! The store never hands it out, and nobody can say when it will go out. The user may have planned a
//! message long before, or have forgotten that one was still waiting, so they are told.

use super::diary;
use crate::session::Session;
use pr_store::Changes;
use pr_types::api::{OutboxItem, OutboxState};
use pr_types::{AccountId, Error, Result, Timestamp};
use std::collections::HashSet;

/// Show it as what it is: it waits, and not for the server. `items` are from the store, which says that it
/// is scheduled, or why it had to wait before.
pub(super) async fn show(s: &Session, items: &mut [OutboxItem]) -> Result<()> {
    let off = switched_off(s, items).await?;
    let now = s.now();
    let is_shown = |i: &&mut OutboxItem| off.contains(&i.account_id) && is_held_up(i, now);
    for item in items.iter_mut().filter(is_shown) {
        let why = Error::network("This account is switched off, so its messages wait");
        (item.state, item.error) = (OutboxState::Waiting, Some(why.into()));
    }
    Ok(())
}

/// It would have been sent by now.
pub(super) fn is_held_up(item: &OutboxItem, now: Timestamp) -> bool {
    match item.state {
        OutboxState::Scheduled => item.send_at <= now,
        state => state == OutboxState::Waiting,
    }
}

fn is_idle(item: &OutboxItem) -> bool {
    matches!(item.state, OutboxState::Scheduled | OutboxState::Waiting)
}

/// Accounts that have mail in there and are switched off.
async fn switched_off(s: &Session, items: &[OutboxItem]) -> Result<HashSet<AccountId>> {
    if !items.iter().any(is_idle) {
        return Ok(HashSet::new());
    }
    let accounts = s.store.accounts().await?.into_iter();
    Ok(accounts.filter(|a| !a.enabled).map(|a| a.id).collect())
}

/// Tell the user about messages whose time has come. Returns when that will be so for the next one.
pub(super) async fn look(s: &Session) -> Option<Timestamp> {
    match find(s).await {
        Ok(next) => next,
        Err(error) => {
            tracing::warn!(%error, "mail of accounts that are switched off was not looked at");
            None
        }
    }
}

async fn find(s: &Session) -> Result<Option<Timestamp>> {
    // Nobody may take a message back between the look at it and the word about it, or it would be in the list
    // again.
    let _desk = s.outbox.desk.lock().await;
    let mut items = s.store.outbox().await?;
    let off = switched_off(s, &items).await?;
    items.retain(|i| off.contains(&i.account_id) && is_idle(i));
    show(s, &mut items).await?;
    let (mut next, mut changes) = (None::<Timestamp>, Changes::default());
    for item in items {
        if item.state == OutboxState::Scheduled {
            next = Some(next.map_or(item.send_at, |n| n.min(item.send_at)));
            continue;
        }
        diary::tell_because(s, &item, "switched off".into()).await;
        changes.outbox.push(item);
    }
    s.tell(changes);
    Ok(next)
}
