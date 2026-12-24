//! Drafts as rows, and what happens to them as a whole.

use super::{NewAttachment, is_drafts, no_draft};
use crate::content::Owner;
use crate::fault::{Res, damaged};
use crate::files::NewFile;
use crate::text::one_line;
use crate::work::{Work, clamp};
use pr_types::api::{Action, ActionRes, Draft, DraftAttachment, SaveDraftRes};
use pr_types::{ActionId, DraftId, Error, ErrorKind, ThreadId, Timestamp};
use rusqlite::{Connection, OptionalExtension, params};
use std::time::Instant;

/// Longer texts are not letters any more, and every save writes all of it.
const MAX_TEXT: usize = 32 * 1024 * 1024;
const MAX_ATTACHMENTS: i64 = 500;

pub(super) const WAITING: &str = "SELECT id, rev, account_id, updated_at, uploaded_at, message_id
     FROM draft INDEXED BY draft_waits WHERE waits IS NOT NULL AND phase = 0 ORDER BY waits, id";

/// What has become of a draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// The user can go on writing it.
    Written = 0,
    /// Nothing but an id, perhaps with files.
    Reserved = 1,
    /// Can be brought back as long as there is an entry in the log of actions.
    Discarded = 2,
    /// Comes back if sending is cancelled.
    Outbox = 3,
}

/// A row of `draft`.
#[derive(Debug)]
pub(crate) struct Stored {
    pub id: i64,
    pub account: i64,
    pub rev: u32,
    pub phase: Phase,
    /// The conversation it is in, or was in before it was put away.
    pub thread: Option<i64>,
    /// The message that shows it. For one that is only reserved: the one it is going to continue.
    pub message: Option<i64>,
    /// There is something new to be uploaded.
    pub waits: bool,
    /// The message it answers was encrypted.
    secret: bool,
    pub updated_at: Timestamp,
    /// See [`content`]. Empty until the first save.
    pub content: String,
}

/// JSON of what the user has written. Everything about a draft that has its own column or table is
/// left out, so equal strings mean equal drafts.
fn content(d: Draft) -> Res<String> {
    Ok(serde_json::to_string(&Draft {
        id: DraftId(0),
        rev: 0,
        thread_id: None,
        attachments: Vec::new(),
        on_server: false,
        updated_at: 0,
        ..d
    })?)
}

impl Stored {
    /// What was written, with its attachments.
    pub fn draft(&self, c: &Connection) -> Res<Draft> {
        let d: Draft = serde_json::from_str(&self.content)?;
        let attachments = attachments(c, self.id, None)?
            .into_iter()
            .map(|(a, _)| a)
            .collect();
        Ok(Draft {
            id: DraftId(self.id),
            rev: self.rev,
            thread_id: self.thread.map(ThreadId),
            attachments,
            on_server: super::shown::is_on_server(c, self.message)?,
            updated_at: self.updated_at,
            ..d
        })
    }
}

fn load(c: &Connection, id: i64) -> Res<Option<Stored>> {
    let row = c
        .prepare_cached(
            "SELECT account_id, rev, phase, iif(phase = 0, thread_id, home), message_id, waits IS NOT NULL, updated_at,
                    content, secret
             FROM draft WHERE id = ?1",
        )?
        .query_row([id], |r| {
            Ok((r.get::<_, i64>(2)?, Stored {
                id,
                account: r.get(0)?,
                rev: clamp(r.get(1)?),
                phase: Phase::Written,
                thread: r.get(3)?,
                message: r.get(4)?,
                waits: r.get(5)?,
                updated_at: r.get(6)?,
                content: r.get(7)?,
                secret: r.get(8)?,
            }))
        })
        .optional()?;
    let Some((phase, stored)) = row else {
        return Ok(None);
    };
    let phase = match phase {
        0 => Phase::Written,
        1 => Phase::Reserved,
        2 => Phase::Discarded,
        3 => Phase::Outbox,
        _ => return Err(damaged().into()),
    };
    Ok(Some(Stored { phase, ..stored }))
}

/// A draft that can be written.
pub(crate) fn read_draft(c: &Connection, id: i64) -> Res<Option<Draft>> {
    load(c, id)?
        .filter(|s| s.phase == Phase::Written)
        .map(|s| s.draft(c))
        .transpose()
}

