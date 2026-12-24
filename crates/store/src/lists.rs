//! What the UI shows: pages of lists, and conversations.
//!
//! A page is read in two steps: ids from the index of the list, then one row of `thread` for each
//! line. So it costs as much as it is long, however long the list is.

use crate::Store;
use crate::content::{Owner, RAW};
use crate::db::Lane;
use crate::fault::{Res, damaged};
use crate::message::traits;
use crate::roles::{Source, Virtual, category_from, list_in, lists_apart, source, tab_of};
use crate::rows::StoredMessage;
use crate::summary::{Member, marks, members, person, tab_count};
use crate::threads::current_thread;
use crate::work::{AccountInfo, Boxes, clamp};
use pr_types::api::{
    Attachment, AuthVerdict, Coverage, Message, OutboxItem, OutboxState, RowAttachment, RowPerson,
    Security, TabCount, ThreadDetail, ThreadPage, ThreadRow, View,
};
use pr_types::{
    AccountId, Address, Category, DraftId, Error, Flags, MailboxId, MailboxRole, MessageHeaders,
    MessageId, OutboxId, PartRole, Result, ThreadId, Timestamp,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeSet, HashMap, HashSet};

/// A conversation with what is needed to complete it.
#[derive(Debug)]
pub struct StoredThread {
    /// As far as the store knows it. What depends on parsing, keys or the network is empty:
    /// `auth`, `warnings`, `security`, `unsubscribe`, `invite`, `dangerous` and the preview addresses.
    pub detail: ThreadDetail,
    /// Headers, structure and address of `detail.messages`, in the same order.
    pub messages: Vec<StoredMessage>,
}

/// How much of a view is on this device.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ViewCoverage {
    /// Mailboxes in the view whose messages are not kept here: account and `remote_id`. For a
    /// search these are all of the accounts it covers.
    pub elsewhere: Vec<(AccountId, String)>,
    /// Accounts in the view with a scope that feeds it and that has not been read to its end.
    pub incomplete: Vec<AccountId>,
}

impl ViewCoverage {
    /// Nothing is missing.
    pub fn is_complete(&self) -> bool {
        self.elsewhere.is_empty() && self.incomplete.is_empty()
    }
}

/// Lines per page.
pub(crate) const MAX_PAGE: u32 = 500;

/// Queries that lists are read with; a test looks at how SQLite answers them. The primary key of
/// `thread_mailbox` is part of its indexes, so they need no look at the table.
const PAGE_OF_LIST: &str =
    "SELECT thread_id, mailbox_id, date FROM thread_mailbox INDEXED BY list_mailbox
     WHERE mailbox_id = ?1 ORDER BY date DESC, thread_id DESC LIMIT ?2 OFFSET ?3";
const PAGE_OF_LIST_FROM_END: &str =
    "SELECT thread_id, mailbox_id, date FROM thread_mailbox INDEXED BY list_mailbox
     WHERE mailbox_id = ?1 ORDER BY date, thread_id LIMIT ?2 OFFSET ?3";
/// `?4`: JSON, see [`Listed::Role`].
const PAGE_OF_ROLE: &str =
    "SELECT thread_id, mailbox_id, date FROM thread_mailbox INDEXED BY list_role
     WHERE role = ?1 AND mailbox_id NOT IN (SELECT value FROM json_each(?4))
     ORDER BY date DESC, thread_id DESC LIMIT ?2 OFFSET ?3";
const PAGE_OF_ROLE_FROM_END: &str =
    "SELECT thread_id, mailbox_id, date FROM thread_mailbox INDEXED BY list_role
     WHERE role = ?1 AND mailbox_id NOT IN (SELECT value FROM json_each(?4))
     ORDER BY date, thread_id LIMIT ?2 OFFSET ?3";
/// What was sent already is about to disappear, unless somebody did not get it. `?2`: accounts, JSON.
const PAGE_OF_OUTBOX: &str = "SELECT id, thread_id FROM outbox INDEXED BY outbox_time
     WHERE scheduled = ?1 AND (state <> 2 OR rejected <> '[]') AND account_id IN (SELECT value FROM json_each(?2))
     ORDER BY send_at, id LIMIT ?3 OFFSET ?4";
pub(crate) const OUTBOX: &str = "SELECT id, account_id, thread_id, recipients, subject, state, send_at, attempts, error, rejected,
     scheduled FROM outbox";

