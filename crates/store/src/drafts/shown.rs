//! The message that shows a draft, its copies on the server, and what others do to them.

use super::stored::{Phase, Stored};
use super::{is_drafts, no_draft};
use crate::content::BodyText;
use crate::fault::Res;
use crate::files::NewFile;
use crate::local::Written;
use crate::message::{IncomingMessage, Links, traits};
use crate::overlay::Intent;
use crate::rows::Row;
use crate::work::{Boxes, Home, Work};
use pr_types::api::{Draft, DraftKind};
use pr_types::{
    Address, Category, DraftId, Error, ErrorKind, Flags, MailboxRole, MessageHeaders, PartRole,
    RemoteFlags, RemotePart, RemoteRef, TransferEncoding,
};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeSet;

/// Versions of a draft that can exist at once. One is on the server, one is being uploaded, one
/// waits for that, and one stands in for what has been written since.
const MAX_VERSIONS: usize = 10;

/// The draft that this message shows, or that a later version of it shows.
pub(crate) fn draft_of(c: &Connection, message: i64) -> Res<Option<i64>> {
    let mut version = message;
    for _ in 0..MAX_VERSIONS {
        let draft: Option<i64> = c
            .prepare_cached("SELECT id FROM draft WHERE message_id = ?1 AND phase = 0")?
            .query_row([version], |r| r.get(0))
            .optional()?;
        let later: Option<i64> = match draft {
            Some(_) => return Ok(draft),
            None => c
                .prepare_cached("SELECT message_id FROM op WHERE replaces = ?1 LIMIT 1")?
                .query_row([version], |r| r.get(0))
                .optional()?,
        };
        let Some(later) = later else { break };
        version = later;
    }
    Ok(None)
}

/// Whether the server has what this message shows. A version that is just being uploaded is not there
/// yet, and one that has been written since never was.
pub(super) fn is_on_server(c: &Connection, message: Option<i64>) -> Res<bool> {
    Ok(c.prepare_cached(
        "SELECT 1 FROM message m WHERE id = ?1 AND traits & ?2 = 0 AND gone_at IS NULL AND EXISTS (
           SELECT 1 FROM message_mailbox p JOIN mailbox b ON b.id = p.mailbox_id
           WHERE p.message_id = m.id AND p.state & 1 AND b.home <> ?3)",
    )?
    .exists(params![message, traits::LOCAL, Home::Here.number()])?)
}

/// Whether what was a draft has been filed among other mail: servers send a draft by moving it to Sent. `at`: where the
/// server has it now.
fn is_filed(boxes: &Boxes, account: i64, at: &BTreeSet<i64>) -> bool {
    // Without such a mailbox, drafts are among other mail from the beginning.
    let has_drafts = boxes
        .account(account)
        .is_some_and(|a| !a.caps.drop_box && a.role(MailboxRole::Drafts).is_some());
    let on_server = |m: &&i64| boxes.get(**m).is_some_and(|b| b.home != Home::Here);
    let mut at = at.iter().filter(on_server).peekable();
    has_drafts && at.peek().is_some() && !at.any(|m| is_drafts(boxes, *m) || boxes.is_bin(*m))
}

/// Whether the user has thrown this message away: it is seen in Trash or Junk, or nowhere at all while
/// the server has yet to delete it.
pub(super) fn is_thrown_away(c: &Connection, message: i64) -> Res<bool> {
    let elsewhere = "SELECT 1 FROM message_mailbox p JOIN mailbox b ON b.id = p.mailbox_id
                     WHERE p.message_id = ?1 AND p.state & 2 AND ifnull(b.role, 0) NOT IN (4, 5)";
    Ok(!c.prepare_cached(elsewhere)?.exists([message])?)
}

