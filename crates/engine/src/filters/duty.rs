//! Whose task it is to forward a message.
//!
//! Several computers can see the same message, and each of them finds out that a filter wants to forward it.
//! One of them has to do that, and only if the server has not done it. The server says on the message that it
//! has ([`forwards`](super::forwards)). Among the computers, it is the task of the one on which the filter was
//! saved last ([`Home`]). All of them read that in the script, so they look at it before they send anything.
//! With a receipt on the message that is not necessary, as long as a script that is known here explains it.

use super::forwards::Step;
use super::keeper::{self, load, store};
use super::note::Note;
use super::office::forwards;
use super::shared::Home;
use crate::account::Account;
use crate::compute::compute;
use crate::rules;
use crate::session::Session;
use pr_store::Query;
use pr_types::api::{self, Rule};
use pr_types::{AccountId, ErrorKind, Flags, MessageId, Priority, Result, RuleId, Timestamp};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// How long to wait for a server that may have forwarded something. If it cannot be reached by then, what
/// we know has to do.
const PATIENCE: Duration = Duration::from_secs(10);
/// A new script leaves alone what the one before could have forwarded in another way. So its receipts can
/// be read with what we knew this long before the message came.
const GOOD_FOR: i64 = 3600;

/// A message that a filter wants to forward.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Forward<'a> {
    pub rule: RuleId,
    pub to: &'a str,
    pub message: MessageId,
    /// When the filter has decided so.
    pub at: Timestamp,
}

/// The user is about to save this filter on this computer. With the books in hand, and before it is
/// stored: if the program ends between the two, no harm is done.
pub(crate) async fn saving(s: &Arc<Session>, rule: &Rule) -> Result<()> {
    if rule.id.0 == 0 {
        // Whatever has no name yet was made here.
        return Ok(());
    }
    for account in s.store.accounts().await? {
        if let Some(mut note) = load(s, &account).await?
            && note.saving(rule)
        {
            store(s, account.id, note).await?;
        }
    }
    Ok(())
}

/// Whether this computer has to forward it: not if the server has done so, or if it is the task of another
/// computer.
pub(crate) async fn is_ours(
    s: &Arc<Session>,
    account: &Arc<Account>,
    forward: Forward<'_>,
) -> Result<bool> {
    if account.link.filters.is_none() {
        return Ok(true);
    }
    let row = s.store.account(account.id).await?;
    let Some(mut note) = note_about(s, &row, forward.rule).await? else {
        return Ok(true);
    };
    let message = match s.store.message(forward.message).await {
        // Whoever wants to send it finds that out.
        Err(e) if e.kind == ErrorKind::NotFound => return Ok(true),
        m => m?,
    };
    let question = Question {
        rule: forward.rule,
        to: forward.to,
        received_at: message.received_at,
        has_receipt: message.flags.contains(Flags::FORWARDED),
        decided_at: forward.at,
    };
    let device = keeper::device(s).await?;
    let mut has_looked = false;
    loop {
        let mut answers = HashMap::new();
        if question.has_receipt {
            for text in note.seen.ledger.questions(question.received_at) {
                let is_met = meets(s, account, text, forward.message).await?;
                answers.insert(text.to_owned(), is_met);
            }
        }
        let meets = |query: &str| answers.get(query).copied().flatten();
        match note.whose(&question, &device, has_looked, meets) {
            Answer::Ours => return Ok(true),
            Answer::Others => return Ok(false),
            Answer::Look => {}
        }
        s.filters.desk(account.id).look(PATIENCE).await;
        has_looked = true;
        let Some(new) = note_about(s, &row, forward.rule).await? else {
            return Ok(true);
        };
        note = new;
    }
}

/// What is known, with this filter in it. A filter that nobody knows was made here, or somebody is just taking it
/// over from the server, or the program has ended in the middle of that. Only the first one may forward anything.
async fn note_about(
    s: &Arc<Session>,
    account: &api::Account,
    rule: RuleId,
) -> Result<Option<Note>> {
    let note = load(s, account).await?;
    if note.as_ref().is_none_or(|n| n.key(rule).is_some()) {
        return Ok(note);
    }
    let _books = s.filters.books().await;
    let Some(mut office) = keeper::open(s, account.id).await? else {
        return Ok(None);
    };
    let known = compute(move || {
        office.ours();
        office.note
    });
    known.await.map(Some)
}

