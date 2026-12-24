//! What is stored about a message on its way out, and what follows from it.

use super::Unfiled;
use crate::content::{Owner, RAW};
use crate::fault::Res;
use crate::lists::{OUTBOX, outbox_item, outbox_state, read_outbox};
use crate::message::traits;
use crate::people;
use crate::work::{Work, clamp, flags};
use pr_types::api::{OutboxItem, OutboxState};
use pr_types::{
    AccountId, Address, ApiError, Envelope, Error, Flags, OutboxId, RejectedRecipient, Timestamp,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};

/// A row of `outbox`.
#[derive(Debug)]
pub(super) struct Entry {
    pub id: i64,
    pub account: i64,
    pub thread: i64,
    pub message: Option<i64>,
    /// As long as the message can be taken back.
    pub draft: Option<i64>,
    pub keep: bool,
    pub related: Option<(i64, Flags)>,
    /// What has archived the conversation, as long as the message can be taken back.
    pub action: Option<i64>,
    /// When for the first time no copy was left to be sent.
    pub sent_at: Option<Timestamp>,
    /// JSON `[Address, …]`, everybody.
    pub recipients: String,
}

/// A row of `outbox_copy`.
#[derive(Debug)]
pub(super) struct Copy {
    pub id: i64,
    pub state: OutboxState,
    /// Set for what is scheduled or waiting, and for nothing else.
    pub due_at: Option<Timestamp>,
    pub since: Option<Timestamp>,
    /// Its recipients are those who do not have it yet.
    pub envelope: Envelope,
    pub rejected: Vec<RejectedRecipient>,
    /// How often it was handed out.
    pub attempts: u32,
    /// Somebody has it.
    pub accepted: bool,
    /// Somebody may have it.
    pub doubt: bool,
    pub error: Option<ApiError>,
}

impl Copy {
    /// It can still be said that nobody has got anything.
    pub fn is_untouched(&self) -> bool {
        !self.accepted && !self.doubt && self.state != OutboxState::Sending
    }

    /// Hand it out at this time.
    pub fn is_due(&mut self, state: OutboxState, at: Timestamp, now: Timestamp) {
        (self.state, self.due_at, self.since) = (state, Some(at), Some(now));
    }

    /// Nothing happens to it by itself any more.
    pub fn rests(&mut self, state: OutboxState, error: Option<ApiError>) {
        (self.state, self.due_at, self.since, self.error) = (state, None, None, error);
    }
}

/// What is said about a message as a whole. If its copies fare differently, what the user has to know
/// first counts.
pub(super) fn state_of(copies: &[Copy]) -> OutboxState {
    use OutboxState as S;
    let any = |s| copies.iter().any(|c| c.state == s);
    match [S::Sending, S::Uncertain, S::Failed, S::Waiting]
        .into_iter()
        .find(|s| any(*s))
    {
        Some(s) => s,
        // Some have it, and the others are next.
        None if any(S::Scheduled) && any(S::Sent) => S::Sending,
        None if any(S::Scheduled) => S::Scheduled,
        None => S::Sent,
    }
}

pub(super) fn unfinished(c: &Connection) -> Res<Vec<OutboxItem>> {
    let mut s = c.prepare_cached(&format!(
        "{OUTBOX} WHERE (state <> 2 OR rejected <> '[]') AND account_id IN (SELECT id FROM account WHERE removed = 0)
         ORDER BY send_at, id"
    ))?;
    let mut rows = s.query([])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(read_outbox(r)?.0);
    }
    Ok(out)
}

