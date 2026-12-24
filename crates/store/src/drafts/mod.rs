//! Messages being written.
//!
//! The draft on this device is the one that counts. A copy goes to the server through the operation
//! queue and is replaced by every later one. If that copy changes or disappears without our doing,
//! somebody else has worked on the draft: [`Changes`] says which one it was.
//!
//! # What is stored
//!
//! A row of `draft` holds everything the user has written, so nothing that happens to a message can
//! lose a word of it. Lists and conversations consist of messages, though. So a draft also has a
//! row in `message` that shows it, `draft.message_id`. Every save makes a new one, a *stand-in*: it
//! is in Drafts, with recipients, subject and text, but is never uploaded. [`Store::upload_draft`]
//! puts the message in its place that is. The next save makes a stand-in again, and that one knows
//! which message on the server it is newer than (`op.replaces`), so that the next upload replaces
//! it, whether or not we have heard by then what became of the last one.
//!
//! A draft that was discarded or is in the outbox is *put away*: it has neither conversation nor
//! message, and nothing but undo and cancelling finds it. Its files stay as long as that is possible.
//!
//! # Who can take it away
//!
//! Only the user, by discarding or sending it, or by emptying the trash with it. When another
//! device deletes the copy, or a server is exchanged, the draft gets a new stand-in and stays. When
//! another device changes the copy, that stays, too, as a message of its own next to the draft. What
//! happens then is for the engine to decide, which knows whether somebody is looking at it.

mod shown;
mod stored;
#[cfg(test)]
mod tests;
mod text;

pub(crate) use shown::draft_of;
pub(crate) use stored::{Phase, Stored, forget_reserved, of_thread, read_draft};
pub(crate) use text::to_html;

use crate::db::{Commit, Lane};
use crate::work::Boxes;
use crate::{Changes, NewFile, Store, StoredFile};
use pr_types::api::{ActionRes, Draft, DraftAttachment, SaveDraftRes};
use pr_types::{
    AccountId, DraftId, Error, MailboxRole, MessageHeaders, MessageId, Result, Timestamp,
};

/// Describes a file to be attached.
#[derive(Debug, Clone, Default)]
pub struct NewAttachment {
    /// Safe to use as a file name.
    pub name: String,
    /// `type/subtype`
    pub mime: String,
    /// For pictures placed in the text.
    pub content_id: Option<String>,
    /// It comes from an encrypted message.
    pub was_encrypted: bool,
}

/// A draft whose copy on the server is not the version stored here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DraftUpload {
    /// Which one.
    pub id: DraftId,
    /// The version stored here.
    pub rev: u32,
    /// Its account.
    pub account_id: AccountId,
    /// When it was changed last.
    pub changed_at: Timestamp,
    /// When an upload was queued last.
    pub uploaded_at: Option<Timestamp>,
}

pub(crate) fn no_draft() -> Error {
    Error::not_found("This draft no longer exists")
}

impl Store {
    /// An id for a draft that does not exist yet. Files can be attached to it. If it is never saved,
    /// it is gone after the next start, with its files.
    pub async fn reserve_draft(&self) -> Result<DraftId> {
        self.write(Lane::Urgent, Commit::Grouped, |w| w.reserve_draft())
            .await
    }

    /// A draft with its attachments. `preview_url` is left to the engine.
    pub async fn draft(&self, id: DraftId) -> Result<Draft> {
        self.read(Lane::Urgent, move |c| {
            read_draft(c, id.0)?.ok_or_else(|| no_draft().into())
        })
        .await
    }

