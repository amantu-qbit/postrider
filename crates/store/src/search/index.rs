//! The index: which words are in which message, and what else is known of it.
//!
//! `search` is an FTS5 table without content: it finds ids and gives nothing back. Its tokenizer has
//! nothing to do but to split at spaces, because [`Reading`] hands it words that are cut and folded
//! already. That is how names of people, queries and the index agree on what a word is.
//!
//! **Keeping it up to date.** Whoever changes a message does not have to know about the index.
//! Triggers write down the ids of messages that are not what they were, and [`settle`] looks at them
//! again before the transaction is committed. So index and messages are always of the same state, no
//! matter what crashes, and a message that is touched five times in a transaction is indexed once.
//! The triggers and their lists are temporary: they belong to the connection of the writer, and a
//! transaction that is rolled back takes its notes with it. Words are only read again if something
//! was written that has any. That a text is deleted from this device is not a reason: messages stay
//! findable by it.
//!
//! **Filling it.** An index that is missing, made by an older version or damaged is filled in
//! portions, from the newest message to the oldest. `search_left` in `meta` says how far that has
//! come: messages up to this id are not in it. A text that was deleted from this device cannot be
//! indexed again.

use super::facts::{Block, Fact, bits, position};
use super::reading::Reading;
use crate::content::state;
use crate::fault::{Fault, Res};
use crate::message::traits;
use crate::work::flags;
use crate::{portion, schema, words};
use pr_types::Flags;
use rusqlite::{Connection, ErrorCode, OptionalExtension, ffi, params};
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// A page of the database holds 3981 bytes of a row, because SQLCipher needs some for itself. FTS5
/// makes its pages 4050 bytes long unless told otherwise, and each would need a second page.
macro_rules! words_table {
    () => {
        "
CREATE VIRTUAL TABLE search USING fts5(subject, sender, recipient, cc, bcc, text, file, other,
  content='', contentless_delete=1, tokenize='ascii');
INSERT INTO search(search, rank) VALUES('pgsz', 3960);
"
    };
}

pub(crate) const TABLES: &str = concat!(
    words_table!(),
    "
CREATE TABLE search_fact(
  id INTEGER PRIMARY KEY,            -- message id / 256
  data BLOB NOT NULL                 -- see search/facts.rs
) STRICT;
CREATE TABLE search_recent(
  id INTEGER PRIMARY KEY AUTOINCREMENT, -- the latest has the highest
  query TEXT NOT NULL,
  folded TEXT NOT NULL UNIQUE,
  at INTEGER NOT NULL
) STRICT;
CREATE INDEX thread_muted ON thread(id) WHERE muted = 1;
CREATE INDEX thread_category ON thread(category) WHERE category <> 0;
"
);

/// `search_touched`: something about the message is different. `search_reworded`: its words may be.
/// Two lists, because a trigger cannot say what to do about a row that is there already: `OR` of the
/// statement that fires it takes precedence.
const TRIGGERS: &str = "
CREATE TEMP TABLE search_touched(id INTEGER PRIMARY KEY);
CREATE TEMP TABLE search_reworded(id INTEGER PRIMARY KEY);
CREATE TEMP TRIGGER search_message_new AFTER INSERT ON main.message BEGIN
  INSERT OR IGNORE INTO search_reworded VALUES(new.id);
END;
CREATE TEMP TRIGGER search_message_gone AFTER DELETE ON main.message BEGIN
  INSERT OR IGNORE INTO search_reworded VALUES(old.id);
END;
CREATE TEMP TRIGGER search_message_changed
AFTER UPDATE OF thread_id, date, size, flags, attachments, traits, body, account_id ON main.message BEGIN
  INSERT OR IGNORE INTO search_touched VALUES(new.id);
END;
CREATE TEMP TRIGGER search_message_reworded
AFTER UPDATE OF snippet, traits, inner_subject ON main.message
WHEN old.snippet <> new.snippet OR old.traits & 1 <> new.traits & 1
  OR old.inner_subject IS NOT new.inner_subject BEGIN
  INSERT OR IGNORE INTO search_reworded VALUES(new.id);
