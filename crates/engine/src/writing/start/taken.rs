//! Files that a draft takes over from a message.

use crate::session::Session;
use crate::writing::build::a_few_at_a_time;
use crate::writing::files;
use crate::writing::original::Original;
use pr_types::api::DraftAttachment;
use pr_types::{DraftId, Result};
use std::sync::Arc;

/// A part of the message, and what the text of the draft calls it if it is shown there.
pub(super) struct Taken {
    pub part: String,
    pub content_id: Option<String>,
}

impl Taken {
    pub fn file(part: &str) -> Self {
        Self {
            part: part.to_owned(),
            content_id: None,
        }
    }
}

/// Copy all of them, in this order. `secret`: they come from an encrypted message, whatever this one is.
pub(super) async fn take(
    s: &Arc<Session>,
    draft: DraftId,
    from: &Original,
    what: Vec<Taken>,
    secret: bool,
) -> Result<Vec<DraftAttachment>> {
    let sizes = what
        .iter()
        .filter_map(|t| from.part(&t.part))
        .map(|p| p.size);
    if sizes.fold(0, u64::saturating_add) > files::MOST {
        return Err(files::too_large());
    }
    let (session, original) = (s.clone(), from.clone());
    let copies = a_few_at_a_time(what, move |t: Taken| {
        let (s, original) = (session.clone(), original.clone());
        async move {
            Ok((
                files::copy_part(&s, &original, &t.part, files::MOST).await?,
                t.content_id,
            ))
        }
    });
    let mut out = Vec::new();
    for (mut copy, content_id) in copies.await? {
        copy.was_encrypted |= secret;
        out.push(files::enter(s, draft, copy, content_id).await?);
    }
    Ok(out)
}

/// The files of a new draft. One that is missing would not be noticed by the user, so without it there is no
/// draft either.
pub(super) async fn or_forget(
    s: &Arc<Session>,
    draft: DraftId,
    files: impl Future<Output = Result<Vec<DraftAttachment>>>,
) -> Result<Vec<DraftAttachment>> {
    let files = files.await;
    if files.is_err() {
        // Nobody will ever ask for it.
        let _ = s.store.discard_draft(draft).await;
    }
    files.map_err(|e| e.context("A file of the original message could not be copied"))
}
