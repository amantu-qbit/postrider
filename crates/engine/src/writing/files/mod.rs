//! Files of a draft.
//!
//! A file is copied when it is attached. So the message is complete whatever happens to the original, and nobody
//! has to find it again when the message is sent. It takes effect at once, without a new version of the draft.
//!
//! Hardly any server takes more than [`MOST`], and the copy has to go somewhere, so this is the limit for all
//! files of a message together. Whether the server of the recipient takes a message, only sending it can tell.
//!
//! Whatever is copied goes through [`Incoming`], a small piece at a time.

mod incoming;
mod kind;
#[cfg(test)]
mod tests;

use super::drafts;
use super::original::Original;
use crate::session::Session;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use incoming::Incoming;
use pr_mime::image_type;
use pr_store::{Changes, NewAttachment};
use pr_types::api::{AttachReq, AttachSource, DetachReq, DraftAttachment};
use pr_types::{DraftId, Error, MessageId, Result};
use std::collections::BTreeSet;
use std::io;
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncReadExt};

pub(super) use incoming::{Copied, too_large};

/// For all files of a message together. Microsoft takes 150 MB if an administrator allows it, others 20 to 50.
pub(super) const MOST: u64 = 150_000_000;
/// Read and written at a time.
const CHUNK: usize = 256 << 10;

/// `drafts.attach`
pub(super) async fn attach(s: &Arc<Session>, req: AttachReq) -> Result<DraftAttachment> {
    let room = MOST.saturating_sub(size(s, req.draft_id).await?);
    let file = match req.source {
        AttachSource::Path { path } => from_disk(s, &path, room).await?,
        AttachSource::Bytes { name, mime, base64 } => pasted(s, name, mime, &base64, room).await?,
        AttachSource::Part { message_id, part } => of_message(s, message_id, &part, room).await?,
    };
    // Nobody can guess it, so no text from elsewhere refers to this picture by chance.
    let content_id = req
        .inline
        .then(|| format!("{:032x}@inline", rand::random::<u128>()));
    let (me, id) = (s.clone(), req.draft_id);
    s.finish(async move {
        let a = enter(&me, id, file, content_id).await?;
        changed(&me, id).await;
        Ok(a)
    })
    .await
}

/// `drafts.detach`
pub(super) async fn detach(s: &Arc<Session>, req: DetachReq) -> Result<()> {
    let (me, id, file) = (s.clone(), req.draft_id, req.attachment_id);
    s.finish(async move {
        me.store.detach(id, &file).await?;
        me.writing
            .change_files(id, |all| all.retain(|a| a.id != file));
        changed(&me, id).await;
        Ok(())
    })
    .await
}

/// Bytes of all files that the draft has.
async fn size(s: &Session, id: DraftId) -> Result<u64> {
    let files = match drafts::stored(s, id).await? {
        Some(d) => d.attachments,
        None => s.writing.begun(id).unwrap_or_default().files,
    };
    Ok(files.iter().fold(0, |n, a| n.saturating_add(a.size)))
}

/// Make a copy a part of the draft. `content_id`: what the text calls it, if it is a picture that everybody can
/// see. If not, it is a file like others.
pub(super) async fn enter(
    s: &Session,
    id: DraftId,
    copy: Copied,
    content_id: Option<String>,
) -> Result<DraftAttachment> {
    let picture = image_type(&copy.start);
    let new = NewAttachment {
        mime: kind::of(&copy.name, &copy.said, picture),
        name: copy.name,
        content_id: content_id.filter(|_| picture.is_some()),
        was_encrypted: copy.was_encrypted,
    };
    // Others were copied at the same time.
    let _entering = s.writing.entering.lock().await;
    let added = copy.file.len();
    if size(s, id).await?.saturating_add(added) > MOST {
        return Err(too_large());
    }
    let mut a = s.store.attach(id, new, copy.file).await?;
    s.writing.change_files(id, |all| all.push(a.clone()));
    a.preview_url = preview(&s.options.resource_base, id, &a);
    Ok(a)
}

/// Where the interface finds it, if it is a picture that a webview can show.
pub(super) fn preview(base: &str, id: DraftId, a: &DraftAttachment) -> Option<String> {
    // Recognised by its first bytes, or it is not called that. Its id consists of letters and digits.
    kind::is_shown(&a.mime).then(|| format!("{base}/draft/{id}/{}", a.id))
}

/// The conversation of the draft looks different, and so does the copy on the server.
async fn changed(s: &Arc<Session>, id: DraftId) {
    // One that was never saved is seen nowhere.
    let Ok(Some(d)) = drafts::stored(s, id).await else {
        return;
    };
    if let Some(t) = d.thread_id {
        let threads = [(d.account_id, BTreeSet::from([t]))].into();
        s.tell(Changes {
            threads,
            ..Changes::default()
        });
    }
    s.writing.uploads.touch(id);
}

