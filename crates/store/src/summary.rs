//! What lists show of a conversation.
//!
//! `thread` holds one line of a list, ready to be displayed, and `thread_mailbox` the lists the
//! conversation is in. Both follow entirely from the messages and the user's choices, and are
//! computed from scratch whenever a conversation is touched; only differences are written. Counters
//! move with them, so all three always agree. [`crate::Store::verify`] checks exactly that.

use crate::fault::{Res, is_damage};
use crate::message::traits;
use crate::roles::{Virtual, account_of, category_from, role_number, tab_of};
use crate::sealed::says_nothing;
use crate::threads::{Choice, Facets, is_own_copy, read_choice};
use crate::work::{Boxes, Work, clamp, flags};
use pr_types::api::TabCount;
use pr_types::{AccountId, Category, Error, Flags, MailboxRole, Timestamp};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Bits of `thread.marks`.
pub(crate) mod marks {
    pub const STARRED: i64 = 1;
    pub const IMPORTANT: i64 = 2;
    pub const ENCRYPTED: i64 = 4;
    pub const INVITE: i64 = 8;
}

/// Third element of a person in `thread.people`.
pub(crate) mod person {
    /// Something they wrote was not read yet.
    pub const UNREAD: i64 = 1;
    /// If it is one of the user's addresses, then it was the user. Without this, somebody only
    /// claims to be.
    pub const VOUCHED: i64 = 2;
}

const MAX_PEOPLE: usize = 12;
const MAX_CHIPS: usize = 3;
/// Names next to an inbox tab.
const MAX_SENDERS: usize = 3;

/// A conversation as one line. The same as the columns of `thread`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Digest {
    pub first_date: Timestamp,
    pub date: Timestamp,
    pub total: i64,
    pub unread: i64,
    pub marks: i64,
    pub category: i64,
    pub subject: String,
    pub snippet: String,
    /// JSON `[[name, email, bits], …]`: senders, oldest first. For the bits see [`person`].
    pub people: String,
    /// The same for the recipients of what the user wrote.
    pub recipients: String,
    /// JSON `[[message, part, name, mime], …]`
    pub chips: String,
    pub attachments: i64,
}

/// A row of `thread_mailbox`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ListRow {
    pub role: Option<i64>,
    pub date: Timestamp,
    pub total: i64,
    pub unread: i64,
}

pub(crate) struct Summary {
    /// `None` if the conversation has no visible messages. It keeps the line it had.
    pub digest: Option<Digest>,
    pub lists: BTreeMap<i64, ListRow>,
}

/// A visible message of a conversation.
#[derive(Debug)]
pub(crate) struct Member {
    pub id: i64,
    pub date: Timestamp,
    pub flags: Flags,
    global_id: Option<String>,
    mid: Option<i64>,
    match_key: i64,
    size: i64,
    received_at: Timestamp,
    pub traits: i64,
    category: i64,
    pub from_name: Option<String>,
    pub from_email: String,
    rcpt: String,
    pub subject: String,
    pub snippet: String,
    chips: Option<String>,
    attachments: i64,
    /// Mailboxes the user sees it in. Empty for what is in the outbox.
    pub at: Vec<i64>,
    /// It is still in the outbox, but only because its copy has not arrived in Sent yet.
    pub has_left: bool,
    /// In the trash or marked as junk.
    pub discarded: bool,
    /// Copies of one message in several folders have the same number.
    pub group: usize,
}

impl Member {
    pub fn is_in(&self, mailbox: i64) -> bool {
        self.at.contains(&mailbox)
    }

    pub fn has_role(&self, boxes: &Boxes, role: MailboxRole) -> bool {
        self.at.iter().any(|m| boxes.role(*m) == Some(role))
    }

    /// The user has sent it or is writing it, and it has not come back.
    pub fn is_outgoing(&self, boxes: &Boxes) -> bool {
        use MailboxRole::{Drafts, Inbox, Sent};
        self.at.is_empty()
            || (self.has_role(boxes, Sent) || self.has_role(boxes, Drafts))
                && !self.has_role(boxes, Inbox)
    }

