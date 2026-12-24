//! What is inside messages: text, parts and raw sources.

use crate::db::{Commit, Lane};
use crate::fault::{Res, damaged};
use crate::files::{FileWriter, NewFile, StoredFile};
use crate::message::{Detail, chips, part_traits, snippet, tidy};
use crate::rows::StoredMessage;
use crate::text::unpack;
use crate::work::{Boxes, Work};
use crate::{Changes, Store};
use pr_types::{AccountId, MessageHeaders, MessageId, RemotePart, Result, Timestamp};
use rusqlite::{Connection, OptionalExtension, params};

/// Values of `message.body`.
pub(crate) mod state {
    /// To be downloaded.
    pub const MISSING: i64 = 0;
    pub const STORED: i64 = 1;
    /// The server cannot deliver it, so there is no point in asking again.
    pub const UNAVAILABLE: i64 = 2;
    /// Stored, and this is the only copy: never pruned.
    pub const KEPT: i64 = 3;
}

/// Who a file belongs to. A file without owner is deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    /// Part `raw` is the complete message, others are named like the MIME part.
    Message = 1,
    /// The parts are named by the ids of the attachments.
    Draft = 2,
    /// What is transmitted, as part `raw`.
    Copy = 3,
}

/// Part name of the complete message.
pub(crate) const RAW: &str = "raw";

/// The text of a message, decoded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BodyText {
    /// Plain text.
    pub text: Option<String>,
    /// HTML as sent, not sanitised.
    pub html: Option<String>,
    /// iCalendar data of an invitation.
    pub calendar: Option<String>,
    /// Something was cut off because of its size.
    pub truncated: bool,
}

/// What downloading a message brought.
#[derive(Debug, Default)]
pub struct Content {
    /// The text.
    pub body: BodyText,
    /// Beginning of the text for lists. Only used if there is none yet.
    pub preview: Option<String>,
    /// The structure, if it was found out only now.
    pub parts: Option<Vec<RemotePart>>,
    /// Complete headers, if only a selection was known before.
    pub headers: Option<MessageHeaders>,
}

impl Store {
    /// Start writing an attachment or a raw message. See [`Store::set_part`] and [`Store::set_raw`].
    pub fn create_file(&self) -> Result<FileWriter> {
        self.inner.files.create()
    }