/// Whether the draft that this message shows has a place on the server.
pub(super) fn can_be_uploaded(
    c: &Connection,
    boxes: &Boxes,
    account: i64,
    message: Option<i64>,
) -> Res<bool> {
    if boxes.account(account).is_none_or(|a| a.caps.drop_box) {
        return Ok(false);
    }
    let at = c
        .prepare_cached(
            "SELECT mailbox_id FROM message_mailbox WHERE message_id = ?1 AND state & 2",
        )?
        .query_map([message], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    Ok(at.into_iter().any(|m| {
        is_drafts(boxes, m)
            && boxes
                .get(m)
                .is_some_and(|b| b.home != Home::Here && !b.gone)
    }))
}

impl Work<'_> {
    pub(super) fn is_in_drafts(&mut self, s: &Stored) -> Res<bool> {
        let boxes = self.boxes()?;
        let row = s.message.map(|m| self.row(m)).transpose()?.flatten();
        Ok(row.is_some_and(|r| r.shown().at.iter().any(|m| is_drafts(&boxes, *m))))
    }

    /// Make a new stand-in for a draft, in place of the message that showed it before. `asked`: a
    /// conversation for one that has none yet. Returns the one it is in.
    pub(super) fn show_draft(&mut self, id: i64, asked: Option<i64>) -> Res<i64> {
        let s = self.stored_draft(id)?.ok_or_else(no_draft)?;
        let d = s.draft(self.conn)?;
        let before = s.message.map(|m| self.row(m)).transpose()?.flatten();
        // The draft may have been moved to another account.
        let (old, elsewhere) = match before {
            Some(row) if row.account != s.account => (None, Some(row.id)),
            row => (row, None),
        };
        let mailbox = self.drafts_box(s.account, old.as_ref())?;
        let thread = match &old {
            Some(row) => row.thread,
            None => self.draft_thread(&s, &d, asked)?,
        };
        let m = self.message_of(&s, &d, old.as_ref())?;
        let message = self.put_in_place(&s, m, Written::Private(mailbox), old, thread)?;
        // Without a Message-ID, two empty drafts of the same second would look like copies.
        self.conn
            .prepare_cached("UPDATE message SET match_key = ?2 WHERE id = ?1")?
            .execute([message, self.hash("draft", &[&message.to_le_bytes()])])?;
        if let Some(m) = elsewhere {
            self.drop_copies(m, true)?;
        }
        Ok(thread)
    }

    /// Store the next message that shows a draft. The one before disappears.
    fn put_in_place(
        &mut self,
        s: &Stored,
        m: IncomingMessage,
        to: Written,
        old: Option<Row>,
        thread: i64,
    ) -> Res<i64> {
        // First, because a draft follows its message when that is deleted.
        self.conn
            .prepare_cached("UPDATE draft SET message_id = NULL WHERE id = ?1")?
            .execute([s.id])?;
        let subject = self.subject_key(s.account, &Links::of(&m.headers));
        let message =
            self.write_message(s.account, m, to, old.as_ref().map(|o| o.id), Some(thread))?;
        for (sql, p) in [
            ("UPDATE draft SET message_id = ?2, thread_id = ?3 WHERE id = ?1", [s.id, message, thread]),
            // So the message can be read like any other, for example in the trash.
            (
                "INSERT INTO file_ref(owner, owner_id, part, file_id)
                 SELECT 1, ?2, 'part ' || part, file_id FROM file_ref WHERE owner = 2 AND owner_id = ?1 AND ?3",
                [s.id, message, 1],
            ),
            // The subject was perhaps not there yet when the conversation began.
            (
                "UPDATE thread SET subject_key = ?1 WHERE id = ?3 AND subject_key IS NOT ?1 AND server_key IS NULL
                   AND NOT EXISTS (SELECT 1 FROM message WHERE thread_id = ?3 AND traits & ?2 = 0)",
                [subject, traits::OURS, thread],
            ),
        ] {
            self.conn.prepare_cached(sql)?.execute(p)?;
        }
        if let Some(old) = old {
            self.keep_labels(&old, message)?;
        }
        if let Some(t) = s.thread.filter(|t| *t != thread) {
            self.touch(t);
        }
        self.touch(thread);
        Ok(message)
    }

    /// Labels that the user has given to a draft are not part of its text, but of every version.
    fn keep_labels(&mut self, old: &Row, message: i64) -> Res<()> {
        let boxes = self.boxes()?;
        let labels = old
            .shown()
            .at
            .into_iter()
            .filter(|m| !boxes.is_folder(*m) && boxes.role(*m).is_none());
        let labels: BTreeSet<i64> = labels.collect();
        if labels.is_empty() {
            return Ok(());
        }
        // Where it is follows from the upload that was queued for it just now.
        self.overlay(message)?;
        let Some(row) = self.row(message)? else {
            return Ok(());
        };
        let mut to = row.shown();
        to.at.extend(labels);
        self.aim(&row, &to, None)
    }

    /// Where the draft is shown.
    fn drafts_box(&mut self, account: i64, old: Option<&Row>) -> Res<i64> {
        let boxes = self.boxes()?;
        let info = boxes.account(account);
        if let Some(id) = info.and_then(|a| a.role(MailboxRole::Drafts)) {
            return Ok(id);
        }
        // The server did not want to have such a mailbox. It stays where it was put then.
        for q in old
            .map(|o| self.queued(o.id))
            .transpose()?
            .unwrap_or_default()
        {
            if let Intent::Append { to } = q.intent
                && boxes.get(to).is_some_and(|b| !b.gone && !b.is_bin())
            {
                return Ok(to);
            }
        }
        match self.ensure_role(account, MailboxRole::Drafts) {
            Err(crate::fault::Fault::App(e)) if e.kind == ErrorKind::Unsupported => {
                // Better there than nowhere.
                info.and_then(|a| a.role(MailboxRole::Inbox))
                    .ok_or_else(|| e.into())
            }
            other => other,
        }
    }

    /// The conversation of a draft that is in none.
    fn draft_thread(&mut self, s: &Stored, d: &Draft, asked: Option<i64>) -> Res<i64> {
        let mut wanted = vec![s.thread];
        if self.cx.conversations {
            wanted.push(asked);
            if let Some(m) = d
                .related
                .filter(|_| matches!(d.kind, DraftKind::Reply | DraftKind::ReplyAll))
            {
                wanted.push(self.row(m.0)?.map(|r| r.thread));
            }
        }
        for t in wanted.into_iter().flatten() {
            let t = self.current_thread(t)?;
            let ours = "SELECT 1 FROM thread WHERE id = ?1 AND account_id = ?2";
            if self.conn.prepare_cached(ours)?.exists([t, s.account])? {
                return Ok(t);
            }
        }
        self.new_thread(s.account, None, 0, false, self.now)
    }

    /// A draft as a message.
    fn message_of(&mut self, s: &Stored, d: &Draft, old: Option<&Row>) -> Res<IncomingMessage> {
        let identity = self
            .conn
            .prepare_cached("SELECT name, email FROM identity WHERE id = ?1 AND account_id = ?2")?
            .query_row([d.identity_id.0, s.account], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .optional()?;
        let from = match identity {
            Some((name, email)) => Address::new(Some(&name), &email),
            None => {
                let boxes = self.boxes()?;
                let own = boxes
                    .account(s.account)
                    .and_then(|a| a.own.first().cloned());
                Address {
                    name: None,
                    email: own.unwrap_or_default(),
                }
            }
        };
        let mut headers = MessageHeaders {
            from: vec![from],
            to: d.to.clone(),
            cc: d.cc.clone(),
            bcc: d.bcc.clone(),
            subject: d.subject.clone(),
            date: Some(self.now),
            high_priority: d.high_priority,
            ..MessageHeaders::default()
        };
        // They keep it in its conversation when all of them are grouped anew.
        if let Some(m) = d.related.filter(|_| d.kind != DraftKind::New)
            && let Some(original) = self.detail(m.0)?.map(|x| x.headers)
        {
            headers.references = original.references;
            headers.references.extend(original.message_id.clone());
            if d.kind != DraftKind::Forward {
                headers.in_reply_to.extend(original.message_id);
            }
        }
        let parts = d.attachments.iter().map(|a| RemotePart {
            id: a.id.clone(),
            mime: a.mime.clone(),
            charset: None,
            encoding: TransferEncoding::Identity,
            name: Some(a.name.clone()),
            size: a.size,
            content_id: a.content_id.clone(),
            role: if a.content_id.is_some() {
                PartRole::Inline
            } else {
                PartRole::Attachment
            },
            in_text: false,
            in_html: false,
        });
        let html = [Some(d.html.as_str()), d.quote_html.as_deref()]
            .into_iter()
            .flatten()
            .collect::<String>();
        Ok(IncomingMessage {
            r#ref: RemoteRef::Id(String::new()),
            global_id: None,
            thread_key: None,
            mailboxes: Vec::new(),
            flags: RemoteFlags {
                known: Flags::all(),
                set: old.map_or(Flags::empty(), |o| o.flags) | Flags::SEEN | Flags::DRAFT,
            },
            revision: None,
            received_at: self.now,
            size: d
                .attachments
                .iter()
                .fold(html.len() as u64, |n, a| n.saturating_add(a.size)),
            headers,
            parts: parts.collect(),
            preview: None,
            category: Category::default(),
            body: Some(BodyText {
                text: Some(super::text::of_html(&d.html)),
                html: Some(html),
                ..BodyText::default()
            }),
            raw: None,
            from_verified: false,
        })
    }

    pub(super) fn upload_draft(
        &mut self,
        id: i64,
        rev: u32,
        file: NewFile,
        headers: MessageHeaders,
    ) -> Res<()> {
        let Some(s) = self
            .stored_draft(id)?
            .filter(|s| s.waits && self.is_up_to_date(s, rev, &file))
        else {
            return Ok(());
        };
        let boxes = self.boxes()?;
        let Some(old) = s.message.map(|m| self.row(m)).transpose()?.flatten() else {
            return Ok(());
        };
        if !can_be_uploaded(self.conn, &boxes, s.account, s.message)? {
            return Ok(());
        }
        if headers.message_id.is_none() {
            return Err(Error::internal("a draft without a Message-ID cannot be uploaded").into());
        }
        let mailbox = self.drafts_box(s.account, Some(&old))?;
        let d = s.draft(self.conn)?;
        let mut m = self.message_of(&s, &d, Some(&old))?;
        (m.headers, m.size, m.raw) = (headers, file.len(), Some(file));
        let thread = old.thread;
        self.put_in_place(&s, m, Written::Into(mailbox), Some(old), thread)?;
        self.conn
            .prepare_cached("UPDATE draft SET uploaded_at = ?2, waits = NULL WHERE id = ?1")?
            .execute([id, self.now])?;
        Ok(())
    }

    pub(super) fn withdraw_draft(&mut self, id: i64) -> Res<()> {
        let s = self
            .stored_draft(id)?
            .filter(|s| s.phase == Phase::Written)
            .ok_or_else(no_draft)?;
        self.conn
            .prepare_cached("UPDATE draft SET waits = NULL, uploaded_at = NULL WHERE id = ?1")?
            .execute([id])?;
        let Some(old) = s.message else { return Ok(()) };
        let only_here = "SELECT 1 FROM op WHERE message_id = ?1 AND kind = 5 AND parked = 2 AND replaces IS NULL";
        if self.conn.prepare_cached(only_here)?.exists([old])?
            || self.boxes()?.is_drop_box(s.account)
        {
            return Ok(());
        }
        // The new stand-in must not know what was there before: it would be handed on to whatever is
        // uploaded next, and deleted only then.
        self.conn
            .prepare_cached("UPDATE draft SET message_id = NULL WHERE id = ?1")?
            .execute([id])?;
        self.show_draft(id, None)?;
        self.drop_copies(old, true)
    }

    /// Delete a message that has shown a draft, and every version before it, also on the server.
    /// What somebody has thrown away or moved out of sight is left alone, unless `everywhere` says
    /// that no copy may remain.
    pub(super) fn drop_copies(&mut self, message: i64, everywhere: bool) -> Res<()> {
        let mut next = Some(message);
        while let Some(id) = next.take() {
            let Some(row) = self.row(id)? else { break };
            let upload = self
                .queued(id)?
                .into_iter()
                .find(|q| matches!(q.intent, Intent::Append { .. }));
            next = upload.as_ref().and_then(|u| u.replaces);
            match upload.map(|u| (u.committed(), u.sent.or(u.busy), u.intent, u.id)) {
                Some((true, since, Intent::Append { to }, op)) => {
                    // It may have arrived, or is about to. To be sure that it is not sent once more, it
                    // counts as being there: sync will tell the address, and then it is deleted.
                    self.drop_op(op)?;
                    let since = since.unwrap_or(0);
                    self.wait_in(&row, &BTreeSet::from([to]), to, since, since)?;
                    if let Some(row) = self.row(id)? {
                        self.delete_for_good(&row, None)?;
                    }
                }
                Some(_) => self.purge(id)?,
                None if row.gone_at.is_some() || !everywhere && self.is_in_bin(&row)? => {
                    self.keep_replaced(id)?;
                    if let Some(from) = self
                        .boxes()?
                        .account(row.account)
                        .and_then(|a| a.role(MailboxRole::Drafts))
                        && everywhere
                    {
                        // In case it turns up again.
                        self.add_op(row.account, id, &Intent::Delete { from }, None)?;
                    }
                }
                None => self.delete_for_good(&row, None)?,
            }
        }
        Ok(())
    }

    /// The user has thrown away a version that is only here. What the server has is older, and would
    /// stay in Drafts there, because the upload that was to replace it does not happen now.
    fn drop_older(&mut self, message: i64) -> Res<()> {
        let sql = "SELECT replaces FROM op
                   WHERE message_id = ?1 AND kind = 5 AND parked = 2 AND replaces IS NOT NULL";
        let older: Option<i64> = self
            .conn
            .prepare_cached(sql)?
            .query_row([message], |r| r.get(0))
            .optional()?;
        let Some(older) = older else { return Ok(()) };
        self.conn
            .prepare_cached("UPDATE op SET replaces = NULL WHERE message_id = ?1 AND kind = 5")?
            .execute([message])?;
        self.drop_copies(older, false)
    }

    /// Whether somebody has thrown the message away, here or on the server.
    fn is_in_bin(&mut self, row: &Row) -> Res<bool> {
        let boxes = self.boxes()?;
        Ok(row.places.iter().any(|(m, _)| boxes.is_bin(*m)))
    }

    /// The server does not have a message any more where it was. If it is the copy of a draft, what
    /// that means is decided at the end of the transaction: it may turn up again in the same batch.
    pub fn copy_moved(&mut self, message: i64) -> Res<()> {
        let sql = "SELECT id FROM draft WHERE message_id = ?1 AND phase = 0";
        let draft = self
            .conn
            .prepare_cached(sql)?
            .query_row([message], |r| r.get(0))
            .optional()?;
        self.drafts.extend::<Option<i64>>(draft);
        Ok(())
    }

    /// Somebody else has changed a message. If it is the copy of a draft, it is one of its own from
    /// here on.
    pub fn copy_edited(&mut self, message: i64) -> Res<()> {
        self.copy_moved(message)?;
        self.found_other_version(message)?;
        self.conn
            .prepare_cached("UPDATE draft SET message_id = NULL WHERE message_id = ?1")?
            .execute([message])?;
        Ok(())
    }

    /// There is another version of the draft that this message shows.
    pub fn found_other_version(&mut self, message: i64) -> Res<()> {
        if let Some(draft) = draft_of(self.conn, message)? {
            self.changes.drafts.insert(DraftId(draft), false);
        }
        Ok(())
    }

    /// This message is about to be deleted. If somebody had thrown it away, the draft that it shows
    /// goes with it.
    pub fn copy_deleted(&mut self, message: i64) -> Res<()> {
        let draft: Option<i64> = self
            .conn
            .prepare_cached("SELECT id FROM draft WHERE message_id = ?1 AND phase = 0")?
            .query_row([message], |r| r.get(0))
            .optional()?;
        let Some(draft) = draft else { return Ok(()) };
        // If it is seen nowhere any more, because the user wanted it deleted, the server says where.
        let in_bin = "SELECT 1 FROM message_mailbox p JOIN mailbox b ON b.id = p.mailbox_id
                      WHERE p.message_id = ?1 AND b.role IN (4, 5) AND p.state & iif(
                        EXISTS (SELECT 1 FROM message_mailbox WHERE message_id = ?1 AND state & 2), 2, 1)";
        if self.conn.prepare_cached(in_bin)?.exists([message])? {
            self.forget_draft(draft)?;
            self.changes.drafts.insert(DraftId(draft), true);
        } else {
            self.drafts.insert(draft);
        }
        Ok(())
    }

    /// Somebody else has moved a message to `at`; `row` is what we knew before. An older version of a draft waits for
    /// the next one to take its place, but what has been sent or filed stays, next to the draft.
    pub fn copy_filed(&mut self, row: &Row, at: &BTreeSet<i64>) -> Res<()> {
        let boxes = self.boxes()?;
        let was_there =
            row.gone_at.is_some() || row.truth().at.iter().any(|m| is_drafts(&boxes, *m));
        if !was_there || !is_filed(&boxes, row.account, at) {
            return Ok(());
        }
        self.keep_replaced(row.id)?;
        if (row.flags | row.remote_flags).contains(Flags::DRAFT) {
            // Only the draft was to be deleted. Where all mail is in one folder, what was sent is found there as well.
            for q in self.queued(row.id)? {
                if q.busy.is_none() && matches!(q.intent, Intent::Delete { .. }) {
                    self.drop_op(q.id)?;
                }
            }
            self.stale(row.id);
        }
        Ok(())
    }

    /// See to it that a draft can be seen, whatever has happened to its message, and find out whether
    /// somebody else has done away with it. If there is something newer here, nobody has.
    pub fn mend_draft(&mut self, id: i64) -> Res<()> {
        let Some(s) = self.stored_draft(id)?.filter(|s| s.phase == Phase::Written) else {
            return Ok(());
        };
        let boxes = self.boxes()?;
        if boxes.account(s.account).is_none() {
            return Ok(());
        }
        let row = s.message.map(|m| self.row(m)).transpose()?.flatten();
        let lost = row.as_ref().is_some_and(|r| r.gone_at.is_some());
        let moved = row
            .as_ref()
            .is_some_and(|r| !r.places.iter().any(|(m, _)| is_drafts(&boxes, *m)));
        let unsent = row.as_ref().filter(|r| r.has(traits::LOCAL));
        // Whatever is written here from now on is another message.
        let filed = moved
            && row.as_ref().is_some_and(|r| {
                r.exists() && r.waiting.is_none() && is_filed(&boxes, s.account, &r.truth().at)
            });
        if filed {
            self.conn
                .prepare_cached("UPDATE draft SET message_id = NULL WHERE id = ?1")?
                .execute([id])?;
        }
        if let Some(r) = unsent {
            if is_thrown_away(self.conn, r.id)? {
                self.drop_older(r.id)?;
            }
        } else if (lost || moved) && !s.waits {
            // Whether it was sent, continued or thrown away there is not known here. The draft stays until
            // that is decided.
            self.changes.drafts.insert(DraftId(id), false);
        }
        if row.is_none() || lost || filed {
            self.show_draft(id, None)?;
        }
        Ok(())
    }
}
