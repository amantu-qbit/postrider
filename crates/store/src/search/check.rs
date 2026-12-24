//! Comparing the index with the messages.

use super::facts::{Block, SPAN, message, position};
use super::index::{fact, left};
use super::reading::{COLUMNS, Column, Reading};
use crate::fault::Res;
use rusqlite::{Connection, OptionalExtension, params};

/// Messages whose words are compared, the newest ones. All of them would take minutes, and texts that
/// were deleted from this device cannot be compared.
const SAMPLE: i64 = 200;
/// Words that are compared in one go.
const PHRASE: usize = 50;
/// Of a text with more words than this, only the beginning is compared. Each phrase is looked for in
/// all of the text, so the work grows with the square of its length, and strangers write the texts.
const LONG: usize = 2000;
/// Blocks that are compared in one go, each with 256 messages.
const BLOCKS: i64 = crate::portion(16) as i64;

/// To be called before `PRAGMA quick_check`. FTS5 keeps in memory of which pieces the index consists.
/// Only when a query begins it looks whether another connection has changed them, and not for the check,
/// which would then report damage where there is none.
pub(crate) fn look_again(c: &Connection) {
    // What is really damaged will be found by the check.
    let _ = c
        .prepare_cached("SELECT 1 FROM search WHERE search MATCH 'a' LIMIT 1")
        .and_then(|mut s| s.exists([]));
}

/// Whether this table belongs to the index, which can be made again from the others.
pub(crate) fn is_table(name: &str) -> bool {
    name == "search" || name.starts_with("search_")
}

/// Compare what the index says about messages with the tables, for some blocks after this one. Returns
/// the last of them, if there may be more, and what is wrong. Nothing in there names a message.
pub(crate) fn check_facts(c: &Connection, after: Option<i64>) -> Res<(Option<i64>, Vec<String>)> {
    let mut wrong = Vec::new();
    let left = left(c)?;
    if after.is_none() {
        for (what, sql) in [
            (
                "messages that cannot be found",
                "SELECT count(*) FROM message WHERE id > ?1 AND id NOT IN (SELECT id FROM search_docsize)",
            ),
            (
                "messages in the index that do not exist",
                "SELECT count(*) FROM search_docsize WHERE id <= ?1 OR id NOT IN (SELECT id FROM message)",
            ),
            (
                "messages about which the index says nothing",
                "SELECT count(*) FROM message WHERE id > ?1 AND id >> 8 NOT IN (SELECT id FROM search_fact)",
            ),
        ] {
            let n: i64 = c.query_row(&format!("/* check */ {sql}"), [left], |r| r.get(0))?;
            if n > 0 {
                wrong.push(format!("{n} {what}"));
            }
        }
    }
    let (last, n) = wrong_facts(c, left, after.unwrap_or(i64::MIN))?;
    if n > 0 {
        wrong.push(format!("{n} messages about which the index is wrong"));
    }
    Ok((last, wrong))
}

/// Whether messages can be found by the words they contain. Looks at the newest ones only.
pub(crate) fn check_words(c: &Connection) -> Res<Vec<String>> {
    let left = left(c)?;
    let mut s = c.prepare("SELECT id FROM message WHERE id > ?1 ORDER BY id DESC LIMIT ?2")?;
    let newest = s
        .query_map([left, SAMPLE], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    let mut n = 0;
    for id in newest {
        n += u32::from(!has_words_of(c, id)?);
    }
    Ok(if n > 0 {
        vec![format!("{n} messages with other words in the index")]
    } else {
        Vec::new()
    })
}

/// How many messages in some blocks after this one are not described as the tables say.
fn wrong_facts(c: &Connection, left: i64, after: i64) -> Res<(Option<i64>, usize)> {
    let (mut last, mut n, mut wrong) = (None, 0, 0);
    let mut blocks =
        c.prepare("SELECT id, data FROM search_fact WHERE id > ?1 ORDER BY id LIMIT ?2")?;
    let mut blocks = blocks.query([after, BLOCKS])?;
    while let Some(r) = blocks.next()? {
        let (number, data): (i64, Vec<u8>) = (r.get(0)?, r.get(1)?);
        let block = Block::decode(&data)?;
        for slot in 0..SPAN {
            let (id, said) = (message(number, slot), block.get(slot));
            let is = if id > left {
                fact(c, id, said.bits)?
            } else {
                super::facts::Fact::default()
            };
            // Whether its text and attachments are known is part of what the index says itself.
            wrong += usize::from(is != said);
        }
        (last, n) = (Some(number), n + 1);
    }
    Ok((last.filter(|_| n >= BLOCKS), wrong))
}

/// Whether a message can be found by its words and no others.
fn has_words_of(c: &Connection, id: i64) -> Res<bool> {
    let Some(reading) = Reading::of(c, id)? else {
        return Ok(true);
    };
    let (number, slot) = position(id);
    let block: Option<Vec<u8>> = c
        .prepare_cached("SELECT data FROM search_fact WHERE id = ?1")?
        .query_row([number], |r| r.get(0))
        .optional()?;
    let known = block
        .map(|b| Block::decode(&b))
        .transpose()?
        .map_or(0, |b| b.get(slot).bits);
    let was_read = known & super::facts::bits::TEXT != 0;
    let counts = counts(c, id)?;
    for (n, words) in reading.columns.iter().enumerate() {
        if n == Column::Text as usize && was_read && !reading.has_text {
            // It was deleted from this device, but can still be found.
            continue;
        }
        let words: Vec<&str> = words.split(' ').filter(|w| !w.is_empty()).collect();
        if counts.get(n) != Some(&words.len()) {
            return Ok(false);
        }
        let phrases = if words.len() > LONG { 1 } else { usize::MAX };
        for (m, some) in words.chunks(PHRASE).take(phrases).enumerate() {
            let start = if m == 0 { "^" } else { "" };
            let query = format!("{} : {start}\"{}\"", Column::ALL[n].name(), some.join(" "));
            let mut s =
                c.prepare_cached("SELECT 1 FROM search WHERE search MATCH ?1 AND rowid = ?2")?;
            if !s.exists(params![query, id])? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// How many words each column of a message has, according to the index.
fn counts(c: &Connection, id: i64) -> Res<[usize; COLUMNS]> {
    let data: Vec<u8> = c
        .prepare_cached("SELECT sz FROM search_docsize WHERE id = ?1")?
        .query_row([id], |r| r.get(0))
        .optional()?
        .unwrap_or_default();
    let mut out = [0; COLUMNS];
    let mut n = 0;
    // One number per column, with 7 bits in each byte. All but the last byte have the eighth set.
    for byte in data {
        let Some(count) = out.get_mut(n) else { break };
        *count = *count << 7 | usize::from(byte & 0x7f);
        n += usize::from(byte & 0x80 == 0);
    }
    Ok(out)
}
