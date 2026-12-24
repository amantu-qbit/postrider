//! What the sender does with copies, and what the user decides about them.

use super::entry::Copy;
use super::{NextSending, Sending, Sent};
use crate::fault::Res;
use crate::text::one_line;
use crate::work::Work;
use pr_types::api::OutboxState;
use pr_types::{AccountId, ApiError, Error, ErrorKind, OutboxId, SubmitReceipt, Timestamp};
use rusqlite::{Connection, params};
use std::collections::BTreeSet;

/// By time, and copies of the same message in their order.
pub(super) const DUE: &str = "SELECT c.id, c.due_at, o.account_id, c.outbox_id
     FROM outbox_copy c INDEXED BY outbox_copy_due
       CROSS JOIN outbox o ON o.id = c.outbox_id CROSS JOIN account a ON a.id = o.account_id
     WHERE c.due_at IS NOT NULL AND a.enabled = 1 AND a.removed = 0 ORDER BY c.due_at, c.id";
/// Entries with a copy that is due so and so long after a time that has yet to come.
pub(super) const AHEAD: &str =
    "SELECT DISTINCT outbox_id FROM outbox_copy INDEXED BY outbox_copy_due
     WHERE due_at IS NOT NULL AND since > ?1";
/// Entries whose only copy is in doubt, although the message is in Sent. See [`Work::conclude`].
const PROVEN: &str = "SELECT o.id FROM outbox o JOIN outbox_copy c ON c.outbox_id = o.id
     WHERE c.state = 5 AND c.accepted = 0 AND NOT EXISTS (SELECT 1 FROM message WHERE id = o.message_id AND traits & 32)
       AND (SELECT count(*) FROM outbox_copy WHERE outbox_id = o.id) = 1";

/// Letters that were being sent when the program ended, and of which the user has not heard before.
const SURPRISING: &str = "SELECT o.id FROM outbox o JOIN message m ON m.id = o.message_id
     WHERE o.state = 5 AND m.traits & 512";

/// How sending a copy has ended.
#[derive(Debug)]
pub(super) enum Answer {
    Accepted(SubmitReceipt),
    Failed(Error, Option<Timestamp>),
    Uncertain(Error),
}