/// What has to come out of an index in the right order.
#[cfg(test)]
pub(crate) const READ_IN_ORDER: &[(&str, &str)] = &[
    ("list", PAGE_OF_LIST),
    ("list, from its end", PAGE_OF_LIST_FROM_END),
    ("part of a list", crate::upkeep::PART_OF_LIST),
    ("role", PAGE_OF_ROLE),
    ("role, from its end", PAGE_OF_ROLE_FROM_END),
    ("outbox", PAGE_OF_OUTBOX),
    ("messages by id", MESSAGES_AFTER),
    ("senders in a tab", crate::summary::TAB_SENDERS),
];

/// Every message with whether it is wanted.
const MESSAGES_AFTER: &str = "SELECT m.id,
       (?2 IS NULL OR m.account_id = ?2) AND
       CASE WHEN ?3 IS NOT NULL THEN
         EXISTS (SELECT 1 FROM message_mailbox p WHERE p.message_id = m.id AND p.mailbox_id = ?3 AND p.state & 2)
       ELSE
         EXISTS (SELECT 1 FROM message_mailbox p WHERE p.message_id = m.id AND p.state & 2)
         AND NOT EXISTS (SELECT 1 FROM message_mailbox p JOIN mailbox b ON b.id = p.mailbox_id
                         WHERE p.message_id = m.id AND p.state & 2 AND b.role IN (4, 5))
       END
     FROM message m WHERE m.id > ?1 ORDER BY m.id LIMIT ?4";

impl Store {
    /// A page of a list. For [`View::Search`], see [`Store::search`].
    pub async fn list(&self, view: View, offset: u32, limit: u32) -> Result<ThreadPage> {
        self.read(Lane::Urgent, move |c| {
            read_page(c, &view, offset, limit.min(MAX_PAGE))
        })
        .await
    }

    /// Everything about a conversation. Its id may be one that it had before it was merged into
    /// another. See also [`Store::opened`].
    pub async fn thread(&self, id: ThreadId) -> Result<StoredThread> {
        self.read(Lane::Urgent, move |c| read_thread(c, id.0)).await
    }

    /// The numbers next to the inbox tabs of all accounts.
    pub async fn tabs(&self) -> Result<Vec<TabCount>> {
        self.read(Lane::Urgent, |c| {
            let accounts = c
                .prepare_cached("SELECT id FROM account WHERE removed = 0 ORDER BY position, id")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<i64>>>()?;
            let all = accounts
                .into_iter()
                .flat_map(|a| Category::ALL.into_iter().map(move |t| (a, t)));
            all.map(|(a, t)| tab_count(c, a, t)).collect()
        })
        .await
    }

    /// What of a view is here.
    pub async fn view_coverage(&self, view: View) -> Result<ViewCoverage> {
        self.read(Lane::Normal, move |c| coverage(c, &Boxes::load(c)?, &view))
            .await
    }

    /// The next messages after `after`, by id: for running a filter over what is there, and for
    /// exporting. Those in Trash and Junk only if `mailbox` is one of these.
    pub async fn messages_after(
        &self,
        account: Option<AccountId>,
        mailbox: Option<MailboxId>,
        after: MessageId,
        limit: u32,
    ) -> Result<Vec<MessageId>> {
        self.read(Lane::Normal, move |c| {
            // Each step looks at a bounded number of rows, however few of them fit.
            let limit = limit as usize;
            let mut out = Vec::new();
            let mut from = after.0;
            loop {
                let before = from;
                let mut s = c.prepare_cached(MESSAGES_AFTER)?;
                let mut rows = s.query(params![
                    from,
                    account.map(|a| a.0),
                    mailbox.map(|m| m.0),
                    1000
                ])?;
                while let Some(r) = rows.next()? {
                    from = r.get(0)?;
                    if r.get(1)? {
                        out.push(MessageId(from));
                    }
                    if out.len() >= limit {
                        return Ok(out);
                    }
                }
                if from == before {
                    return Ok(out);
                }
            }
        })
        .await
    }

    /// Headers of messages that others have sent, wherever they are now except in Trash and Junk: from the
    /// newest conversations, and the newest first. For finding out which server judges the senders.
    pub async fn recent_headers(
        &self,
        account: AccountId,
        limit: u32,
    ) -> Result<Vec<MessageHeaders>> {
        self.read(Lane::Normal, move |c| {
            let boxes = Boxes::load(c)?;
            let (all, wanted) = (Listed::One(Virtual::All.id(account.0)), limit as usize);
            let mut found: Vec<(Timestamp, i64)> = Vec::new();
            // Some people hardly get an answer to what they send, but the search has to end somewhere.
            for page in 0..10u32 {
                let threads = page_ids(c, &all, page.saturating_mul(limit), limit)?;
                if threads.is_empty() || found.len() >= wanted {
                    break;
                }
                for (thread, ..) in threads {
                    let members = members(c, &boxes, thread)?
                        .map(|(_, m)| m)
                        .unwrap_or_default();
                    let received = members
                        .iter()
                        .filter(|m| !m.discarded && !m.is_outgoing(&boxes));
                    found.extend(received.map(|m| (m.date, m.id)));
                }
            }
            found.sort_unstable_by(|a, b| b.cmp(a));
            found.truncate(wanted);
            let headers = |(_, id)| {
                Ok(crate::content::read_detail(c, id)?
                    .unwrap_or_default()
                    .headers)
            };
            found.into_iter().map(headers).collect()
        })
        .await
    }