END;
CREATE TEMP TRIGGER search_place_new AFTER INSERT ON main.message_mailbox BEGIN
  INSERT OR IGNORE INTO search_touched VALUES(new.message_id);
END;
CREATE TEMP TRIGGER search_place_gone AFTER DELETE ON main.message_mailbox BEGIN
  INSERT OR IGNORE INTO search_touched VALUES(old.message_id);
END;
CREATE TEMP TRIGGER search_place_changed AFTER UPDATE ON main.message_mailbox
WHEN (old.message_id, old.mailbox_id, old.state & 2) <> (new.message_id, new.mailbox_id, new.state & 2) BEGIN
  INSERT OR IGNORE INTO search_touched VALUES(old.message_id), (new.message_id);
END;
CREATE TEMP TRIGGER search_detail_new AFTER INSERT ON main.message_detail BEGIN
  INSERT OR IGNORE INTO search_reworded VALUES(new.message_id);
END;
CREATE TEMP TRIGGER search_detail_changed AFTER UPDATE ON main.message_detail BEGIN
  INSERT OR IGNORE INTO search_reworded VALUES(old.message_id), (new.message_id);
END;
CREATE TEMP TRIGGER search_body_new AFTER INSERT ON main.body BEGIN
  INSERT OR IGNORE INTO search_reworded VALUES(new.message_id);
END;
CREATE TEMP TRIGGER search_body_changed AFTER UPDATE ON main.body BEGIN
  INSERT OR IGNORE INTO search_reworded VALUES(old.message_id), (new.message_id);
END;
";

/// The next messages to be put into the index.
pub(super) const OLDER: &str = "SELECT id FROM message WHERE id <= ?1 ORDER BY id DESC LIMIT ?2";
pub(super) const FACT: &str = "SELECT thread_id, date, size, flags, attachments, traits, body, account_id FROM message WHERE id = ?1";
/// Where the user sees a message.
pub(super) const PLACES: &str = "SELECT mailbox_id FROM message_mailbox WHERE message_id = ?1 AND state & 2 ORDER BY mailbox_id";

/// Messages up to this id are not in the index yet.
const LEFT: &str = "search_left";
/// Which version of this program has made the index.
const MADE_BY: &str = "search_version";
/// Changes with how words are cut, and has to be raised when something else is indexed.
const VERSION: i64 = words::VERSION * 1000 + 1;
/// Messages per transaction when the index is filled.
const PORTION: usize = portion(200);

/// Follow what this connection writes. To be called once for the writer.
pub(crate) fn watch(conn: &Connection) -> Res<()> {
    conn.execute_batch(TRIGGERS)?;
    if schema::meta(conn, MADE_BY)? == Some(VERSION) {
        return Ok(());
    }
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let done = reset(conn).and_then(|()| Ok(conn.execute_batch("COMMIT")?));
    if done.is_err() && !conn.is_autocommit() {
        let _ = conn.execute_batch("ROLLBACK");
    }
    done
}

/// Empty the index. [`fill`] makes it anew.
pub(crate) fn reset(conn: &Connection) -> Res<()> {
    // Rather than emptying the table, which another version may have made with other columns, and which
    // FTS5 refuses if it is damaged.
    conn.execute_batch("DROP TABLE search")?;
    conn.execute_batch(words_table!())?;
    conn.execute_batch("DELETE FROM search_fact")?;
    let newest = conn.query_row("SELECT ifnull(max(id), 0) FROM message", [], |r| r.get(0))?;
    schema::set_meta(conn, LEFT, newest)?;
    schema::set_meta(conn, MADE_BY, VERSION)
}

/// Whether the index is broken, as opposed to the disk or the rest of the database.
pub(super) fn is_damaged(e: &rusqlite::Error) -> bool {
    e.sqlite_error_code() == Some(ErrorCode::DatabaseCorrupt)
}

/// For what FTS5 does not look after.
pub(super) fn damaged_index() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(ffi::Error::new(ffi::SQLITE_CORRUPT), None)
}

