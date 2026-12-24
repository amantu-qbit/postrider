//! `SyncFolderItems`: what has changed since a token.

use super::MAX_CHANGES;
use crate::folders;
use crate::http::Lane;
use crate::items::{self, Listed};
use crate::soap::{Call, Soap};
use crate::xml::escape;
use pr_types::{Error, Result};

/// One answer.
#[derive(Debug, Default)]
pub(crate) struct Changes {
    /// Items that are new to the token.
    pub created: Vec<Listed>,
    /// Items that have changed in some other way than being read.
    pub updated: Vec<Listed>,
    /// Items whose only change is that they are read now, or not any more.
    pub read: Vec<(String, bool)>,
    pub deleted: Vec<String>,
    pub token: String,
    /// The token is at the present.
    pub complete: bool,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.created.is_empty()
            && self.updated.is_empty()
            && self.read.is_empty()
            && self.deleted.is_empty()
    }
}

/// The next changes in a folder, all of its content if there is no token. No order is promised:
/// the documentation contradicts itself there.
pub(crate) async fn next(
    soap: &Soap,
    lane: Lane,
    folder: &str,
    token: Option<&str>,
    shape: &str,
) -> Result<Changes> {
    let state = token.map(|token| format!("<m:SyncState>{}</m:SyncState>", escape(token)));
    let body = format!(
        "<m:SyncFolderItems>{shape}<m:SyncFolderId>{}</m:SyncFolderId>{}\
         <m:MaxChangesReturned>{MAX_CHANGES}</m:MaxChangesReturned></m:SyncFolderItems>",
        folders::by_id(folder),
        state.unwrap_or_default(),
    );
    let mut answer = soap
        .call(lane, |_| Call::new("SyncFolderItems", body.clone()))
        .await?;
    let message = answer.only().await?;
    let new = message
        .child_text("SyncState")
        .map(str::trim)
        .filter(|token| !token.is_empty());
    let mut changes = Changes {
        token: new
            .ok_or_else(|| Error::protocol("The server did not say where the changes end"))?
            .into(),
        complete: message.child_text("IncludesLastItemInRange").map(str::trim) != Some("false"),
        ..Changes::default()
    };
    for change in message
        .child("Changes")
        .into_iter()
        .flat_map(|list| list.children())
    {
        let item = || change.children().next().and_then(Listed::read);
        match change.name() {
            "Create" => changes.created.extend(item()),
            "Update" => changes.updated.extend(item()),
            "Delete" => changes.deleted.extend(items::id(change)),
            "ReadFlagChange" => {
                let read = change.child_text("IsRead").map(str::trim);
                changes
                    .read
                    .extend(items::id(change).map(|id| (id, matches!(read, Some("true" | "1")))));
            }
            _ => {}
        }
    }
    // A server that promises more and gives nothing would keep us here forever.
    if changes.is_empty() && token == Some(changes.token.as_str()) {
        changes.complete = true;
    }
    Ok(changes)
}
