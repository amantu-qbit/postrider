//! Looking for damage, in parts that are short enough to be looked at while the program is in use.

use crate::db::{self, Commit, Lane};
use crate::fault::{Res, damaged, is_damage};
use crate::work::Changes;
use crate::{Store, schema, search, summary};
use pr_types::{Error, Result};
use rusqlite::Connection;

/// Conversations that are compared in one part.
const CONVERSATIONS: usize = crate::portion(500);
/// So many lines say enough about one table.
const LINES: usize = 5;

/// What tables say about each other that cannot be true.
const COMPARISONS: [(&str, &str); 32] = [
    (
        "places of unknown messages",
        "SELECT count(*) FROM message_mailbox WHERE message_id NOT IN (SELECT id FROM message)",
    ),
    (
        "places in unknown mailboxes",
        "SELECT count(*) FROM message_mailbox WHERE mailbox_id NOT IN (SELECT id FROM mailbox)",
    ),
    (
        "messages without a conversation",
        "SELECT count(*) FROM message WHERE thread_id NOT IN (SELECT id FROM thread)",
    ),
    (
        "lines of unknown conversations in lists",
        "SELECT count(*) FROM thread_mailbox WHERE thread_id NOT IN (SELECT id FROM thread)",
    ),
    (
        "messages without details",
        "SELECT count(*) FROM message WHERE id NOT IN (SELECT message_id FROM message_detail)",
    ),
    (
        "texts of unknown messages",
        "SELECT count(*) FROM body WHERE message_id NOT IN (SELECT id FROM message)",
    ),
    (
        "messages with a wrong note about their text",
        "SELECT count(*) FROM message WHERE (body IN (1, 3)) <> (id IN (SELECT message_id FROM body))",
    ),
    (
        "changes to unknown messages",
        "SELECT count(*) FROM op WHERE message_id <> 0 AND message_id NOT IN (SELECT id FROM message)",
    ),
    (
        "files without an owner",
        "SELECT count(*) FROM file WHERE id NOT IN (SELECT file_id FROM file_ref)",
    ),
    (
        "references to unknown files",
        "SELECT count(*) FROM file_ref WHERE file_id NOT IN (SELECT id FROM file)",
    ),
    (
        "aliases of unknown conversations",
        "SELECT count(*) FROM thread_alias WHERE thread_id NOT IN (SELECT id FROM thread)",
    ),
    (
        "messages with an address that are lost",
        "SELECT count(*) FROM message WHERE loose = 0 AND (gone_at IS NOT NULL OR waiting IS NOT NULL OR remote_id IS NULL AND uid IS NULL)",
    ),
    (
        "messages that look changed, but nothing is queued",
        "SELECT count(*) FROM message m WHERE flags <> remote_flags AND NOT EXISTS (SELECT 1 FROM op WHERE message_id = m.id)",
    ),
    (
        "messages that seem moved, but nothing is queued",
        "SELECT count(*) FROM message_mailbox p WHERE state <> 3 AND NOT EXISTS (SELECT 1 FROM op WHERE message_id = p.message_id)",
    ),
    (
        "mailboxes that are kept, but to be cleared",
        "SELECT count(*) FROM mailbox WHERE synced AND sweep_to IS NOT NULL",
    ),
    (
        "messages that wait nowhere",
        "SELECT count(*) FROM message WHERE waiting IS NOT NULL AND box_id IS NULL",
    ),
    (
        "drafts that nobody sees",
        "SELECT count(*) FROM draft d JOIN account a ON a.id = d.account_id AND a.removed = 0 WHERE phase = 0 AND NOT EXISTS (SELECT 1 FROM message m WHERE m.id = d.message_id AND m.thread_id = d.thread_id AND m.gone_at IS NULL)",
    ),
    (
        "drafts that were put away and can be seen",
        "SELECT count(*) FROM draft WHERE phase <> 0 AND (thread_id IS NOT NULL OR phase <> 1 AND message_id IS NOT NULL)",
    ),
    (
        "attachments of unknown drafts",
        "SELECT count(*) FROM draft_file WHERE draft_id NOT IN (SELECT id FROM draft)",
    ),
    (
        "attachments without a file",
        "SELECT count(*) FROM draft_file a WHERE NOT EXISTS (SELECT 1 FROM file_ref WHERE owner = 2 AND owner_id = a.draft_id AND part = a.id)",
    ),
    (
        "files of unknown attachments",
        "SELECT count(*) FROM file_ref r WHERE owner = 2 AND NOT EXISTS (SELECT 1 FROM draft_file WHERE draft_id = r.owner_id AND id = r.part)",
    ),
    (
        "files of unknown messages",
        "SELECT count(*) FROM file_ref WHERE owner = 1 AND owner_id NOT IN (SELECT id FROM message)",
    ),
    (
        "drafts in the outbox without a message there",
        "SELECT count(*) FROM draft d JOIN account a ON a.id = d.account_id AND a.removed = 0 WHERE phase = 3 AND NOT EXISTS (SELECT 1 FROM outbox WHERE draft_id = d.id)",
    ),
    (
        "messages in the outbox that nobody sends",
        "SELECT count(*) FROM message m JOIN account a ON a.id = m.account_id AND a.removed = 0 WHERE traits & 32 AND NOT EXISTS (SELECT 1 FROM outbox WHERE message_id = m.id)",
    ),
    (
        "messages in the outbox without a copy",
        "SELECT count(*) FROM outbox WHERE id NOT IN (SELECT outbox_id FROM outbox_copy)",
    ),
    (
        "messages in the outbox that are finished",
        "SELECT count(*) FROM outbox o WHERE state = 2 AND rejected = '[]' AND NOT (keep AND EXISTS (SELECT 1 FROM message WHERE id = o.message_id AND traits & 32))",
    ),
    (
        "letters of our own that are not known",
        "SELECT count(*) FROM outbox WHERE keep = 0 AND id NOT IN (SELECT outbox_id FROM outbox_known)",
    ),
    (
        "known letters whose time runs although they are in the outbox, or does not",
        "SELECT count(*) FROM outbox_known WHERE (over_at IS NULL) <> (outbox_id IN (SELECT id FROM outbox))",
    ),
    (
        "copies of unknown messages in the outbox",
        "SELECT count(*) FROM outbox_copy WHERE outbox_id NOT IN (SELECT id FROM outbox)",
    ),
    (
        "copies that are due at the wrong time",
        "SELECT count(*) FROM outbox_copy WHERE (due_at IS NOT NULL) <> (state IN (0, 3))",
    ),
    (
        "copies without a file",
        "SELECT count(*) FROM outbox_copy c WHERE NOT (state = 2 AND rejected = '[]') AND NOT EXISTS (SELECT 1 FROM file_ref WHERE owner = 3 AND owner_id = c.id)",
    ),
    (
        "files of unknown copies",
        "SELECT count(*) FROM file_ref WHERE owner = 3 AND owner_id NOT IN (SELECT id FROM outbox_copy WHERE NOT (state = 2 AND rejected = '[]'))",
    ),
];

