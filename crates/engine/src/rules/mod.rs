//! Filters: what the user wants to happen to mail that meets certain conditions.
//!
//! [`judge`] finds out which messages the filters mean, and [`wish`] puts together what several of them
//! want for the same message. This module keeps the filters and applies one of them to mail that is
//! here already. What they do to new mail is in [`arrivals`](crate::arrivals).

mod check;
mod judge;
#[cfg(test)]
pub(crate) mod tests;
mod wish;

pub(crate) use check::examine;
pub(crate) use judge::{Case, decide};
pub(crate) use wish::{Boxes, Place, Wish};

use crate::actions;
use crate::arrivals::forward;
use crate::filters;
use crate::session::Session;
use judge::read;
use pr_store::{Matches, Query, Store};
use pr_types::api::{Action, ActionRes, Mailbox, ReorderRulesReq, Rule, RuleAction, RuleRef};
use pr_types::{AccountId, Error, ErrorKind, MailboxId, MailboxRole, MessageId, Result, RuleId};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

/// Messages that are judged together when a filter is applied to what is here.
const PAGE: u32 = 500;

/// What this part keeps in memory while the data is open.
#[derive(Default)]
pub(crate) struct Memory {
    /// How many messages a filter could not judge when it was applied to what is here, because their
    /// text is not.
    unjudged: Mutex<HashMap<RuleId, u32>>,
}

/// A filter that is ready to be applied.
pub(crate) struct Filter {
    pub rule: Rule,
    pub query: Query,
}

/// The filters for new mail of an account, in their order. Times like "older than a week" are fixed by
/// this, so it is to be asked for anew each time.
pub(crate) async fn filters(store: &Store, account: AccountId) -> Result<Vec<Filter>> {
    let mut out = Vec::new();
    for rule in store.rules().await? {
        if !rule.enabled || rule.account_id.is_some_and(|a| a != account) {
            continue;
        }
        match read(&rule.query) {
            Ok(query) => out.push(Filter { rule, query }),
            // Half of its conditions would mean other mail than the user had in mind. The list of
            // filters says that something is wrong with it.
            Err(_) => tracing::warn!(
                rule = rule.id.0,
                "a filter is left out, because it is not understood"
            ),
        }
    }
    Ok(out)
}

/// Which of these messages a query means.
pub(crate) async fn matching(s: &Session, query: &Query, ids: Vec<MessageId>) -> Result<Matches> {
    s.store.matching(query, ids).await
}

/// Which messages with an id above `after` and up to `last` are in this mailbox.
pub(crate) async fn among(
    store: &Store,
    account: AccountId,
    mailbox: MailboxId,
    mut after: MessageId,
    last: MessageId,
) -> Result<HashSet<MessageId>> {
    let mut out = HashSet::new();
    while after < last {
        let ids = store
            .messages_after(Some(account), Some(mailbox), after, PAGE)
            .await?;
        let Some(end) = ids.last() else { break };
        after = *end;
        out.extend(ids.into_iter().filter(|id| *id <= last));
    }
    Ok(out)
}

pub(crate) fn with_role(
    all: &[Mailbox],
    account: AccountId,
    role: MailboxRole,
) -> Option<MailboxId> {
    all.iter()
        .find(|m| m.account_id == account && m.role == Some(role))
        .map(|m| m.id)
}

/// `rules.list`
pub(crate) async fn list(s: &Arc<Session>) -> Result<Vec<Rule>> {
    let mut all = s.store.rules().await?;
    describe(s, &mut all).await?;
    filters::shown(s);
    Ok(all)
}

/// Change the list of filters. Whoever closes the page does not want half of it, and servers have to hear of
/// all of it.
async fn change<T: Send + 'static, W>(
    s: &Arc<Session>,
    work: impl FnOnce(Arc<Session>) -> W,
) -> Result<T>
where
    W: Future<Output = Result<T>> + Send + 'static,
{
    let (me, work) = (s.clone(), work(s.clone()));
    let all = async move {
        let books = me.filters.books().await;
        let result = work.await;
        filters::watch(&me).await;
        drop(books);
        filters::changed(&me);
        result
    };
    s.finish(all).await
}

/// `rules.save`
pub(crate) async fn save(s: &Arc<Session>, rule: Rule) -> Result<Rule> {
    let mut saved = change(s, |s| async move { store(&s, rule).await }).await?;
    s.rules
        .unjudged
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&saved.id);
    describe(s, std::slice::from_mut(&mut saved)).await?;
    Ok(saved)
}

async fn store(s: &Arc<Session>, mut rule: Rule) -> Result<Rule> {
    // Decided here, whatever the interface sends back.
    (rule.on_server, rule.server_note) = (false, None);
    rule.query = rule.query.trim().to_owned();
    let stored = s
        .store
        .rules()
        .await?
        .into_iter()
        .find(|r| rule.id.0 != 0 && r.id == rule.id);
    // A filter whose folder was deleted can at least be switched off.
    let only_off = !rule.enabled
        && stored.is_some_and(|old| {
            Rule {
                enabled: false,
                position: rule.position,
                ..old
            } == rule
        });
    if !only_off {
        check::check(s, &mut rule).await?;
    }
    if rule.name.trim().is_empty() {
        rule.name.clone_from(&rule.query);
    }
    filters::saving(s, &rule).await?;
    s.store.save_rule(rule).await
}

/// `rules.delete`
pub(crate) async fn delete(s: &Arc<Session>, req: RuleRef) -> Result<()> {
    change(s, |s| async move { s.store.delete_rule(req.rule_id).await }).await
}

