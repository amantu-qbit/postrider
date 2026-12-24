//! Letters that the program writes by itself: what a filter forwards, read receipts, answers to
//! invitations. See "Letters of our own" in outbox/mod.rs.

use crate::Store;
use crate::db::{Commit, Lane};
use crate::fault::Res;
use crate::work::Work;
use pr_types::api::SendRes;
use pr_types::{OutboxId, Result, ThreadId, Timestamp};
use rusqlite::{Connection, OptionalExtension, params};

/// So long after a letter has left the outbox somebody may still write the same one again.
pub(super) const KEEP: Timestamp = 30 * 24 * 3600;
/// Rows per transaction.
const CHUNK: usize = crate::portion(200);

/// Letters that have been out of the outbox since before this time.
pub(super) const OLD: &str = "SELECT outbox_id FROM outbox_known INDEXED BY outbox_known_over
     WHERE over_at IS NOT NULL AND over_at < ?1 LIMIT ?2";

fn old(c: &Connection, before: Timestamp) -> Res<Vec<i64>> {
    Ok(c.prepare_cached(OLD)?
        .query_map(params![before, CHUNK as i64], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

impl Work<'_> {
    /// The answer that the letter with this Message-ID got when it came for the first time.
    pub(super) fn known_letter(&self, account: i64, message_id: &str) -> Res<Option<SendRes>> {
        let sql = "SELECT k.outbox_id, ifnull(o.thread_id, k.thread_id), k.send_at
                   FROM outbox_known k LEFT JOIN outbox o ON o.id = k.outbox_id
                   WHERE k.account_id = ?1 AND k.message_id = ?2";
        Ok(self
            .conn
            .prepare_cached(sql)?
            .query_row(params![account, message_id], |r| {
                Ok(SendRes {
                    outbox_id: OutboxId(r.get(0)?),
                    thread_id: ThreadId(r.get(1)?),
                    undo_until: r.get(2)?,
                })
            })
            .optional()?)
    }

    /// Belongs into the transaction that puts the letter into the outbox.
    pub(super) fn remember_letter(
        &mut self,
        account: i64,
        message_id: &str,
        answer: &SendRes,
    ) -> Res<()> {
        self.conn
            .prepare_cached(
                "INSERT INTO outbox_known(account_id, message_id, outbox_id, thread_id, send_at)
                 VALUES(?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![
                account,
                message_id,
                answer.outbox_id.0,
                answer.thread_id.0,
                answer.undo_until,
            ])?;
        Ok(())
    }

    /// This entry is not in the outbox any more. If it was a letter of our own, its time begins.
    pub(super) fn letter_is_over(&mut self, entry: i64) -> Res<()> {
        self.conn
            .prepare_cached("UPDATE outbox_known SET over_at = ?2 WHERE outbox_id = ?1")?
            .execute([entry, self.now])?;
        Ok(())
    }
}

impl Store {
    /// A step of [`Store::tidy`]. Returns whether there was something to forget.
    pub(crate) async fn forget_letters(&self) -> Result<bool> {
        let before = self.now() - KEEP;
        if self
            .read(Lane::Normal, move |c| old(c, before))
            .await?
            .is_empty()
        {
            return Ok(false);
        }
        self.write(Lane::Normal, Commit::Alone, move |w| {
            for entry in old(w.conn, before)? {
                w.conn
                    .prepare_cached("DELETE FROM outbox_known WHERE outbox_id = ?1")?
                    .execute([entry])?;
            }
            Ok(true)
        })
        .await
    }
}