/// How far a check of the store has come. `Checkup::default()` begins a new one; see
/// [`Store::verify_step`].
#[derive(Debug, Clone, Default)]
pub struct Checkup {
    part: Part,
    /// Something cannot be read. Comparing it with the rest would only find that again.
    unreadable: bool,
    /// The index for searching is wrong. It is made again in the end.
    index: bool,
    /// Something is wrong that cannot be put right.
    hopeless: bool,
}

/// What is to be looked at next.
#[derive(Debug, Clone, Default)]
enum Part {
    #[default]
    Start,
    /// The pages of these tables, the last one first.
    Pages(Vec<String>),
    /// One of [`COMPARISONS`].
    Comparison(usize),
    Counters,
    /// The conversations after this one.
    Conversations(i64),
    /// What the index for searching says about messages, after this block of them.
    Facts(Option<i64>),
    /// The words in that index.
    Words,
    Over,
}

#[derive(Debug, Default)]
struct Found {
    lines: Vec<String>,
    /// Conversations whose summaries have to be made again.
    threads: Vec<i64>,
    /// The numbers of lists have to be counted again.
    counters: bool,
    /// Some of it cannot be worked out from the rest.
    hopeless: bool,
}

/// What a part of a check has found.
#[derive(Debug, Default)]
pub struct Checked {
    /// What is wrong, or was. Says nothing about the content of any mail.
    pub wrong: Vec<String>,
    /// All of this was put right, or will be at the end of the check.
    pub mended: bool,
    /// Lists and numbers that have changed by that.
    pub changes: Changes,
}

