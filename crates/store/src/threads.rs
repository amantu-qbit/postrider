//! Conversations: which one a message belongs to, and merging them.
//!
//! If the server groups messages, its word counts. Otherwise a message joins the conversation of
//! what it refers to in References or In-Reply-To, nearest first. A message we do not have can still
//! connect others: `thread_ref` maps every Message-ID that is mentioned but not here to the
//! conversation that mentions it. When a message links two conversations that existed before, they
//! are merged only if their base subjects are equal, because anybody can write a References header.
//!
//! Some programs answer without any of these headers. Such an answer joins a conversation with the
//! same subject and a common participant within 30 days, whichever of the two arrives first.
//!
//! With `Settings::conversations` off, a message shares its conversation only with its copies. The
//! columns that grouping needs are filled in all the same, so that it can be switched on again.

use crate::Store;
use crate::db::Lane;
use crate::fault::Res;
use crate::message::{Links, traits};
use crate::rows::Row;
use crate::schema;
use crate::work::{Boxes, Work};
use pr_types::{MailboxRole, Result, ThreadId, Timestamp};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

/// Longer conversations are continued in a new one. They come from mailing lists and from programs
/// that reuse ids, and the work for each new message grows with the length.
const MAX_MESSAGES: i64 = 1000;
const SUBJECT_WINDOW: Timestamp = 30 * 24 * 3600;
/// Clocks differ: an answer can seem a little older than the question.
const CLOCK_SKEW: Timestamp = 3600;
/// Messages or conversations per step when everything is grouped anew.
const REGROUP_CHUNK: i64 = crate::portion(200) as i64;

/// What the user decided about a conversation. Known only on this device.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Choice {
    pub category: Option<i64>,
    pub muted: bool,
    pub snoozed_until: Option<Timestamp>,
    /// When its snooze ended. In the inbox it is sorted by this.
    pub returned_at: Option<Timestamp>,
}

/// What decides whether two rows are copies of one message. See "Which copies are the same
/// message" in the architecture document.
#[derive(Debug, Clone)]
pub(crate) struct Facets<'a> {
    pub global_id: Option<&'a str>,
    pub mid: Option<i64>,
    /// `message.match_key`
    pub key: i64,
    pub size: i64,
    pub received_at: Timestamp,
    pub from: &'a str,
    /// In Sent, or on the way there.
    pub own: bool,
}

impl Facets<'_> {
    pub fn is_copy_of(&self, o: &Facets<'_>) -> bool {
        let same = match (self.global_id, o.global_id) {
            (Some(a), Some(b)) => a == b,
            _ => (self.key, self.size, self.received_at) == (o.key, o.size, o.received_at),
        };
        same || (self.own || o.own)
            && self.mid.is_some()
            && self.mid == o.mid
            && self.from.eq_ignore_ascii_case(o.from)
    }
}

