//! Messages on their way out.
//!
//! A message consists of one or more *copies*: with encryption every Bcc recipient gets one of their
//! own. Each has its own envelope and state, and is sent at most once.
//!
//! Everything here is on disk before it returns, whatever happens to the machine.
//!
//! # At most once
//!
//! [`Store::next_sending`] marks a copy as being sent before anybody sees it. Taking the message back
//! is refused from then on, so of the sender and the user exactly one wins. A copy that is still
//! marked when the store is opened was perhaps sent, perhaps not: it is *in doubt*, like one whose
//! sender could not tell. Such a copy is never handed out again by itself. The user decides, or the
//! server does by having put it into Sent, which proves that it was accepted.
//!
//! # What can be seen
//!
//! From the beginning the message has a row in `message`, with its text and what belongs into Sent.
//! It is in its conversation, but in no mailbox. The copy that turns up in Sent takes over that row,
//! whenever it comes, or [`Store::file_in_sent`] moves it there. Either way it is the same row, so
//! the message is never seen twice, and never missing.
//!
//! A letter of our own, see below, is different: the user has not written it, and it would only appear
//! at the end of a conversation to be gone a second later. Its conversation shows it only once the
//! user has to do something about it, from then on until it has left the outbox. The outbox itself
//! always shows it.
//!
//! # When it is over
//!
//! An entry goes when every copy was accepted, the user knows about everybody who was rejected, and
//! the message is in Sent. Until then everything stays that can still be needed: files of copies for
//! trying again, and the draft for taking the message back, which is possible until somebody has it.
//!
//! # Letters of our own
//!
//! The program also writes by itself: it forwards for a filter, confirms that something was read,
//! answers invitations ([`Outgoing::keep`] is false). It can note only after [`Store::enqueue`] has
//! returned that this is done. If it ends in between, it writes the same letter again, and that must
//! not go out twice. So the Message-ID of such a letter is made from what has caused it, and is
//! remembered here, for each account, in the same transaction that puts the letter into the outbox.
//! Whoever comes with it again gets the answer of the first time, and nothing else happens, whatever
//! has become of the letter: it may still wait, be in doubt, have failed, or have been sent or taken
//! back long ago. It is forgotten 30 days after it has left the outbox. One that has failed, or that
//! somebody has refused, stays there until the user has dealt with it.

mod entry;
mod letters;
mod post;
mod sending;
#[cfg(test)]
mod tests;

pub(crate) use sending::interrupted;

use crate::db::{Commit, Lane};
use crate::{BodyText, Changes, NewFile, Store, StoredFile};
use pr_types::api::{Draft, OutboxItem, SendRes};
use pr_types::{
    AccountId, DraftId, Envelope, Error, Flags, MessageHeaders, MessageId, OutboxId, RemotePart,
    Result, SubmitReceipt, ThreadId, Timestamp,
};
use sending::Answer;

/// A message to be sent.
#[derive(Debug)]
pub struct Outgoing {
    /// Through which account.
    pub account_id: AccountId,
    /// As the user reads it in the conversation, Bcc included.
    pub headers: MessageHeaders,
    /// Structure of `sent_copy`, or of what is encrypted in it.
    pub parts: Vec<RemotePart>,
    /// The text, readable also if the message is encrypted: it stays on this device.
    pub body: BodyText,
    /// What is sent, and to whom.
    pub copies: Vec<OutgoingCopy>,
    /// What belongs into Sent, with the Bcc line. `None` if the first copy is the same.
    pub sent_copy: Option<NewFile>,
    /// Whether it belongs into Sent, like something the user has written. Otherwise nothing is left
    /// of it once it was sent, its conversation does not show it unless something goes wrong, and the
    /// recipients do not count as people the user writes to. A letter of that kind goes out once for
    /// each Message-ID, see "Letters of our own" above.
    pub keep: bool,
    /// When. Until then it can be taken back.
    pub send_at: Timestamp,
    /// The user chose the time: it is shown as scheduled, and [`Store::end_undo_periods`] leaves it
    /// alone.
    pub scheduled: bool,
    /// The conversation it belongs to, if that is known.
    pub thread_id: Option<ThreadId>,
    /// The message it answers or forwards, and the flag to set there once it is sent.
    pub related: Option<(MessageId, Flags)>,
    /// Archive the conversation now. Taken back by [`Store::cancel_sending`].
    pub archive: bool,
    /// The draft it was made from, and which version. `Conflict` if there is another one by now, or
    /// if its attachments have changed since somebody began to write the file of the first copy. The
    /// draft disappears, and comes back if sending is cancelled.
    pub draft: Option<(DraftId, u32)>,
}