impl Checkup {
    /// Look at the next part.
    fn look(&mut self, c: &Connection) -> Res<Found> {
        let (what, index) = match &self.part {
            Part::Start => ("the list of tables".to_owned(), false),
            Part::Pages(tables) => (
                tables
                    .last()
                    .map(|t| format!("table {t}"))
                    .unwrap_or_default(),
                false,
            ),
            Part::Comparison(n) => (
                COMPARISONS
                    .get(*n)
                    .map(|(what, _)| (*what).to_owned())
                    .unwrap_or_default(),
                false,
            ),
            Part::Counters => ("the counters".to_owned(), false),
            Part::Conversations(_) => ("the conversations".to_owned(), false),
            Part::Facts(_) | Part::Words | Part::Over => ("the search index".to_owned(), true),
        };
        match self.compare(c) {
            Err(e) => {
                let e = Error::from(e);
                if !is_damage(&e) {
                    return Err(e.into());
                }
                if index {
                    (self.index, self.part) = (true, Part::Over);
                } else {
                    self.unreadable = true;
                }
                Ok(Found {
                    lines: vec![format!("unreadable: {what}")],
                    hopeless: !index,
                    ..Found::default()
                })
            }
            found => found,
        }
    }

    /// On an error, too, the next part is another one.
    fn compare(&mut self, c: &Connection) -> Res<Found> {
        let mut found = Found::default();
        match std::mem::take(&mut self.part) {
            Part::Start => {
                self.part = Part::Over;
                let mut tables = c
                    .prepare("/* check */ SELECT name FROM sqlite_schema WHERE type = 'table'")?
                    .query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<Vec<String>>>()?;
                // With this one, the pages that are free are looked at as well.
                tables.push("sqlite_schema".into());
                self.part = Part::Pages(tables);
            }
            Part::Pages(mut tables) => {
                let table = tables.pop();
                self.part = match table {
                    Some(_) => Part::Pages(tables),
                    None if self.unreadable => Part::Over,
                    None => Part::Comparison(0),
                };
                if let Some(table) = table {
                    found.lines = self.pages(c, &table)?;
                    found.hopeless = self.unreadable && !found.lines.is_empty();
                }
            }
            Part::Comparison(n) => {
                self.part = Part::Counters;
                if let Some((what, sql)) = COMPARISONS.get(n) {
                    self.part = Part::Comparison(n + 1);
                    let wrong: i64 = c
                        .prepare(&format!("/* check */ {sql}"))?
                        .query_row([], |r| r.get(0))?;
                    if wrong > 0 {
                        found.hopeless = true;
                        found.lines.push(format!("{wrong} {what}"));
                    }
                }
            }
            Part::Counters => {
                self.part = Part::Conversations(0);
                for m in summary::miscounted(c)? {
                    found.counters = true;
                    found.lines.push(format!(
                        "the counters of list {} are off by {} and {}",
                        m.list, m.total, m.unread
                    ));
                }
            }
            Part::Conversations(after) => {
                self.part = Part::Facts(None);
                let some = summary::check(c, after, CONVERSATIONS)?;
                if let Some(last) = some.last {
                    self.part = Part::Conversations(last);
                } else if self.index {
                    self.part = Part::Over;
                }
                found.hopeless = some.lines.len() > some.wrong.len();
                (found.lines, found.threads) = (some.lines, some.wrong);
            }
            Part::Facts(after) => {
                self.part = Part::Words;
                let (last, lines) = search::check_facts(c, after)?;
                if last.is_some() {
                    self.part = Part::Facts(last);
                }
                self.index |= !lines.is_empty();
                found.lines = lines;
            }
            Part::Words => {
                self.part = Part::Over;
                found.lines = search::check_words(c)?;
                self.index |= !found.lines.is_empty();
            }
            Part::Over => self.part = Part::Over,
        }
        Ok(found)
    }