/// A file that the user has chosen in a dialog or dropped onto the window.
async fn from_disk(s: &Session, path: &str, room: u64) -> Result<Copied> {
    let path = s.paths.check(path)?;
    let found = tokio::fs::metadata(&path).await.map_err(not_read)?;
    // Before it is opened: that alone can wait for ever if it is a pipe, and do something if it is a device.
    is_file(&found)?;
    let mut file = tokio::fs::File::open(&path).await.map_err(not_read)?;
    let before = file.metadata().await.map_err(not_read)?;
    is_file(&before)?;
    if before.len() > room {
        return Err(too_large());
    }
    let mut to = Incoming::new(s, room)?;
    copy_exactly(&mut file, before.len(), &mut to).await?;
    let after = file.metadata().await.map_err(not_read)?;
    // Half of the old content and half of the new one is worse than an error.
    if after.len() != before.len() || after.modified().ok() != before.modified().ok() {
        return Err(in_use());
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    to.finish(&name, "").await
}

/// `left` is what it is supposed to have.
async fn copy_exactly(
    from: &mut (impl AsyncRead + Unpin),
    mut left: u64,
    to: &mut Incoming,
) -> Result<()> {
    let mut buffer = vec![0; CHUNK];
    loop {
        let n = from.read(&mut buffer).await.map_err(not_read)?;
        let Some(data) = buffer.get(..n).filter(|d| !d.is_empty()) else {
            break;
        };
        // One that grows all the time, like a log, would never end.
        left = left.checked_sub(n as u64).ok_or_else(in_use)?;
        to.put(data).await?;
    }
    if left > 0 { Err(in_use()) } else { Ok(()) }
}

fn is_file(found: &std::fs::Metadata) -> Result<()> {
    if found.is_dir() {
        return Err(Error::invalid(
            "This is a folder. Pack it into a ZIP file and attach that.",
        ));
    }
    if !found.is_file() {
        return Err(Error::invalid("This is not a file that can be attached"));
    }
    Ok(())
}

fn in_use() -> Error {
    Error::conflict(
        "This file was changed while it was read. Attach it again when the other program is done with it.",
    )
}

fn not_read(e: io::Error) -> Error {
    let message = match e.kind() {
        io::ErrorKind::NotFound => "This file does not exist any more",
        io::ErrorKind::PermissionDenied => "Postrider may not read this file",
        _ => "This file could not be read",
    };
    // Not what the system says: it can name the file.
    tracing::debug!(kind = ?e.kind(), "a file could not be attached");
    Error::storage(message)
}

/// Data from the clipboard, or a file that only the webview could read.
async fn pasted(
    s: &Session,
    name: String,
    mime: String,
    base64: &str,
    room: u64,
) -> Result<Copied> {
    let damaged = || Error::invalid("This could not be pasted, because it is damaged");
    let digits = base64.trim_end_matches('=');
    if digits.len() as u64 / 4 * 3 > room {
        return Err(too_large());
    }
    let mut to = Incoming::new(s, room)?;
    let mut rest = base64.as_bytes();
    let mut buffer = vec![0; CHUNK / 4 * 3];
    while !rest.is_empty() {
        // Four digits are three bytes, so it can be cut there.
        let (now, later) = rest.split_at(rest.len().min(CHUNK));
        let n = STANDARD
            .decode_slice(now, &mut buffer)
            .map_err(|_| damaged())?;
        to.put(buffer.get(..n).unwrap_or_default()).await?;
        rest = later;
    }
    let name = if name.trim().is_empty() {
        "file".to_owned()
    } else {
        name
    };
    to.finish(&name, &mime).await
}

/// A part of a message that is here or on its server.
async fn of_message(s: &Arc<Session>, message: MessageId, part: &str, room: u64) -> Result<Copied> {
    let original = Original::load(s, message).await?;
    copy_part(s, &original, part, room).await
}

/// The same, for every file that is forwarded.
pub(super) async fn copy_part(
    s: &Arc<Session>,
    from: &Original,
    part: &str,
    room: u64,
) -> Result<Copied> {
    let p = from
        .part(part)
        .ok_or_else(|| Error::not_found("This file is not there any more"))?;
    let mut to = Incoming::new(s, room)?;
    let copied = from.copy(s, p, &mut to).await;
    // It says what went wrong with the writing, which the one who reads takes for something else.
    to.check()?;
    copied?;
    let copy = to.finish(&from.name_of(p), &p.mime).await?;
    Ok(Copied {
        was_encrypted: from.is_private(),
        ..copy
    })
}

/// The complete message. If it was encrypted, it still is.
pub(super) async fn copy_whole(s: &Arc<Session>, from: &Original, name: &str) -> Result<Copied> {
    let mut to = Incoming::new(s, MOST)?;
    let copied = from.copy_whole(s, &mut to).await;
    to.check()?;
    copied?;
    let copy = to.finish(name, "message/rfc822").await?;
    Ok(Copied {
        was_encrypted: from.is_secret_draft(),
        ..copy
    })
}

/// A file with this content.
pub(super) async fn written(s: &Session, name: &str, mime: &str, data: &[u8]) -> Result<Copied> {
    let mut to = Incoming::new(s, MOST)?;
    to.put(data).await?;
    to.finish(name, mime).await
}