    /// Store the text of a message. Does nothing if the message is gone by now.
    pub async fn set_content(&self, id: MessageId, mut content: Content) -> Result<Changes> {
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            let account: Option<i64> = w
                .conn
                .prepare_cached("SELECT account_id FROM message WHERE id = ?1")?
                .query_row([id.0], |r| r.get(0))
                .optional()?;
            let (Some(account), Some(old)) = (account, w.detail(id.0)?) else { return Ok(Changes::default()) };
            let keep = w.boxes()?.is_drop_box(account);
            w.put_body(id.0, &content.body, keep)?;
            if content.parts.is_some() || content.headers.is_some() {
                let mut detail = Detail {
                    headers: content.headers.take().unwrap_or(old.headers),
                    parts: content.parts.take().unwrap_or(old.parts),
                };
                tidy(&mut detail.headers, &mut detail.parts);
                w.put_detail(id.0, &detail)?;
                let (chips, n) = chips(&detail.parts);
                let traits = part_traits(&detail.headers, &detail.parts);
                w.conn
                    .prepare_cached(
                        "UPDATE message SET chips = ?2, attachments = ?3, traits = traits | ?4 WHERE id = ?1",
                    )?
                    .execute(params![id.0, chips, n, traits])?;
            }
            let preview = content.preview.as_deref().or(content.body.text.as_deref()).map(snippet).unwrap_or_default();
            w.conn
                .prepare_cached("UPDATE message SET snippet = ?2 WHERE id = ?1 AND snippet = ''")?
                .execute(params![id.0, preview])?;
            w.touch_message(id.0)?;
            w.take_changes()
        })
        .await
    }

    /// The text of a message, if it is on this device.
    pub async fn body(&self, id: MessageId) -> Result<Option<BodyText>> {
        self.read(Lane::Urgent, move |c| read_body(c, id.0)).await
    }

    /// Do not ask for the text of this message again: the server cannot deliver it.
    pub async fn set_unavailable(&self, id: MessageId) -> Result<()> {
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            w.conn
                .prepare_cached("UPDATE message SET body = ?2 WHERE id = ?1 AND body = ?3")?
                .execute(params![id.0, state::UNAVAILABLE, state::MISSING])?;
            Ok(())
        })
        .await
    }

    /// Messages since `since` whose text is not on this device yet, newest first. One that is on its
    /// way to another folder is not among them until it has arrived, and one that is only in
    /// mailboxes that are not kept here never is.
    pub async fn missing_bodies(
        &self,
        account: AccountId,
        since: Timestamp,
        limit: u32,
    ) -> Result<Vec<StoredMessage>> {
        self.read(Lane::Normal, move |c| {
            let multi = Boxes::load(c)?.is_multi(account.0);
            let ids = c
                .prepare_cached(
                    "SELECT id FROM message m INDEXED BY message_wanted
                     WHERE account_id = ?1 AND body = 0 AND loose = 0 AND date >= ?2
                       AND EXISTS (SELECT 1 FROM message_mailbox p JOIN mailbox b ON b.id = p.mailbox_id
                                   WHERE p.message_id = m.id AND p.state & 2 AND b.synced AND (b.kind = 0 OR ?4))
                     ORDER BY date DESC, id DESC LIMIT ?3",
                )?
                .query_map(params![account.0, since, limit, multi], |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<i64>>>()?;
            let mut out = Vec::with_capacity(ids.len());
            for id in ids {
                out.extend(StoredMessage::load(c, id)?);
            }
            Ok(out)
        })
        .await
    }

    /// Keep the complete message.
    pub async fn set_raw(&self, id: MessageId, file: NewFile) -> Result<()> {
        self.set_file(id, RAW.into(), file).await
    }

    /// The complete message, if it is on this device.
    pub async fn raw(&self, id: MessageId) -> Result<Option<StoredFile>> {
        self.file(id, RAW.into()).await
    }

    /// Keep a downloaded attachment, transfer-decoded.
    pub async fn set_part(&self, id: MessageId, part: &str, file: NewFile) -> Result<()> {
        self.set_file(id, format!("part {part}"), file).await
    }

    /// An attachment, if it was downloaded.
    pub async fn part(&self, id: MessageId, part: &str) -> Result<Option<StoredFile>> {
        self.file(id, format!("part {part}")).await
    }

    async fn set_file(&self, id: MessageId, part: String, file: NewFile) -> Result<()> {
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            let exists = w
                .conn
                .prepare_cached("SELECT 1 FROM message WHERE id = ?1")?
                .exists([id.0])?;
            // If the message is gone, dropping the ticket deletes the file.
            if exists {
                w.attach(Owner::Message, id.0, &part, file)
            } else {
                Ok(())
            }
        })
        .await
    }

    async fn file(&self, id: MessageId, part: String) -> Result<Option<StoredFile>> {
        let look = move |c: &Connection| {
            let f: Option<(String, i64)> = c
                .prepare_cached(
                    "SELECT f.name, f.size FROM file_ref r JOIN file f ON f.id = r.file_id
                     WHERE r.owner = ?1 AND r.owner_id = ?2 AND r.part = ?3",
                )?
                .query_row(params![Owner::Message as i64, id.0, part], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?;
            f.map(|(name, size)| Ok(((), name, u64::try_from(size).map_err(|_| damaged())?)))
                .transpose()
        };
        Ok(self.find_file(look).await?.map(|((), file)| file))
    }

    /// Look a file up in the database. If it is replaced before anybody has hold of it, look again.
    pub(crate) async fn find_file<T: Send + 'static>(
        &self,
        look: impl Fn(&Connection) -> Res<Option<(T, String, u64)>> + Clone + Send + 'static,
    ) -> Result<Option<(T, StoredFile)>> {
        let mut missing: Option<StoredFile> = None;
        loop {
            let (files, look) = (self.inner.files.clone(), look.clone());
            let found = self
                .read(Lane::Urgent, move |c| {
                    Ok(look(c)?.map(|(of, name, len)| {
                        let file = files.stored(name, len);
                        (of, file.exists(), file)
                    }))
                })
                .await?;
            match found {
                None => return Ok(None),
                // The database insists. So it is lost, and whoever opens it will hear that.
                Some((of, _, file))
                    if missing.as_ref().is_some_and(|m| m.name() == file.name()) =>
                {
                    return Ok(Some((of, file)));
                }
                Some((of, true, file)) => return Ok(Some((of, file))),
                Some((_, false, file)) => missing = Some(file),
            }
        }
    }
}

pub(crate) fn read_body(c: &Connection, id: i64) -> Res<Option<BodyText>> {
    type Raw = (Option<Vec<u8>>, Option<Vec<u8>>, Option<Vec<u8>>, bool);
    let raw: Option<Raw> = c
        .prepare_cached("SELECT text, html, calendar, truncated FROM body WHERE message_id = ?1")?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
        .optional()?;
    let open = |z: Option<Vec<u8>>| {
        z.map(|z| {
            Ok::<_, crate::fault::Fault>(String::from_utf8(unpack(&z)?).map_err(|_| damaged())?)
        })
        .transpose()
    };
    raw.map(|(t, h, c, truncated)| {
        Ok(BodyText {
            text: open(t)?,
            html: open(h)?,
            calendar: open(c)?,
            truncated,
        })
    })
    .transpose()
}

