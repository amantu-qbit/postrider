//! One portion of new mail: read what is new, let the filters decide, and settle it.

use super::{At, Desk, News, State, forward, own_addresses, server};
use crate::account::{Account, read::guarded};
use crate::compute::compute;
use crate::keys;
use crate::notify::{self, Headline};
use crate::rules::{self, Boxes, Case, Place};
use crate::session::Session;
use forward::Order;
use pr_mime::AuthServer;
use pr_store::{Arrival, Changes, Settled};
use pr_types::api::Action;
use pr_types::{Error, ErrorKind, MailboxRole, MessageHeaders, MessageId, Result, Timestamp};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Messages in one step. Each filter is asked once for all of them.
pub(super) const PORTION: usize = 200;
/// After this a message is judged without its text. The store forgets after a day that it was new.
pub(super) const PATIENCE: i64 = 12 * 3600;
/// Messages that wait for their text are read again in each step, so there cannot be any number of them.
const MOST_WAITING: usize = 1000;

#[derive(Default)]
pub(super) struct Step {
    pub changes: Changes,
    pub news: News,
    /// These have to wait for their texts, since now.
    pub texts: Vec<MessageId>,
    pub lessons: Vec<Lesson>,
    /// There may be more to do right away.
    pub more: bool,
}

pub(super) async fn step(
    session: &Arc<Session>,
    account: &Arc<Account>,
    desk: &Desk,
) -> Result<Step> {
    let _step = desk.step.lock().await;
    let store = &session.store;
    let now = session.now();
    let limit = PORTION + desk.lock().waiting.len();
    let mut portion = store
        .arrivals(account.id, u32::try_from(limit).unwrap_or(u32::MAX))
        .await?;
    let is_all = portion.len() < limit;
    let more = desk.lock().choose(&mut portion, is_all, now);
    session.arrivals.at(At::Read).await?;
    if portion.is_empty() {
        return Ok(Step::default());
    }

    let filters = rules::filters(store, account.id).await?;
    let mailboxes = store.mailboxes().await?;
    let accounts = store.accounts().await?;
    let own = own_addresses(&accounts);
    let mut boxes = Boxes::new(&mailboxes, account.id, account.caps().multi_mailbox);
    // It would go to Trash with everything that is in there.
    boxes.leave_out(&crate::mailboxes::doomed(session));
    // Hardly ever: the sender is written down as new only while it is in the inbox.
    let mut junk = HashSet::new();
    let elsewhere = |a: &&Arrival| !a.in_inbox && !a.muted;
    let (first, last) = (
        portion.iter().find(elsewhere),
        portion.iter().rfind(elsewhere),
    );
    if let (Some(first), Some(last)) = (first, last)
        && let Some(mailbox) = rules::with_role(&mailboxes, account.id, MailboxRole::Junk)
    {
        let before = MessageId(first.message_id.0 - 1);
        junk = rules::among(store, account.id, mailbox, before, last.message_id).await?;
    }

    let mut cases: Vec<Case> = {
        let state = desk.lock();
        let case = |a: &Arrival| {
            // What is here and still not enough will never be.
            let without_text = a.body_ready || state.without_text.contains(&a.message_id);
            Case::new(a.message_id, junk.contains(&a.message_id), without_text)
        };
        portion.iter().filter(|a| !a.blocked).map(case).collect()
    };
    rules::decide(session, &filters, &boxes, &mut cases).await?;
    crate::filters::leave_out_what_is_done(session, account, &boxes, &portion, &mut cases).await?;
    session.arrivals.at(At::Judged).await?;

    let settings = session.settings();
    let mut decided = cases.into_iter();
    let mut out = Step {
        more,
        ..Step::default()
    };
    let (mut settled, mut orders) = (Vec::with_capacity(portion.len()), Vec::new());
    for a in portion {
        if a.blocked {
            settled.push(Settled {
                message_id: a.message_id,
                actions: vec![Action::Junk],
            });
            continue;
        }
        let Some(mut case) = decided.next() else {
            break;
        };
        if case.waits {
            out.texts.push(a.message_id);
            continue;
        }
        let in_inbox = a.in_inbox || case.wish.not_junk && junk.contains(&a.message_id);
        if !in_inbox && !a.muted {
            // Somebody was faster. Where they have put it, it stays.
            case.wish.place = Place::Unsaid;
        }
        let mut actions = Vec::new();
        if junk.contains(&a.message_id) && !case.junk {
            actions.push(Action::NotJunk);
        }
        actions.extend(case.wish.actions());
        settled.push(Settled {
            message_id: a.message_id,
            actions,
        });

        let from = a.headers.from.first();
        let is_own = from.is_some_and(|f| own.contains(&f.email.to_lowercase()));
        for (rule, to) in std::mem::take(&mut case.wish.forward) {
            orders.push(Order {
                id: forward::identity(&account.email, &to, a.message_id, &a.headers),
                rule,
                account: account.id,
                message: a.message_id,
                to,
                at: now,
                state: forward::State::Open,
            });
        }
        let tab = case.wish.tab.filter(|_| !a.category_chosen);
        let tab = tab.unwrap_or(a.category);
        let is_silent = a.muted || case.wish.quiet || case.wish.read || !a.unread || is_own;
        if in_inbox && case.wish.stays() && !is_silent && notify::wants(&settings, tab) {
            out.news.add(Headline {
                snippet: a.snippet,
                ..Headline::new(a.thread_id, a.received_at, &a.headers)
            });
        }
        if !case.junk && !case.wish.discards() {
            out.lessons.push(Lesson {
                headers: a.headers,
                received_at: a.received_at,
                in_inbox: a.in_inbox,
                is_own,
            });
        }
    }

    // Before the store forgets that these are new. If the program ends in between, they are decided
    // about once more, and what is to be forwarded is recognised.
    let forwards = !orders.is_empty();
    forward::order(session, orders).await?;
    session.arrivals.at(At::Ordered).await?;
    let done: Vec<MessageId> = settled.iter().map(|s| s.message_id).collect();
    if !settled.is_empty() {
        out.changes = store.settle_arrivals(account.id, settled).await?;
    }
    {
        let mut state = desk.lock();
        for id in done {
            state.without_text.remove(&id);
        }
        state.waiting.extend(out.texts.iter().map(|id| (*id, now)));
    }

    // From here on nothing is a reason to return an error: everybody has to hear of what was done.
    let _ = session.arrivals.at(At::Settled).await;
    if forwards && let Err(e) = forward::resume(session, account.id).await {
        tracing::warn!(kind = ?e.kind, "mail to be forwarded has to wait");
    }
    Ok(out)
}