fn ids(c: &Connection, sql: &str, p: impl rusqlite::Params) -> Res<Vec<i64>> {
    Ok(c.prepare_cached(sql)?
        .query_map(p, |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// Entries in doubt that have to be looked at after the start.
pub(super) fn doubtful(c: &Connection) -> Res<Vec<i64>> {
    let mut out = ids(c, PROVEN, [])?;
    out.extend(ids(c, SURPRISING, [])?);
    Ok(out)
}

/// Copy, time and entry.
fn first(c: &Connection, without: &[AccountId]) -> Res<Option<(i64, Timestamp, i64)>> {
    let mut s = c.prepare_cached(DUE)?;
    let mut rows = s.query([])?;
    while let Some(r) = rows.next()? {
        if !without.contains(&AccountId(r.get(2)?)) {
            return Ok(Some((r.get(0)?, r.get(1)?, r.get(3)?)));
        }
    }
    Ok(None)
}

/// When to ask again, or `None` if there is something to do now.
pub(super) fn peek(
    c: &Connection,
    now: Timestamp,
    without: &[AccountId],
) -> Res<Option<NextSending>> {
    if c.prepare_cached(AHEAD)?.exists([now])? {
        return Ok(None);
    }
    Ok(match first(c, without)? {
        Some((_, at, _)) if at <= now => None,
        Some((_, at, _)) => Some(NextSending::At(at)),
        None => Some(NextSending::Nothing),
    })
}

/// For the interface, and not longer than it could show.
fn told(e: Error) -> ApiError {
    let mut e: ApiError = e.into();
    e.message = one_line(&e.message, 1000);
    e.detail = e.detail.map(|d| one_line(&d, 2000));
    e
}

/// Whoever was sending these is gone, and with it the knowledge whether it has worked. For the start.
pub(crate) fn interrupted(conn: &Connection) -> Res<()> {
    let error = Error::new(
        ErrorKind::Uncertain,
        "Postrider ended before the server had confirmed this message",
    );
    let error = serde_json::to_string(&told(error))?;
    let t = conn.unchecked_transaction()?;
    let sql = "UPDATE outbox_copy SET state = 5, doubt = 1, error = ?1 WHERE state = 1 RETURNING outbox_id";
    for id in ids(&t, sql, [&error])? {
        t.execute(
            "UPDATE outbox SET state = 5, error = ?2 WHERE id = ?1",
            params![id, error],
        )?;
    }
    Ok(t.commit()?)
}

impl Work<'_> {
    /// Mark the next copy as being sent and return it.
    pub(super) fn hand_out(&mut self, now: Timestamp, without: &[AccountId]) -> Res<NextSending> {
        for id in ids(self.conn, AHEAD, [now])? {
            // The clock was set back. What was to happen in ten seconds happens ten seconds from now.
            self.conn
                .prepare_cached(
                    "UPDATE outbox_copy SET due_at = ?2 + max(due_at - since, 0), since = ?2
                     WHERE outbox_id = ?1 AND due_at IS NOT NULL AND since > ?2",
                )?
                .execute([id, now])?;
            self.conclude(id)?;
        }
        loop {
            let Some((copy, at, entry)) = first(self.conn, without)? else {
                return Ok(NextSending::Nothing);
            };
            if at > now {
                return Ok(NextSending::At(at));
            }
            if let Some(s) = self.hand_out_copy(entry, copy)? {
                return Ok(NextSending::Now(Box::new(s)));
            }
        }
    }

    fn hand_out_copy(&mut self, entry: i64, copy: i64) -> Res<Option<Sending>> {
        let Some((e, copies)) = self.entry(entry)? else {
            return Err(self.no_entry(entry)?.into());
        };
        let found = copies.into_iter().find(|c| c.id == copy);
        let mut c = found.ok_or_else(crate::fault::damaged)?;
        let Some((name, len)) = self.copy_file(copy)? else {
            // Better one that cannot be sent than an outbox that stands still.
            let error = Error::storage("A part of this message is missing in the local store");
            c.rests(OutboxState::Failed, Some(told(error)));
            self.put_copy(&c)?;
            self.conclude(entry)?;
            return Ok(None);
        };
        let before = c.attempts;
        c.attempts = before.saturating_add(1);
        c.rests(OutboxState::Sending, None);
        self.put_copy(&c)?;
        // From now on it is like any other that the user has to know about.
        self.conn
            .prepare_cached("UPDATE outbox SET scheduled = 0 WHERE id = ?1")?
            .execute([entry])?;
        self.conclude(entry)?;
        Ok(Some(Sending {
            outbox_id: OutboxId(entry),
            account_id: AccountId(e.account),
            copy,
            envelope: c.envelope,
            message: self.cx.files.stored(name, len),
            attempts: before,
            changes: self.take_changes()?,
        }))
    }

    /// `attempt`: which one it is about, counted from 1.
    pub(super) fn hear(
        &mut self,
        entry: i64,
        copy: i64,
        attempt: u32,
        answer: Answer,
    ) -> Res<Sent> {
        let Some((e, mut copies)) = self.entry(entry)? else {
            return Err(self.no_entry(entry)?.into());
        };
        let Some(c) = copies.iter_mut().find(|c| c.id == copy) else {
            return Err(self.no_entry(entry)?.into());
        };
        let under_way = c.state == OutboxState::Sending;
        let latest = c.attempts == attempt && c.state != OutboxState::Sent;
        let expected = latest && (under_way || c.state == OutboxState::Uncertain);
        match answer {
            // That somebody has it is true whenever we hear of it, and keeps us from sending it again.
            // If it is being sent again at this moment, that attempt gets an answer of its own.
            Answer::Accepted(r) if latest || !under_way && !c.accepted => {
                self.accept(&e, c, r.rejected)?;
                let by_itself = self
                    .boxes()?
                    .account(e.account)
                    .is_some_and(|a| a.caps.auto_saves_sent);
                self.conn
                    .prepare_cached("UPDATE outbox SET expected = expected OR ?2 WHERE id = ?1")?
                    .execute(params![entry, r.saved_to_sent || by_itself])?;
            }
            Answer::Failed(error, retry_at) if expected => {
                c.rests(OutboxState::Failed, Some(told(error)));
                if let Some(at) = retry_at {
                    c.is_due(OutboxState::Waiting, at, self.now);
                }
                self.put_copy(c)?;
            }
            Answer::Uncertain(error) if expected => {
                c.rests(OutboxState::Uncertain, Some(told(error)));
                c.doubt = true;
                self.put_copy(c)?;
            }
            _ => {}
        }
        self.outcome_of(entry)
    }

    fn outcome_of(&mut self, entry: i64) -> Res<Sent> {
        let (item, finished) = self.conclude(entry)?;
        Ok(Sent {
            item,
            finished,
            changes: self.take_changes()?,
        })
    }

    pub(super) fn send_now(&mut self, id: i64, now: Timestamp) -> Res<Sent> {
        let Some((_, copies)) = self.entry(id)? else {
            return Err(self.no_entry(id)?.into());
        };
        for mut c in copies {
            let state = match c.state {
                OutboxState::Sending => continue,
                OutboxState::Sent if c.envelope.rcpt_to.is_empty() => continue,
                OutboxState::Scheduled => OutboxState::Scheduled,
                _ => OutboxState::Waiting,
            };
            (c.rejected, c.error) = (Vec::new(), None);
            c.is_due(state, now, now);
            self.put_copy(&c)?;
        }
        self.conn
            .prepare_cached("UPDATE outbox SET scheduled = 0 WHERE id = ?1")?
            .execute([id])?;
        self.outcome_of(id)
    }

    pub(super) fn settle_sending(&mut self, id: i64) -> Res<()> {
        let Some((e, mut copies)) = self.entry(id)? else {
            return Err(self.no_entry(id)?.into());
        };
        for c in &mut copies {
            if c.doubt && c.state != OutboxState::Sending {
                self.accept(&e, c, Vec::new())?;
            }
        }
        let somebody_has_it = copies.iter().any(|c| c.accepted);
        for c in &mut copies {
            match c.state {
                OutboxState::Sent => self.leave_it(c)?,
                // The rest of its recipients refused, again.
                OutboxState::Failed if c.accepted => {
                    c.rests(OutboxState::Sent, None);
                    self.leave_it(c)?;
                }
                OutboxState::Failed if somebody_has_it => {
                    self.detach(crate::content::Owner::Copy, c.id, None)?;
                    self.conn
                        .prepare_cached("DELETE FROM outbox_copy WHERE id = ?1")?
                        .execute([c.id])?;
                }
                _ => {}
            }
        }
        self.conclude(id).map(|_| ())
    }

    /// Whoever does not have it by now does not get it.
    fn leave_it(&mut self, c: &mut Copy) -> Res<()> {
        c.rejected.clear();
        c.envelope.rcpt_to.clear();
        self.put_copy(c)
    }

    pub(super) fn end_undo_periods(&mut self, now: Timestamp) -> Res<()> {
        let sql = "UPDATE outbox_copy INDEXED BY outbox_copy_due SET due_at = ?1, since = ?1
                   WHERE due_at > ?1 AND state = 0 AND since IS NOT NULL RETURNING outbox_id";
        for id in ids(self.conn, sql, [now])?
            .into_iter()
            .collect::<BTreeSet<_>>()
        {
            self.conclude(id)?;
        }
        Ok(())
    }
}
