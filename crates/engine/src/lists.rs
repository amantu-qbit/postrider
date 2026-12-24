//! Lists of conversations, and whether they are complete.
//!
//! A list comes from the store, at once and always. What is missing in it is on its way at the same time: the
//! account goes on to fetch older mail, and [`servers`] are asked about queries and about mailboxes that are
//! not kept here. [`Coverage`] says whether to expect more, and `CoverageChanged` when to look again.

use crate::account::Account;
use crate::reading;
use crate::search::servers::{self, Moment, Reply, What};
use crate::session::Session;
use pr_store::ViewCoverage;
use pr_types::api::{Coverage, ListReq, ThreadPage, View};
use pr_types::{AccountId, MailboxRole, Result};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A list is read again whenever something changes in it. Its mailbox does not have to be compared with the
/// server every time.
const VISIT_AGAIN: Duration = Duration::from_secs(30);

/// What this part keeps in memory while the data is open.
#[derive(Default)]
pub(crate) struct Memory {
    /// The list whose beginning the user has looked at last, and when its mailbox was brought up to date.
    visited: Mutex<Option<(View, Instant)>>,
}

/// `threads.list`
pub(crate) async fn list(s: &Arc<Session>, req: ListReq) -> Result<ThreadPage> {
    let is_shown = !req.preview;
    let mut page = read(s, req).await?;
    if is_shown {
        reading::look_into(s, &page.items);
    }
    // Called like in the conversation, and with the same warning.
    for a in page.items.iter_mut().flat_map(|row| &mut row.attachments) {
        a.name = reading::name_of(&a.name, &a.mime);
        a.dangerous = pr_mime::is_dangerous(&a.name, &a.mime, &[]);
    }
    Ok(page)
}

async fn read(s: &Arc<Session>, req: ListReq) -> Result<ThreadPage> {
    let ListReq {
        view,
        offset,
        limit,
        preview,
    } = req.clone();
    let mut now = Moment::default();
    if !preview {
        servers::look(s, &view);
        now.opened = offset == 0 && visit(s, &view);
    }
    // Here and below, what is going on is found out before the list is read. The other way round something
    // could end in between, and the list would be called complete without what has come of it.
    let unknown = unknown(s, &view).await?;
    if let View::Search { query, account_id } = &view {
        return find(s, &req, query, *account_id, now, unknown).await;
    }
    let mut page = s.store.list(view.clone(), offset, limit).await?;
    if page.coverage != Coverage::Complete {
        now.at_end = is_end(&req, &page);
        let coverage = going_on(s, &view, now, preview).await?;
        page = s.store.list(view, offset, limit).await?;
        if page.coverage != Coverage::Complete {
            page.coverage = worse(unknown, coverage);
            return Ok(page);
        }
    }
    page.coverage = unknown;
    Ok(page)
}

/// Whether what is missing in this list is on its way.
async fn going_on(s: &Arc<Session>, view: &View, now: Moment, preview: bool) -> Result<Coverage> {
    let here = s.store.view_coverage(view.clone()).await?;
    let mut coverage = Coverage::Complete;
    // All mail of an account may be in hundreds of mailboxes.
    let asks = !preview && matches!(view, View::Mailbox { .. } | View::Role { .. });
    for (id, mailbox) in &here.elsewhere {
        let reply = match s.account(*id) {
            Ok(a) if asks => servers::ask(s, &a, &What::Mailbox(mailbox.clone()), now).await,
            _ => Reply::None,
        };
        coverage = worse(
            coverage,
            match reply {
                Reply::Coming => Coverage::Loading,
                Reply::Complete => Coverage::Complete,
                Reply::Partial | Reply::None => Coverage::Partial,
            },
        );
    }
    for id in &here.incomplete {
        coverage = worse(coverage, on_its_way(is_filling(s, *id, view).await?));
    }
    Ok(coverage)
}

/// A list of what matches a query: from the index, and what servers have found.
async fn find(
    s: &Arc<Session>,
    req: &ListReq,
    query: &str,
    account: Option<AccountId>,
    now: Moment,
    unknown: Coverage,
) -> Result<ThreadPage> {
    let what = What::query(query);
    let accounts: Vec<Arc<Account>> = s
        .accounts()
        .into_iter()
        .filter(|a| account.is_none_or(|id| id == a.id))
        .collect();
    let filling: Vec<bool> = accounts.iter().map(|a| a.is_filling(&[])).collect();
    let here = s.store.view_coverage(req.view.clone()).await?;
    let mut replies = vec![Reply::None; accounts.len()];
    let mut also = Vec::new();
    if !req.preview {
        for (a, reply) in accounts.iter().zip(&mut replies) {
            *reply = servers::ask(s, a, &what, now).await;
        }
        also = servers::hits(s, &what, account);
        if now.opened {
            let (store, query) = (s.store.clone(), query.to_owned());
            s.tasks.spawn(async move {
                let _ = store.remember_search(&query).await;
            });
        }
    }
    let mut page = s.store.search(req.clone(), also).await?;
    if !req.preview && is_end(req, &page) {
        for (a, reply) in accounts.iter().zip(&mut replies) {
            // Any other answer has come since the list was read, or was known before.
            if servers::ask(
                s,
                a,
                &what,
                Moment {
                    at_end: true,
                    ..now
                },
            )
            .await
                == Reply::Coming
            {
                *reply = Reply::Coming;
            }
        }
    }
    let mut coverage = unknown;
    let mut gaps = here
        .elsewhere
        .iter()
        .map(|(id, _)| id)
        .chain(&here.incomplete);
    if gaps.any(|id| accounts.iter().all(|a| a.id != *id)) {
        // Nobody goes on with what is missing in an account that is switched off.
        coverage = worse(coverage, Coverage::Partial);
    }
    for ((a, reply), filling) in accounts.iter().zip(replies).zip(filling) {
        coverage = worse(
            coverage,
            match (reply, missing(&here, a.id)) {
                (Reply::Coming, _) => Coverage::Loading,
                // It has looked through everything, whatever is missing here.
                (Reply::Complete, _) => Coverage::Complete,
                (_, Some(Missing::Older)) if filling => Coverage::Loading,
                // After an update the index is made anew. Until then not everything that is here is found.
                (Reply::None, None) if here.is_complete() => page.coverage,
                (Reply::None, None) => Coverage::Complete,
                _ => Coverage::Partial,
            },
        );
    }
    page.coverage = coverage;
    Ok(page)
}