impl State {
    /// Leave those that wait for their text out of what was read, and no more than a portion in it.
    /// Forget about messages that are not new any more. Returns whether there are others to come.
    fn choose(&mut self, portion: &mut Vec<Arrival>, is_all: bool, now: Timestamp) -> bool {
        let last = if is_all {
            None
        } else {
            portion.last().map(|a| a.message_id)
        };
        let there: HashSet<MessageId> = portion.iter().map(|a| a.message_id).collect();
        let is_gone = |id: &MessageId| last.is_none_or(|last| *id <= last) && !there.contains(id);
        self.waiting.retain(|id, _| !is_gone(id));
        self.without_text.retain(|id| !is_gone(id));

        for a in portion.iter().filter(|a| a.body_ready) {
            self.waiting.remove(&a.message_id);
        }
        let mut surplus = self.waiting.len().saturating_sub(MOST_WAITING);
        let tired: Vec<MessageId> = self
            .waiting
            .iter()
            .filter(|(_, since)| {
                let is_surplus = surplus > 0;
                surplus = surplus.saturating_sub(1);
                is_surplus || now.saturating_sub(**since) > PATIENCE
            })
            .map(|(id, _)| *id)
            .collect();
        for id in tired {
            self.waiting.remove(&id);
            self.without_text.insert(id);
        }
        portion.retain(|a| !self.waiting.contains_key(&a.message_id));
        let more = !is_all || portion.len() > PORTION;
        portion.truncate(PORTION);
        more
    }

    /// Texts were asked for, and some could not be had. Returns whether any message can be judged now.
    /// `in_turn`: the server was not asked again for addresses that have changed.
    pub(super) fn texts_came(
        &mut self,
        asked: &[MessageId],
        failed: Vec<(MessageId, Error)>,
        in_turn: bool,
    ) -> bool {
        let failed: HashMap<MessageId, Error> = failed.into_iter().collect();
        let mut any = false;
        for id in asked {
            match failed.get(id) {
                Some(e) if may_come_later(e) || in_turn && e.kind == ErrorKind::NotFound => {}
                failure => {
                    // Otherwise it has been decided about in the meantime.
                    let still_waits = self.waiting.remove(id).is_some();
                    if still_waits && failure.is_some() {
                        self.without_text.insert(*id);
                    }
                    any |= still_waits;
                }
            }
        }
        any
    }
}

/// Says something about the connection, not about the message.
fn may_come_later(e: &Error) -> bool {
    e.is_transient()
        || e.kind.needs_user()
        || matches!(e.kind, ErrorKind::Cancelled | ErrorKind::Storage)
}

/// A message that something can be learned from.
pub(super) struct Lesson {
    headers: MessageHeaders,
    received_at: Timestamp,
    in_inbox: bool,
    is_own: bool,
}

/// Keys and people, from mail that is really from whom it says, or at least not known to be forged.
/// What is lost if the program ends before this comes with the next message from the same people.
pub(super) async fn learn(
    session: &Arc<Session>,
    desk: &Desk,
    server: Option<AuthServer>,
    lessons: Vec<Lesson>,
) {
    if lessons.is_empty() {
        return;
    }
    let judged = compute(move || {
        let judge = |l: Lesson| {
            let genuine =
                guarded(|| pr_mime::auth_verdict(&l.headers, server.as_ref()).dmarc != Some(false));
            let carries = guarded(|| server::carries(&l.headers, server.as_ref())).unwrap_or(true);
            (l, genuine.unwrap_or(false), carries)
        };
        lessons.into_iter().map(judge).collect::<Vec<_>>()
    });
    let Ok(judged) = judged.await else { return };
    {
        let mut state = desk.lock();
        judged
            .iter()
            .filter(|(l, _, _)| l.in_inbox)
            .for_each(|(_, _, carries)| state.lookout.saw(*carries));
    }
    let genuine: Vec<Lesson> = judged
        .into_iter()
        .filter(|(_, genuine, _)| *genuine)
        .map(|(l, _, _)| l)
        .collect();
    let newest = genuine
        .iter()
        .map(|l| l.received_at)
        .max()
        .unwrap_or_default()
        .min(session.now());
    let others = genuine
        .iter()
        .filter(|l| !l.is_own)
        .filter_map(|l| l.headers.from.first());
    let people: Vec<String> = others.map(|a| a.email.clone()).collect();
    let mail = genuine
        .into_iter()
        .map(|l| (l.headers, l.received_at))
        .collect();
    let (heard, learned) = tokio::join!(
        session.store.heard_from(people, newest),
        keys::learn(session, mail)
    );
    if let Err(e) = heard.and(learned) {
        tracing::warn!(kind = ?e.kind, "nothing could be learned from new mail");
    }
}