pub(super) fn unfiled(c: &Connection) -> Res<Vec<Unfiled>> {
    let mut s = c.prepare_cached(
        "SELECT o.id, o.account_id, o.sent_at, o.expected FROM outbox o JOIN message m ON m.id = o.message_id
         WHERE o.sent_at IS NOT NULL AND o.keep AND m.traits & ?1
           AND o.account_id IN (SELECT id FROM account WHERE removed = 0)
         ORDER BY o.sent_at, o.id",
    )?;
    let rows = s.query_map([traits::OUTBOX], |r| {
        Ok(Unfiled {
            outbox_id: OutboxId(r.get(0)?),
            account_id: AccountId(r.get(1)?),
            sent_at: r.get(2)?,
            expected: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The same for all ways to write an address.
fn bare(address: &str) -> String {
    address
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .to_lowercase()
}

impl Work<'_> {
    /// `Conflict` if there was such a message, but it is not in the outbox any more.
    pub(super) fn no_entry(&self, id: i64) -> Res<Error> {
        let sql = "SELECT 1 FROM sqlite_sequence WHERE name = 'outbox' AND seq >= ?1";
        Ok(
            match id > 0 && self.conn.prepare_cached(sql)?.exists([id])? {
                true => Error::new(
                    pr_types::ErrorKind::Conflict,
                    "This message was sent or taken back already",
                ),
                false => Error::not_found("This message is not in the outbox"),
            },
        )
    }

    /// An entry with its copies, in the order in which they are sent.
    pub(super) fn entry(&self, id: i64) -> Res<Option<(Entry, Vec<Copy>)>> {
        let entry = self
            .conn
            .prepare_cached(
                "SELECT account_id, thread_id, message_id, draft_id, keep, related, related_flags, action_id, sent_at,
                        recipients
                 FROM outbox WHERE id = ?1",
            )?
            .query_row([id], |r| {
                Ok(Entry {
                    id,
                    account: r.get(0)?,
                    thread: r.get(1)?,
                    message: r.get(2)?,
                    draft: r.get(3)?,
                    keep: r.get(4)?,
                    related: r.get::<_, Option<i64>>(5)?.zip(Some(flags(r.get(6)?))),
                    action: r.get(7)?,
                    sent_at: r.get(8)?,
                    recipients: r.get(9)?,
                })
            })
            .optional()?;
        let Some(entry) = entry else { return Ok(None) };
        let mut s = self.conn.prepare_cached(
            "SELECT id, state, due_at, since, envelope, rejected, attempts, accepted, doubt, error FROM outbox_copy
             WHERE outbox_id = ?1 ORDER BY id",
        )?;
        let mut rows = s.query([id])?;
        let mut copies = Vec::new();
        while let Some(r) = rows.next()? {
            copies.push(Copy {
                id: r.get(0)?,
                state: outbox_state(r.get(1)?)?,
                due_at: r.get(2)?,
                since: r.get(3)?,
                envelope: serde_json::from_str(&r.get::<_, String>(4)?)?,
                rejected: serde_json::from_str(&r.get::<_, String>(5)?)?,
                attempts: clamp(r.get(6)?),
                accepted: r.get(7)?,
                doubt: r.get(8)?,
                error: r
                    .get::<_, Option<String>>(9)?
                    .map(|e| serde_json::from_str(&e))
                    .transpose()?,
            });
        }
        Ok(Some((entry, copies)))
    }

    pub(super) fn put_copy(&mut self, c: &Copy) -> Res<()> {
        self.conn
            .prepare_cached(
                "UPDATE outbox_copy SET state = ?2, due_at = ?3, since = ?4, envelope = ?5, rejected = ?6, attempts = ?7,
                   accepted = ?8, doubt = ?9, error = ?10
                 WHERE id = ?1",
            )?
            .execute(params![
                c.id,
                c.state as i64,
                c.due_at,
                c.since,
                serde_json::to_string(&c.envelope)?,
                serde_json::to_string(&c.rejected)?,
                c.attempts,
                c.accepted,
                c.doubt,
                c.error.as_ref().map(serde_json::to_string).transpose()?,
            ])?;
        if c.state == OutboxState::Sent && c.rejected.is_empty() {
            self.detach(Owner::Copy, c.id, None)?;
        }
        Ok(())
    }

    /// Somebody has this copy: the server said so, or the user, or it is in Sent.
    pub(super) fn accept(
        &mut self,
        e: &Entry,
        c: &mut Copy,
        mut rejected: Vec<RejectedRecipient>,
    ) -> Res<()> {
        rejected.truncate(1000);
        for r in &mut rejected {
            r.email = crate::text::one_line(&r.email, 1000);
            r.message = crate::text::one_line(&r.message, 1000);
        }
        let without: HashSet<String> = rejected.iter().map(|r| bare(&r.email)).collect();
        // Whoever is not mentioned has it and never gets it again. Somebody who is mentioned without
        // having been asked for is shown, but not written to.
        let (without, with): (Vec<_>, Vec<_>) = c
            .envelope
            .rcpt_to
            .drain(..)
            .partition(|who| without.contains(&bare(who)));
        c.envelope.rcpt_to = without;
        c.rejected = rejected;
        c.rests(OutboxState::Sent, None);
        (c.accepted, c.doubt) = (true, false);

        let first = "SELECT 1 FROM outbox_copy WHERE outbox_id = ?1 AND accepted = 1 LIMIT 1";
        let first = !self.conn.prepare_cached(first)?.exists([e.id])?;
        self.put_copy(c)?;
        if e.keep {
            let everybody: Vec<Address> = serde_json::from_str(&e.recipients)?;
            let mut names: HashMap<String, Address> =
                everybody.into_iter().map(|a| (bare(&a.email), a)).collect();
            for email in with {
                let known = names.remove(&bare(&email));
                let who = known.unwrap_or(Address { name: None, email });
                people::wrote_to(self.conn, &who, self.now)?;
            }
        }
        if first {
            self.has_been_sent(e)?;
        }
        Ok(())
    }

    /// What happens when the first of the recipients has it.
    fn has_been_sent(&mut self, e: &Entry) -> Res<()> {
        if let Some((message, set)) = e.related {
            // It may have changed in this transaction.
            self.overlay(message)?;
            if let Some(row) = self.row(message)? {
                let mut to = row.shown();
                to.flags |= set;
                self.aim(&row, &to, None)?;
            }
        }
        // From now on it cannot be taken back.
        if let Some(draft) = e.draft {
            self.forget_draft(draft)?;
        }
        self.conn
            .prepare_cached("UPDATE outbox SET draft_id = NULL, action_id = NULL WHERE id = ?1")?
            .execute([e.id])?;
        Ok(())
    }

    /// Bring an entry in line with its copies, and delete it if nobody needs it any more. Returns what
    /// it is now, and whether no copy is left to be sent.
    pub(super) fn conclude(&mut self, id: i64) -> Res<(OutboxItem, bool)> {
        let Some((e, mut copies)) = self.entry(id)? else {
            return Err(self.no_entry(id)?.into());
        };
        let waits = "SELECT 1 FROM message WHERE id = ?1 AND traits & ?2";
        let filed = !self
            .conn
            .prepare_cached(waits)?
            .exists(params![e.message, traits::OUTBOX])?;
        if let [c] = &mut copies[..]
            && filed
            && c.doubt
            && !c.accepted
            && c.state != OutboxState::Sending
        {
            // The server has put it into Sent, so it has accepted it. With several copies nobody could
            // tell which one that was. If somebody had it already, the copy says nothing about those who
            // were rejected then.
            self.accept(&e, c, Vec::new())?;
        }

        let state = state_of(&copies);
        let finished = state == OutboxState::Sent;
        let error = copies
            .iter()
            .find(|c| c.state == state)
            .and_then(|c| c.error.as_ref());
        let rejected: Vec<&RejectedRecipient> = copies.iter().flat_map(|c| &c.rejected).collect();
        let has_failed = matches!(state, OutboxState::Failed | OutboxState::Uncertain);
        if let Some(m) = e.message
            && (has_failed || !rejected.is_empty() || error.is_some_and(|e| e.kind.needs_user()))
        {
            self.break_silence(m)?;
        }
        self.conn
            .prepare_cached(
                "UPDATE outbox SET state = ?2, send_at = ifnull(?3, send_at), attempts = ?4, error = ?5, rejected = ?6,
                   sent_at = ifnull(sent_at, ?7)
                 WHERE id = ?1",
            )?
            .execute(params![
                id,
                state as i64,
                copies.iter().filter_map(|c| c.due_at).min(),
                copies.iter().map(|c| c.attempts).max().unwrap_or(0),
                error.map(serde_json::to_string).transpose()?,
                serde_json::to_string(&rejected)?,
                finished.then_some(self.now),
            ])?;
        if finished && e.sent_at.is_none() {
            // It may have waited for days, and belongs behind everything that came in meanwhile.
            self.conn
                .prepare_cached(
                    "UPDATE message SET received_at = ?2, date = ?2 WHERE id = ?1 AND traits & ?3",
                )?
                .execute(params![e.message, self.now, traits::OUTBOX])?;
        }
        self.touch(e.thread);
        let item = outbox_item(self.conn, id)?
            .ok_or_else(crate::fault::damaged)?
            .0;
        self.changes.sending(item.clone());
        if finished && rejected.is_empty() && (filed || !e.keep) {
            self.forget_entry(&e)?;
        }
        Ok((item, finished))
    }

    /// The user has to do something about this letter, so from now on it is seen in its conversation, also
    /// if they have never heard of it.
    fn break_silence(&mut self, message: i64) -> Res<()> {
        let sql = "UPDATE message SET traits = traits & ~?2 WHERE id = ?1 AND traits & ?2";
        if self
            .conn
            .prepare_cached(sql)?
            .execute([message, traits::SILENT])?
            > 0
        {
            self.stale(message);
        }
        Ok(())
    }

    /// Delete an entry with its copies, and the message, unless that is somewhere else by now.
    pub(super) fn forget_entry(&mut self, e: &Entry) -> Res<()> {
        let sql = "DELETE FROM outbox_copy WHERE outbox_id = ?1 RETURNING id";
        let copies: Vec<i64> = self
            .conn
            .prepare_cached(sql)?
            .query_map([e.id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for c in copies {
            self.detach(Owner::Copy, c, None)?;
        }
        self.conn
            .prepare_cached("DELETE FROM outbox WHERE id = ?1")?
            .execute([e.id])?;
        self.letter_is_over(e.id)?;
        self.touch(e.thread);
        match e.message.map(|m| self.row(m)).transpose()?.flatten() {
            Some(row) if row.has(traits::OUTBOX) => self.purge(row.id),
            _ => Ok(()),
        }
    }

    /// Delete some entries of an account that is being removed. Returns how many it found.
    pub fn forget_outbox_of(&mut self, account: i64, limit: i64) -> Res<usize> {
        let sql = "SELECT id FROM outbox WHERE account_id = ?1 LIMIT ?2";
        let found: Vec<i64> = self
            .conn
            .prepare_cached(sql)?
            .query_map([account, limit], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for id in &found {
            if let Some((e, _)) = self.entry(*id)? {
                self.forget_entry(&e)?;
            }
        }
        Ok(found.len())
    }

    /// The message with this row is in Sent now, and no longer in the outbox.
    pub fn is_in_sent(&mut self, message: i64) -> Res<()> {
        let sql = "SELECT id FROM outbox WHERE message_id = ?1";
        let entry: Option<i64> = self
            .conn
            .prepare_cached(sql)?
            .query_row([message], |r| r.get(0))
            .optional()?;
        entry.map_or(Ok(()), |id| self.conclude(id).map(|_| ()))
    }

    pub(super) fn file_entry(&mut self, id: i64) -> Res<()> {
        // If there is no entry, it has been settled without us.
        let Some((e, _)) = self.entry(id)? else {
            return Ok(());
        };
        if e.sent_at.is_none() {
            return Err(Error::new(
                pr_types::ErrorKind::Conflict,
                "This message has not been sent yet",
            )
            .into());
        }
        if let Some(m) = e.message {
            self.file_in_sent(m)?;
            self.conclude(id)?;
        }
        Ok(())
    }

    /// Where to find what is transmitted.
    pub(super) fn copy_file(&self, copy: i64) -> Res<Option<(String, u64)>> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT f.name, f.size FROM file_ref r JOIN file f ON f.id = r.file_id
                 WHERE r.owner = ?1 AND r.owner_id = ?2 AND r.part = ?3",
            )?
            .query_row(params![Owner::Copy as i64, copy, RAW], |r| {
                Ok((r.get(0)?, u64::try_from(r.get::<_, i64>(1)?).unwrap_or(0)))
            })
            .optional()?)
    }
}