/// `rules.reorder`
pub(crate) async fn reorder(s: &Arc<Session>, req: ReorderRulesReq) -> Result<()> {
    change(
        s,
        |s| async move { s.store.order_rules(req.rule_ids).await },
    )
    .await
}

/// What the user has to know about each filter.
async fn describe(s: &Arc<Session>, rules: &mut [Rule]) -> Result<()> {
    let mailboxes: HashSet<MailboxId> = s
        .store
        .mailboxes()
        .await?
        .into_iter()
        .map(|m| m.id)
        .collect();
    let held_back = forward::held_back(s).await?;
    let mut places = filters::explain(s, rules).await?;
    for rule in rules {
        let mut remarks = Vec::new();
        match read(&rule.query) {
            Err(e) => {
                let why = e.message.trim_end_matches('.');
                remarks.push(format!(
                    "It does nothing, because its conditions are not understood ({why})."
                ));
            }
            // Asked about no mail, this says whether the folders and labels exist that it is about.
            Ok(query) => match matching(s, &query, Vec::new()).await {
                Err(e) if e.kind == ErrorKind::Invalid => {
                    let why = e.message.trim_end_matches('.');
                    let why = why.replacen("There is", "there is", 1);
                    remarks.push(format!("It does nothing, because {why}."));
                }
                _ => {}
            },
        }
        let gone = |a: &RuleAction| match a {
            RuleAction::AddLabel { mailbox_id } | RuleAction::Move { mailbox_id } => {
                !mailboxes.contains(mailbox_id)
            }
            _ => false,
        };
        let (on_server, mut note) = places.remove(&rule.id).unwrap_or_default();
        if rule.actions.iter().all(gone) && !rule.actions.is_empty() && !rule.stop {
            // So it does not matter where.
            if remarks.is_empty() {
                remarks.push(
                    "It does nothing, because the folder or label it uses no longer exists.".into(),
                );
            }
            note = None;
        } else if rule.actions.iter().any(gone) {
            remarks.push("A folder or label it uses no longer exists.".into());
        }
        remarks.extend(held_back.get(&rule.id).cloned());
        let unjudged = s
            .rules
            .unjudged
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&rule.id)
            .copied();
        if let Some(n) = unjudged {
            let messages = if n == 1 {
                "message was"
            } else {
                "messages were"
            };
            remarks.push(format!(
                "When it was applied to older mail, {n} {messages} left out, because their text is not on this device."
            ));
        }
        remarks.extend(note);
        (rule.on_server, rule.server_note) =
            (on_server, Some(remarks.join(" ")).filter(|r| !r.is_empty()));
    }
    Ok(())
}

/// `rules.run`
pub(crate) async fn run(s: &Arc<Session>, req: RuleRef) -> Result<ActionRes> {
    // Whoever closes the page does not want half of it, and could not undo that either.
    let (tx, done) = tokio::sync::oneshot::channel();
    let session = s.clone();
    s.tasks.spawn(async move {
        let _ = tx.send(apply(&session, req.rule_id).await);
    });
    done.await
        .map_err(|_| Error::cancelled("Postrider was closed before the filter was through"))?
}

async fn apply(s: &Arc<Session>, id: RuleId) -> Result<ActionRes> {
    let rule = s.store.rules().await?.into_iter().find(|r| r.id == id);
    let rule = rule.ok_or_else(|| Error::not_found("This filter no longer exists"))?;
    if !rule.actions.iter().any(is_for_older_mail) {
        return Err(Error::invalid(
            "What this filter does only makes sense for new mail",
        ));
    }
    let query = read(&rule.query)?;
    run_over_all(s, Filter { rule, query }).await
}

fn is_for_older_mail(action: &RuleAction) -> bool {
    !matches!(
        action,
        RuleAction::Forward { .. } | RuleAction::Quiet | RuleAction::NeverJunk
    )
}

async fn run_over_all(s: &Arc<Session>, filter: Filter) -> Result<ActionRes> {
    let mailboxes = s.store.mailboxes().await?;
    let mut work: Vec<(MessageId, Vec<Action>)> = Vec::new();
    let mut unjudged = 0usize;
    for account in s.store.accounts().await? {
        // Mail of an account that is switched off rests, unless the filter is about just that one.
        if filter
            .rule
            .account_id
            .map_or(!account.enabled, |id| id != account.id)
        {
            continue;
        }
        let mut wish = Wish::default();
        wish.add(
            &filter.rule,
            &Boxes::new(&mailboxes, account.id, account.caps.multi_mailbox),
        );
        let actions = wish.actions();
        if actions.is_empty() {
            continue;
        }
        let mut after = MessageId(0);
        loop {
            let ids = s.store.messages_of(Some(account.id), after, PAGE).await?;
            let Some(last) = ids.last() else { break };
            after = *last;
            let found = matching(s, &filter.query, ids).await?;
            unjudged += found.text_needed.len();
            work.extend(found.matching.into_iter().map(|id| (id, actions.clone())));
        }
    }
    let unjudged = u32::try_from(unjudged).unwrap_or(u32::MAX);
    {
        let mut all = s
            .rules
            .unjudged
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if unjudged == 0 {
            all.remove(&filter.rule.id)
        } else {
            all.insert(filter.rule.id, unjudged)
        };
    }
    if work.is_empty() && unjudged > 0 {
        // "0 conversations" would sound as if there were none.
        return Err(Error::invalid(format!(
            "Nothing was changed. {unjudged} messages could not be checked, because their text is not on this device."
        )));
    }
    let done = s.store.act_on_each(work).await?;
    actions::stored(s, done.changes);
    Ok(ActionRes {
        undo: done.undo,
        count: done.count,
        error: done.error.map(Into::into),
    })
}
