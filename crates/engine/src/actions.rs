//! What the user does with conversations.
//!
//! An action is done when it is stored. Lists show it at once, and the worker of the account tells the
//! server when it can. Should the server refuse, the store has taken the change back by the time
//! [`refused`] hears of it.

use crate::account::Account;
use crate::search::servers::{self, What};
use crate::session::Session;
use pr_store::{Changes, Expr, Query, Refused, Term};
use pr_types::api::{Action, ActionReq, ActionRes, AppEvent, ListReq, Target, UndoReq, View};
use pr_types::{AccountId, Error, ErrorKind, MailboxId, MailboxRole, MessageId, Result, ThreadId};
use std::collections::{BTreeSet, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// A conversation can sleep this long. Whoever wants more has mistyped the year.
const SNOOZE_YEARS: i64 = 5;
/// Conversations of a search that are read at a time.
const PAGE: u32 = 500;
/// New messages that may have come in between looking at a search and acting on all of it.
const NEWS: u32 = 500;
/// The user hears about refusals once there have been no more of the same kind for a moment and nothing is
/// left that could be refused, …
const REFUSED_QUIET: Duration = Duration::from_secs(1);
/// … or after as long as anybody would wait for an explanation.
const REFUSED_LATEST: Duration = Duration::from_secs(10);

/// What this part keeps in memory while the data is open.
#[derive(Default)]
pub(crate) struct Memory {
    refusals: Mutex<Vec<Refusal>>,
}

/// Something the server did not want, about to be told.
struct Refusal {
    account: AccountId,
    action: Action,
    threads: BTreeSet<ThreadId>,
    error: Error,
    /// When the first and the latest part of it came.
    since: Instant,
    latest: Instant,
}

impl Memory {
    fn refusals(&self) -> MutexGuard<'_, Vec<Refusal>> {
        self.refusals.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `actions.apply`
pub(crate) async fn apply(s: &Arc<Session>, req: ActionReq) -> Result<ActionRes> {
    let ActionReq { target, action } = req;
    if matches!(&target, Target::Threads { ids, .. } if ids.is_empty())
        || matches!(&target, Target::Messages { ids } if ids.is_empty())
    {
        return Ok(ActionRes {
            undo: None,
            count: 0,
            error: None,
        });
    }
    check(s, &target, &action).await?;
    let me = s.clone();
    // Thousands of conversations are changed in portions. If that stopped halfway, nobody could undo it.
    s.finish(async move {
        let snoozing = matches!(action, Action::Snooze { .. } | Action::Unsnooze);
        let target = match target {
            Target::Everything {
                view: View::Search { query, account_id },
                up_to,
            } => found(&me, query, account_id, up_to, filed_in(&action)).await?,
            other => other,
        };
        let done = me.store.act(target, action).await?;
        stored(&me, done.changes);
        if snoozing {
            me.time_jumped();
        }
        Ok(ActionRes {
            undo: done.undo,
            count: done.count,
            error: done.error.map(Into::into),
        })
    })
    .await
}

/// `actions.undo`
pub(crate) async fn undo(s: &Arc<Session>, req: UndoReq) -> Result<()> {
    let me = s.clone();
    s.finish(async move {
        stored(&me, me.store.undo(req.action_id).await?);
        // It may have been about a snooze.
        me.time_jumped();
        Ok(())
    })
    .await
}

/// Something has been changed here: show it, and have the servers told.
pub(crate) fn stored(s: &Session, changes: Changes) {
    for id in changes.threads.keys() {
        if let Ok(a) = s.account(*id) {
            a.operations_queued();
        }
    }
    s.tell(changes);
}

/// What the store does not check, or only when it is too late.
async fn check(s: &Session, target: &Target, action: &Action) -> Result<()> {
    if let Action::Snooze { until } = action {
        let now = s.now();
        if *until <= now {
            return Err(Error::invalid(
                "This time has passed already. Choose a later one.",
            ));
        }
        if *until > now.saturating_add(SNOOZE_YEARS * 366 * 24 * 3600) {
            return Err(Error::invalid(format!(
                "Choose a time within the next {SNOOZE_YEARS} years"
            )));
        }
    }
    if *action == Action::DeleteForever && !is_discarded(s, target).await? {
        return Err(Error::invalid(
            "Only what is in Trash or Spam can be deleted forever",
        ));
    }
    let Some(id) = filed_in(action) else {
        return Ok(());
    };
    let mailbox = s.store.mailbox(id).await?;
    if !mailbox.selectable {
        return Err(Error::invalid("This folder can only hold other folders"));
    }
    if let Target::Everything { view, .. } = target
        && let Some(own) = part_of(view, mailbox.account_id)
    {
        // The first portion may be from the right account, and the second not.
        let total = async |view| Ok::<_, Error>(s.store.list(view, 0, 0).await?.total);
        if total(view.clone()).await? > total(own).await? {
            return Err(other_account());
        }
    }
    Ok(())
}

fn other_account() -> Error {
    Error::invalid(
        "Messages can only be filed within their account. Do this for one account at a time.",
    )
}

/// The mailbox that an action names.
fn filed_in(action: &Action) -> Option<MailboxId> {
    match action {
        Action::Move { mailbox_id }
        | Action::AddLabel { mailbox_id }
        | Action::RemoveLabel { mailbox_id } => Some(*mailbox_id),
        _ => None,
    }
}

/// Whether all of this is in Trash or Spam. The store does not touch anything else, but a conversation can be
/// there in part, and only whoever looks at Trash or Spam sees that it is about this part.
async fn is_discarded(s: &Session, target: &Target) -> Result<bool> {
    let is_bin = |r| matches!(r, Some(MailboxRole::Trash | MailboxRole::Junk));
    let (view, ids) = match target {
        Target::Messages { .. } => return Ok(true),
        Target::Threads { ids, view } => (view.as_ref(), Some(ids.as_slice())),
        Target::Open { id, view, .. } => (view.as_ref(), Some(std::slice::from_ref(id))),
        Target::Everything { view, .. } => (Some(view), None),
    };
    let role = match view {
        Some(View::Role { role, .. }) => Some(*role),
        Some(View::Mailbox { mailbox_id }) => s.store.mailbox(*mailbox_id).await?.role,
        Some(View::Search { query, .. }) => named_in(query),
        _ => None,
    };
    if is_bin(role) {
        return Ok(true);
    }
    let Some(ids) = ids else { return Ok(false) };
    // They were opened from somewhere else, for example from a search.
    let bins: HashSet<MailboxId> = s
        .store
        .mailboxes()
        .await?
        .iter()
        .filter(|m| is_bin(m.role))
        .map(|m| m.id)
        .collect();
    for id in ids {
        match s.store.thread(*id).await {
            Ok(t) if t.detail.mailbox_ids.iter().all(|m| bins.contains(m)) => {}
            Ok(_) => return Ok(false),
            Err(e) if e.kind == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

/// The mailbox in which everything is that this query finds, if it names one.
fn named_in(query: &str) -> Option<MailboxRole> {
    let role = |e: &Expr| match e {
        Expr::Is(Term::Role(role)) => Some(*role),
        _ => None,
    };
    match Query::parse(query, true).0.expr() {
        Expr::All(list) => list.iter().find_map(role),
        one => role(one),
    }
}

/// What a view of all accounts shows of this one. `None` if the view belongs to one account, or to a search,
/// which only [`found`] knows the result of.
fn part_of(view: &View, account: AccountId) -> Option<View> {
    let mut view = view.clone();
    match &mut view {
        View::Role {
            account_id: of @ None,
            ..
        }
        | View::Starred {
            account_id: of @ None,
        }
        | View::Snoozed {
            account_id: of @ None,
        }
        | View::All {
            account_id: of @ None,
        } => *of = Some(account),
        _ => return None,
    }
    Some(view)
}

/// Every conversation of a search: those the index finds, and those that servers have found besides. Without
/// those in which something has arrived since the user saw the list. `into`: they are to be filed there.
async fn found(
    s: &Session,
    query: String,
    account_id: Option<AccountId>,
    up_to: MessageId,
    into: Option<MailboxId>,
) -> Result<Target> {
    let account = match into {
        Some(id) => Some(s.store.mailbox(id).await?.account_id),
        None => None,
    };
    let also = servers::hits(s, &What::query(&query), account_id);
    let view = View::Search { query, account_id };
    let (mut ids, mut seen) = (Vec::new(), HashSet::new());
    let mut offset = 0;
    loop {
        // Not a preview, in which the last word has to be complete.
        let req = ListReq {
            view: view.clone(),
            offset,
            limit: PAGE,
            preview: false,
        };
        let page = s.store.search(req, also.clone()).await?;
        if page
            .items
            .iter()
            .any(|row| account.is_some_and(|a| a != row.account_id))
        {
            return Err(other_account());
        }
        // Between two pages the list can move by a line.
        ids.extend(
            page.items
                .iter()
                .map(|row| row.id)
                .filter(|id| seen.insert(*id)),
        );
        offset = offset.saturating_add(PAGE);
        if page.items.is_empty() || offset >= page.total {
            break;
        }
    }
    let new = s
        .store
        .messages_after(account_id, None, up_to, NEWS)
        .await?;
    if new.len() >= NEWS as usize {
        return Err(Error::conflict(
            "A lot of mail has arrived since. Look at the list again before you do this.",
        ));
    }
    for id in new {
        match s.store.message(id).await {
            Ok(m) => _ = seen.remove(&m.thread_id),
            Err(e) if e.kind == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    ids.retain(|id| seen.contains(id));
    Ok(Target::Threads {
        ids,
        view: Some(view),
    })
}

/// The server did not want these changes, and they have been taken back on the screen.
///
/// Many messages are sent to the server in portions. When all of these are refused for the same reason, the
/// user is told once.
pub(crate) async fn refused(session: &Arc<Session>, account: &Arc<Account>, refused: Vec<Refused>) {
    let mut all = session.actions.refusals();
    for r in refused {
        let Some(action) = r.action else {
            // It stays visible here and is tried again after the next start. The interface has no event for this.
            tracing::warn!(
                account = account.id.0,
                "a message could not be uploaded: {:?}",
                r.error.kind
            );
            continue;
        };
        let now = Instant::now();
        if let Some(known) = all
            .iter_mut()
            .find(|k| k.account == account.id && k.action == action)
        {
            known.threads.extend(r.thread_ids);
            known.latest = now;
            continue;
        }
        let threads = r.thread_ids.into_iter().collect();
        all.push(Refusal {
            account: account.id,
            action: action.clone(),
            threads,
            error: r.error,
            since: now,
            latest: now,
        });
        session
            .tasks
            .spawn(explain(session.clone(), account.id, action));
    }
}

/// Wait until the refusal is complete, and tell.
async fn explain(s: Arc<Session>, account: AccountId, action: Action) {
    loop {
        tokio::time::sleep(s.pace(REFUSED_QUIET)).await;
        let may_go_on = s
            .store
            .queued_operations(Some(account))
            .await
            .is_ok_and(|n| n > 0);
        let mut all = s.actions.refusals();
        let Some(i) = all
            .iter()
            .position(|r| r.account == account && r.action == action)
        else {
            return;
        };
        let ended = |since: Instant, d| since.elapsed() >= s.pace(d);
        let is_complete = |r: &Refusal| {
            !may_go_on && ended(r.latest, REFUSED_QUIET) || ended(r.since, REFUSED_LATEST)
        };
        if all.get(i).is_some_and(is_complete) {
            let Refusal { threads, error, .. } = all.swap_remove(i);
            drop(all);
            let thread_ids = threads.into_iter().collect();
            s.send(AppEvent::ActionFailed {
                account_id: account,
                action,
                thread_ids,
                error: error.into(),
            });
            return;
        }
    }
}

#[cfg(test)]
mod tests;
