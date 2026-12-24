//! What the user did, on its way to the server.

use super::Worker;
use crate::account::answer::Arriving;
use crate::account::backoff::{Backoff, Patience, refuses_us};
use crate::actions;
use crate::search::servers::newest_in;
use pr_store::{Answer, Changes, NextOperation, Operation};
use pr_types::{Error, ErrorKind, MailboxId, OpOutcome, RemoteOp, RemoteRef, Result};
use std::collections::HashSet;
use std::time::Duration;
use tokio::sync::MutexGuard;
use tokio::time::Instant;

const DAY: i64 = 24 * 3600;
/// Messages to remove from a drop box at a time.
const DISCARDS: usize = 100;
/// What it did not want to remove is left alone for so long.
const DISCARD_LATER: Duration = Duration::from_secs(DAY as u64);
/// So many other messages can have arrived in a mailbox since something was put there.
const OTHERS: usize = 10;
/// And so many if that was longer ago.
const NEWEST: usize = 200;
/// After so many attempts in vain nobody waits any more for what they were to tell.
const ENOUGH_LOOKS: u32 = 3;

/// A mailbox that is not kept here, and in which something has to be found.
pub(super) struct Look {
    /// The last attempt has worked, whether or not it was there.
    worked: bool,
    /// So many in a row have ended like the last one.
    times: Backoff,
    again_at: Instant,
}

impl Look {
    fn new(worked: bool) -> Self {
        Self {
            worked,
            times: Backoff::default(),
            again_at: Instant::now(),
        }
    }
}

impl Worker {
    /// Tell the server the next thing the user did.
    pub(super) async fn operation(&mut self) -> Result<()> {
        let account = self.account.clone();
        // Until the store has heard the answer, no sync may see its effect.
        let turn = account.turn().await;
        let mut next = NextOperation::default();
        let now = Instant::now();
        for rest in self.plan.left_out(now) {
            next = self
                .session
                .store
                .next_operation_except(account.id, rest)
                .await?;
            if next.operation.is_some() {
                break;
            }
        }
        let Some(op) = next.operation else {
            return self.nothing_to_send(now, turn, next.sync_first).await;
        };

        let (ids, messages) = (op.ids(), op.message_ids().len());
        let call = account.link.provider.apply(op.remote(), op.retry());
        let error = match account.answer(&Arriving::default(), call).await {
            Ok(outcome) => {
                self.works();
                let lost_in = lost_in(&op, &outcome);
                let some_worked = outcome.failed.len() + outcome.missing.len() < messages;
                if outcome.mailbox.is_some() {
                    self.plan.list_again(Instant::now());
                }
                let answer = self.session.store.complete(op, outcome).await?;
                drop(turn);
                match self.answered(answer).await {
                    // Single messages are to be tried again.
                    Some(rest) => {
                        let e = Error::protocol("The server has not changed all of the messages");
                        self.plan.operations_failed(
                            Instant::now(),
                            ids,
                            &e.with_retry_after(rest),
                            some_worked,
                        );
                    }
                    None => self.plan.operations_over(&ids),
                }
                match lost_in {
                    // The next sync finds the new address.
                    Some(target) if self.plan.covers(&target) => self.plan.changed(&target),
                    Some(target) => *self.put_away.entry(target).or_default() += messages,
                    None => {}
                }
                return Ok(());
            }
            // This is about the message that was to be uploaded. The store itself did not have a say yet.
            Err(e) if e.kind == ErrorKind::Storage => Error::protocol(e.message),
            Err(e) => e,
        };
        let answer = self
            .session
            .store
            .fail(op, &self.for_the_store(&ids, &error))
            .await?;
        drop(turn);
        let given_up = !answer.refused.is_empty();
        let rest = self.answered(answer).await;
        // What it is about, or where it leads, may have another name by now. The list comes first.
        let is_unknown = matches!(error.kind, ErrorKind::NotFound | ErrorKind::StateExpired);
        if is_unknown {
            self.plan.list_again(Instant::now());
        }
        if rest.is_none() && (given_up || !is_unknown) {
            // That was a clear answer. The next one can follow at once.
            self.works();
            self.plan.operations_over(&ids);
            return Ok(());
        }
        if given_up {
            // Some of them. What was waiting behind those can be sent.
            self.plan.may_send();
        }
        if !account.was_woken() {
            self.operation_failed = self
                .plan
                .operations_failed(Instant::now(), ids, &error, false);
        }
        Err(error)
    }