/// `None` instead of an error if the index is broken. For readers, who cannot do anything about it.
pub(super) fn intact<T>(answer: Res<T>) -> Res<Option<T>> {
    match answer {
        Err(Fault::Db(e)) if is_damaged(&e) => Ok(None),
        other => other.map(Some),
    }
}

/// Up to which id messages are missing in the index. 0 when it is complete.
pub(super) fn left(c: &Connection) -> Res<i64> {
    Ok(schema::meta(c, LEFT)?.unwrap_or(0))
}

/// Put the next portion of old messages into the index. Returns whether there was one.
pub(crate) fn fill(conn: &Connection) -> Res<bool> {
    let left = left(conn)?;
    if left <= 0 {
        return Ok(false);
    }
    let mut ids = conn
        .prepare_cached(OLDER)?
        .query_map([left, PORTION as i64], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    ids.reverse();
    let next = ids.first().map_or(0, |id| id - 1);
    if !write_or_reset(conn, &ids, &[])? {
        // Trying again at once would end in the same way.
        return Ok(false);
    }
    schema::set_meta(conn, LEFT, next)?;
    Ok(true)
}

/// Bring the index up to date with everything that this transaction has changed.
pub(crate) fn settle(conn: &Connection) -> Res<()> {
    let taken = |table: &str| -> Res<Vec<i64>> {
        let mut ids = conn.prepare_cached(&format!("SELECT id FROM temp.{table} ORDER BY id"))?;
        let ids = ids
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        if !ids.is_empty() {
            conn.prepare_cached(&format!("DELETE FROM temp.{table}"))?
                .execute([])?;
        }
        Ok(ids)
    };
    let (mut reworded, mut touched) = (taken("search_reworded")?, taken("search_touched")?);
    if reworded.is_empty() && touched.is_empty() {
        return Ok(());
    }
    let left = left(conn)?;
    reworded.retain(|id| *id > left);
    touched.retain(|id| *id > left);
    write_or_reset(conn, &reworded, &touched)?;
    Ok(())
}

/// [`write`], unless the index is broken. Mail has to be stored in any case, so then the index is
/// emptied, to be filled again later. Returns whether it was not.
fn write_or_reset(conn: &Connection, reworded: &[i64], touched: &[i64]) -> Res<bool> {
    conn.execute_batch("SAVEPOINT search")?;
    let written = catch_unwind(AssertUnwindSafe(|| write(conn, reworded, touched)));
    let broken = match written {
        Ok(Ok(())) => None,
        Ok(Err(Fault::Db(e))) if !is_damaged(&e) => return Err(e.into()),
        Ok(Err(_)) => Some("damaged"),
        Err(_) => Some("in a state that was not expected"),
    };
    if let Some(what) = broken {
        tracing::warn!("the search index is {what} and will be made again");
        conn.execute_batch("ROLLBACK TO search")?;
        reset(conn)?;
    }
    conn.execute_batch("RELEASE search")?;
    Ok(broken.is_none())
}

/// Index the words of some messages, and what else is known of these and others. Both ascending:
/// FTS5 would write a segment each time that the order is broken.
fn write(conn: &Connection, reworded: &[i64], touched: &[i64]) -> Res<()> {
    /// What was found out from the content: `bits::TEXT` and `bits::PARTS`.
    type Known = Option<u8>;
    let mut changed: BTreeMap<i64, Known> = touched.iter().map(|id| (*id, None)).collect();
    for id in reworded {
        // A message that nobody can read must not keep all others from being stored.
        let reading =
            catch_unwind(AssertUnwindSafe(|| Reading::of(conn, *id))).unwrap_or_else(|_| {
                tracing::error!("the words of a message could not be read");
                Ok(Some(Reading::default()))
            })?;
        let Some(reading) = reading else {
            conn.prepare_cached("DELETE FROM search WHERE rowid = ?1")?
                .execute([id])?;
            changed.insert(*id, None);
            continue;
        };
        let [subject, sender, recipient, cc, bcc, text, file, other] = &reading.columns;
        conn.prepare_cached(
            "INSERT OR REPLACE INTO search(rowid, subject, sender, recipient, cc, bcc, text, file, other)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?
        .execute(params![id, subject, sender, recipient, cc, bcc, text, file, other])?;
        let mut known = 0;
        for (yes, bit) in [
            (reading.has_text, bits::TEXT),
            (reading.has_parts, bits::PARTS),
        ] {
            known |= if yes { bit } else { 0 };
        }
        changed.insert(*id, Some(known));
    }

    let mut changed = changed.into_iter().peekable();
    while let Some((first, _)) = changed.peek() {
        let (number, _) = position(*first);
        let old = block(conn, number)?;
        let mut new = old.clone().unwrap_or_default();
        while let Some((id, known)) = changed.next_if(|(id, _)| position(*id).0 == number) {
            let (_, slot) = position(id);
            let known = known.unwrap_or(new.bits.get(slot).copied().unwrap_or(0));
            new.set(slot, &fact(conn, id, known)?);
        }
        if new.is_empty() {
            conn.prepare_cached("DELETE FROM search_fact WHERE id = ?1")?
                .execute([number])?;
        } else if old.as_ref() != Some(&new) {
            conn.prepare_cached("INSERT OR REPLACE INTO search_fact(id, data) VALUES(?1, ?2)")?
                .execute(params![number, new.encode()])?;
        }
    }
    Ok(())
}

fn block(c: &Connection, number: i64) -> Res<Option<Block>> {
    let data: Option<Vec<u8>> = c
        .prepare_cached("SELECT data FROM search_fact WHERE id = ?1")?
        .query_row([number], |r| r.get(0))
        .optional()?;
    data.map(|d| Block::decode(&d)).transpose()
}

/// What the tables say about a message. `known`: what the index says about its content.
pub(super) fn fact(c: &Connection, id: i64, known: u8) -> Res<Fact> {
    let mut s = c.prepare_cached(FACT)?;
    let mut rows = s.query([id])?;
    let Some(r) = rows.next()? else {
        return Ok(Fact::default());
    };
    let fit = |n: i64| u32::try_from(n.max(0)).unwrap_or(u32::MAX);
    let flags = flags(r.get(3)?);
    let (message_traits, body): (i64, i64) = (r.get(5)?, r.get(6)?);
    let mut places = Vec::new();
    let mut s = c.prepare_cached(PLACES)?;
    let mut at = s.query([id])?;
    while let Some(p) = at.next()? {
        places.extend(u32::try_from(p.get::<_, i64>(0)?).ok());
    }
    let is_seen = message_traits & (traits::OUTBOX | traits::SILENT) == traits::OUTBOX;
    let sending = places.is_empty() && is_seen;
    let mut out = Fact {
        // Nobody will have more conversations than fit in here. If somebody has, the last are not found.
        thread: u32::try_from(r.get::<_, i64>(0)?).unwrap_or(0),
        date: fit(r.get(1)?),
        size: fit(r.get(2)?),
        bits: known & (bits::TEXT | bits::PARTS),
        places: if sending {
            vec![fit(r.get(7)?)]
        } else {
            places
        },
    };
    for (yes, bit) in [
        (flags.contains(Flags::SEEN), bits::SEEN),
        (flags.contains(Flags::FLAGGED), bits::STARRED),
        (flags.contains(Flags::IMPORTANT), bits::IMPORTANT),
        (r.get::<_, i64>(4)? > 0, bits::ATTACHED),
        (sending, bits::OUTBOX),
        (body == state::UNAVAILABLE, bits::SEALED),
    ] {
        out.bits |= if yes { bit } else { 0 };
    }
    Ok(out)
}

/// Merge some of the pieces the index consists of, so that searching does not have to look into too
/// many. Returns whether there was anything to do.
pub(crate) fn merge(conn: &Connection) -> Res<bool> {
    let before = conn.total_changes();
    // Pages to write, about 10 ms of work.
    conn.execute_batch("INSERT INTO search(search, rank) VALUES('merge', 64)")?;
    // The command itself counts as one.
    Ok(conn.total_changes().wrapping_sub(before) >= 2)
}