    /// The ids of all conversations in a view, newest first. For a search, messages after `up_to` do
    /// not count: otherwise it would find conversations that were not there when the user saw it.
    pub(crate) async fn threads_of(&self, view: &View, up_to: i64) -> Result<Vec<i64>> {
        if let View::Search { query, account_id } = view {
            return self.threads_found(query, *account_id, up_to).await;
        }
        let view = view.clone();
        self.read(Lane::Normal, move |c| {
            let listed = match list_of(&Boxes::load(c)?, &view) {
                Some(l) => l,
                None if matches!(source(&view), Source::RoleOf(..)) => return Ok(Vec::new()),
                None => return Err(Error::unsupported("This does not work for this list").into()),
            };
            Ok(page_ids(c, &listed, 0, u32::MAX)?
                .into_iter()
                .map(|(t, ..)| t)
                .collect())
        })
        .await
    }
}

/// Where the conversations of a view are.
enum Listed {
    /// In one list.
    One(i64),
    /// In all lists with this role but these, see [`lists_apart`]: their ids, as JSON.
    Role(i64, String),
}

/// `None` if the account has no such mailbox, or if the view does not show a list of conversations.
fn list_of(boxes: &Boxes, view: &View) -> Option<Listed> {
    match source(view) {
        Source::List(id) => Some(Listed::One(id)),
        Source::RoleOf(account, role) => Some(Listed::One(list_in(boxes, account, role)?)),
        Source::Role(role) => {
            let lists: Vec<String> = lists_apart(boxes, role).map(|id| id.to_string()).collect();
            Some(Listed::Role(role, format!("[{}]", lists.join(","))))
        }
        Source::Outbox { .. } | Source::Search => None,
    }
}

/// Conversations of a list with the mailbox they are in and the date they are sorted by.
fn page_ids(
    c: &Connection,
    listed: &Listed,
    offset: u32,
    limit: u32,
) -> Res<Vec<(i64, i64, Timestamp)>> {
    let (total, _) = totals(c, listed)?;
    let (offset, limit) = (i64::from(offset), i64::from(limit));
    let limit = limit.min(total.saturating_sub(offset));
    if limit <= 0 {
        return Ok(Vec::new());
    }
    // Skipping has to touch every line that is skipped, so it is done from the nearer end.
    let from_end = total - offset - limit;
    let backwards = from_end < offset;
    let skip = if backwards { from_end } else { offset };
    let line = |r: &rusqlite::Row<'_>| Ok((r.get(0)?, r.get(1)?, r.get(2)?));
    let mut ids: Vec<_> = match listed {
        Listed::One(list) => {
            let sql = if backwards {
                PAGE_OF_LIST_FROM_END
            } else {
                PAGE_OF_LIST
            };
            c.prepare_cached(sql)?
                .query_map([*list, limit, skip], line)?
                .collect::<rusqlite::Result<_>>()?
        }
        Listed::Role(role, without) => {
            let sql = if backwards {
                PAGE_OF_ROLE_FROM_END
            } else {
                PAGE_OF_ROLE
            };
            c.prepare_cached(sql)?
                .query_map(params![role, limit, skip, without], line)?
                .collect::<rusqlite::Result<_>>()?
        }
    };
    if backwards {
        ids.reverse();
    }
    Ok(ids)
}

/// Conversations in a list, and unread ones.
fn totals(c: &Connection, listed: &Listed) -> Res<(i64, i64)> {
    let both = |r: &rusqlite::Row<'_>| Ok((r.get(0)?, r.get(1)?));
    Ok(match listed {
        Listed::One(list) => c
            .prepare_cached("SELECT ifnull(sum(total), 0), ifnull(sum(unread), 0) FROM list_count WHERE mailbox_id = ?1")?
            .query_row([list], both)?,
        Listed::Role(role, without) => c
            .prepare_cached(
                "SELECT ifnull(sum(total), 0), ifnull(sum(unread), 0) FROM list_count
                 WHERE role = ?1 AND mailbox_id NOT IN (SELECT value FROM json_each(?2))",
            )?
            .query_row(params![role, without], both)?,
    })
}

