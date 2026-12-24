//! Filters that work while this computer is off.
//!
//! Many mail servers can apply filters to new mail (`pr-sieve`). So the filters of an account are kept in
//! three places: here, on its server, and on every other computer that uses the account. This module
//! keeps them equal, and sees to it that each thing is done once, by whoever can do it.
//!
//! **What runs where.** A filter is translated into what the server understands ([`translate`]), and all of
//! an account together become one script ([`compose`]). What the server cannot decide or do is done here, as
//! if there was no server. Whatever it does it does exactly as it would have been done here: a filter that
//! is only roughly the same stays here.
//!
//! **Keeping equal.** The script has every filter as the user wrote it ([`shared`]). A task for each account
//! ([`keeper`]) compares it with the filters here and with what both were when they were last the same
//! ([`merge`], [`office`]). It looks when something changes here, when what we know is old and matters, and
//! once a day. When it cannot reach the server, the filters go on working here. New mail waits for it for a
//! moment if what we know is old. So does whoever deletes a mailbox or gives it another name ([`leaving`]), or
//! sets an automatic reply; nobody else ever does.
//!
//! **Once.** The filters judge every new message here, too, but what the server has done of it is left out
//! ([`already`]). Mail that it has put into a folder gets the rest of what was wanted ([`sorted`]). Only
//! forwarding would do harm if it happened twice, or never. The server leaves a receipt on what it has
//! forwarded, and the script remembers for how long it has forwarded what ([`forwards`]). What the server
//! does not forward is forwarded by one computer, the one on which the filter was saved last ([`duty`]).
//!
//! **Trust.** What comes from a server is data from outside. Of a script only the filters as the user
//! wrote them are taken over, for this account only, and only if they could have been saved here; the
//! rest is made from them again. The list of filters points out a forward that nobody has entered on this
//! computer, since the server carries it out without asking anybody. And no computer ever forwards anything because a server said so: only to
//! addresses that somebody has entered on this very computer.

mod already;
mod compose;
mod duty;
mod find;
mod forwards;
mod keeper;
mod leaving;
mod merge;
mod note;
mod office;
mod server;
mod shared;
mod slots;
mod sorted;
#[cfg(test)]
pub(crate) mod tests;
mod translate;
mod vacation;
mod words;

pub(crate) use duty::{Forward, is_ours, leaves_receipts, saving};
pub(crate) use find::{find_server, with_server};
pub(crate) use keeper::keep;
pub(crate) use leaving::{let_go, moves};
pub(crate) use server::FilterServer;
pub(crate) use sorted::{sort, synced, syncs};
pub(crate) use vacation::{
    addresses_changed, can_reply, end_reply, own_reply, reply, reply_was_set, set_reply,
};
pub(crate) use words::explain;

use crate::account::Account;
use crate::rules::{Boxes, Case, Place};
use crate::session::Session;
use already::{Came, There, leave_out};
use keeper::{Desk, load};
use pr_store::Arrival;
use pr_types::{AccountId, MailboxId, MessageId, Result};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::MutexGuard;

/// What we know about a server is good enough for judging new mail for so long. A filter that somebody has
/// changed on another computer applies here after this time at the latest.
const GOOD_FOR: i64 = 3600;

/// What this part keeps in memory while the data is open.
#[derive(Default)]
pub(crate) struct Memory {
    /// Held by whoever changes the filters or what is known about them on servers, and never while
    /// waiting for a server.
    books: tokio::sync::Mutex<()>,
    desks: Mutex<HashMap<AccountId, Arc<Desk>>>,
    /// Mailboxes that are getting other names at this moment.
    moving: Mutex<Vec<MailboxId>>,
    /// The name of this computer.
    device: tokio::sync::OnceCell<String>,
}

impl Memory {
    fn desk(&self, account: AccountId) -> Arc<Desk> {
        let mut desks = self.desks.lock().unwrap_or_else(PoisonError::into_inner);
        desks.entry(account).or_default().clone()
    }

    /// Nobody else changes filters until this is dropped.
    pub async fn books(&self) -> MutexGuard<'_, ()> {
        self.books.lock().await
    }
}