    /// What is left in the queue has rested at that moment, or something else has to happen before.
    async fn nothing_to_send(
        &mut self,
        asked_at: Instant,
        turn: MutexGuard<'_, ()>,
        sync_first: Vec<MailboxId>,
    ) -> Result<()> {
        // Where some messages are now can only be read in their mailboxes. If that has not been possible for minutes,
        // whatever the user has done to them is not going to happen.
        for older in [false, true] {
            let silent: HashSet<&str> = self.plan.unreadable(Instant::now(), older).collect();
            let silent = self
                .names
                .iter()
                .filter(|(_, name)| silent.contains(name.as_str()))
                .map(|(m, _)| *m)
                .collect();
            let answer = self.give_up_waiting(silent, older).await?;
            if !answer.refused.is_empty() || !answer.changes.is_empty() {
                drop(turn);
                self.answered(answer).await;
                // Perhaps there was something behind it.
                self.plan.may_send();
                return Ok(());
            }
        }
        drop(turn);

        let first: Vec<String> = sync_first
            .iter()
            .filter_map(|m| self.names.get(m).cloned())
            .collect();
        self.plan.operations_wait_for(asked_at, &first);
        self.looked_into
            .retain(|mailbox, _| first.contains(mailbox));
        for mailbox in first {
            let is_time = self
                .looked_into
                .get(&mailbox)
                .is_none_or(|l| l.again_at <= Instant::now());
            if is_time && !self.plan.covers(&mailbox) {
                self.put_away.insert(mailbox, NEWEST);
            }
        }
        for (mailbox, n) in std::mem::take(&mut self.put_away) {
            self.look_into(mailbox, n + OTHERS).await?;
        }
        if let Some(at) = self.looked_into.values().map(|l| l.again_at).min() {
            self.plan.may_send_at(at);
        }
        Ok(())
    }

    /// `older`: these mailboxes can be read, but not their older mail.
    async fn give_up_waiting(&self, mailboxes: Vec<MailboxId>, older: bool) -> Result<Answer> {
        if mailboxes.is_empty() {
            return Ok(Answer::default());
        }
        let error = Error::protocol(
            "The server does not let us read this mailbox at the moment. Try again later.",
        );
        self.session
            .store
            .give_up_waiting(self.account.id, mailboxes, older, &error)
            .await
    }

    /// The store gives up an operation after a few attempts, but not because of errors that say nothing
    /// about it. When the connection is lost each time the same thing is tried, this is one that does.
    fn for_the_store(&self, ids: &[i64], error: &Error) -> Error {
        let lost = matches!(error.kind, ErrorKind::Network | ErrorKind::Timeout);
        if self.account.was_woken() {
            error.clone()
        } else if lost && self.plan.have_failed(ids) {
            Error::protocol(
                "The connection to the server was lost each time this was tried. Try again later.",
            )
        } else if refuses_us(error.kind) && self.lets_us_in {
            Error::protocol(error.message.clone())
        } else {
            error.clone()
        }
    }

    /// Something was put into a mailbox that is not kept here, and the server has not said under which address.
    /// No sync will tell, and until it is known nothing else can be done with it.
    async fn look_into(&mut self, mailbox: String, newest: usize) -> Result<()> {
        let Some(id) = self
            .names
            .iter()
            .find(|(_, name)| **name == mailbox)
            .map(|(id, _)| *id)
        else {
            return Ok(());
        };
        let account = self.account.clone();
        // It counts like a sync, and nothing may be moved meanwhile.
        let turn = account.turn().await;
        let newest = u32::try_from(newest).unwrap_or(u32::MAX);
        let found = newest_in(&self.session, &account, mailbox.clone(), newest).await;
        let changes = match &found {
            // Whatever was to turn up in there and has not is not there any more.
            Ok(_) => self.session.store.looked_into(id).await?,
            Err(_) => Changes::default(),
        };
        drop(turn);
        self.session.tell(changes);
        let look = self
            .looked_into
            .entry(mailbox)
            .or_insert_with(|| Look::new(found.is_ok()));
        if std::mem::replace(&mut look.worked, found.is_ok()) != found.is_ok() {
            look.times.reset();
        }
        // If the store asks for the same again although it has worked, there is no hurry.
        let patience = if look.worked {
            Patience::SHORT
        } else {
            Patience::STUBBORN
        };
        look.again_at = Instant::now() + self.session.pace(look.times.in_vain(patience));
        let is_hopeless = !look.worked && look.times.times() >= ENOUGH_LOOKS;
        match found {
            Ok(_) => self.plan.may_send(),
            // If anything else does not work either, the next piece of work finds out.
            Err(error) => {
                tracing::warn!(account = account.id.0, %error, "a message was not looked for");
                if is_hopeless {
                    let answer = self.give_up_waiting(vec![id], false).await?;
                    self.answered(answer).await;
                    self.plan.may_send();
                }
            }
        }
        Ok(())
    }