fn read_page(c: &Connection, view: &View, offset: u32, limit: u32) -> Res<ThreadPage> {
    let boxes = Boxes::load(c)?;
    let up_to: i64 = c
        .prepare_cached("SELECT ifnull(max(id), 0) FROM message")?
        .query_row([], |r| r.get(0))?;
    let complete = coverage(c, &boxes, view)?.is_complete();
    let mut page = ThreadPage {
        total: 0,
        unread: 0,
        items: Vec::new(),
        coverage: if complete {
            Coverage::Complete
        } else {
            Coverage::Partial
        },
        up_to: MessageId(up_to),
        query_error: None,
    };
    match source(view) {
        Source::Search => return Err(Error::unsupported("Search is not available").into()),
        Source::Outbox { scheduled, account } => {
            let of: Vec<i64> = boxes
                .account_ids()
                .filter(|a| boxes.covers(account, *a))
                .collect();
            let of = serde_json::to_string(&of)?;
            let total: i64 = c
                .prepare_cached(
                    "SELECT count(*) FROM outbox WHERE scheduled = ?1 AND (state <> 2 OR rejected <> '[]')
                       AND account_id IN (SELECT value FROM json_each(?2))",
                )?
                .query_row(params![scheduled, of], |r| r.get(0))?;
            page.total = clamp(total);
            let ids = c
                .prepare_cached(PAGE_OF_OUTBOX)?
                .query_map(params![scheduled, of, limit, offset], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?
                .collect::<rusqlite::Result<Vec<(i64, i64)>>>()?;
            for (outbox, thread) in ids {
                page.items.extend(outbox_row(c, &boxes, outbox, thread)?);
            }
        }
        _ => {
            let Some(listed) = list_of(&boxes, view) else {
                return Ok(page);
            };
            let (total, unread) = totals(c, &listed)?;
            (page.total, page.unread) = (clamp(total), clamp(unread));
            for (thread, list, date) in page_ids(c, &listed, offset, limit)? {
                page.items
                    .extend(thread_row(c, &boxes, thread, list, date)?);
            }
        }
    }
    Ok(page)
}

/// Columns of `thread` that a line needs besides those it is filled from directly.
struct Line {
    row: ThreadRow,
    people: String,
    recipients: String,
}

fn line(c: &Connection, thread: i64) -> Res<Option<Line>> {
    let found = c
        .prepare_cached(
            "SELECT account_id, subject, snippet, total, unread, marks, muted, date, returned_at, category, chips,
                    attachments, snoozed_until, people, recipients
             FROM thread WHERE id = ?1",
        )?
        .query_row([thread], |r| {
            let bits: i64 = r.get(5)?;
            let row = ThreadRow {
                id: ThreadId(thread),
                account_id: AccountId(r.get(0)?),
                subject: r.get(1)?,
                snippet: r.get(2)?,
                people: Vec::new(),
                message_count: clamp(r.get(3)?),
                unread_count: clamp(r.get(4)?),
                starred: bits & marks::STARRED != 0,
                important: bits & marks::IMPORTANT != 0,
                muted: r.get(6)?,
                date: r.get(7)?,
                returned_at: r.get(8)?,
                label_ids: Vec::new(),
                category: category_from(r.get(9)?),
                attachments: Vec::new(),
                attachment_count: clamp(r.get(11)?),
                draft_id: None,
                outbox_id: None,
                snoozed_until: r.get(12)?,
                scheduled_at: None,
                encrypted: bits & marks::ENCRYPTED != 0,
                invite: bits & marks::INVITE != 0,
            };
            Ok((row, r.get::<_, String>(10)?, r.get(13)?, r.get(14)?))
        })
        .optional()?;
    let Some((mut row, chips, people, recipients)) = found else {
        return Ok(None);
    };
    if chips != "[]" {
        row.attachments = serde_json::from_str::<Vec<(i64, String, String, String)>>(&chips)?
            .into_iter()
            .map(|(m, part, name, mime)| RowAttachment {
                message_id: MessageId(m),
                part,
                name,
                mime,
                dangerous: false,
            })
            .collect();
    }
    let (draft, drafts): (Option<i64>, i64) = c
        .prepare_cached(
            // Not one that was thrown away.
            "SELECT max(id), count(*) FROM draft WHERE thread_id = ?1 AND EXISTS (
               SELECT 1 FROM message_mailbox p JOIN mailbox b ON b.id = p.mailbox_id
               WHERE p.message_id = draft.message_id AND p.state & 2 AND ifnull(b.role, 0) NOT IN (4, 5))",
        )?
        .query_row([thread], |r| Ok((r.get(0)?, r.get(1)?)))?;
    row.draft_id = draft.map(DraftId);
    // Each has a message that stands for it, and is none yet.
    row.message_count = row.message_count.saturating_sub(clamp(drafts));
    let outbox: Option<(i64, bool, Timestamp)> = c
        .prepare_cached(
            // Not one that its conversation says nothing about, see `traits::SILENT`.
            "SELECT id, scheduled, send_at FROM outbox o WHERE thread_id = ?1 AND (state <> 2 OR rejected <> '[]')
               AND NOT EXISTS (SELECT 1 FROM message WHERE id = o.message_id AND traits & 512)
             ORDER BY id DESC LIMIT 1",
        )?
        .query_row([thread], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    if let Some((id, scheduled, at)) = outbox {
        row.outbox_id = Some(OutboxId(id));
        row.scheduled_at = scheduled.then_some(at);
    }
    Ok(Some(Line {
        row,
        people,
        recipients,
    }))
}

/// `date`: what the list is sorted by.
pub(crate) fn thread_row(
    c: &Connection,
    boxes: &Boxes,
    thread: i64,
    list: i64,
    date: Timestamp,
) -> Res<Option<ThreadRow>> {
    let Some(Line {
        mut row,
        people,
        recipients,
    }) = line(c, thread)?
    else {
        return Ok(None);
    };
    let role = boxes.role(list);
    let info = boxes.account(row.account_id.0);
    // Perhaps nobody yet. The author would then look like the one who gets it.
    let writing = matches!(role, Some(MailboxRole::Sent | MailboxRole::Drafts));
    row.people = read_people(if writing { &recipients } else { &people }, info, writing)?;
    if boxes.is_bin(list) {
        // The rest of the conversation is not in the trash.
        let counts = c
            .prepare_cached(
                "SELECT total, unread FROM thread_mailbox WHERE thread_id = ?1 AND mailbox_id = ?2",
            )?
            .query_row([thread, list], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        // A search can find it before the lists are up to date.
        if let Some((total, unread)) = counts {
            (row.message_count, row.unread_count) = (clamp(total), clamp(unread));
        }
    }
    // The list of snoozed conversations is sorted by when they come back, and the inbox by when they
    // did. Then the date of the newest message in it has to be looked up.
    let inbox = role == Some(MailboxRole::Inbox) || tab_of(list).is_some();
    if date >= 0 && !(inbox && row.returned_at.is_some_and(|r| r >= date)) {
        row.date = date;
    } else if date >= 0
        && let Some(inbox) = info.and_then(|a| a.role(MailboxRole::Inbox))
        && let Some((_, all)) = members(c, boxes, thread)?
    {
        let here = all.iter().filter(|m| !m.discarded && m.is_in(inbox));
        row.date = here.map(|m| m.date).max().unwrap_or(row.date);
    }
    row.label_ids = labels(c, boxes, thread, list)?;
    Ok(Some(row))
}

/// Mailboxes of a conversation that are worth a label, without the one the user is looking at.
fn labels(c: &Connection, boxes: &Boxes, thread: i64, list: i64) -> Res<Vec<MailboxId>> {
    use MailboxRole as R;
    let in_tab = tab_of(list).is_some();
    let mut out = Vec::new();
    let mut s = c.prepare_cached(
        "SELECT mailbox_id FROM thread_mailbox WHERE thread_id = ?1 AND mailbox_id > 0 ORDER BY 1",
    )?;
    let mut rows = s.query([thread])?;
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        let Some(b) = boxes.get(id).filter(|b| id != list && !b.hidden && !b.gone) else {
            continue;
        };
        let obvious = matches!(
            b.role,
            Some(R::All | R::Flagged | R::Important | R::Sent | R::Drafts | R::Archive)
        );
        if !obvious && !(in_tab && b.role == Some(R::Inbox)) {
            out.push(MailboxId(id));
        }
    }
    Ok(out)
}

/// `writing`: these are the recipients of what the user wrote.
fn read_people(json: &str, info: Option<&AccountInfo>, writing: bool) -> Res<Vec<RowPerson>> {
    let list: Vec<(Option<String>, String, i64)> = serde_json::from_str(json)?;
    let several = list.len() > 1;
    let people = list.into_iter().map(|(name, email, bits)| {
        // Anybody can claim to be the user.
        let me = (writing || bits & person::VOUCHED != 0) && info.is_some_and(|i| i.is_own(&email));
        let name = if me {
            "me".to_owned()
        } else {
            short_name(name, &email, several)
        };
        RowPerson {
            name,
            email,
            unread: bits & person::UNREAD != 0,
        }
    });
    Ok(people.collect())
}

/// "Ada" for "Ada Lovelace" and for "Lovelace, Ada", if there is little room.
fn short_name(name: Option<String>, email: &str, several: bool) -> String {
    // Only what somebody is called. A name that pretends to be an address, or to be the user, would be believed.
    let is_honest = |n: &String| {
        !n.contains(['@', '\u{ff20}', '\u{fe6b}']) && !n.trim().eq_ignore_ascii_case("me")
    };
    let Some(name) = name.filter(is_honest) else {
        let local = email
            .split('@')
            .next()
            .filter(|local| several && !local.eq_ignore_ascii_case("me"));
        return local.unwrap_or(email).to_owned();
    };
    if !several {
        return name;
    }
    let given = name
        .split_once(", ")
        .map_or(name.as_str(), |(_, given)| given);
    match given.split_whitespace().find(|w| !w.ends_with('.')) {
        // "The Morning Post" is not "The".
        Some(w) if w.chars().count() > 1 && !w.eq_ignore_ascii_case("the") => w.to_owned(),
        _ => name,
    }
}

fn outbox_row(c: &Connection, boxes: &Boxes, outbox: i64, thread: i64) -> Res<Option<ThreadRow>> {
    let (Some(Line { mut row, .. }), Some((item, scheduled))) =
        (line(c, thread)?, outbox_item(c, outbox)?)
    else {
        return Ok(None);
    };
    let to: Vec<_> = item.to.into_iter().map(|a| (a.name, a.email, 0)).collect();
    row.people = read_people(
        &serde_json::to_string(&to)?,
        boxes.account(row.account_id.0),
        true,
    )?;
    row.subject = item.subject;
    // When the user has sent it. When it is tried next says nothing to anybody.
    let mut written = c.prepare_cached(
        "SELECT m.date FROM outbox o JOIN message m ON m.id = o.message_id WHERE o.id = ?1",
    )?;
    let written = if scheduled {
        None
    } else {
        written.query_row([outbox], |r| r.get(0)).optional()?
    };
    row.date = written.unwrap_or(item.send_at);
    row.outbox_id = Some(item.id);
    row.scheduled_at = scheduled.then_some(item.send_at);
    // The conversation can go on after it, and there can be a row for another message of it.
    let mut own = c.prepare_cached(
        "SELECT m.snippet FROM outbox o JOIN message m ON m.id = o.message_id WHERE o.id = ?1",
    )?;
    if let Some(own) = own.query_row([outbox], |r| r.get(0)).optional()? {
        row.snippet = own;
    }
    row.label_ids = labels(c, boxes, thread, 0)?;
    Ok(Some(row))
}

pub(crate) fn outbox_state(n: i64) -> Res<OutboxState> {
    use OutboxState as S;
    let all = [
        S::Scheduled,
        S::Sending,
        S::Sent,
        S::Waiting,
        S::Failed,
        S::Uncertain,
        S::Cancelled,
    ];
    Ok(usize::try_from(n)
        .ok()
        .and_then(|n| all.get(n).copied())
        .ok_or_else(damaged)?)
}

/// An entry of the outbox, and whether the user has chosen its time.
pub(crate) fn outbox_item(c: &Connection, id: i64) -> Res<Option<(OutboxItem, bool)>> {
    let mut s = c.prepare_cached(&format!("{OUTBOX} WHERE id = ?1"))?;
    let mut rows = s.query([id])?;
    rows.next()?.map(read_outbox).transpose()
}

pub(crate) fn read_outbox(r: &rusqlite::Row<'_>) -> Res<(OutboxItem, bool)> {
    let error: Option<String> = r.get(8)?;
    let item = OutboxItem {
        id: OutboxId(r.get(0)?),
        account_id: AccountId(r.get(1)?),
        thread_id: ThreadId(r.get(2)?),
        to: serde_json::from_str(&r.get::<_, String>(3)?)?,
        subject: r.get(4)?,
        state: outbox_state(r.get(5)?)?,
        send_at: r.get(6)?,
        attempts: clamp(r.get(7)?),
        error: error.map(|e| serde_json::from_str(&e)).transpose()?,
        rejected: serde_json::from_str(&r.get::<_, String>(9)?)?,
    };
    Ok((item, r.get(10)?))
}

pub(crate) fn coverage(c: &Connection, boxes: &Boxes, view: &View) -> Res<ViewCoverage> {
    let (account, wanted): (Option<AccountId>, Option<MailboxRole>) = match view {
        View::Role {
            role, account_id, ..
        } => (*account_id, Some(*role)),
        View::Starred { account_id }
        | View::All { account_id }
        | View::Search { account_id, .. } => (*account_id, None),
        View::Mailbox { mailbox_id } => {
            let of = boxes.get(mailbox_id.0).map(|b| b.id);
            return cover(c, boxes, of.into_iter().collect());
        }
        // Known only on this device.
        View::Snoozed { .. } | View::Scheduled { .. } | View::Outbox { .. } => {
            return Ok(ViewCoverage::default());
        }
    };
    // Lists of what is marked read all mailboxes, whether or not the server has a list of its own.
    let marked = |r| {
        matches!(
            r,
            MailboxRole::All | MailboxRole::Flagged | MailboxRole::Important
        )
    };
    let role = wanted.filter(|r| !marked(*r));
    let searching = matches!(view, View::Search { .. });
    let shown = boxes
        .all()
        .filter(|b| boxes.covers(account.map(|a| a.0), b.account))
        .filter(|b| match role {
            Some(r) => b.role == Some(r),
            None => searching || !b.is_bin(),
        });
    cover(c, boxes, shown.map(|b| b.id).collect())
}

fn cover(c: &Connection, boxes: &Boxes, mailboxes: BTreeSet<i64>) -> Res<ViewCoverage> {
    // Whether all messages of a mailbox are here, and of an account.
    let (mut fed, mut accounts) = (HashMap::new(), HashMap::new());
    let mut s = c.prepare_cached("SELECT account_id, mailboxes, complete FROM sync_scope")?;
    let mut rows = s.query([])?;
    while let Some(r) = rows.next()? {
        let complete: bool = r.get(2)?;
        *accounts.entry(r.get::<_, i64>(0)?).or_insert(true) &= complete;
        for m in serde_json::from_str::<Vec<i64>>(&r.get::<_, String>(1)?)? {
            *fed.entry(m).or_insert(true) &= complete;
        }
    }
    let mut out = ViewCoverage::default();
    for b in mailboxes
        .into_iter()
        .filter_map(|m| boxes.get(m))
        .filter(|b| b.is_on_server() && b.selectable)
    {
        let account = AccountId(b.account);
        // What no scope feeds shows messages of the others: a keyword, or a folder like "Flagged".
        let is_complete = fed
            .get(&b.id)
            .or_else(|| accounts.get(&b.account))
            .copied()
            .unwrap_or(false);
        if !b.synced {
            out.elsewhere.push((account, b.remote_id.clone()));
        } else if !is_complete && !out.incomplete.contains(&account) {
            out.incomplete.push(account);
        }
    }
    Ok(out)
}

fn read_thread(c: &Connection, id: i64) -> Res<StoredThread> {
    let gone = || Error::not_found("This conversation no longer exists");
    let id = current_thread(c, id)?;
    let boxes = Boxes::load(c)?;
    let line = line(c, id)?.ok_or_else(gone)?.row;
    let info = boxes.account(line.account_id.0).ok_or_else(gone)?;
    let all = members(c, &boxes, id)?.map(|(_, m)| m).unwrap_or_default();

    let mut drafts = Vec::new();
    let mut being_written: HashSet<i64> = HashSet::new();
    for (message, draft) in crate::drafts::of_thread(c, id)? {
        being_written.extend(message);
        drafts.push(draft);
    }

    let mut mailbox_ids: BTreeSet<i64> = all.iter().flat_map(|m| m.at.iter().copied()).collect();
    mailbox_ids.retain(|m| boxes.get(*m).is_some_and(|b| !b.gone));
    let mut detail = ThreadDetail {
        id: ThreadId(id),
        account_id: line.account_id,
        subject: line.subject,
        label_ids: labels(c, &boxes, id, 0)?,
        mailbox_ids: mailbox_ids.into_iter().map(MailboxId).collect(),
        starred: line.starred,
        important: line.important,
        muted: line.muted,
        snoozed_until: line.snoozed_until,
        category: line.category,
        messages: Vec::new(),
        drafts,
    };
    let mut messages = Vec::new();
    let mut shown = HashSet::new();
    for m in &all {
        if !shown.insert(m.group) {
            continue;
        }
        let copies: Vec<&Member> = all.iter().filter(|o| o.group == m.group).collect();
        // The server's copy of something that is being edited here would be out of date.
        if copies.iter().any(|m| being_written.contains(&m.id)) {
            continue;
        }
        if let Some((message, stored)) = read_message(c, &boxes, info, id, &copies)? {
            detail.messages.push(message);
            messages.push(stored);
        }
    }
    Ok(StoredThread { detail, messages })
}

/// One message, of which there may be copies in several folders.
fn read_message(
    c: &Connection,
    boxes: &Boxes,
    info: &AccountInfo,
    thread: i64,
    copies: &[&Member],
) -> Res<Option<(Message, StoredMessage)>> {
    // The user's own copy is the one that is what they have sent, and knows the Bcc recipients.
    let rank = |m: &&&Member| {
        let own = m.traits & traits::OUTBOX != 0 || m.has_role(boxes, MailboxRole::Sent);
        (!own, !m.has_role(boxes, MailboxRole::Inbox), m.id)
    };
    let Some(best) = copies.iter().min_by_key(rank) else {
        return Ok(None);
    };
    let id = best.id;
    let Some(stored) = StoredMessage::load(c, id)? else {
        return Ok(None);
    };
    let h = &stored.headers;
    let all = copies.iter().fold(Flags::empty(), |f, m| f | m.flags);
    let mut at: BTreeSet<i64> = copies.iter().flat_map(|m| m.at.iter().copied()).collect();
    at.retain(|m| boxes.get(*m).is_some_and(|b| !b.gone));
    let from = h.from.first().cloned().unwrap_or_else(|| Address {
        name: best.from_name.clone(),
        email: best.from_email.clone(),
    });
    let vouched = best.traits & (traits::OURS | traits::OUTBOX | traits::VERIFIED) != 0;
    let outgoing = info.is_own(&from.email)
        && (vouched || copies.iter().any(|m| m.has_role(boxes, MailboxRole::Sent)));
    let outbox: Option<i64> = c
        .prepare_cached("SELECT id FROM outbox WHERE message_id = ?1 ORDER BY id DESC LIMIT 1")?
        .query_row([id], |r| r.get(0))
        .optional()?;
    let message = Message {
        id: MessageId(id),
        thread_id: ThreadId(thread),
        account_id: stored.account_id,
        // Most programs name the same person in both.
        sender: h
            .sender
            .clone()
            .filter(|s| !s.email.eq_ignore_ascii_case(&from.email)),
        from,
        also_from: h.from.iter().skip(1).cloned().collect(),
        reply_to: h.reply_to.clone(),
        to: h.to.clone(),
        cc: h.cc.clone(),
        bcc: h.bcc.clone(),
        date: best.date,
        subject: best.subject.clone(),
        snippet: best.snippet.clone(),
        unread: copies.iter().any(|m| !m.flags.contains(Flags::SEEN)),
        starred: all.contains(Flags::FLAGGED),
        answered: all.contains(Flags::ANSWERED),
        forwarded: all.contains(Flags::FORWARDED),
        outgoing,
        size: stored.size,
        mailbox_ids: at.into_iter().map(MailboxId).collect(),
        attachments: attachments(c, &stored)?,
        auth: AuthVerdict::default(),
        warnings: Vec::new(),
        security: Security::default(),
        unsubscribe: None,
        invite: None,
        receipt_to: match h.disposition_notification_to.as_slice() {
            [to] if !outgoing && !all.contains(Flags::MDN_SENT) => Some(to.email.clone()),
            _ => None,
        },
        body_ready: stored.body_ready,
        outbox: outbox
            .map(|id| outbox_item(c, id))
            .transpose()?
            .flatten()
            .map(|(item, _)| item),
    };
    Ok(Some((message, stored)))
}

fn attachments(c: &Connection, m: &StoredMessage) -> Res<Vec<Attachment>> {
    let files: Vec<_> = m
        .parts
        .iter()
        .filter(|p| p.role == PartRole::Attachment)
        .collect();
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let here = c
        .prepare_cached("SELECT part FROM file_ref WHERE owner = ?1 AND owner_id = ?2")?
        .query_map([Owner::Message as i64, m.id.0], |r| r.get(0))?
        .collect::<rusqlite::Result<HashSet<String>>>()?;
    let whole = here.contains(RAW);
    let one = |p: &&pr_types::RemotePart| Attachment {
        message_id: m.id,
        part: p.id.clone(),
        name: p.name.clone().unwrap_or_default(),
        mime: p.mime.clone(),
        size: p.size,
        local: whole || here.contains(&format!("part {}", p.id)),
        dangerous: false,
        inline: p.in_text || p.in_html,
        preview_url: None,
    };
    Ok(files.iter().map(one).collect())
}

#[cfg(test)]
mod tests {
    use super::short_name;

    #[test]
    fn a_name_that_pretends_to_be_somebody_else_is_not_shown() {
        let name = |name: &str, several| short_name(Some(name.into()), "x@evil.example", several);
        for lie in [
            "support@bank.example",
            "support\u{ff20}bank.example",
            "me",
            " Me ",
        ] {
            assert_eq!(name(lie, false), "x@evil.example", "{lie}");
            assert_eq!(name(lie, true), "x", "{lie}");
        }
        assert_eq!(short_name(None, "me@evil.example", true), "me@evil.example");
        assert_eq!(name("Ada Lovelace", false), "Ada Lovelace");
        assert_eq!(name("Lovelace, Ada", true), "Ada");
    }
}