    /// Whether the pages of a table can be read, and are in order.
    fn pages(&mut self, c: &Connection, table: &str) -> Res<Vec<String>> {
        let is_index = search::is_table(table);
        if is_index {
            search::look_again(c);
        }
        let mut lines = c
            .prepare("/* check */ SELECT * FROM pragma_quick_check(?1)")?
            .query_map([table], |r| r.get(0))?
            .take(LINES)
            .collect::<rusqlite::Result<Vec<String>>>()?;
        lines.retain(|l| l != "ok");
        if !lines.is_empty() {
            if !db::works(c) {
                return Err(damaged().into());
            }
            *(if is_index {
                &mut self.index
            } else {
                &mut self.unreadable
            }) = true;
        }
        Ok(lines)
    }

    fn is_over(&self) -> bool {
        matches!(self.part, Part::Over)
    }
}

/// Everything that tables, summaries, counters and the index for searching say about each other and that
/// is not so.
#[cfg(test)]
pub(crate) fn inconsistencies(c: &Connection) -> Res<Vec<String>> {
    let mut check = Checkup {
        part: Part::Comparison(0),
        ..Checkup::default()
    };
    let mut wrong = Vec::new();
    while !matches!(check.part, Part::Words | Part::Over) {
        wrong.extend(check.look(c)?.lines);
    }
    let late: i64 = c.query_row("/* check */ SELECT count(*) FROM outdated", [], |r| {
        r.get(0)
    })?;
    if late > 0 {
        wrong.push(format!("{late} conversations were to be summarised again"));
    }
    Ok(wrong)
}

impl Store {
    /// Whether the store may be damaged: a program has ended without closing it, and since then
    /// nobody has gone through all of [`Store::verify_step`], or that has found something that could
    /// not be mended.
    pub fn needs_check(&self) -> bool {
        self.inner.doubt
    }

    /// Look for damage: pages that cannot be read, and tables, summaries, lists and counters that do
    /// not agree with each other. This does one part of it, which takes a fraction of a second, and
    /// returns `None` once there is none left.
    ///
    /// Summaries, lists and counters that are wrong are put right at once. If the index for searching
    /// is, the last part empties it, and [`Store::catch_up`] fills it again.
    pub async fn verify_step(&self, check: &mut Checkup) -> Result<Option<Checked>> {
        self.examine(check, 1).await
    }

    /// [`Store::verify_step`] until there is nothing left to look at. Takes seconds for a large store.
    /// Returns what was wrong.
    pub async fn verify(&self) -> Result<Vec<String>> {
        let mut check = Checkup::default();
        let mut wrong = Vec::new();
        while let Some(found) = self.examine(&mut check, usize::MAX).await? {
            wrong.extend(found.wrong);
        }
        Ok(wrong)
    }

    /// Look at so many parts, or fewer if something is wrong.
    async fn examine(&self, check: &mut Checkup, parts: usize) -> Result<Option<Checked>> {
        if check.is_over() {
            return Ok(None);
        }
        let mut at = check.clone();
        let brake = self.inner.brake.clone();
        let look = move |c: &Connection| {
            let mut found = Found::default();
            for _ in 0..parts {
                found = brake.release(c, || at.look(c))?;
                if at.is_over() || !found.lines.is_empty() {
                    break;
                }
            }
            Ok((at, found))
        };
        let (at, found) = self.read(Lane::Normal, look).await?;
        *check = at;
        check.hopeless |= found.hopeless;
        let mut out = Checked {
            wrong: found.lines,
            mended: !found.hopeless,
            changes: Changes::default(),
        };
        if found.counters || !found.threads.is_empty() {
            let mend = move |w: &mut crate::work::Work<'_>| {
                if found.counters {
                    w.count_again()?;
                }
                w.dirty.extend(found.threads);
                w.take_changes()
            };
            out.changes = self.write(Lane::Normal, Commit::Alone, mend).await?;
        }
        if check.is_over() {
            if check.index && !check.unreadable {
                self.reset_index().await?;
            }
            let doubt = check.hopeless;
            self.write(Lane::Normal, Commit::Grouped, move |w| {
                schema::set_doubt(w.conn, doubt)
            })
            .await?;
        }
        Ok(Some(out))
    }
}