    /// Store a new version. Attachments are not taken from `draft`; see [`Store::attach`]. On disk
    /// before it returns.
    ///
    /// `Conflict` if `draft.rev` is not the stored one, or if the draft was discarded or sent. With
    /// `force` it is saved in any case, and the other version becomes a draft of its own, or stays
    /// discarded or sent as one of its own. Saving what is stored already changes nothing, not even
    /// `rev`.
    ///
    /// `quote_encrypted` can be set, but not taken back while there is a quote, and it is set again
    /// when the quote comes back. Without one, what `draft` says counts: only the caller can tell
    /// whether there are passages of the original in `html`.
    ///
    /// The first save decides about the conversation: that of `thread_id` or of the message that is
    /// answered, if it is one of the same account, otherwise a new one.
    pub async fn save_draft(&self, draft: Draft, force: bool) -> Result<(SaveDraftRes, Changes)> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let saved = w.save_draft(draft, force)?;
            Ok((saved, w.take_changes()?))
        })
        .await
    }

    /// Delete a draft here and its copy on the server. Undo brings it back, files included. Nothing
    /// happens if there is no such draft any more, and `count` says so.
    ///
    /// A copy that somebody has thrown into the trash meanwhile is left there.
    pub async fn discard_draft(&self, id: DraftId) -> Result<(ActionRes, Changes)> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let done = w.discard_draft(id.0)?;
            Ok((done, w.take_changes()?))
        })
        .await
    }

    /// Attach a file. Changes no `rev`: attachments take effect at once.
    pub async fn attach(
        &self,
        id: DraftId,
        new: NewAttachment,
        file: NewFile,
    ) -> Result<DraftAttachment> {
        let file = file.into_durable().await?;
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            w.attach_to_draft(id.0, new, file)
        })
        .await
    }

    /// Remove an attachment.
    pub async fn detach(&self, id: DraftId, attachment: &str) -> Result<()> {
        let attachment = attachment.to_owned();
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            w.detach_from_draft(id.0, &attachment)
        })
        .await
    }

    /// An attached file.
    pub async fn draft_file(
        &self,
        id: DraftId,
        attachment: &str,
    ) -> Result<(DraftAttachment, StoredFile)> {
        let attachment = attachment.to_owned();
        let look = move |c: &rusqlite::Connection| {
            let found = stored::attachments(c, id.0, Some(&attachment))?.pop();
            Ok(found.map(|(a, name)| {
                let size = a.size;
                (a, name, size)
            }))
        };
        let found = self.find_file(look).await?;
        found.ok_or_else(|| Error::not_found("This attachment no longer exists"))
    }

    /// Drafts to be uploaded, the one that has waited longest first. Not among them are drafts of
    /// accounts that have no Drafts on the server, drafts in the trash, and one that was withdrawn,
    /// until it is changed again.
    pub async fn draft_uploads(&self) -> Result<Vec<DraftUpload>> {
        self.read(Lane::Normal, |c| {
            let mut s = c.prepare_cached(stored::WAITING)?;
            let mut rows = s.query([])?;
            let (mut out, mut boxes) = (Vec::new(), None);
            while let Some(r) = rows.next()? {
                let upload = DraftUpload {
                    id: DraftId(r.get(0)?),
                    rev: crate::work::clamp(r.get(1)?),
                    account_id: AccountId(r.get(2)?),
                    changed_at: r.get(3)?,
                    uploaded_at: r.get(4)?,
                };
                let boxes = match &boxes {
                    Some(b) => b,
                    None => boxes.insert(Boxes::load(c)?),
                };
                let here: Option<i64> = r.get(5)?;
                if shown::can_be_uploaded(c, boxes, upload.account_id.0, here)? {
                    out.push(upload);
                }
            }
            Ok(out)
        })
        .await
    }

    /// Queue the upload of version `rev`, unless there is a newer one by now. `file` is the complete
    /// message, encrypted if the draft is meant to be. Its Message-ID in `headers` is a new one for
    /// every version.
    ///
    /// Attachments change without a new `rev`. So that no upload misses one, it is dropped if one was
    /// added or removed after [`Store::create_file`] was called for `file`. Call that first, and read
    /// the draft afterwards.
    pub async fn upload_draft(
        &self,
        id: DraftId,
        rev: u32,
        file: NewFile,
        headers: MessageHeaders,
    ) -> Result<Changes> {
        // Something that is still in the queue after a power failure should not turn out to be empty.
        let file = file.into_durable().await?;
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            w.upload_draft(id.0, rev, file, headers)?;
            w.take_changes()
        })
        .await
    }

    /// The draft may not be on the server any more, because it is to be encrypted: delete the copy
    /// there, and an upload that waits. One that is just being made is deleted as soon as sync finds
    /// it, and not repeated if it fails.
    pub async fn withdraw_draft(&self, id: DraftId) -> Result<Changes> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            w.withdraw_draft(id.0)?;
            w.take_changes()
        })
        .await
    }

    /// The draft that this message in a Drafts mailbox is the copy of, if it was written here or has
    /// been adopted.
    pub async fn draft_of(&self, message: MessageId) -> Result<Option<DraftId>> {
        self.read(Lane::Urgent, move |c| {
            Ok(draft_of(c, message.0)?.map(DraftId))
        })
        .await
    }

    /// The draft goes on with a message that another device left in Drafts. The next upload replaces
    /// it, and discarding or sending the draft deletes it.
    ///
    /// A draft that was only reserved so far joins the conversation of the message with its first
    /// save. Until then the message is shown as it is. `Conflict` if another draft has it already.
    pub async fn adopt_draft(&self, id: DraftId, message: MessageId) -> Result<Changes> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            w.adopt_draft(id.0, message.0)?;
            w.take_changes()
        })
        .await
    }
}

/// Whether messages in this mailbox are drafts.
fn is_drafts(boxes: &Boxes, mailbox: i64) -> bool {
    boxes.role(mailbox) == Some(MailboxRole::Drafts)
}
