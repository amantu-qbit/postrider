//! Work that nobody waits for.

use crate::Store;
use crate::content::state;
use crate::db::{Commit, Lane};
use crate::fault::Res;
use crate::message::traits;
use crate::queue::LEAVES;
use crate::schema;
use crate::settings::read_settings;
use crate::work::{Boxes, Changes};
use pr_types::{AccountId, MailboxId, Result, Timestamp};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

const DAY: Timestamp = 24 * 3600;
/// A lost message is given up this long after it has disappeared, if by then every mailbox has been
/// looked at again.
const GRACE: Timestamp = 600;
/// Undo is offered for seconds, but the log also settles which of two clicks was later.
const KEEP_ACTIONS: Timestamp = 7 * DAY;
/// So many days a lost message waits for a scope that cannot be read, while others can.
const PATIENCE: i64 = 90;
/// Rows per transaction, so that a click never waits long.
const CHUNK: i64 = crate::portion(200) as i64;

/// What [`Store::tidy`] remembers from one step to the next.
#[derive(Debug, Default)]
pub(crate) struct Tidying {
    /// It has looked for files that belong to nobody, which it does once per start.
    orphans: AtomicBool,
    /// How far it has come in a mailbox that is not kept.
    sweep: Mutex<Option<Sweep>>,
}

#[derive(Debug, Clone, Copy)]
struct Sweep {
    mailbox: i64,
    /// `mailbox.sweep_to`
    up_to: i64,
    /// The last conversation it has looked at, by its place in the list: date and id.
    after: (Timestamp, i64),
}

/// What comes after a conversation in a list.
pub(crate) const PART_OF_LIST: &str = "SELECT date, thread_id FROM thread_mailbox INDEXED BY list_mailbox
     WHERE mailbox_id = ?1 AND (date, thread_id) < (?2, ?3) ORDER BY date DESC, thread_id DESC LIMIT ?4";