    /// Returns how long the server wants us to wait, if something is left to be tried again.
    async fn answered(&mut self, answer: Answer) -> Option<Duration> {
        let Answer {
            changes,
            refused,
            rest,
        } = answer;
        self.session.tell(changes);
        for r in &refused {
            // The user hears only of what they have done. Not of what filters do, or an undo.
            tracing::warn!(account = self.account.id.0, error = %r.error, "a change was refused and taken back");
        }
        if !refused.is_empty() {
            actions::refused(&self.session, &self.account, refused).await;
        }
        rest
    }

    /// Free the drop box from what has been safely here for so many days. That is how long the user wants it to
    /// stay there, for other devices.
    pub(super) async fn discard(&mut self) -> Result<()> {
        let now = Instant::now();
        let Some(days) = self.account.keep_days else {
            self.plan.discarded(now);
            return Ok(());
        };
        let since = self.session.now().saturating_sub(i64::from(days) * DAY);
        self.left_there.retain(|_, until| *until > now);
        let limit = u32::try_from(DISCARDS + self.left_there.len()).unwrap_or(u32::MAX);
        let mut old = self
            .session
            .store
            .discardable(self.account.id, since, limit)
            .await?;
        old.retain(|(id, _)| !self.left_there.contains_key(id));
        old.truncate(DISCARDS);
        if old.is_empty() {
            self.plan.discarded(now);
            return Ok(());
        }
        let account = self.account.clone();
        let _turn = account.turn().await;
        let refs = old.iter().map(|(_, at)| at.clone()).collect();
        let call = account
            .link
            .provider
            .apply(RemoteOp::Discard { refs }, false);
        let outcome = account.answer(&Arriving::default(), call).await?;
        self.works();
        let refused: HashSet<&RemoteRef> = outcome.failed.iter().map(|(at, _)| at).collect();
        let (left, gone): (Vec<_>, Vec<_>) =
            old.into_iter().partition(|(_, at)| refused.contains(at));
        if gone.is_empty() {
            // Perhaps it wants none of them. There is no need to find out all at once.
            self.plan.discarded(now);
        }
        // Nothing is lost if they stay there.
        let until = now + self.session.pace(DISCARD_LATER);
        self.left_there
            .extend(left.into_iter().map(|(id, _)| (id, until)));
        self.session
            .store
            .discarded(gone.into_iter().map(|(id, _)| id).collect())
            .await
    }
}

/// The mailbox an operation has put something into, if the server has not said where it is there.
fn lost_in(op: &Operation, outcome: &OpOutcome) -> Option<String> {
    match op.remote() {
        RemoteOp::Move { refs, to, .. } => {
            // An id stays the same unless the server says otherwise, a number never does.
            let numbered = refs.iter().any(|r| matches!(r, RemoteRef::Uid { .. }));
            let silent = outcome
                .moved
                .iter()
                .filter(|(_, new)| new.is_none())
                .count();
            let mentioned = outcome.moved.len() + outcome.missing.len() + outcome.failed.len();
            (silent > 0 || numbered && mentioned < refs.len()).then_some(to)
        }
        RemoteOp::Append { mailbox, .. } => outcome.created.is_none().then_some(mailbox),
        // Another message, which nobody here knows yet.
        RemoteOp::Copy { to, .. } => Some(to),
        _ => None,
    }
}
