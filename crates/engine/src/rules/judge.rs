//! Which messages the filters mean.
//!
//! All messages of a portion are judged together, one question to the store for each filter. A filter
//! that needs a text which is not here yet cannot decide, and those behind it cannot either, because
//! it might be the one that says "stop here". Such a message waits, while the others go on.

use super::{Boxes, Filter, Wish};
use crate::session::Session;
use pr_store::{Expr, Query, Term};
use pr_types::api::RuleAction;
use pr_types::{Error, ErrorKind, MessageId, Result, RuleId};
use std::collections::HashSet;

/// Read the conditions of a filter. `Invalid` with the reason if a part of them cannot be understood,
/// or if there are none: a filter for all mail has to say so.
pub(super) fn read(query: &str) -> Result<Query> {
    let (query, error) = Query::parse(query, false);
    match error {
        Some(e) => Err(Error::invalid(e.message)),
        None if query.is_empty() => Err(Error::invalid(
            "This filter has no conditions. If it is for all mail, write in:anywhere.",
        )),
        None => Ok(query),
    }
}

/// A message about which the filters have to decide.
#[derive(Debug, Default)]
pub(crate) struct Case {
    pub id: MessageId,
    /// It is in Junk, where filters leave it alone unless one of them says that it never belongs there.
    pub junk: bool,
    /// Its text will not come, so nobody can say that a filter means what is written in it.
    pub without_text: bool,
    /// What the filters want. Only complete if it does not wait.
    pub wish: Wish,
    /// Which filters want it, in their order.
    pub meant: Vec<RuleId>,
    /// A filter has to see the text first.
    pub waits: bool,
    /// A filter said that those behind it need not be asked.
    over: bool,
}

impl Case {
    pub fn new(id: MessageId, junk: bool, without_text: bool) -> Self {
        Self {
            id,
            junk,
            without_text,
            ..Self::default()
        }
    }
}

/// Let the filters decide, in their order.
pub(crate) async fn decide(
    s: &Session,
    filters: &[Filter],
    boxes: &Boxes,
    cases: &mut [Case],
) -> Result<()> {
    if cases.iter().any(|c| c.junk) {
        let rescuing = |f: &&Filter| f.rule.actions.contains(&RuleAction::NeverJunk);
        for f in filters.iter().filter(rescuing) {
            for c in meant(s, f, cases, |c| c.junk).await? {
                // From here on it is mail like any other.
                (c.junk, c.wish.not_junk) = (false, true);
            }
        }
    }
    for f in filters {
        for c in meant(s, f, cases, |c| !c.junk).await? {
            c.wish.add(&f.rule, boxes);
            c.meant.push(f.rule.id);
            c.over = f.rule.stop;
        }
    }
    let (by_words, others): (Vec<&Filter>, Vec<&Filter>) =
        filters.iter().partition(|f| reads_words(f.query.expr()));
    let is_one = |rule: RuleId| by_words.iter().any(|f| f.rule.id == rule);
    for c in cases {
        if c.wish.forward.iter().any(|(rule, _)| is_one(*rule)) {
            keep_secret(s, &others, c).await?;
        }
    }
    Ok(())
}

/// The search can know by now what an encrypted message is about, and filters ask the same index. Nobody else is
/// to learn anything from that, so a filter that forwards cannot go by the words of such a message (X8).
/// `others`: the filters that do not go by words.
async fn keep_secret(s: &Session, others: &[&Filter], case: &mut Case) -> Result<()> {
    let message = match s.store.message(case.id).await {
        Err(e) if e.kind == ErrorKind::NotFound => return Ok(()),
        m => m?,
    };
    let everybody_knows = |inner: &String| *inner == message.headers.subject;
    if message.inner_subject.as_ref().is_none_or(everybody_knows) {
        return Ok(());
    }
    let meant = &case.meant;
    case.wish.forward.retain_mut(|(rule, address)| {
        let is_it = |a: &RuleAction| matches!(a, RuleAction::Forward { to } if to.eq_ignore_ascii_case(address));
        let wants = |f: &&&Filter| meant.contains(&f.rule.id) && f.rule.actions.iter().any(is_it);
        let other = others.iter().find(wants);
        other.inspect(|f| *rule = f.rule.id).is_some()
    });
    Ok(())
}

fn reads_words(query: &Expr) -> bool {
    match query {
        Expr::All(parts) | Expr::Any(parts) => parts.iter().any(reads_words),
        Expr::Not(part) => reads_words(part),
        Expr::Is(term) => matches!(term, Term::Anywhere(_) | Term::Subject(_)),
    }
}

/// Those of the cases a filter is `asked` about that it means.
async fn meant<'a>(
    s: &Session,
    filter: &Filter,
    cases: &'a mut [Case],
    asked: impl Fn(&Case) -> bool,
) -> Result<Vec<&'a mut Case>> {
    let open = |c: &Case| !c.over && !c.waits && asked(c);
    let ids: Vec<MessageId> = cases.iter().filter(|c| open(c)).map(|c| c.id).collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let found = match s.store.matching(&filter.query, ids).await {
        Ok(found) => found,
        // Nothing can be stored at the moment, so nothing should be decided.
        Err(e)
            if matches!(
                e.kind,
                ErrorKind::Storage | ErrorKind::Cancelled | ErrorKind::Locked
            ) =>
        {
            return Err(e);
        }
        Err(e) => {
            tracing::warn!(kind = ?e.kind, "a filter could not be applied");
            return Ok(Vec::new());
        }
    };
    let matching: HashSet<MessageId> = found.matching.into_iter().collect();
    let unclear: HashSet<MessageId> = found.text_needed.into_iter().collect();
    let mut out = Vec::new();
    for c in cases.iter_mut().filter(|c| open(c)) {
        if matching.contains(&c.id) {
            out.push(c);
        } else if unclear.contains(&c.id) && !c.without_text {
            c.waits = true;
        }
    }
    Ok(out)
}