/// Whether a message meets a query. `None` if that names a folder or label that is gone by now.
async fn meets(
    s: &Arc<Session>,
    account: &Arc<Account>,
    query: &str,
    id: MessageId,
) -> Result<Option<bool>> {
    let (query, _) = Query::parse(query, false);
    let ask = || rules::matching(s, &query, vec![id]);
    let mut answer = match ask().await {
        Err(e) if e.kind == ErrorKind::Invalid => return Ok(None),
        answer => answer?,
    };
    if !answer.text_needed.is_empty() {
        drop(account.texts(s, &[id], Priority::Background).await);
        answer = ask().await?;
    }
    Ok(Some(!answer.matching.is_empty()))
}

/// Whether the server says on messages of this account what it has forwarded. Nobody else must leave the
/// same mark there then.
pub(crate) fn leaves_receipts(s: &Session, account: AccountId) -> bool {
    s.account(account).is_ok_and(|a| a.link.filters.is_some())
}

/// Who forwards a message to an address, for a filter?
#[derive(Debug, Clone, Copy)]
pub(super) struct Question<'a> {
    pub rule: RuleId,
    pub to: &'a str,
    pub received_at: Timestamp,
    /// Something has forwarded the message already.
    pub has_receipt: bool,
    /// When the filter has decided so.
    pub decided_at: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Answer {
    /// This computer.
    Ours,
    /// The server has done it, or it is the task of another computer.
    Others,
    /// To say that, somebody has to look at the server first.
    Look,
}

impl Note {
    /// The user saves a filter that the server knows. Returns whether that changes anything.
    pub fn saving(&mut self, rule: &Rule) -> bool {
        let Some(known) = self.known.iter_mut().find(|k| k.id == rule.id) else {
            return false;
        };
        let to = forwards(rule);
        // Somebody who only switches a filter off may have been surprised by it.
        if !rule.enabled || to.is_empty() && known.approved.is_empty() {
            return false;
        }
        known.approved = to;
        // Whoever saves a filter that forwards has it forwarded from here, unless the server does it.
        known.claimed = known.claimed.saturating_add(1);
        true
    }

    /// `device`: this computer. `has_looked`: somebody has just tried to look at the server, so what is known
    /// now has to do. `meets` says whether the message meets a query, if anybody can.
    pub fn whose(
        &self,
        q: &Question<'_>,
        device: &str,
        has_looked: bool,
        meets: impl Fn(&str) -> Option<bool>,
    ) -> Answer {
        let enough = if q.has_receipt {
            q.received_at.saturating_sub(GOOD_FOR)
        } else {
            q.decided_at
        };
        if self.looked < enough && !has_looked {
            return Answer::Look;
        }
        if q.has_receipt {
            // Otherwise nobody knows which was first, if both were in the same second.
            let is_answer = has_looked && self.failure.is_none();
            let is_known = self.looked > q.decided_at || is_answer && self.looked == q.decided_at;
            match self.explain(q, meets) {
                Some(true) => return Answer::Others,
                Some(false) => {}
                // No script has done that, so somebody has forwarded it by hand.
                None if is_known => {}
                // It can be a script that nobody here has heard of: one of another computer, or our own if the
                // answer to it got lost.
                None if !has_looked => return Answer::Look,
                None => return Answer::Others,
            }
        }
        if self.is_ours(q.rule, q.to, q.received_at, device) {
            Answer::Ours
        } else {
            Answer::Others
        }
    }

    /// Whether the receipt on a message is about this filter or this address. `None` if it is not from any
    /// script that is known here.
    fn explain(&self, q: &Question<'_>, meets: impl Fn(&str) -> Option<bool>) -> Option<bool> {
        if self.seen.blind {
            // The script of somebody else. It has forwarded something, and nobody can say for which filter.
            return Some(true);
        }
        let key = self.key(q.rule).map(|k| k.key.as_str());
        let is_about_it = |step: &&Step| {
            Some(step.key.as_str()) == key || step.to.iter().any(|t| t.eq_ignore_ascii_case(q.to))
        };
        let done = self.seen.ledger.done(q.received_at, meets);
        (!done.is_empty()).then(|| done.iter().any(is_about_it))
    }

    /// Whether this computer has to forward what the server does not.
    pub fn is_ours(&self, rule: RuleId, to: &str, received_at: Timestamp, device: &str) -> bool {
        let Some(known) = self.key(rule) else {
            // Nobody but us has ever heard of it.
            return true;
        };
        let is_home =
            known.homes.is_empty() || Home::responsible(&known.homes, received_at) == Some(device);
        is_home && known.approved.iter().any(|a| a.eq_ignore_ascii_case(to))
    }
}