/// The drafts to be shown in a conversation, each with the message that stands for it. One in the
/// trash is not among them: there it is a message like others, until it is taken out again.
pub(crate) fn of_thread(c: &Connection, thread: i64) -> Res<Vec<(Option<i64>, Draft)>> {
    let ids = c
        .prepare_cached("SELECT id FROM draft WHERE thread_id = ?1 ORDER BY id")?
        .query_map([thread], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    let mut out = Vec::new();
    for id in ids {
        if let Some(s) = load(c, id)?
            && !s
                .message
                .map(|m| super::shown::is_thrown_away(c, m))
                .transpose()?
                .unwrap_or(false)
        {
            out.push((s.message, s.draft(c)?));
        }
    }
    Ok(out)
}

/// Attachments in their order, each with the name of its file, or only the one with this id.
pub(super) fn attachments(
    c: &Connection,
    draft: i64,
    only: Option<&str>,
) -> Res<Vec<(DraftAttachment, String)>> {
    let mut s = c.prepare_cached(
        "SELECT a.id, a.name, a.mime, a.content_id, a.was_encrypted, f.size, f.name
         FROM draft_file a JOIN file_ref r ON r.owner = ?2 AND r.owner_id = a.draft_id AND r.part = a.id
           JOIN file f ON f.id = r.file_id
         WHERE a.draft_id = ?1 AND a.id = ifnull(?3, a.id) ORDER BY a.position",
    )?;
    let rows = s.query_map(params![draft, Owner::Draft as i64, only], |r| {
        let a = DraftAttachment {
            id: r.get(0)?,
            name: r.get(1)?,
            mime: r.get(2)?,
            content_id: r.get(3)?,
            was_encrypted: r.get(4)?,
            size: u64::try_from(r.get::<_, i64>(5)?).unwrap_or(0),
            preview_url: None,
        };
        Ok((a, r.get(6)?))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Delete what was reserved and never saved. For the start, when nobody can be about to save it. The
/// files themselves are swept up later, like all that have no owner.
pub(crate) fn forget_reserved(conn: &Connection) -> Res<()> {
    let t = conn.unchecked_transaction()?;
    let reserved = "SELECT id FROM draft INDEXED BY draft_reserved WHERE phase = 1";
    let files = t
        .prepare(&format!(
            "DELETE FROM file_ref WHERE owner = ?1 AND owner_id IN ({reserved}) RETURNING file_id"
        ))?
        .query_map([Owner::Draft as i64], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    for f in files {
        t.execute("DELETE FROM file WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM file_ref WHERE file_id = ?1)", [f])?;
    }
    t.execute(
        &format!("DELETE FROM draft_file WHERE draft_id IN ({reserved})"),
        [],
    )?;
    t.execute(
        "DELETE FROM draft INDEXED BY draft_reserved WHERE phase = 1",
        [],
    )?;
    Ok(t.commit()?)
}

impl Work<'_> {
    pub fn stored_draft(&self, id: i64) -> Res<Option<Stored>> {
        load(self.conn, id)
    }

    pub(super) fn reserve_draft(&mut self) -> Res<DraftId> {
        self.conn
            .prepare_cached("INSERT INTO draft(account_id, rev, content, updated_at, phase) VALUES(0, 0, '', ?1, 1)")?
            .execute([self.now])?;
        Ok(DraftId(self.conn.last_insert_rowid()))
    }

    /// Whether a draft with this id has ever existed.
    fn was_draft(&self, id: i64) -> Res<bool> {
        let sql = "SELECT 1 FROM sqlite_sequence WHERE name = 'draft' AND seq >= ?1";
        Ok(id > 0 && self.conn.prepare_cached(sql)?.exists([id])?)
    }

    pub(crate) fn save_draft(&mut self, mut d: Draft, force: bool) -> Res<SaveDraftRes> {
        if self.boxes()?.account(d.account_id.0).is_none() {
            return Err(Error::not_found("This account no longer exists").into());
        }
        if d.html.len() + d.quote_html.as_ref().map_or(0, String::len) > MAX_TEXT {
            return Err(Error::new(ErrorKind::Quota, "This text is too long").into());
        }
        let (given, rev, thread) = (d.id.0, d.rev, d.thread_id.map(|t| t.0));
        let existed = self.was_draft(given)?;
        let found = self.stored_draft(given)?;
        let fits = found.as_ref().is_some_and(|s| s.is_open() && s.rev == rev);
        if !fits && !force {
            return Err(match existed {
                true => Error::new(
                    ErrorKind::Conflict,
                    "This draft was changed or deleted in the meantime",
                )
                .into(),
                false => no_draft().into(),
            });
        }
        // Whoever saves it does not get to decide that the quote was not a secret after all.
        let secret = d.quote_encrypted || found.as_ref().is_some_and(|s| s.secret);
        d.quote_encrypted |= secret && d.quote_html.is_some();
        let (account, text) = (d.account_id.0, content(d)?);
        if let Some(s) = found.as_ref().filter(|s| fits && s.content == text)
            && let Some(thread) = s.thread
            && self.is_in_drafts(s)?
        {
            return Ok(SaveDraftRes {
                draft_id: DraftId(given),
                rev,
                thread_id: ThreadId(thread),
                saved_at: s.updated_at,
                on_server: super::shown::is_on_server(self.conn, s.message)?,
            });
        }

        let id = match &found {
            Some(s) if fits || s.phase == Phase::Reserved => s.id,
            Some(s) => self.set_aside(s)?,
            None if existed => {
                self.conn.execute(
                    "INSERT INTO draft(id, account_id, rev, content, updated_at) VALUES(?1, ?2, 0, '', ?3)",
                    [given, account, self.now],
                )?;
                given
            }
            None => self.reserve_draft()?.0,
        };
        // Higher than what anybody has seen, so that an older version is never taken for this one.
        let rev = found
            .map_or(rev, |s| s.rev.max(rev))
            .checked_add(1)
            .unwrap_or(1);
        self.conn
            .prepare_cached(
                "UPDATE draft SET account_id = ?2, rev = ?3, content = ?4, updated_at = ?5, secret = ?6, phase = 0,
                   waits = ifnull(waits, ?5)
                 WHERE id = ?1",
            )?
            .execute(params![id, account, rev, text, self.now, secret])?;
        let thread = ThreadId(self.show_draft(id, thread)?);
        // This version is new, so the server cannot have it yet.
        Ok(SaveDraftRes {
            draft_id: DraftId(id),
            rev,
            thread_id: thread,
            saved_at: self.now,
            on_server: false,
        })
    }

    /// Give the stored version of a draft an id of its own, with everything that has become of it, so
    /// that another version can be stored under the old one. Both have all the attachments.
    fn set_aside(&mut self, s: &Stored) -> Res<i64> {
        self.conn.execute(
            "INSERT INTO draft(account_id, rev, thread_id, message_id, content, updated_at, phase, home, action_id,
               uploaded_at, waits, secret)
             SELECT account_id, rev, thread_id, message_id, content, updated_at, phase, home, action_id, uploaded_at,
               waits, secret
             FROM draft WHERE id = ?1",
            [s.id],
        )?;
        let other = self.conn.last_insert_rowid();
        for sql in [
            "INSERT INTO draft_file(draft_id, id, position, name, mime, content_id, was_encrypted)
             SELECT ?1, id, position, name, mime, content_id, was_encrypted FROM draft_file WHERE draft_id = ?2",
            "INSERT INTO file_ref(owner, owner_id, part, file_id)
             SELECT owner, ?1, part, file_id FROM file_ref WHERE owner = 2 AND owner_id = ?2",
            "UPDATE outbox SET draft_id = ?1 WHERE draft_id = ?2",
            "UPDATE draft SET (message_id, action_id, home, uploaded_at, waits) = (NULL, NULL, NULL, NULL, NULL),
               thread_id = ifnull(thread_id, home) WHERE id <> ?1 AND id = ?2",
        ] {
            self.conn.prepare_cached(sql)?.execute([other, s.id])?;
        }
        Ok(s.id)
    }

    /// A draft whose files can be changed.
    fn open_draft(&self, id: i64) -> Res<Stored> {
        self.stored_draft(id)?
            .filter(Stored::is_open)
            .ok_or_else(|| no_draft().into())
    }

    pub(super) fn attach_to_draft(
        &mut self,
        id: i64,
        new: NewAttachment,
        file: NewFile,
    ) -> Res<DraftAttachment> {
        self.open_draft(id)?;
        let (count, last): (i64, i64) = self
            .conn
            .prepare_cached(
                "SELECT count(*), ifnull(max(position), 0) FROM draft_file WHERE draft_id = ?1",
            )?
            .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        if count >= MAX_ATTACHMENTS {
            return Err(
                Error::new(ErrorKind::Quota, "This message has too many attachments").into(),
            );
        }
        let attachment = DraftAttachment {
            id: format!("{:032x}", rand::random::<u128>()),
            name: one_line(&new.name, 255),
            mime: new.mime,
            size: file.len(),
            content_id: new.content_id,
            was_encrypted: new.was_encrypted,
            preview_url: None,
        };
        self.conn
            .prepare_cached(
                "INSERT INTO draft_file(draft_id, id, position, name, mime, content_id, was_encrypted)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?
            .execute(params![
                id,
                attachment.id,
                last + 1,
                attachment.name,
                attachment.mime,
                attachment.content_id,
                attachment.was_encrypted,
            ])?;
        self.attach(Owner::Draft, id, &attachment.id, file)?;
        self.files_changed(id)?;
        Ok(attachment)
    }

    pub(super) fn detach_from_draft(&mut self, id: i64, attachment: &str) -> Res<()> {
        self.open_draft(id)?;
        let sql = "DELETE FROM draft_file WHERE draft_id = ?1 AND id = ?2";
        if self
            .conn
            .prepare_cached(sql)?
            .execute(params![id, attachment])?
            > 0
        {
            self.detach(Owner::Draft, id, Some(attachment))?;
            self.files_changed(id)?;
        }
        Ok(())
    }

    /// The attachments are not what they were, although the version is the same.
    fn files_changed(&mut self, id: i64) -> Res<()> {
        self.cx.attached.insert(id, Instant::now());
        let n = self
            .conn
            .prepare_cached("UPDATE draft SET updated_at = ?2, waits = ifnull(waits, ?2) WHERE id = ?1 AND phase = 0")?
            .execute([id, self.now])?;
        if n > 0 {
            self.show_draft(id, None)?;
        }
        Ok(())
    }

    /// Whether a file was made from this version of a draft with all its attachments.
    pub(crate) fn is_up_to_date(&self, s: &Stored, rev: u32, file: &NewFile) -> bool {
        s.phase == Phase::Written
            && s.rev == rev
            && self
                .cx
                .attached
                .get(&s.id)
                .is_none_or(|changed| *changed < file.started())
    }

    pub(super) fn discard_draft(&mut self, id: i64) -> Res<ActionRes> {
        let nothing = ActionRes {
            undo: None,
            count: 0,
            error: None,
        };
        let Some(s) = self.stored_draft(id)?.filter(Stored::is_open) else {
            return Ok(nothing);
        };
        if s.phase == Phase::Written {
            let log = self.log_action(&Action::DeleteForever)?;
            self.put_draft_away(&s, Phase::Discarded, Some(log))?;
            return Ok(ActionRes {
                undo: Some(ActionId(log)),
                count: 1,
                error: None,
            });
        }
        self.forget_draft(id)?;
        let Some(message) = s.message else {
            return Ok(nothing);
        };
        // Left by another device, opened here, and not wanted.
        let log = self.log_action(&Action::Trash)?;
        let count = self.act_on_messages(log, vec![message], &Action::Trash)?;
        Ok(ActionRes {
            undo: (count > 0).then_some(ActionId(log)),
            count,
            error: None,
        })
    }

    /// Take a draft out of its conversation and off the server, but keep it. `action` is what brings
    /// it back.
    pub(crate) fn put_draft_away(
        &mut self,
        s: &Stored,
        phase: Phase,
        action: Option<i64>,
    ) -> Res<()> {
        self.conn
            .prepare_cached(
                "UPDATE draft SET phase = ?2, action_id = ?3, home = thread_id, thread_id = NULL, message_id = NULL,
                   uploaded_at = NULL, waits = NULL
                 WHERE id = ?1",
            )?
            .execute(params![s.id, phase as i64, action])?;
        if let Some(t) = s.thread {
            self.touch(t);
        }
        s.message.map_or(Ok(()), |m| self.drop_copies(m, false))
    }

    /// The inverse. `thread`: where it belongs now, if that is known better.
    pub(crate) fn bring_draft_back(&mut self, id: i64, thread: Option<i64>) -> Res<()> {
        self.conn
            .prepare_cached(
                "UPDATE draft SET phase = 0, action_id = NULL, thread_id = ifnull(?2, home), home = NULL, waits = ?3
                 WHERE id = ?1",
            )?
            .execute(params![id, thread, self.now])?;
        self.show_draft(id, None)?;
        Ok(())
    }

    /// Undo of an action that has discarded drafts.
    pub fn restore_discarded(&mut self, action: i64) -> Res<()> {
        for id in self.draft_ids(
            "SELECT id FROM draft WHERE action_id = ?1 AND phase = 2 LIMIT ?2",
            action,
            i64::MAX,
        )? {
            self.bring_draft_back(id, None)?;
        }
        Ok(())
    }

    /// Delete a draft with its files.
    pub(crate) fn forget_draft(&mut self, id: i64) -> Res<()> {
        self.detach(Owner::Draft, id, None)?;
        self.conn
            .prepare_cached("DELETE FROM draft_file WHERE draft_id = ?1")?
            .execute([id])?;
        let thread: Option<i64> = self
            .conn
            .prepare_cached("DELETE FROM draft WHERE id = ?1 RETURNING thread_id")?
            .query_row([id], |r| r.get(0))
            .optional()?
            .flatten();
        if let Some(t) = thread {
            self.touch(t);
        }
        self.cx.attached.remove(&id);
        Ok(())
    }

    /// Delete some drafts of an account that is being removed. Returns how many it found.
    pub fn forget_drafts_of(&mut self, account: i64, limit: i64) -> Res<usize> {
        let found = self.draft_ids(
            "SELECT id FROM draft WHERE account_id = ?1 LIMIT ?2",
            account,
            limit,
        )?;
        found.iter().try_for_each(|id| self.forget_draft(*id))?;
        Ok(found.len())
    }

    fn draft_ids(&self, sql: &str, of: i64, limit: i64) -> Res<Vec<i64>> {
        Ok(self
            .conn
            .prepare_cached(sql)?
            .query_map([of, limit], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(super) fn adopt_draft(&mut self, id: i64, message: i64) -> Res<()> {
        let s = self.open_draft(id)?;
        match super::draft_of(self.conn, message)? {
            Some(other) if other == id => return Ok(()),
            Some(_) => {
                return Err(Error::new(ErrorKind::Conflict, "This draft is open already").into());
            }
            None => {}
        }
        let row = self.row(message)?.filter(|r| r.gone_at.is_none());
        let row = row.ok_or_else(|| Error::not_found("This message no longer exists"))?;
        let boxes = self.boxes()?;
        if !row.shown().at.iter().any(|m| is_drafts(&boxes, *m)) {
            return Err(Error::invalid("This message is not a draft").into());
        }
        // A composer that was closed before anything was saved.
        self.conn
            .prepare_cached(
                "UPDATE draft SET message_id = NULL WHERE message_id = ?1 AND phase = 1",
            )?
            .execute([message])?;
        if s.phase == Phase::Reserved {
            self.conn
                .prepare_cached("UPDATE draft SET account_id = ?2, message_id = ?3 WHERE id = ?1")?
                .execute([id, row.account, message])?;
            return Ok(());
        }
        if row.account != s.account {
            return Err(Error::invalid("This message belongs to another account").into());
        }
        self.conn
            .prepare_cached(
                "UPDATE draft SET message_id = ?2, waits = ifnull(waits, ?3) WHERE id = ?1",
            )?
            .execute([id, message, self.now])?;
        self.show_draft(id, None)?;
        // What it was before is older than both.
        s.message.map_or(Ok(()), |m| self.drop_copies(m, false))
    }
}

impl Stored {
    /// Somebody can go on writing it.
    pub fn is_open(&self) -> bool {
        matches!(self.phase, Phase::Written | Phase::Reserved)
    }
}