/// One submission.
#[derive(Debug)]
pub struct OutgoingCopy {
    /// Who gets it.
    pub envelope: Envelope,
    /// Exactly what is transmitted.
    pub file: NewFile,
}

/// What to send next.
#[derive(Debug)]
pub enum NextSending {
    /// This copy, now. It is marked as being sent: if we are not told how that ended before the store
    /// is opened again, it counts as uncertain.
    Now(Box<Sending>),
    /// Nothing before this time.
    At(Timestamp),
    /// Nothing at all.
    Nothing,
}

/// A copy that is being sent.
#[derive(Debug, Clone)]
pub struct Sending {
    /// The message.
    pub outbox_id: OutboxId,
    /// Its account.
    pub account_id: AccountId,
    /// Which copy, opaque.
    pub copy: i64,
    /// Who gets it. After a rejection only those who are to be tried again.
    pub envelope: Envelope,
    /// What to transmit.
    pub message: StoredFile,
    /// How often it was tried before.
    pub attempts: u32,
    /// For the UI: that it is being sent.
    pub changes: Changes,
}

/// What became of a copy.
#[derive(Debug)]
pub struct Sent {
    /// The message as `outbox.list` shows it now.
    pub item: OutboxItem,
    /// No copy is left to be sent.
    pub finished: bool,
    /// For the UI.
    pub changes: Changes,
}

/// A message that has been sent, but is not in Sent on the server yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unfiled {
    /// The message.
    pub outbox_id: OutboxId,
    /// Its account.
    pub account_id: AccountId,
    /// When the last copy was handed over.
    pub sent_at: Timestamp,
    /// The server said that it keeps a copy itself, or is known to do so.
    pub expected: bool,
}