impl Work<'_> {
    /// The conversation for a new message.
    pub fn thread_for(
        &mut self,
        account: i64,
        key: Option<&str>,
        links: &Links,
        f: &Facets<'_>,
        date: Timestamp,
    ) -> Res<i64> {
        let subject = self.subject_key(account, links);
        let lost = links.is_reply && links.refs.is_empty();
        if !self.cx.conversations {
            return match self.copy_of(account, f)? {
                Some(t) => Ok(t),
                None => self.new_thread(account, key, subject, lost, date),
            };
        }
        if let Some(key) = key
            && let Some(t) = self.thread_by_key(account, key)?
        {
            return Ok(t);
        }

        let (found, unknown) = self.relatives(account, links)?;
        let twin = self.twin(f)?;
        let children = match f.mid {
            Some(mid) => mentioned_in(self.conn, mid)?,
            None => None,
        };
        if key.is_some()
            || self
                .boxes()?
                .account(account)
                .is_some_and(|a| a.caps.server_threads)
        {
            // Either something written here started the conversation, and now the server gives it a
            // name. Or this was written here, and the server does not know it yet.
            for t in twin.into_iter().chain(found).chain(children) {
                if key.is_none() {
                    self.remember(t, &unknown)?;
                    return Ok(t);
                }
                if self.server_key(t)?.is_none() {
                    self.conn
                        .prepare_cached("UPDATE thread SET server_key = ?2 WHERE id = ?1")?
                        .execute(params![t, key])?;
                    return Ok(t);
                }
            }
            let t = self.new_thread(account, key, subject, false, date)?;
            if key.is_none() {
                self.remember(t, &unknown)?;
            }
            return Ok(t);
        }

        let mut full = false;
        let mut thread = None;
        if let Some(t) = twin.or(found.first().copied()) {
            full = self.length(t)? >= MAX_MESSAGES;
            thread = if full {
                self.continuation(account, t, subject)?
            } else {
                Some(t)
            };
        }
        if thread.is_none() && !full {
            thread = match children {
                Some(c)
                    if self.subject_of(c)? == Some(subject) && self.length(c)? < MAX_MESSAGES =>
                {
                    Some(c)
                }
                _ if links.base_subject.is_empty() => None,
                _ => {
                    let asked = if lost {
                        self.same_subject(account, subject, links, date, None)?
                    } else {
                        None
                    };
                    match asked {
                        Some(t) => Some(t),
                        None => self.adopt_orphans(account, subject, links, date, None)?,
                    }
                }
            };
        }
        let mut t = match thread {
            Some(t) => t,
            None => self.new_thread(account, None, subject, lost, date)?,
        };
        for other in found.into_iter().chain(children) {
            t = self.merge_related(t, other)?;
        }
        self.remember(t, &unknown)?;
        Ok(t)
    }

    pub fn subject_key(&self, account: i64, links: &Links) -> i64 {
        self.hash(
            "subject",
            &[&account.to_le_bytes(), links.base_subject.as_bytes()],
        )
    }

    /// Conversations of what a message refers to, nearest first, and the ids nobody has seen yet.
    fn relatives(&self, account: i64, links: &Links) -> Res<(Vec<i64>, Vec<i64>)> {
        let (mut found, mut unknown) = (Vec::new(), Vec::new());
        for r in links.refs.iter().rev() {
            let hash = self.id_hash(account, r);
            match thread_of_id(self.conn, hash)? {
                Some(t) if found.contains(&t) => {}
                Some(t) => found.push(t),
                None => unknown.push(hash),
            }
        }
        Ok((found, unknown))
    }

    /// The conversation of another copy, or of the same message in the outbox or in Sent.
    fn twin(&self, f: &Facets<'_>) -> Res<Option<i64>> {
        let t = match f.mid {
            Some(mid) => self
                .conn
                .prepare_cached(
                    "SELECT thread_id FROM message
                     WHERE mid = ?1 AND (match_key = ?2 OR from_email = ?3 COLLATE NOCASE) ORDER BY id LIMIT 1",
                )?
                .query_row(params![mid, f.key, f.from], |r| r.get(0))
                .optional()?,
            None => self
                .conn
                .prepare_cached("SELECT thread_id FROM message WHERE match_key = ?1 AND mid IS NULL ORDER BY id LIMIT 1")?
                .query_row([f.key], |r| r.get(0))
                .optional()?,
        };
        Ok(t)
    }

    /// The conversation of a copy in the strict sense.
    fn copy_of(&mut self, account: i64, f: &Facets<'_>) -> Res<Option<i64>> {
        let mut found: Vec<i64> = Vec::new();
        if let Some(global) = f.global_id {
            self.conn
                .prepare_cached(
                    "SELECT id FROM message WHERE account_id = ?1 AND global_id = ?2 LIMIT 50",
                )?
                .query_map(params![account, global], |r| r.get(0))?
                .try_for_each(|id| id.map(|id| found.push(id)))?;
        }
        let (sql, key) = match f.mid {
            Some(mid) => (
                "SELECT id FROM message WHERE mid = ?1 ORDER BY id LIMIT 50",
                mid,
            ),
            None => (
                "SELECT id FROM message WHERE match_key = ?1 AND mid IS NULL ORDER BY id LIMIT 50",
                f.key,
            ),
        };
        self.conn
            .prepare_cached(sql)?
            .query_map([key], |r| r.get(0))?
            .try_for_each(|id| id.map(|id| found.push(id)))?;
        for id in found {
            if let Some((thread, same)) = self.with_facets(id, |o| f.is_copy_of(o))?
                && same
            {
                return Ok(Some(thread));
            }
        }
        Ok(None)
    }

    /// Look at what identifies a message. Also returns its conversation.
    fn with_facets<T>(
        &mut self,
        id: i64,
        look: impl FnOnce(&Facets<'_>) -> T,
    ) -> Res<Option<(i64, T)>> {
        let Some(row) = self.row(id)? else {
            return Ok(None);
        };
        let (received_at, from): (Timestamp, String) = self
            .conn
            .prepare_cached("SELECT received_at, from_email FROM message WHERE id = ?1")?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let facets = Facets {
            global_id: row.global_id.as_deref(),
            mid: row.mid,
            key: row.match_key,
            size: row.size,
            received_at,
            from: &from,
            own: is_own_copy(&*self.boxes()?, row.traits, &row.shown().at),
        };
        Ok(Some((row.thread, look(&facets))))
    }

    fn thread_by_key(&self, account: i64, key: &str) -> Res<Option<i64>> {
        Ok(self
            .conn
            .prepare_cached("SELECT id FROM thread WHERE account_id = ?1 AND server_key = ?2 ORDER BY id LIMIT 1")?
            .query_row(params![account, key], |r| r.get(0))
            .optional()?)
    }

    fn server_key(&self, thread: i64) -> Res<Option<String>> {
        Ok(self
            .conn
            .prepare_cached("SELECT server_key FROM thread WHERE id = ?1")?
            .query_row([thread], |r| r.get(0))
            .optional()?
            .flatten())
    }

    fn subject_of(&self, thread: i64) -> Res<Option<i64>> {
        Ok(self
            .conn
            .prepare_cached("SELECT subject_key FROM thread WHERE id = ?1")?
            .query_row([thread], |r| r.get(0))
            .optional()?
            .flatten())
    }

    /// These ids are mentioned in the conversation.
    fn remember(&self, thread: i64, hashes: &[i64]) -> Res<()> {
        let mut s = self
            .conn
            .prepare_cached("INSERT OR IGNORE INTO thread_ref(hash, thread_id) VALUES(?1, ?2)")?;
        for h in hashes {
            s.execute([*h, thread])?;
        }
        Ok(())
    }

    pub fn new_thread(
        &mut self,
        account: i64,
        key: Option<&str>,
        subject: i64,
        orphan: bool,
        date: Timestamp,
    ) -> Res<i64> {
        self.conn
            .prepare_cached(
                "INSERT INTO thread(account_id, server_key, subject_key, orphan, first_date, date)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?5)",
            )?
            .execute(params![account, key, subject, orphan, date])?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Messages in a conversation, up to the limit.
    fn length(&self, thread: i64) -> Res<i64> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT count(*) FROM (SELECT 1 FROM message WHERE thread_id = ?1 LIMIT ?2)",
            )?
            .query_row([thread, MAX_MESSAGES], |r| r.get(0))?)
    }

    /// Where a conversation goes on that has become too long.
    fn continuation(&self, account: i64, thread: i64, subject: i64) -> Res<Option<i64>> {
        let next = self
            .conn
            .prepare_cached(
                "SELECT id FROM thread WHERE account_id = ?1 AND subject_key = ?2 AND id > ?3 ORDER BY id DESC LIMIT 1",
            )?
            .query_row([account, subject, thread], |r| r.get(0))
            .optional()?;
        match next {
            Some(t) if self.length(t)? < MAX_MESSAGES => Ok(Some(t)),
            _ => Ok(None),
        }
    }

    /// A message connects two conversations. Returns the one it is in afterwards.
    fn merge_related(&mut self, a: i64, b: i64) -> Res<i64> {
        if a == b
            || self.subject_of(a)? != self.subject_of(b)?
            || self.length(a)? + self.length(b)? >= MAX_MESSAGES
        {
            return Ok(a);
        }
        let (into, from) = (a.min(b), a.max(b));
        self.merge(into, from)?;
        Ok(into)
    }

    /// Where an answer without references belongs.
    fn same_subject(
        &mut self,
        account: i64,
        subject: i64,
        links: &Links,
        date: Timestamp,
        except: Option<i64>,
    ) -> Res<Option<i64>> {
        let candidates = self
            .conn
            .prepare_cached(
                "SELECT id FROM thread WHERE account_id = ?1 AND subject_key = ?2 AND date >= ?3 AND first_date <= ?4
                   AND id IS NOT ?5
                 ORDER BY date DESC, id DESC LIMIT 5",
            )?
            .query_map(params![account, subject, date - SUBJECT_WINDOW, date + CLOCK_SKEW, except], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        for t in candidates {
            if self.length(t)? < MAX_MESSAGES && self.acquainted(account, t, links)? {
                return Ok(Some(t));
            }
        }
        Ok(None)
    }

    /// Answers without references that arrived before this message, which they may belong to.
    fn adopt_orphans(
        &mut self,
        account: i64,
        subject: i64,
        links: &Links,
        date: Timestamp,
        except: Option<i64>,
    ) -> Res<Option<i64>> {
        // An answer is younger than the question; between answers the order does not matter.
        let earliest = if links.is_reply {
            date - SUBJECT_WINDOW
        } else {
            date - CLOCK_SKEW
        };
        let candidates = self
            .conn
            .prepare_cached(
                "SELECT id FROM thread WHERE account_id = ?1 AND subject_key = ?2 AND orphan = 1
                   AND first_date BETWEEN ?3 AND ?4 AND id IS NOT ?5
                 ORDER BY id LIMIT 20",
            )?
            .query_map(
                params![account, subject, earliest, date + SUBJECT_WINDOW, except],
                |r| r.get(0),
            )?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        let mut family = None;
        for t in candidates {
            if self.acquainted(account, t, links)? {
                family = Some(match family {
                    Some(f) => self.merge_related(f, t)?,
                    None if self.length(t)? < MAX_MESSAGES => t,
                    None => continue,
                });
            }
        }
        if let Some(t) = family {
            self.conn
                .prepare_cached("UPDATE thread SET orphan = 0 WHERE id = ?1")?
                .execute([t])?;
        }
        Ok(family)
    }

    /// Whether anyone but the user takes part in both.
    fn acquainted(&mut self, account: i64, thread: i64, links: &Links) -> Res<bool> {
        let boxes = self.boxes()?;
        let others = |p: &str| !boxes.account(account).is_some_and(|a| a.is_own(p));
        let mut s = self
            .conn
            .prepare_cached("SELECT from_email, rcpt FROM message WHERE thread_id = ?1 LIMIT 50")?;
        let mut rows = s.query([thread])?;
        while let Some(r) = rows.next()? {
            let from: String = r.get(0)?;
            let rcpt: Vec<(Option<String>, String)> =
                serde_json::from_str(&r.get::<_, String>(1)?)?;
            for p in rcpt.into_iter().map(|(_, email)| email).chain([from]) {
                let p = p.to_lowercase();
                if !p.is_empty() && others(&p) && links.people.contains(&p) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Move everything from one conversation into another. The old id keeps working.
    pub fn merge(&mut self, into: i64, from: i64) -> Res<()> {
        if into == from {
            return Ok(());
        }
        for sql in [
            "UPDATE message SET thread_id = ?1 WHERE thread_id = ?2",
            "UPDATE thread_ref SET thread_id = ?1 WHERE thread_id = ?2",
            "UPDATE thread_alias SET thread_id = ?1 WHERE thread_id = ?2",
            "INSERT OR REPLACE INTO thread_alias(old_id, thread_id) VALUES(?2, ?1)",
            "UPDATE draft SET thread_id = ?1 WHERE thread_id = ?2",
            "UPDATE outbox SET thread_id = ?1 WHERE thread_id = ?2",
            "UPDATE OR IGNORE action_thread SET thread_id = ?1 WHERE thread_id = ?2",
            "UPDATE thread SET (server_key, orphan) =
               (SELECT ifnull(thread.server_key, f.server_key), min(thread.orphan, f.orphan) FROM thread f WHERE f.id = ?2)
             WHERE id = ?1",
        ] {
            self.conn.prepare_cached(sql)?.execute([into, from])?;
        }
        if let (Some(a), Some(b)) = (self.choice(into)?, self.choice(from)?) {
            let merged = Choice {
                category: a.category.or(b.category),
                muted: a.muted || b.muted,
                // The earlier reminder: too early is better than too late.
                snoozed_until: a.snoozed_until.into_iter().chain(b.snoozed_until).min(),
                returned_at: a.returned_at.max(b.returned_at),
            };
            if merged != a {
                self.choose(into, &merged)?;
            }
        }
        self.remove_thread(from)?;
        self.touch(into);
        Ok(())
    }

    /// Move one message to another conversation.
    fn change_thread(&mut self, message: i64, from: i64, to: i64) -> Res<()> {
        self.conn
            .prepare_cached("UPDATE message SET thread_id = ?2 WHERE id = ?1")?
            .execute([message, to])?;
        self.conn
            .prepare_cached("UPDATE draft SET thread_id = ?2 WHERE message_id = ?1")?
            .execute([message, to])?;
        self.conn
            .prepare_cached("UPDATE outbox SET thread_id = ?2 WHERE message_id = ?1")?
            .execute([message, to])?;
        self.touch(from);
        self.touch(to);
        Ok(())
    }

    fn is_alone(&self, thread: i64, message: i64) -> Res<bool> {
        Ok(!self
            .conn
            .prepare_cached("SELECT 1 FROM message WHERE thread_id = ?1 AND id <> ?2")?
            .exists([thread, message])?)
    }

    /// Two rows turned out to be the same message; `new` is about to go. Whatever the user decided
    /// about their conversations has to survive.
    pub fn join_thread_of(&mut self, old: &Row, new: &Row) -> Res<()> {
        let (a, b) = (old.thread, new.thread);
        if a == b {
            return Ok(());
        }
        if self.server_key(b)?.is_some() {
            if self.is_alone(a, old.id)? {
                self.merge(b, a)
            } else {
                self.change_thread(old.id, a, b)
            }
        } else if self.is_alone(b, new.id)? {
            self.merge(a, b)
        } else {
            Ok(())
        }
    }

    /// The server says which conversation a message belongs to.
    pub fn follow_server_thread(&mut self, message: i64, key: &str) -> Res<()> {
        let at: Option<(i64, i64, Option<String>, Timestamp)> = self
            .conn
            .prepare_cached(
                "SELECT m.account_id, t.id, t.server_key, m.date FROM message m JOIN thread t ON t.id = m.thread_id
                 WHERE m.id = ?1",
            )?
            .query_row([message], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .optional()?;
        let Some((account, thread, current, date)) = at else {
            return Ok(());
        };
        if current.as_deref() == Some(key) {
            return Ok(());
        }
        let target = if self.cx.conversations {
            self.thread_by_key(account, key)?
        } else {
            None
        };
        match (current, target) {
            (None, Some(t)) => self.merge(t, thread),
            // Started here, and the server has given it a name.
            (current, None) if current.is_none() || self.is_alone(thread, message)? => {
                self.conn
                    .prepare_cached("UPDATE thread SET server_key = ?2, orphan = 0 WHERE id = ?1")?
                    .execute(params![thread, key])?;
                Ok(())
            }
            (_, Some(t)) if self.is_alone(thread, message)? => self.merge(t, thread),
            (_, target) => {
                let t = match target {
                    Some(t) => t,
                    None => {
                        let subject = self.subject_of(thread)?.unwrap_or(0);
                        self.new_thread(account, Some(key), subject, false, date)?
                    }
                };
                self.change_thread(message, thread, t)
            }
        }
    }

    pub fn choice(&self, thread: i64) -> Res<Option<Choice>> {
        read_choice(self.conn, thread)
    }

    /// The id a conversation has now, if it was merged into another.
    pub fn current_thread(&self, id: i64) -> Res<i64> {
        current_thread(self.conn, id)
    }

    pub fn choose(&mut self, thread: i64, c: &Choice) -> Res<()> {
        self.conn
            .prepare_cached(
                "UPDATE thread SET chosen_category = ?2, muted = ?3, snoozed_until = ?4, returned_at = ?5 WHERE id = ?1",
            )?
            .execute(params![thread, c.category, c.muted, c.snoozed_until, c.returned_at])?;
        self.touch(thread);
        Ok(())
    }

    /// Give each message of a conversation one of its own, except that copies stay together.
    fn split(&mut self, thread: i64) -> Res<()> {
        let messages = self
            .conn
            .prepare_cached(
                "SELECT id FROM message WHERE thread_id = ?1 ORDER BY date DESC, id DESC",
            )?
            .query_map([thread], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        if messages.len() < 2 {
            return Ok(());
        }
        let meta: Option<(i64, Option<String>, Choice)> = match self.choice(thread)? {
            Some(c) => self
                .conn
                .prepare_cached("SELECT account_id, server_key FROM thread WHERE id = ?1")?
                .query_row([thread], |r| Ok(Some((r.get(0)?, r.get(1)?, c))))?,
            None => None,
        };
        let Some((account, key, choice)) = meta else {
            return Ok(());
        };
        // The newest one keeps the conversation, which may be open or in an undo log.
        let mut homes: Vec<(i64, i64)> = Vec::new();
        for id in messages {
            let mut home = None;
            for (other, t) in &homes {
                if self.are_copies(id, *other)? {
                    home = Some(*t);
                    break;
                }
            }
            let home = match home {
                Some(t) => t,
                None if homes.is_empty() => thread,
                None => {
                    let links = Links::of(&self.detail(id)?.unwrap_or_default().headers);
                    let lost = links.is_reply && links.refs.is_empty();
                    let subject = self.subject_key(account, &links);
                    let t = self.new_thread(account, key.as_deref(), subject, lost, 0)?;
                    self.choose(t, &choice)?;
                    t
                }
            };
            if home != thread {
                self.change_thread(id, thread, home)?;
            }
            homes.push((id, home));
        }
        let first = homes.iter().find(|(_, t)| *t == thread).map(|(id, _)| *id);
        if let Some(detail) = first.map(|id| self.detail(id)).transpose()?.flatten() {
            let subject = self.subject_key(account, &Links::of(&detail.headers));
            self.conn
                .prepare_cached("UPDATE thread SET subject_key = ?2 WHERE id = ?1")?
                .execute([thread, subject])?;
        }
        self.touch(thread);
        Ok(())
    }

    fn are_copies(&mut self, a: i64, b: i64) -> Res<bool> {
        let same = self.with_facets(a, |f| {
            (
                f.global_id.map(str::to_owned),
                f.mid,
                f.key,
                f.size,
                f.received_at,
                f.from.to_owned(),
                f.own,
            )
        })?;
        let Some((_, (global, mid, key, size, received_at, from, own))) = same else {
            return Ok(false);
        };
        let f = Facets {
            global_id: global.as_deref(),
            mid,
            key,
            size,
            received_at,
            from: &from,
            own,
        };
        Ok(self
            .with_facets(b, |o| f.is_copy_of(o))?
            .is_some_and(|(_, same)| same))
    }

    /// Find the conversation of a message that has one of its own so far.
    fn relink(&mut self, id: i64) -> Res<()> {
        let Some(row) = self.row(id)? else {
            return Ok(());
        };
        if let Some(key) = self.server_key(row.thread)? {
            let first = self.thread_by_key(row.account, &key)?;
            return match first {
                Some(t) if t != row.thread => self.merge(t.min(row.thread), t.max(row.thread)),
                _ => Ok(()),
            };
        }
        let links = Links::of(&self.detail(id)?.unwrap_or_default().headers);
        let (found, unknown) = self.relatives(row.account, &links)?;
        let mut thread = row.thread;
        if let Some(near) = found.first().copied().filter(|t| *t != thread)
            && self.subject_of(near)? != self.subject_of(thread)?
            && self.length(near)? < MAX_MESSAGES
        {
            // Only the message itself joins what it refers to, not what has gathered around it.
            let gathered = self
                .conn
                .prepare_cached("SELECT id FROM message WHERE thread_id = ?1")?
                .query_map([thread], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<i64>>>()?;
            for m in gathered {
                if m == id || self.are_copies(m, id)? {
                    self.change_thread(m, thread, near)?;
                }
            }
            thread = near;
        }
        for other in found {
            // It may have been merged into this one by now.
            thread = self.merge_related(thread, self.current_thread(other)?)?;
        }
        if links.refs.is_empty() && !links.base_subject.is_empty() {
            let subject = self.subject_key(row.account, &links);
            let mut related = None;
            if links.is_reply {
                related =
                    self.same_subject(row.account, subject, &links, row.date, Some(thread))?;
            }
            if related.is_none() {
                related =
                    self.adopt_orphans(row.account, subject, &links, row.date, Some(thread))?;
            }
            if let Some(t) = related {
                thread = self.merge_related(thread, t)?;
            }
        }
        self.remember(thread, &unknown)
    }

    /// See `Settings::conversations`. New mail follows at once; what is there already is grouped
    /// anew by [`Work::regroup`].
    pub fn group_by_conversation(&mut self, on: bool) -> Res<()> {
        if self.cx.conversations == on {
            return Ok(());
        }
        schema::set_meta(self.conn, "conversations", i64::from(on))?;
        self.cx.conversations = on;
        let table = if on { "message" } else { "thread" };
        let until: i64 = self.conn.query_row(
            &format!("SELECT ifnull(max(id), 0) FROM {table}"),
            [],
            |r| r.get(0),
        )?;
        schema::set_meta(self.conn, "regroup", 0)?;
        schema::set_meta(self.conn, "regroup_until", until)?;
        if !on {
            self.conn.execute("DELETE FROM thread_ref", [])?;
        }
        Ok(())
    }

    /// One step of grouping everything anew. Returns whether there is more to do.
    pub fn regroup(&mut self) -> Res<bool> {
        let Some(cursor) = schema::meta::<i64>(self.conn, "regroup")? else {
            return Ok(false);
        };
        let until: i64 = schema::meta(self.conn, "regroup_until")?.unwrap_or(0);
        let on = self.cx.conversations;
        let sql = if on {
            "SELECT id FROM message WHERE id > ?1 AND id <= ?2 ORDER BY id LIMIT ?3"
        } else {
            "SELECT id FROM thread WHERE id > ?1 AND id <= ?2 ORDER BY id LIMIT ?3"
        };
        let ids = self
            .conn
            .prepare_cached(sql)?
            .query_map([cursor, until, REGROUP_CHUNK], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        let Some(last) = ids.last().copied() else {
            self.conn.execute(
                "DELETE FROM meta WHERE key IN ('regroup', 'regroup_until')",
                [],
            )?;
            return Ok(false);
        };
        for id in ids {
            if on {
                self.relink(id)?
            } else {
                self.split(id)?
            }
        }
        schema::set_meta(self.conn, "regroup", last)?;
        Ok(true)
    }
}

impl Store {
    /// The id under which a conversation is known now. It changes when two are merged.
    pub async fn current_thread(&self, id: ThreadId) -> Result<ThreadId> {
        self.read(Lane::Urgent, move |c| {
            Ok(ThreadId(current_thread(c, id.0)?))
        })
        .await
    }
}

/// Whether this is what the user sent, rather than what came back. Nobody else can put anything
/// into Sent, so the address in From does not matter; it may be one the user has not told us about.
pub(crate) fn is_own_copy<'a>(
    boxes: &Boxes,
    message_traits: i64,
    at: impl IntoIterator<Item = &'a i64>,
) -> bool {
    message_traits & traits::OUTBOX != 0
        || at
            .into_iter()
            .any(|m| boxes.role(*m) == Some(MailboxRole::Sent))
}

/// The conversation of the message with this Message-ID, or one that mentions it.
fn thread_of_id(c: &Connection, hash: i64) -> Res<Option<i64>> {
    let t = c
        .prepare_cached("SELECT thread_id FROM message WHERE mid = ?1 ORDER BY id LIMIT 1")?
        .query_row([hash], |r| r.get(0))
        .optional()?;
    if t.is_some() {
        Ok(t)
    } else {
        mentioned_in(c, hash)
    }
}

fn mentioned_in(c: &Connection, hash: i64) -> Res<Option<i64>> {
    Ok(
        c.prepare_cached("SELECT thread_id FROM thread_ref WHERE hash = ?1")?
            .query_row([hash], |r| r.get(0))
            .optional()?,
    )
}

pub(crate) fn read_choice(c: &Connection, thread: i64) -> Res<Option<Choice>> {
    Ok(c.prepare_cached(
        "SELECT chosen_category, muted, snoozed_until, returned_at FROM thread WHERE id = ?1",
    )?
    .query_row([thread], |r| {
        Ok(Choice {
            category: r.get(0)?,
            muted: r.get(1)?,
            snoozed_until: r.get(2)?,
            returned_at: r.get(3)?,
        })
    })
    .optional()?)
}

pub(crate) fn current_thread(c: &Connection, id: i64) -> Res<i64> {
    let alias: Option<i64> = c
        .prepare_cached("SELECT thread_id FROM thread_alias WHERE old_id = ?1")?
        .query_row([id], |r| r.get(0))
        .optional()?;
    Ok(alias.unwrap_or(id))
}