    fn facets(&self, boxes: &Boxes) -> Facets<'_> {
        Facets {
            global_id: self.global_id.as_deref(),
            mid: self.mid,
            key: self.match_key,
            size: self.size,
            received_at: self.received_at,
            from: &self.from_email,
            own: is_own_copy(boxes, self.traits, &self.at),
        }
    }
}

type Name = (Option<String>, String);

/// The account of a conversation and its visible messages, oldest first. `None` if it has no
/// messages at all, not even invisible ones.
pub(crate) fn members(
    c: &Connection,
    boxes: &Boxes,
    thread: i64,
) -> Res<Option<(i64, Vec<Member>)>> {
    let mut at: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    let mut s = c.prepare_cached(
        "SELECT p.message_id, p.mailbox_id FROM message m JOIN message_mailbox p ON p.message_id = m.id
         WHERE m.thread_id = ?1 AND p.state & 2",
    )?;
    let mut rows = s.query([thread])?;
    while let Some(r) = rows.next()? {
        // A mailbox that was just removed is not a place any more.
        let mailbox: i64 = r.get(1)?;
        if boxes.get(mailbox).is_some() {
            at.entry(r.get(0)?).or_default().push(mailbox);
        }
    }

    let mut exists = false;
    let mut account = 0;
    let mut msgs: Vec<Member> = Vec::new();
    let mut s = c.prepare_cached(
        "SELECT id, date, flags, match_key, traits, category, from_name, from_email, rcpt,
                ifnull(inner_subject, subject), snippet, chips, attachments, account_id, global_id, mid, size,
                received_at
         FROM message WHERE thread_id = ?1",
    )?;
    let mut rows = s.query([thread])?;
    while let Some(r) = rows.next()? {
        exists = true;
        account = r.get(13)?;
        let id = r.get(0)?;
        let message_traits: i64 = r.get(4)?;
        let at = match at.remove(&id) {
            Some(at) => at,
            None if message_traits & (traits::OUTBOX | traits::SILENT) == traits::OUTBOX => {
                Vec::new()
            }
            None => continue,
        };
        msgs.push(Member {
            id,
            date: r.get(1)?,
            flags: flags(r.get(2)?),
            global_id: r.get(14)?,
            mid: r.get(15)?,
            match_key: r.get(3)?,
            size: r.get(16)?,
            received_at: r.get(17)?,
            traits: message_traits,
            category: r.get(5)?,
            from_name: r.get(6)?,
            from_email: r.get(7)?,
            rcpt: r.get(8)?,
            subject: r.get(9)?,
            snippet: r.get(10)?,
            chips: r.get(11)?,
            attachments: r.get(12)?,
            discarded: at.iter().any(|m| boxes.is_bin(*m)),
            at,
            has_left: false,
            group: 0,
        });
    }
    if !exists {
        return Ok(None);
    }
    if msgs.iter().any(|m| m.at.is_empty()) {
        let mut s =
            c.prepare_cached("SELECT message_id FROM outbox WHERE thread_id = ?1 AND state = 2")?;
        let left = s
            .query_map([thread], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<Option<i64>>>>()?;
        for m in &mut msgs {
            m.has_left = m.at.is_empty() && left.contains(&Some(m.id));
        }
    }
    msgs.sort_unstable_by_key(|m| (m.date, m.id));
    let groups = {
        let facets: Vec<_> = msgs
            .iter()
            .map(|m| (m.facets(boxes), m.discarded))
            .collect();
        group_copies(&facets)
    };
    for (m, g) in msgs.iter_mut().zip(groups) {
        m.group = g;
    }
    Ok(Some((account, msgs)))
}

/// Compute everything about a conversation. `None` if it has no messages at all, not even
/// invisible ones.
pub(crate) fn compute(
    c: &Connection,
    boxes: &Boxes,
    thread: i64,
    choice: &Choice,
) -> Res<Option<Summary>> {
    let Some((account, msgs)) = members(c, boxes, thread)? else {
        return Ok(None);
    };
    let live: Vec<&Member> = msgs.iter().filter(|m| !m.discarded).collect();
    let discarded: Vec<&Member> = msgs.iter().filter(|m| m.discarded).collect();
    // What is still to be sent belongs to the conversation, but puts it into no list.
    let filed = || live.iter().copied().filter(|m| !m.at.is_empty());
    // What is not kept here is in lists of everything only by chance: because somebody has looked at it.
    let kept = || {
        live.iter()
            .copied()
            .filter(|m| boxes.keeps_message(m.at.iter().copied()))
    };
    let role = |m: i64| boxes.role(m);

    let snoozed = choice.snoozed_until;
    // What decides about the tab is what came in, not the user's answer to it.
    let category = live
        .iter()
        .rev()
        .find(|m| m.has_role(boxes, MailboxRole::Inbox))
        .map(|m| m.category);

    let digest = digest(
        if live.is_empty() { &discarded } else { &live },
        choice.category.or(category),
        role,
    )?;
    let mut lists = BTreeMap::new();
    let mut everywhere: Vec<i64> = msgs.iter().flat_map(|m| m.at.iter().copied()).collect();
    everywhere.sort_unstable();
    everywhere.dedup();
    for mailbox in everywhere {
        let of = if boxes.is_bin(mailbox) {
            &discarded
        } else {
            &live
        };
        if let Some(row) = list_row(
            of.iter().copied().filter(|m| m.is_in(mailbox)),
            role(mailbox),
        ) {
            lists.insert(mailbox, row);
        }
    }
    // Whoever has just sent something looks for it in Sent, and it can take a while until the server has a copy there.
    if live.iter().any(|m| m.has_left)
        && let Some(sent) = boxes
            .account(account)
            .and_then(|a| a.role(MailboxRole::Sent))
        && let Some(row) = list_row(
            live.iter().copied().filter(|m| m.has_left || m.is_in(sent)),
            role(sent),
        )
    {
        lists.insert(sent, row);
    }
    if let Some(d) = digest.as_ref().filter(|_| !live.is_empty()) {
        let mut put = |v: Virtual, row: Option<ListRow>| {
            if let Some(row) = row {
                lists.insert(
                    v.id(account),
                    ListRow {
                        role: Some(v.role()),
                        ..row
                    },
                );
            }
        };
        let flagged = |f: Flags| list_row(kept().filter(|m| m.flags.contains(f)), None);
        put(Virtual::All, list_row(kept(), None));
        put(Virtual::Starred, flagged(Flags::FLAGGED));
        put(Virtual::Important, flagged(Flags::IMPORTANT));

        let inbox: Option<i64> = lists
            .iter()
            .find(|(_, r)| r.role == Some(role_number(MailboxRole::Inbox)))
            .map(|(id, _)| *id);
        if let Some(id) = inbox
            && let Some(mut row) = lists.remove(&id)
        {
            if let Some(until) = snoozed {
                // The next one to come back is at the top.
                let row = ListRow {
                    date: -until,
                    role: Some(Virtual::Snoozed.role()),
                    ..row
                };
                lists.insert(Virtual::Snoozed.id(account), row);
            } else {
                row.date = row.date.max(choice.returned_at.unwrap_or(0));
                lists.insert(id, row);
                let tab = Virtual::Tab(category_from(d.category));
                lists.insert(
                    tab.id(account),
                    ListRow {
                        role: Some(tab.role()),
                        ..row
                    },
                );
            }
        } else if let Some(until) = snoozed
            && let Some(row) = list_row(filed(), None)
        {
            let row = ListRow {
                date: -until,
                role: Some(Virtual::Snoozed.role()),
                ..row
            };
            lists.insert(Virtual::Snoozed.id(account), row);
        }
    }
    Ok(Some(Summary { digest, lists }))
}

/// Which rows are copies of one message, such as one in Sent and the same in the inbox. What was
/// thrown away is not a copy of what was kept. Returns a number for each row that its copies share.
pub(crate) fn group_copies(rows: &[(Facets<'_>, bool)]) -> Vec<usize> {
    let mut group: Vec<usize> = (0..rows.len()).collect();
    if rows.len() < 2 {
        return group;
    }
    // Copies agree in one of these, so not everything has to be compared with everything.
    let mut by_id: HashMap<i64, Vec<usize>> = HashMap::new();
    let mut by_global: HashMap<&str, usize> = HashMap::new();
    let join = |group: &mut Vec<usize>, a: usize, b: usize| {
        let (keep, drop) = (group[a].min(group[b]), group[a].max(group[b]));
        if keep != drop {
            group
                .iter_mut()
                .filter(|g| **g == drop)
                .for_each(|g| *g = keep);
        }
    };
    for (i, (f, discarded)) in rows.iter().enumerate() {
        let similar = by_id.entry(f.mid.unwrap_or(f.key)).or_default();
        for &j in similar.iter() {
            if rows[j].1 == *discarded && f.is_copy_of(&rows[j].0) {
                join(&mut group, i, j);
            }
        }
        similar.push(i);
        if let Some(global) = f.global_id {
            let j = *by_global.entry(global).or_insert(i);
            if rows[j].1 == *discarded {
                join(&mut group, i, j);
            }
        }
    }
    group
}

fn list_row<'a>(
    msgs: impl Iterator<Item = &'a Member>,
    role: Option<MailboxRole>,
) -> Option<ListRow> {
    let mut date = None;
    let mut all = Vec::new();
    let mut unread = Vec::new();
    for m in msgs {
        date = date.max(Some(m.date));
        all.push(m.group);
        if !m.flags.contains(Flags::SEEN) {
            unread.push(m.group);
        }
    }
    Some(ListRow {
        role: role.map(role_number),
        date: date?,
        total: distinct(all),
        unread: distinct(unread),
    })
}

fn distinct(mut groups: Vec<usize>) -> i64 {
    groups.sort_unstable();
    groups.dedup();
    groups.len() as i64
}

/// `msgs` oldest first.
fn digest(
    msgs: &[&Member],
    category: Option<i64>,
    role: impl Fn(i64) -> Option<MailboxRole>,
) -> Res<Option<Digest>> {
    let (Some(first), Some(last)) = (msgs.first(), msgs.last()) else {
        return Ok(None);
    };
    let mut people: Vec<(Name, i64)> = Vec::new();
    let mut recipients: Vec<(Name, i64)> = Vec::new();
    let mut chips = Vec::new();
    let mut attachments = 0;
    let mut marks = 0;
    let mut seen = Vec::new();
    for m in msgs {
        for (f, mark) in [
            (Flags::FLAGGED, marks::STARRED),
            (Flags::IMPORTANT, marks::IMPORTANT),
        ] {
            if m.flags.contains(f) {
                marks |= mark;
            }
        }
        for (t, mark) in [
            (traits::ENCRYPTED, marks::ENCRYPTED),
            (traits::INVITE, marks::INVITE),
        ] {
            if m.traits & t != 0 {
                marks |= mark;
            }
        }
        let unread = if m.flags.contains(Flags::SEEN) {
            0
        } else {
            person::UNREAD
        };
        let sent = m.has_left || m.at.iter().any(|b| role(*b) == Some(MailboxRole::Sent));
        let vouched = sent || m.traits & (traits::OURS | traits::OUTBOX | traits::VERIFIED) != 0;
        let from = (m.from_name.clone(), m.from_email.clone());
        let is_draft = !sent && m.at.iter().any(|b| role(*b) == Some(MailboxRole::Drafts));
        // What was not sent has said nothing to anybody. The row shows that it is there.
        if !is_draft || msgs.len() == 1 {
            add_person(
                &mut people,
                from,
                unread | if vouched { person::VOUCHED } else { 0 },
            );
        }
        if sent || is_draft {
            for p in serde_json::from_str::<Vec<Name>>(&m.rcpt)? {
                add_person(&mut recipients, p, unread);
            }
        }
        // The files of a copy are the same files.
        if !seen.contains(&m.group) {
            seen.push(m.group);
            attachments += m.attachments;
            if let Some(c) = m.chips.as_deref().filter(|_| chips.len() < MAX_CHIPS) {
                for (part, name, mime) in serde_json::from_str::<Vec<(String, String, String)>>(c)?
                {
                    chips.push((m.id, part, name, mime));
                }
            }
        }
    }
    chips.truncate(MAX_CHIPS);
    let counts = list_row(msgs.iter().copied(), None);
    Ok(Some(Digest {
        first_date: first.date,
        date: last.date,
        total: counts.map_or(0, |c| c.total),
        unread: counts.map_or(0, |c| c.unread),
        marks,
        category: category.unwrap_or(last.category),
        subject: about(first, msgs).to_owned(),
        snippet: last.snippet.clone(),
        people: to_json(people)?,
        recipients: to_json(recipients)?,
        chips: serde_json::to_string(&chips)?,
        attachments,
    }))
}

/// The subject is that of the first message. If nobody can open it, an answer may tell what it was about.
fn about<'a>(first: &'a Member, msgs: &[&'a Member]) -> &'a str {
    let is_sealed = first.traits & traits::ENCRYPTED != 0 && says_nothing(&first.subject);
    let open = is_sealed
        .then(|| msgs.iter().find(|m| !says_nothing(&m.subject)))
        .flatten();
    &open.unwrap_or(&first).subject
}

/// What lists call a conversation with these [`members`].
pub(crate) fn subject_of(msgs: &[Member]) -> Option<&str> {
    let live: Vec<&Member> = msgs.iter().filter(|m| !m.discarded).collect();
    let shown = if live.is_empty() {
        msgs.iter().collect()
    } else {
        live
    };
    shown.first().map(|first| about(first, &shown))
}

fn add_person(list: &mut Vec<(Name, i64)>, (name, email): Name, bits: i64) {
    if email.is_empty() && name.is_none() {
        return;
    }
    // Somebody who only claims to be the user is another person.
    let same = |((_, e), b): &&mut (Name, i64)| {
        e.eq_ignore_ascii_case(&email) && (*b ^ bits) & person::VOUCHED == 0
    };
    match list.iter_mut().find(same) {
        Some(((n, _), b)) => {
            *b |= bits;
            if n.is_none() {
                *n = name;
            }
        }
        None => list.push(((name, email), bits)),
    }
}

/// Who started it, and who wrote last.
fn to_json(mut people: Vec<(Name, i64)>) -> Res<String> {
    if people.len() > MAX_PEOPLE {
        people.drain(1..=people.len() - MAX_PEOPLE);
    }
    let rows: Vec<_> = people
        .into_iter()
        .map(|((name, email), bits)| (name, email, bits))
        .collect();
    Ok(serde_json::to_string(&rows)?)
}

pub(crate) fn read_digest(c: &Connection, thread: i64) -> Res<Option<Digest>> {
    Ok(c.prepare_cached(
        "SELECT first_date, date, total, unread, marks, category, subject, snippet, people, recipients, chips,
                attachments
         FROM thread WHERE id = ?1",
    )?
    .query_row([thread], |r| {
        Ok(Digest {
            first_date: r.get(0)?,
            date: r.get(1)?,
            total: r.get(2)?,
            unread: r.get(3)?,
            marks: r.get(4)?,
            category: r.get(5)?,
            subject: r.get(6)?,
            snippet: r.get(7)?,
            people: r.get(8)?,
            recipients: r.get(9)?,
            chips: r.get(10)?,
            attachments: r.get(11)?,
        })
    })
    .optional()?)
}

pub(crate) fn read_lists(c: &Connection, thread: i64) -> Res<BTreeMap<i64, ListRow>> {
    let rows = c
        .prepare_cached(
            "SELECT mailbox_id, role, date, total, unread FROM thread_mailbox WHERE thread_id = ?1",
        )?
        .query_map([thread], |r| {
            Ok((
                r.get(0)?,
                ListRow {
                    role: r.get(1)?,
                    date: r.get(2)?,
                    total: r.get(3)?,
                    unread: r.get(4)?,
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

impl Work<'_> {
    /// Bring the line, the lists and the counters of a conversation up to date.
    pub fn summarise(&mut self, thread: i64) -> Res<()> {
        let account: Option<i64> = self
            .conn
            .prepare_cached("SELECT account_id FROM thread WHERE id = ?1")?
            .query_row([thread], |r| r.get(0))
            .optional()?;
        let (Some(account), Some(choice)) = (account, self.choice(thread)?) else {
            return Ok(());
        };
        let boxes = self.boxes()?;
        let Some(new) = compute(self.conn, &boxes, thread, &choice)? else {
            return if self.is_referred_to(thread)? {
                self.write_lists(account, thread, &BTreeMap::new())
            } else {
                self.remove_thread(thread)
            };
        };
        if let Some(d) = &new.digest
            && read_digest(self.conn, thread)?.as_ref() != Some(d)
        {
            self.conn
                .prepare_cached(
                    "UPDATE thread SET first_date = ?2, date = ?3, total = ?4, unread = ?5, marks = ?6, category = ?7,
                       subject = ?8, snippet = ?9, people = ?10, recipients = ?11, chips = ?12, attachments = ?13
                     WHERE id = ?1",
                )?
                .execute(params![
                    thread,
                    d.first_date,
                    d.date,
                    d.total,
                    d.unread,
                    d.marks,
                    d.category,
                    d.subject,
                    d.snippet,
                    d.people,
                    d.recipients,
                    d.chips,
                    d.attachments,
                ])?;
        }
        self.write_lists(account, thread, &new.lists)
    }

    fn write_lists(&mut self, account: i64, thread: i64, new: &BTreeMap<i64, ListRow>) -> Res<()> {
        let old = read_lists(self.conn, thread)?;
        self.changed(account, thread, None);
        for (list, row) in &old {
            self.changed(account, thread, Some(*list));
            if new.get(list).is_none_or(|n| n.role != row.role) {
                self.conn
                    .prepare_cached(
                        "DELETE FROM thread_mailbox WHERE thread_id = ?1 AND mailbox_id = ?2",
                    )?
                    .execute([thread, *list])?;
                self.count(*list, account, row.role, -1, -i64::from(row.unread > 0));
            }
        }
        for (list, row) in new {
            self.changed(account, thread, Some(*list));
            match old.get(list).filter(|o| o.role == row.role) {
                Some(o) if o == row => {}
                Some(o) => {
                    self.conn
                        .prepare_cached(
                            "UPDATE thread_mailbox SET date = ?3, total = ?4, unread = ?5
                             WHERE thread_id = ?1 AND mailbox_id = ?2",
                        )?
                        .execute([thread, *list, row.date, row.total, row.unread])?;
                    let diff = i64::from(row.unread > 0) - i64::from(o.unread > 0);
                    self.count(*list, account, row.role, 0, diff);
                }
                None => {
                    self.conn
                        .prepare_cached(
                            "INSERT INTO thread_mailbox(thread_id, mailbox_id, role, date, total, unread)
                             VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
                        )?
                        .execute(params![thread, list, row.role, row.date, row.total, row.unread])?;
                    self.count(*list, account, row.role, 1, i64::from(row.unread > 0));
                }
            }
        }
        Ok(())
    }

    /// A draft or something in the outbox belongs to this conversation.
    fn is_referred_to(&self, thread: i64) -> Res<bool> {
        Ok(self
            .conn
            .prepare_cached(
                "SELECT 1 FROM draft WHERE thread_id = ?1 UNION ALL SELECT 1 FROM outbox WHERE thread_id = ?1 LIMIT 1",
            )?
            .exists([thread])?)
    }

    /// Delete a conversation that has no messages left.
    pub(crate) fn remove_thread(&mut self, thread: i64) -> Res<()> {
        let account: Option<i64> = self
            .conn
            .prepare_cached("SELECT account_id FROM thread WHERE id = ?1")?
            .query_row([thread], |r| r.get(0))
            .optional()?;
        let Some(account) = account else {
            return Ok(());
        };
        self.write_lists(account, thread, &BTreeMap::new())?;
        for sql in [
            "DELETE FROM thread_ref WHERE thread_id = ?1",
            "DELETE FROM thread_alias WHERE thread_id = ?1",
            "DELETE FROM action_thread WHERE thread_id = ?1",
            "DELETE FROM thread WHERE id = ?1",
        ] {
            self.conn.prepare_cached(sql)?.execute([thread])?;
        }
        self.dirty.remove(&thread);
        Ok(())
    }
}

/// The numbers next to an inbox tab.
pub(crate) fn tab_count(c: &Connection, account: i64, category: Category) -> Res<TabCount> {
    let list = Virtual::Tab(category).id(account);
    let (total, unread) = c
        .prepare_cached("SELECT total, unread FROM list_count WHERE mailbox_id = ?1")?
        .query_row([list], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?
        .unwrap_or((0, 0));
    let mut senders: Vec<String> = Vec::new();
    if unread > 0 {
        let mut s = c.prepare_cached(TAB_SENDERS)?;
        let mut rows = s.query([list])?;
        while senders.len() < MAX_SENDERS
            && let Some(r) = rows.next()?
        {
            let people: Vec<(Option<String>, String, i64)> =
                serde_json::from_str(&r.get::<_, String>(0)?)?;
            let newest = people
                .into_iter()
                .rfind(|(_, _, bits)| bits & person::UNREAD != 0);
            if let Some(name) = newest.map(|(name, email, _)| name.unwrap_or(email))
                && !senders.contains(&name)
            {
                senders.push(name);
            }
        }
    }
    Ok(TabCount {
        account_id: AccountId(account),
        category,
        total: clamp(total),
        unread: clamp(unread),
        senders,
    })
}

/// Unread conversations of a tab, newest first.
pub(crate) const TAB_SENDERS: &str =
    "SELECT t.people FROM thread_mailbox l JOIN thread t ON t.id = l.thread_id
     WHERE l.mailbox_id = ?1 AND l.unread > 0 AND l.role >= 24 ORDER BY l.date DESC LIMIT 20";

/// What was compared of the conversations.
#[derive(Debug, Default)]
pub(crate) struct Compared {
    /// The last of them, if there may be more.
    pub last: Option<i64>,
    /// Those whose summary is not what their messages say.
    pub wrong: Vec<i64>,
    pub lines: Vec<String>,
}

/// Compare some conversations after this one with what their messages say.
pub(crate) fn check(c: &Connection, after: i64, limit: usize) -> Res<Compared> {
    let boxes = Boxes::load(c)?;
    // About those in `outdated` it is known that they are wrong, and something is being done about it.
    let ids = c
        .prepare_cached(
            "SELECT id FROM thread WHERE id > ?1 AND account_id IN (SELECT id FROM account WHERE removed = 0)
               AND id NOT IN (SELECT thread_id FROM outdated) ORDER BY id LIMIT ?2",
        )?
        .query_map(params![after, limit as i64], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    let mut out = Compared {
        last: ids.last().copied().filter(|_| ids.len() >= limit),
        ..Compared::default()
    };
    for id in ids {
        match compare(c, &boxes, id) {
            Ok(None) => {}
            Ok(Some(what)) => {
                out.wrong.push(id);
                out.lines.push(what);
            }
            Err(e) => {
                let e = Error::from(e);
                if !is_damage(&e) {
                    return Err(e.into());
                }
                // Others may not be readable on this connection any more, although they are in order.
                out.lines.push(format!("unreadable: conversation {id}"));
                out.last = Some(id);
                break;
            }
        }
    }
    Ok(out)
}

/// What is wrong with the summary of a conversation.
fn compare(c: &Connection, boxes: &Boxes, id: i64) -> Res<Option<String>> {
    let have = read_lists(c, id)?;
    let Some(want) = compute(c, boxes, id, &read_choice(c, id)?.unwrap_or_default())? else {
        let is_referred_to = c
            .prepare_cached("SELECT 1 FROM draft WHERE thread_id = ?1 UNION ALL SELECT 1 FROM outbox WHERE thread_id = ?1")?
            .exists([id])?;
        return Ok(if !is_referred_to {
            Some(format!("conversation {id} has no messages"))
        } else if !have.is_empty() {
            Some(format!(
                "conversation {id} is in lists without having any messages"
            ))
        } else {
            None
        });
    };
    if want.digest.is_some() && want.digest != read_digest(c, id)? {
        return Ok(Some(format!(
            "the line of conversation {id} is out of date"
        )));
    }
    if want.lists != have {
        let lists: BTreeSet<i64> = want.lists.keys().chain(have.keys()).copied().collect();
        return Ok(Some(format!(
            "conversation {id} is in the wrong lists or has wrong numbers there: {lists:?}"
        )));
    }
    Ok(None)
}

/// The numbers of a list are not what is in it.
#[derive(Debug)]
pub(crate) struct Miscount {
    pub list: i64,
    account: i64,
    role: Option<i64>,
    /// So many conversations are missing in the counter, or below zero, too many in it.
    pub total: i64,
    pub unread: i64,
}

/// Compare the counters with the lists.
pub(crate) fn miscounted(c: &Connection) -> Res<Vec<Miscount>> {
    let boxes = Boxes::load(c)?;
    // By list: its role, how many conversations it has, and how many of them are unread.
    type Counts = BTreeMap<i64, (Option<i64>, i64, i64)>;
    let read = |sql| -> Res<Counts> {
        let mut s = c.prepare(sql)?;
        let rows = s.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?))))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    };
    let lists = read(
        "/* check */ SELECT mailbox_id, min(role), count(*), sum(unread > 0) FROM thread_mailbox GROUP BY mailbox_id",
    )?;
    let said = read(
        "/* check */ SELECT mailbox_id, role, total, unread FROM list_count WHERE total <> 0 OR unread <> 0",
    )?;
    let mut out = Vec::new();
    for list in lists.keys().chain(said.keys()).collect::<BTreeSet<_>>() {
        let (is, was) = (lists.get(list), said.get(list));
        let account = if *list > 0 {
            boxes.get(*list).map(|b| b.account)
        } else {
            Some(account_of(*list))
        };
        // Of an account that is being removed the lists go in portions.
        let Some(account) = account.filter(|a| is != was && boxes.account(*a).is_some()) else {
            continue;
        };
        let role = is.or(was).and_then(|n| n.0);
        let (is, was) = (
            is.copied().unwrap_or_default(),
            was.copied().unwrap_or_default(),
        );
        out.push(Miscount {
            list: *list,
            account,
            role,
            total: is.1 - was.1,
            unread: is.2 - was.2,
        });
    }
    Ok(out)
}

impl Work<'_> {
    /// Put the numbers of all lists right.
    pub fn count_again(&mut self) -> Res<()> {
        for m in miscounted(self.conn)? {
            self.conn
                .prepare_cached("UPDATE list_count SET role = ?2 WHERE mailbox_id = ?1")?
                .execute(params![m.list, m.role])?;
            self.count(m.list, m.account, m.role, m.total, m.unread);
            if let Some(category) = tab_of(m.list) {
                self.tabs.insert((m.account, category));
            }
        }
        Ok(())
    }
}