impl Store {
    /// Put a message into the outbox. It is shown in its conversation from now on.
    ///
    /// Without [`Outgoing::keep`] nothing happens if there was a letter with this Message-ID already.
    /// The answer is the same as then, without changes, and the letter may be gone from the outbox.
    pub async fn enqueue(&self, mut message: Outgoing) -> Result<(SendRes, Changes)> {
        // Before the transaction, because everybody else has to wait for that.
        for c in std::mem::take(&mut message.copies) {
            message.copies.push(OutgoingCopy {
                file: c.file.into_durable().await?,
                ..c
            });
        }
        if let Some(f) = message.sent_copy.take() {
            message.sent_copy = Some(f.into_durable().await?);
        }
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let sent = w.enqueue(message)?;
            Ok((sent, w.take_changes()?))
        })
        .await
    }

    /// The next copy that is due, by time. Accounts in `without` are left out, because they are not
    /// connected or one of their messages is being sent; and so are those that are switched off.
    ///
    /// If the clock was set back, undo periods and pauses after a failure begin anew, so that nobody
    /// has to wait for the old time to come round again. A time that the user chose stays as it is.
    pub async fn next_sending(
        &self,
        now: Timestamp,
        without: Vec<AccountId>,
    ) -> Result<NextSending> {
        let left_out = without.clone();
        // Most of the time there is nothing to do, and nothing to write.
        let next = self
            .read(Lane::Urgent, move |c| sending::peek(c, now, &left_out))
            .await?;
        match next {
            Some(next) => Ok(next),
            None => {
                self.write(Lane::Urgent, Commit::Durable, move |w| {
                    w.hand_out(now, &without)
                })
                .await
            }
        }
    }

    /// A copy has been accepted, at least for some recipients.
    pub async fn sent(&self, s: &Sending, receipt: SubmitReceipt) -> Result<Sent> {
        self.hear(s, Answer::Accepted(receipt)).await
    }

    /// A copy was not accepted by anybody, for certain. `retry_at`: `None` if the user has to do
    /// something about it.
    pub async fn sending_failed(
        &self,
        s: &Sending,
        error: &Error,
        retry_at: Option<Timestamp>,
    ) -> Result<Sent> {
        self.hear(s, Answer::Failed(error.clone(), retry_at)).await
    }

    /// Nobody knows whether a copy was accepted. Only the user can say what happens next.
    pub async fn sending_uncertain(&self, s: &Sending, error: &Error) -> Result<Sent> {
        self.hear(s, Answer::Uncertain(error.clone())).await
    }

    async fn hear(&self, s: &Sending, answer: Answer) -> Result<Sent> {
        let (entry, copy, attempt) = (s.outbox_id.0, s.copy, s.attempts.saturating_add(1));
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            w.hear(entry, copy, attempt, answer)
        })
        .await
    }

    /// Take a message back, with everything `enqueue` did, and return the draft. `Conflict` if one
    /// of its copies has been handed out: either nothing of it was sent, or it is too late. One that
    /// was refused for certain can be taken back as well.
    ///
    /// Without a draft it was made from, one is made from recipients, subject and text.
    pub async fn cancel_sending(&self, id: OutboxId) -> Result<(Draft, Changes)> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let draft = w.cancel_sending(id.0)?;
            let changes = w.take_changes()?;
            // Only now it is known in which conversation it is.
            let draft =
                crate::drafts::read_draft(w.conn, draft)?.ok_or_else(crate::drafts::no_draft)?;
            Ok((draft, changes))
        })
        .await
    }

    /// Make a message due: one that waits or is scheduled, or one that has failed, is uncertain or
    /// was rejected by some, then only for those.
    pub async fn send_now(&self, id: OutboxId, now: Timestamp) -> Result<Sent> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            w.send_now(id.0, now)
        })
        .await
    }

    /// The user has dealt with it: a message that was uncertain has arrived, or rejected recipients
    /// have been noticed. If some copies were sent and others refused, those are given up. Nothing
    /// happens to a message that can still be taken back.
    pub async fn settle_sending(&self, id: OutboxId) -> Result<Changes> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            w.settle_sending(id.0)?;
            w.take_changes()
        })
        .await
    }

    /// What is on its way, and what the user has to deal with, by `send_at`.
    pub async fn outbox(&self) -> Result<Vec<OutboxItem>> {
        self.read(Lane::Urgent, entry::unfinished).await
    }

    /// Make everything due that only waits for its undo period.
    pub async fn end_undo_periods(&self, now: Timestamp) -> Result<()> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            w.end_undo_periods(now)
        })
        .await
    }

    /// Messages that were sent and whose copy has neither turned up in Sent nor been queued for
    /// upload. One that turns up takes over the row and is not in here any more.
    pub async fn unfiled(&self) -> Result<Vec<Unfiled>> {
        self.read(Lane::Normal, entry::unfiled).await
    }

    /// Queue the upload of the copy for Sent. Nothing happens if it has turned up meanwhile;
    /// `Conflict` if the message was not sent yet.
    pub async fn file_in_sent(&self, id: OutboxId) -> Result<Changes> {
        self.write(Lane::Normal, Commit::Durable, move |w| {
            w.file_entry(id.0)?;
            w.take_changes()
        })
        .await
    }

    /// Messages in doubt of which a copy was in Sent before the program ended, and letters of our own
    /// that the user has to hear of now. Returns `None` if there are none.
    pub(crate) async fn settle_doubts(&self) -> Result<Option<Changes>> {
        if self.read(Lane::Normal, sending::doubtful).await?.is_empty() {
            return Ok(None);
        }
        self.write(Lane::Normal, Commit::Durable, |w| {
            for id in sending::doubtful(w.conn)? {
                w.conclude(id)?;
            }
            Ok(Some(w.take_changes()?))
        })
        .await
    }
}