/// An account that has just been set up. As long as its mailboxes are not known, the store does not miss
/// anything.
async fn unknown(s: &Session, view: &View) -> Result<Coverage> {
    let of = match view {
        View::Role { account_id, .. }
        | View::Starred { account_id }
        | View::All { account_id }
        | View::Search { account_id, .. } => *account_id,
        View::Mailbox { .. }
        | View::Snoozed { .. }
        | View::Scheduled { .. }
        | View::Outbox { .. } => {
            return Ok(Coverage::Complete);
        }
    };
    let mut coverage = Coverage::Complete;
    for a in s
        .accounts()
        .into_iter()
        .filter(|a| of.is_none_or(|id| id == a.id))
    {
        if a.status().last_sync.is_none() && s.store.stored_mailboxes(a.id).await?.is_empty() {
            coverage = worse(coverage, on_its_way(a.is_filling(&[])));
        }
    }
    Ok(coverage)
}

/// Of a list where something is missing.
fn on_its_way(yes: bool) -> Coverage {
    if yes {
        Coverage::Loading
    } else {
        Coverage::Partial
    }
}

/// Of two parts of a list: as long as something may come, it is worth waiting.
fn worse(a: Coverage, b: Coverage) -> Coverage {
    match (a, b) {
        (Coverage::Loading, _) | (_, Coverage::Loading) => Coverage::Loading,
        (Coverage::Partial, _) | (_, Coverage::Partial) => Coverage::Partial,
        _ => Coverage::Complete,
    }
}

/// The user sees the end of what is here, or will soon.
fn is_end(req: &ListReq, page: &ThreadPage) -> bool {
    req.offset.saturating_add(req.limit) >= page.total
}

enum Missing {
    Older,
    Mailboxes,
}

/// What is not here of an account.
fn missing(here: &ViewCoverage, account: AccountId) -> Option<Missing> {
    if here.incomplete.contains(&account) {
        return Some(Missing::Older);
    }
    here.elsewhere
        .iter()
        .any(|(a, _)| *a == account)
        .then_some(Missing::Mailboxes)
}

/// Whether older mail for this list is on its way.
async fn is_filling(s: &Session, account: AccountId, view: &View) -> Result<bool> {
    let Ok(a) = s.account(account) else {
        return Ok(false);
    };
    let marked = |r| {
        matches!(
            r,
            MailboxRole::All | MailboxRole::Flagged | MailboxRole::Important
        )
    };
    let mailboxes = match view {
        // Lists of what is marked show messages of all mailboxes.
        View::Role { role, .. } if marked(*role) => Vec::new(),
        View::Role { .. } | View::Mailbox { .. } => shown(s, account, view).await?,
        _ => Vec::new(),
    };
    Ok(a.is_filling(&mailboxes))
}

/// The mailboxes of an account that a list is about, by `remote_id`.
async fn shown(s: &Session, account: AccountId, view: &View) -> Result<Vec<String>> {
    let all = s.store.stored_mailboxes(account).await?;
    let wanted = all.into_iter().filter(|m| match view {
        View::Mailbox { mailbox_id } => m.id == *mailbox_id,
        View::Role { role, .. } => m.remote.role == Some(*role),
        _ => false,
    });
    Ok(wanted.map(|m| m.remote.remote_id).collect())
}

/// The user looks at the beginning of a list. Its mailbox is brought up to date before all others. Returns
/// whether this is a list they have not been looking at so far, or not for a while.
fn visit(s: &Arc<Session>, view: &View) -> bool {
    {
        let mut visited = s
            .lists
            .visited
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if matches!(&*visited, Some((v, at)) if v == view && at.elapsed() < s.pace(VISIT_AGAIN)) {
            return false;
        }
        *visited = Some((view.clone(), Instant::now()));
    }
    let of = match view {
        View::Mailbox { .. } => None,
        View::Role { account_id, .. } => *account_id,
        _ => return true,
    };
    let (s, view) = (s.clone(), view.clone());
    s.clone().tasks.spawn(async move {
        let of = match view {
            View::Mailbox { mailbox_id } => {
                s.store.mailbox(mailbox_id).await.ok().map(|m| m.account_id)
            }
            _ => of,
        };
        for a in s
            .accounts()
            .into_iter()
            .filter(|a| of.is_none_or(|id| id == a.id))
        {
            if let Ok(Some(mailbox)) = shown(&s, a.id, &view).await.map(|m| m.into_iter().next()) {
                a.visit(&mailbox);
            }
        }
    });
    true
}

#[cfg(test)]
pub(crate) mod tests;
#[cfg(test)]
mod timing;
