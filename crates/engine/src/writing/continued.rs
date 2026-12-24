//! Going on with a draft that another program has left on the server. The first save takes the place of the message.
//!
//! Until then the message can be written elsewhere, too, and it need not become another one by that: Exchange changes
//! drafts in place, so the new text turns up in the store under the same id. Nobody may lose what they have written
//! there. So this remembers what was read here, and a version that the user has not seen is never replaced. From the
//! first save on the store takes care of it: it knows the message as the copy of a draft, and notices every change.

use super::original::Original;
use crate::session::Session;
use pr_store::Changes;
use pr_types::{DraftId, Error, ErrorKind, MessageId, PartRole, Result};
use std::hash::BuildHasher;
use std::sync::Arc;

/// How often it is read again because it has changed while it was read.
const TRIES: usize = 3;

/// The message, and which version of it the window shows.
#[derive(Debug, Clone, Copy)]
pub(super) struct Continued {
    message: MessageId,
    seen: u64,
}

impl Continued {
    pub async fn load(s: &Arc<Session>, message: MessageId) -> Result<(Original, Self)> {
        let mut seen = version(s, message).await?;
        for _ in 1..TRIES {
            let original = Original::load(s, message).await?;
            let now = version(s, message).await?;
            if now == seen {
                return Ok((original, Self { message, seen }));
            }
            // Most of the time only because the text was not on this device before.
            seen = now;
        }
        // At worst the user is asked about a change that is in the window already.
        let original = Original::load(s, message).await?;
        Ok((original, Self { message, seen }))
    }

    /// The draft takes the place of the message. `Conflict` if somebody has changed, sent or deleted that since.
    pub async fn replace(&self, s: &Session, draft: DraftId) -> Result<Changes> {
        let replaced = async {
            let changes = s.store.adopt_draft(draft, self.message).await?;
            // Not before: whatever comes after this moment separates the two again.
            if version(s, self.message).await? == self.seen {
                return Ok(changes);
            }
            // The store lets go of it only if another draft wants it. Nobody will ever save this one.
            let nobody = s.store.reserve_draft().await?;
            s.store.adopt_draft(nobody, self.message).await?;
            Err(changed())
        };
        replaced.await.map_err(|e| match e.kind {
            // Not there any more, or not among the drafts.
            ErrorKind::NotFound | ErrorKind::Invalid => changed(),
            _ => e,
        })
    }
}

fn changed() -> Error {
    Error::conflict("This draft was changed or deleted in the meantime")
}

/// A number for everything that a window shows of the message. The size of all of it says less than one would think:
/// some servers count what they have noted about the message as well.
async fn version(s: &Session, id: MessageId) -> Result<u64> {
    let (m, body) = tokio::try_join!(s.store.message(id), s.store.body(id))?;
    let h = &m.headers;
    let people = (&h.to, &h.cc, &h.bcc, &h.disposition_notification_to);
    let text = body.as_ref().map(|b| (&b.text, &b.html, &b.calendar));
    // Those with the text are of the size of the text.
    let files = m.parts.iter().filter(|p| p.role != PartRole::Body);
    let files: Vec<_> = files.map(|p| (&p.mime, &p.name, p.size)).collect();
    let all = (&h.subject, people, h.high_priority, text, files);
    Ok(s.writing.hasher.hash_one(all))
}
