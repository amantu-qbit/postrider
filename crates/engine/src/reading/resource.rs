//! Pictures for the webview.
//!
//! It asks for them by address, as for anything else on the web, and shows what it gets. So it gets
//! nothing but pictures, recognised by their first bytes and not by what a message says about them.

use super::decoded::decoded;
use super::{parts, remote};
use crate::Resource;
use crate::session::Session;
use bytes::Bytes;
use pr_types::{DraftId, Error, MessageId, Result};
use std::sync::Arc;
use std::time::Duration;

/// The largest picture that is shown.
pub(super) const MAX_PICTURE: u64 = 25 << 20;
/// For fetching one from a mail server.
const PATIENCE: Duration = Duration::from_secs(60);

pub(super) async fn get(s: &Arc<Session>, path: &str) -> Resource {
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let found = if path.starts_with("/part/") {
        tokio::time::timeout(PATIENCE, part(s, path))
            .await
            .unwrap_or_else(|_| Err(Error::timeout("This took too long")))
    } else if path.starts_with("/draft/") {
        draft(s, path).await
    } else if let Some(p) = remote::picture(s, path).await {
        return answer(p.kind, p.data);
    } else {
        Err(parts::gone())
    };
    match found
        .ok()
        .and_then(|data| Some((pr_mime::image_type(&data)?, data)))
    {
        // It can take a moment, and meanwhile the user may have locked the interface.
        Some((kind, data)) if !s.is_shut() => answer(kind, data),
        _ => Resource {
            status: 404,
            content_type: "text/plain",
            body: Vec::new(),
        },
    }
}

fn answer(kind: &'static str, data: Bytes) -> Resource {
    Resource {
        status: 200,
        content_type: kind,
        body: data.into(),
    }
}

/// `/part/{message}/{part}`
async fn part(s: &Arc<Session>, path: &str) -> Result<Bytes> {
    let (id, part) = pr_mime::parse_part_path(path).ok_or_else(parts::gone)?;
    let d = decoded(s, id).await?;
    let part = d
        .part(&part)
        .filter(|p| p.size <= MAX_PICTURE)
        .ok_or_else(parts::gone)?;
    if let Some(here) = parts::find(s, &d, part).await? {
        return here.read(MAX_PICTURE).await;
    }
    let _slot = s
        .reading
        .serving
        .acquire()
        .await
        .map_err(|_| parts::gone())?;
    parts::content(s, &d, part).await?.read(MAX_PICTURE).await
}

/// `/draft/{draft}/{attachment}`, written like the address of a part.
async fn draft(s: &Arc<Session>, path: &str) -> Result<Bytes> {
    let rest = path.strip_prefix("/draft/").ok_or_else(parts::gone)?;
    let (MessageId(draft), file) =
        pr_mime::parse_part_path(&format!("/part/{rest}")).ok_or_else(parts::gone)?;
    let (_, file) = s.store.draft_file(DraftId(draft), &file).await?;
    Ok(file.read_all(MAX_PICTURE).await?.into())
}