fn ids(c: &Connection, sql: &str, params: impl rusqlite::Params) -> Res<Vec<i64>> {
    Ok(c.prepare_cached(sql)?
        .query_map(params, |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// Messages of a conversation that nobody needs here: they are only in mailboxes whose mail is not
/// kept, and were seen there at `up_to` for the last time. A change that is on its way is a reason
/// to keep one, and a decision of the user, or something they are writing, to keep all of them.
fn unneeded(c: &Connection, boxes: &Boxes, thread: i64, up_to: i64) -> Res<Vec<i64>> {
    const NEEDED: &str = "SELECT 1 FROM thread WHERE id = ?1 AND (muted OR snoozed_until OR chosen_category IS NOT NULL)
         UNION ALL SELECT 1 FROM draft WHERE thread_id = ?1
         UNION ALL SELECT 1 FROM outbox WHERE thread_id = ?1 LIMIT 1";
    if c.prepare_cached(NEEDED)?.exists([thread])? {
        return Ok(Vec::new());
    }
    let mut s = c.prepare_cached(
        "SELECT m.id, p.mailbox_id FROM message m JOIN message_mailbox p ON p.message_id = m.id
         WHERE m.thread_id = ?1 AND m.seen <= ?2 AND m.traits & ?3 = 0 AND m.body <> ?4
           AND NOT EXISTS (SELECT 1 FROM op WHERE message_id = m.id)",
    )?;
    let mut rows = s.query(params![
        thread,
        up_to,
        traits::LOCAL | traits::OUTBOX,
        state::KEPT
    ])?;
    let mut found: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    while let Some(r) = rows.next()? {
        found.entry(r.get(0)?).or_default().push(r.get(1)?);
    }
    Ok(found
        .into_iter()
        .filter(|(_, at)| !boxes.keeps_message(at.iter().copied()))
        .map(|(m, _)| m)
        .collect())
}

impl Store {
    /// Do a part of the work that was left for later: grouping conversations anew after a change of
    /// `Settings::conversations`, an index for searching that an older version has made, and whatever
    /// was interrupted when the program ended. To be called until it returns `None`, after opening the
    /// store and after [`Store::set_settings`].
    pub async fn catch_up(&self) -> Result<Option<Changes>> {
        let (accounts, mailboxes) = self
            .read(Lane::Normal, |c| {
                let gone = "SELECT m.id FROM mailbox m JOIN account a ON a.id = m.account_id
                            WHERE m.gone = 1 AND a.removed = 0";
                Ok((
                    ids(c, "SELECT id FROM account WHERE removed = 1", [])?,
                    ids(c, gone, [])?,
                ))
            })
            .await?;
        if let Some(id) = accounts.first() {
            self.finish_removal(AccountId(*id)).await?;
            return Ok(Some(Changes::default()));
        }
        if let Some(id) = mailboxes.first() {
            return Ok(Some(self.finish_mailbox_removal(MailboxId(*id)).await?));
        }
        if let Some(changes) = self.settle_doubts().await? {
            return Ok(Some(changes));
        }
        if self.is_behind().await? {
            return Ok(Some(self.summarise_outdated().await?));
        }
        let regrouping: Option<i64> = self
            .read(Lane::Normal, |c| schema::meta(c, "regroup"))
            .await?;
        if regrouping.is_none() {
            return Ok(self.fill_index().await?.then(Changes::default));
        }
        self.write(Lane::Normal, Commit::Alone, |w| {
            w.regroup()?;
            Ok(Some(w.take_changes()?))
        })
        .await
    }

    /// Bring conversations up to date that were too many for the transaction that changed them.
    pub(crate) async fn settle(&self, mut changes: Changes) -> Result<Changes> {
        while self.is_behind().await? {
            changes.merge(self.summarise_outdated().await?);
        }
        Ok(changes)
    }

    async fn is_behind(&self) -> Result<bool> {
        self.read(Lane::Normal, |c| {
            Ok(c.prepare_cached("SELECT 1 FROM outdated LIMIT 1")?
                .exists([])?)
        })
        .await
    }

    async fn summarise_outdated(&self) -> Result<Changes> {
        self.write(Lane::Normal, Commit::Alone, |w| {
            let sql = "DELETE FROM outdated WHERE thread_id IN (SELECT thread_id FROM outdated LIMIT ?1) RETURNING thread_id";
            let threads = ids(w.conn, sql, [CHUNK])?;
            w.dirty.extend(threads);
            w.take_changes()
        })
        .await
    }

    /// A small step of cleaning up: messages that have not turned up again, mail that is not to be
    /// kept on this device, old undo entries, texts outside of the offline window, files without an
    /// owner, free pages. Takes about as long as `budget`. Returns whether there is more to do.
    ///
    /// Nothing the user can see changes, except that the list of a mailbox that is not kept becomes
    /// shorter. It is to be filled by the server whenever somebody opens it.
    pub async fn tidy(&self, budget: Duration) -> Result<bool> {
        let start = Instant::now();
        self.start_day().await?;
        loop {
            // Whatever deletes something goes before what makes use of the space.
            let more = self.forget_lost().await?
                || self.forget_unneeded().await?
                || self.forget_actions().await?
                || self.forget_discarded().await?
                || self.forget_letters().await?
                || self.prune_content().await?
                || self.remove_orphans().await?
                || self.fill_index().await?
                || self.merge_index().await?
                || self
                    .write(Lane::Normal, Commit::Alone, |w| schema::shrink(w.conn))
                    .await?;
            if !more || start.elapsed() >= budget {
                return Ok(more);
            }
        }
    }

    /// Some things last for days. Those on which the program does not run do not count.
    async fn start_day(&self) -> Result<()> {
        let now = self.now();
        let began = |c: &Connection| schema::meta::<Timestamp>(c, "day");
        // A clock that was years ahead must not stop this for years.
        if self
            .read(Lane::Normal, began)
            .await?
            .is_some_and(|d| (d.saturating_sub(DAY)..d.saturating_add(DAY)).contains(&now))
        {
            return Ok(());
        }
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            if let (Some(began), Some(tick)) = (began(w.conn)?, schema::meta::<i64>(w.conn, "day_tick")?) {
                // Did a scope that something lost may have gone to say nothing, while others did?
                w.conn.execute(
                    "UPDATE sync_scope SET missed = iif(
                       complete AND began_at >= ?1 OR NOT EXISTS (
                         SELECT 1 FROM message INDEXED BY message_gone
                         WHERE account_id = sync_scope.account_id AND gone_at < ?1),
                       0,
                       missed + EXISTS (
                         SELECT 1 FROM sync_scope o
                         WHERE o.account_id = sync_scope.account_id AND o.complete AND o.began_at >= ?1))",
                    [began],
                )?;
                // What somebody has looked at in a mailbox that is not kept may stay for the rest of
                // that day and the next one.
                w.conn.execute(
                    "UPDATE mailbox SET sweep_to = max(ifnull(sweep_to, 0), ?1)
                     WHERE synced = 0 AND EXISTS (SELECT 1 FROM thread_mailbox WHERE mailbox_id = mailbox.id)",
                    [tick],
                )?;
            }
            schema::set_meta(w.conn, "day", now)?;
            let tick = w.tick();
            schema::set_meta(w.conn, "day_tick", tick)
        })
        .await
    }

    /// Delete mail that is only in mailboxes whose mail is not kept on this device. Returns whether
    /// there may be more, as do the other steps.
    async fn forget_unneeded(&self) -> Result<bool> {
        let next = |c: &Connection| -> Res<Option<(i64, i64)>> {
            let sql = "SELECT id, sweep_to FROM mailbox WHERE sweep_to IS NOT NULL LIMIT 1";
            Ok(c.prepare_cached(sql)?
                .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))
                .optional()?)
        };
        let Some((mailbox, up_to)) = self.read(Lane::Normal, next).await? else {
            return Ok(false);
        };
        let place = || {
            self.inner
                .tidying
                .sweep
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
        };
        let after = place()
            .filter(|s| (s.mailbox, s.up_to) == (mailbox, up_to))
            .map(|s| s.after);
        let (threads, last) = self
            .read(Lane::Normal, move |c| {
                let boxes = Boxes::load(c)?;
                let (date, id) = after.unwrap_or((i64::MAX, i64::MAX));
                let some = c
                    .prepare_cached(PART_OF_LIST)?
                    .query_map([mailbox, date, id, CHUNK], |r| Ok((r.get(0)?, r.get(1)?)))?
                    .collect::<rusqlite::Result<Vec<(Timestamp, i64)>>>()?;
                let mut threads = Vec::new();
                for (_, t) in &some {
                    if !unneeded(c, &boxes, *t, up_to)?.is_empty() {
                        threads.push(*t);
                    }
                }
                Ok((threads, some.last().copied()))
            })
            .await?;
        if !threads.is_empty() || last.is_none() {
            self.write(Lane::Normal, Commit::Alone, move |w| {
                let boxes = w.boxes()?;
                for t in threads {
                    for m in unneeded(w.conn, &boxes, t, up_to)? {
                        w.purge(m)?;
                    }
                }
                if last.is_none() {
                    w.conn
                        .prepare_cached(
                            "UPDATE mailbox SET sweep_to = NULL WHERE id = ?1 AND sweep_to = ?2",
                        )?
                        .execute([mailbox, up_to])?;
                }
                Ok(())
            })
            .await?;
        }
        *place() = last.map(|after| Sweep {
            mailbox,
            up_to,
            after,
        });
        Ok(true)
    }

    /// Delete rows of messages that have not turned up again.
    async fn forget_lost(&self) -> Result<bool> {
        const LOST: &str = "SELECT m.id FROM message m INDEXED BY message_gone
             WHERE m.account_id = ?1 AND m.gone_at IS NOT NULL AND m.gone_at <= ?2 LIMIT ?3";
        // Since when everything that is kept here has been looked at, mailboxes made meanwhile included.
        // One that cannot be read must not keep everything that is deleted anywhere for ever.
        const LOOKED_AT: &str = "SELECT min(
               (SELECT ifnull(listed_at, 0) FROM account WHERE id = ?1),
               (SELECT min(iif(complete, ifnull(began_at, 0), 0)) FROM sync_scope WHERE account_id = ?1 AND missed < ?2))";
        let find = |c: &Connection| -> Res<Vec<i64>> {
            for account in ids(c, "SELECT id FROM account WHERE removed = 0", [])? {
                let looked_at: Option<Timestamp> = c
                    .prepare_cached(LOOKED_AT)?
                    .query_row([account, PATIENCE], |r| r.get(0))?;
                let until = looked_at.unwrap_or(0) - GRACE;
                let found = ids(c, LOST, [account, until, CHUNK])?;
                if !found.is_empty() {
                    return Ok(found);
                }
            }
            Ok(Vec::new())
        };
        if self.read(Lane::Normal, find).await?.is_empty() {
            return Ok(false);
        }
        self.write(Lane::Normal, Commit::Alone, move |w| {
            for m in find(w.conn)? {
                w.purge(m)?;
            }
            Ok(true)
        })
        .await
    }

    async fn forget_actions(&self) -> Result<bool> {
        let before = self.now() - KEEP_ACTIONS;
        let find = move |c: &Connection| {
            let sql = "SELECT id FROM action WHERE at < ?1 AND id NOT IN (SELECT action_id FROM op WHERE action_id IS NOT NULL)
                         AND NOT EXISTS (SELECT 1 FROM outbox WHERE action_id = action.id)
                       ORDER BY id LIMIT ?2";
            ids(c, sql, [before, CHUNK])
        };
        if self.read(Lane::Normal, find).await?.is_empty() {
            return Ok(false);
        }
        self.write(Lane::Normal, Commit::Alone, move |w| {
            for id in find(w.conn)? {
                for sql in [
                    "DELETE FROM action_message WHERE action_id = ?1",
                    "DELETE FROM action_thread WHERE action_id = ?1",
                    "DELETE FROM action WHERE id = ?1",
                ] {
                    w.conn.prepare_cached(sql)?.execute([id])?;
                }
            }
            Ok(true)
        })
        .await
    }

    /// Delete drafts that were discarded and cannot be brought back any more.
    async fn forget_discarded(&self) -> Result<bool> {
        let find = |c: &Connection| {
            let sql = "SELECT id FROM draft INDEXED BY draft_action WHERE action_id IS NOT NULL AND phase = 2
                         AND NOT EXISTS (SELECT 1 FROM action WHERE id = draft.action_id) LIMIT ?1";
            ids(c, sql, [CHUNK])
        };
        if self.read(Lane::Normal, find).await?.is_empty() {
            return Ok(false);
        }
        self.write(Lane::Normal, Commit::Alone, move |w| {
            for id in find(w.conn)? {
                w.forget_draft(id)?;
            }
            Ok(true)
        })
        .await
    }

    /// Remove text and files of messages older than `Settings::offline_days`, except where this is
    /// the only copy. Headers stay.
    async fn prune_content(&self) -> Result<bool> {
        let now = self.now();
        let find = move |c: &Connection| -> Res<Vec<i64>> {
            let days = read_settings(c)?.offline_days;
            if days == 0 {
                return Ok(Vec::new());
            }
            let before = now - Timestamp::from(days) * DAY;
            ids(
                c,
                "SELECT id FROM message WHERE body = 1 AND date < ?1 ORDER BY date LIMIT ?2",
                [before, CHUNK],
            )
        };
        if self.read(Lane::Normal, find).await?.is_empty() {
            return Ok(false);
        }
        self.write(Lane::Normal, Commit::Alone, move |w| {
            for id in find(w.conn)? {
                w.drop_content(id)?;
            }
            Ok(true)
        })
        .await
    }

    /// Delete files nobody refers to. They are left behind by a crash between writing a file and
    /// committing the row that names it.
    async fn remove_orphans(&self) -> Result<bool> {
        if self.inner.tidying.orphans.swap(true, Ordering::Relaxed) {
            return Ok(false);
        }
        // As a write, so that no file can be given to its owner in the meantime.
        self.write(Lane::Normal, Commit::Alone, |w| {
            let known = w
                .conn
                .prepare("SELECT name FROM file")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<std::collections::HashSet<String>>>()?;
            w.cx.files.remove_orphans(&known)?;
            Ok(true)
        })
        .await
    }

    /// Numbers for the diagnostics page.
    pub async fn statistics(&self) -> Result<StoreStats> {
        let database = self.inner.path.clone();
        let mut log = database.clone().into_os_string();
        log.push("-wal");
        self.read(Lane::Normal, move |c| {
            let size = |path: &Path| std::fs::metadata(path).map_or(0, |m| m.len());
            let count = |sql: &str| -> Res<u64> {
                Ok(u64::try_from(c.query_row(sql, [], |r| r.get::<_, i64>(0))?).unwrap_or(0))
            };
            Ok(StoreStats {
                messages: count("SELECT count(*) FROM message")?,
                conversations: count("SELECT count(*) FROM thread")?,
                texts: count("SELECT count(*) FROM body")?,
                queued: count(&format!(
                    "SELECT count(*) FROM op o WHERE kind <> 6 AND {LEAVES}
                       AND NOT EXISTS (SELECT 1 FROM message WHERE id = o.message_id AND gone_at IS NOT NULL)"
                ))?,
                database_bytes: size(&database).saturating_add(size(Path::new(&log))),
                file_bytes: count("SELECT ifnull(sum(size), 0) FROM file")?,
            })
        })
        .await
    }
}

/// How much the store holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreStats {
    /// Messages, including copies in several folders.
    pub messages: u64,
    /// Conversations.
    pub conversations: u64,
    /// Messages whose text is on this device.
    pub texts: u64,
    /// Changes that have not reached the server.
    pub queued: u64,
    /// Size of the database, including what was written lately and is in a file of its own so far.
    pub database_bytes: u64,
    /// Attachments and raw messages.
    pub file_bytes: u64,
}