/// The filters here have changed, or something that they depend on.
pub(crate) fn changed(s: &Session) {
    for account in s.accounts() {
        s.filters.desk(account.id).changed();
    }
}

/// There may be filters now where there were none. From here on they do not miss a message. With the books in
/// hand, or they are gone before anybody has looked.
pub(crate) async fn watch(s: &Session) {
    for account in s.accounts() {
        if let Err(e) = sorted::watch(s, account.id).await {
            tracing::warn!(kind = ?e.kind, "filters may miss what comes right now");
        }
    }
}

/// Somebody looks at the list of filters. If what is known about the servers is old, find out more.
pub(crate) fn shown(s: &Session) {
    for account in s.accounts().iter().filter(|a| a.link.filters.is_some()) {
        s.filters.desk(account.id).is_seen(s.now());
    }
}

/// The mailboxes of an account, its addresses or the abilities of its server have changed.
pub(crate) fn account_changed(s: &Session, account: AccountId) {
    s.filters.desk(account).changed();
}

/// Whether what is known about the filters of this account is recent enough to judge new mail. If it
/// is not, somebody looks, and this waits for it, but not longer than it is told.
pub(crate) async fn is_up_to_date(
    s: &Arc<Session>,
    account: &Arc<Account>,
    patience: Duration,
) -> bool {
    if account.link.filters.is_none() {
        return true;
    }
    let is_known = async || {
        let row = s.store.account(account.id).await.ok()?;
        let note = load(s, &row).await.ok()??;
        let is_recent = s.now().saturating_sub(note.looked) < GOOD_FOR;
        // If the server cannot be reached, somebody tries again without us. And where there have been no
        // filters at all, some can appear, but nobody has missed them until now.
        let has_none = note.known.is_empty() && note.seen.filters.is_empty() && note.looked > 0;
        Some(is_recent || note.failure.is_some() || has_none)
    };
    if is_known().await.unwrap_or(true) {
        return true;
    }
    s.filters.desk(account.id).any_look(patience).await;
    is_known().await.unwrap_or(true)
}

/// The filters have decided about new mail in the inbox. Leave out what the server has done already.
pub(crate) async fn leave_out_what_is_done(
    s: &Arc<Session>,
    account: &Arc<Account>,
    boxes: &Boxes,
    arrivals: &[Arrival],
    cases: &mut [Case],
) -> Result<()> {
    if account.link.filters.is_none() || cases.iter().all(|c| c.meant.is_empty()) {
        return Ok(());
    }
    let Some(there) = there(s, account.id).await? else {
        return Ok(());
    };
    if there.is_empty() {
        return Ok(());
    }
    let now = s.now();
    let arrivals: HashMap<MessageId, &Arrival> =
        arrivals.iter().map(|a| (a.message_id, a)).collect();
    let mut is_doubtful = false;
    for case in cases.iter_mut().filter(|c| !c.waits && !c.meant.is_empty()) {
        let Some(arrival) = arrivals.get(&case.id) else {
            continue;
        };
        let came = Came::new(arrival.received_at, &arrival.headers);
        let done = there.done(&case.meant, boxes, came);
        if came.is_fresh(now) {
            // Then it should not be in the inbox any more.
            is_doubtful |= arrival.in_inbox && !done.stays();
        } else {
            leave_out(&mut case.wish, &done);
        }
    }
    if is_doubtful {
        s.filters.desk(account.id).doubts(now);
    }
    Ok(())
}

/// What the server applies, by the ids that the filters have here. `None` without a server.
async fn there(s: &Arc<Session>, account: AccountId) -> Result<Option<There>> {
    let Some(mut office) = keeper::open(s, account).await? else {
        return Ok(None);
    };
    if !office.note.seen.applied && !office.note.seen.blind {
        return Ok(None);
    }
    crate::compute::compute(move || Some(office.there())).await
}

/// Where the mailbox is that a filter files into.
fn mailbox_of(place: Place, roles: &sorted::Roles) -> Option<MailboxId> {
    match place {
        Place::Unsaid | Place::Inbox => None,
        Place::Archive => roles.archive,
        Place::Trash => roles.trash,
        Place::Junk(id) | Place::Mailbox(id) => Some(id),
    }
}