pub(crate) fn read_detail(c: &Connection, id: i64) -> Res<Option<Detail>> {
    let z: Option<Vec<u8>> = c
        .prepare_cached("SELECT data FROM message_detail WHERE message_id = ?1")?
        .query_row([id], |r| r.get(0))
        .optional()?;
    z.map(|z| Ok(serde_json::from_slice(&unpack(&z)?)?))
        .transpose()
}

impl Work<'_> {
    pub fn detail(&self, id: i64) -> Res<Option<Detail>> {
        read_detail(self.conn, id)
    }

    pub fn put_detail(&mut self, id: i64, d: &Detail) -> Res<()> {
        let z = self.cx.zip.pack(&serde_json::to_vec(d)?)?;
        self.conn
            .prepare_cached(
                "INSERT OR REPLACE INTO message_detail(message_id, data) VALUES(?1, ?2)",
            )?
            .execute(params![id, z])?;
        Ok(())
    }

    /// Store the text. With `keep`, or if it was set before, it is never pruned.
    pub fn put_body(&mut self, id: i64, b: &BodyText, keep: bool) -> Res<()> {
        let mut pack = |s: &Option<String>| {
            s.as_ref()
                .map(|s| self.cx.zip.pack(s.as_bytes()))
                .transpose()
        };
        let (text, html, calendar) = (pack(&b.text)?, pack(&b.html)?, pack(&b.calendar)?);
        self.conn
            .prepare_cached(
                "INSERT OR REPLACE INTO body(message_id, text, html, calendar, truncated) VALUES(?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![id, text, html, calendar, b.truncated])?;
        let state = if keep { state::KEPT } else { state::STORED };
        self.conn
            .prepare_cached("UPDATE message SET body = ?2 WHERE id = ?1 AND body NOT IN (?2, ?3)")?
            .execute(params![id, state, state::KEPT])?;
        Ok(())
    }

    /// Forget text and files, so that they are downloaded again when needed.
    pub fn drop_content(&mut self, id: i64) -> Res<()> {
        self.conn
            .prepare_cached("DELETE FROM body WHERE message_id = ?1")?
            .execute([id])?;
        self.detach(Owner::Message, id, None)?;
        self.conn
            .prepare_cached("UPDATE message SET body = 0 WHERE id = ?1")?
            .execute([id])?;
        Ok(())
    }

    /// Give a file to its owner. A file that had this part name before is released.
    pub fn attach(&mut self, owner: Owner, id: i64, part: &str, file: NewFile) -> Res<()> {
        self.detach(owner, id, Some(part))?;
        let (size, durable) = (
            i64::try_from(file.len()).unwrap_or(i64::MAX),
            file.is_durable(),
        );
        self.conn
            .prepare_cached(
                "INSERT INTO file(name, size, durable, stored_at) VALUES(?1, ?2, ?3, ?4)",
            )?
            .execute(params![file.attach(), size, durable, self.now])?;
        let file = self.conn.last_insert_rowid();
        self.conn
            .prepare_cached(
                "INSERT INTO file_ref(owner, owner_id, part, file_id) VALUES(?1, ?2, ?3, ?4)",
            )?
            .execute(params![owner as i64, id, part, file])?;
        Ok(())
    }

    /// Give an owner a file that another one has, too. It is there for as long as one of them needs it.
    pub fn share(&mut self, from: (Owner, i64), to: (Owner, i64), part: &str) -> Res<()> {
        self.conn
            .prepare_cached(
                "INSERT INTO file_ref(owner, owner_id, part, file_id)
                 SELECT ?3, ?4, part, file_id FROM file_ref WHERE owner = ?1 AND owner_id = ?2 AND part = ?5",
            )?
            .execute(params![from.0 as i64, from.1, to.0 as i64, to.1, part])?;
        Ok(())
    }

    /// Release one file of an owner, or all of them.
    pub fn detach(&mut self, owner: Owner, id: i64, part: Option<&str>) -> Res<()> {
        let files = self
            .conn
            .prepare_cached(
                "DELETE FROM file_ref WHERE owner = ?1 AND owner_id = ?2 AND part = ifnull(?3, part) RETURNING file_id",
            )?
            .query_map(params![owner as i64, id, part], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<i64>>>()?;
        for f in files {
            if self
                .conn
                .prepare_cached("SELECT 1 FROM file_ref WHERE file_id = ?1")?
                .exists([f])?
            {
                continue;
            }
            let name: Option<String> = self
                .conn
                .prepare_cached("DELETE FROM file WHERE id = ?1 RETURNING name")?
                .query_row([f], |r| r.get(0))
                .optional()?;
            if let Some(name) = name {
                self.unlink_later(name);
            }
        }
        Ok(())
    }
}
