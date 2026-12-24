//! Storing a message.
//!
//! Exchange takes everything that is created for a draft, unless the property with the flags of the
//! message says otherwise from the beginning. It cannot be changed afterwards.

use super::moves::{has_message_id, new_id};
use super::{Apply, Fate};
use crate::folders;
use crate::items::{self, tag};
use crate::soap::Call;
use crate::time;
use pr_types::{Error, Flags, MessageSource, OpOutcome, RemoteRef, Result, Timestamp};
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

/// Bits of PidTagMessageFlags. What is not sent yet is a draft.
const READ: u32 = 1;
const UNSENT: u32 = 8;
const MAX_REMEMBERED: usize = 64;

/// The versions of what we have stored, by id. The caller learns them from the next sync, but an
/// editor may want to replace its draft before that.
#[derive(Default)]
pub(crate) struct Created(Mutex<HashMap<String, String>>);

impl Created {
    fn remember(&self, id: String, key: String) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if all.len() >= MAX_REMEMBERED {
            all.clear();
        }
        all.insert(id, key);
    }

    pub(super) fn version(&self, id: &str) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned()
    }
}

pub(super) struct New<'a> {
    pub mailbox: &'a str,
    pub message: &'a dyn MessageSource,
    pub flags: Flags,
    pub received_at: Option<Timestamp>,
    /// The Message-ID.
    pub id: &'a str,
}

impl Apply<'_> {
    pub(super) async fn append(
        &self,
        new: New<'_>,
        replace: Option<(RemoteRef, Option<String>)>,
        retry: bool,
    ) -> Result<OpOutcome> {
        let mut created = None;
        if retry {
            created = self.find_message(new.mailbox, new.id).await?;
        }
        if created.is_none() {
            created = Some(self.create(&new).await?);
        }
        let mut outcome = OpOutcome {
            created: created.clone(),
            ..OpOutcome::default()
        };
        // The new one exists, so the old one can go.
        if let Some((old, revision)) = replace
            && Some(&old) != created.as_ref()
        {
            let id = crate::provider::id(&old)?;
            let is_draft = new.flags.contains(Flags::DRAFT);
            let item = [(id, revision.as_deref())];
            // The operation has done its main part and does not fail for this.
            match self.delete_unchanged(&item, is_draft).await.pop() {
                Some(Fate::Missing) => outcome.missing.push(old),
                Some(Fate::Conflict(e) | Fate::Failed(e)) => outcome.failed.push((old, e)),
                Some(Fate::Done(())) | None => {}
            }
        }
        Ok(outcome)
    }

    async fn create(&self, new: &New<'_>) -> Result<RemoteRef> {
        if new.message.is_empty() {
            return Err(Error::invalid("The message is empty"));
        }
        let before = format!(
            "<m:CreateItem MessageDisposition=\"SaveOnly\"><m:SavedItemFolderId>{}</m:SavedItemFolderId>\
             <m:Items><t:Message><t:MimeContent>",
            folders::by_id(new.mailbox)
        );
        let after = format!(
            "</t:MimeContent>{}</t:Message></m:Items></m:CreateItem>",
            properties(new.flags, new.received_at)
        );
        let call = |_: &crate::soap::Soap| {
            Call::new("CreateItem", before.clone())
                .with_message(new.message, after.clone())
                .once()
        };
        let mut answer = self.soap.call(Self::LANE, call).await?;
        let message = answer.only().await?;
        let r = new_id(message)
            .ok_or_else(|| Error::protocol("The server did not say where the message is"))?;
        let key = message
            .descendant("ItemId")
            .and_then(|id| id.attribute("ChangeKey"));
        if let (RemoteRef::Id(id), Some(key)) = (&r, key) {
            self.created.remember(id.clone(), key.to_owned());
        }
        Ok(r)
    }

    /// The message with this Message-ID in a folder.
    async fn find_message(&self, folder: &str, message_id: &str) -> Result<Option<RemoteRef>> {
        let bare = message_id.trim().trim_matches(['<', '>']);
        if bare.is_empty() {
            return Ok(None);
        }
        let body = format!(
            "<m:FindItem Traversal=\"Shallow\">{}\
             <m:IndexedPageItemView MaxEntriesReturned=\"1\" Offset=\"0\" BasePoint=\"Beginning\"/>\
             <m:Restriction>{}</m:Restriction>\
             <m:ParentFolderIds>{}</m:ParentFolderIds></m:FindItem>",
            items::BARE,
            has_message_id(&format!("<{bare}>")),
            folders::by_id(folder)
        );
        let mut answer = self
            .soap
            .call(Self::LANE, |_| Call::new("FindItem", body.clone()))
            .await?;
        let message = answer.only().await?;
        let mut found = message
            .descendant("Items")
            .into_iter()
            .flat_map(|items| items.children());
        Ok(found.find_map(items::id).map(RemoteRef::Id))
    }
}

/// What goes with the content, in the order of the schema.
fn properties(flags: Flags, received_at: Option<Timestamp>) -> String {
    let mut all = String::new();
    let seen = flags.contains(Flags::SEEN);
    let read = if seen { READ } else { 0 };
    let unsent = if flags.contains(Flags::DRAFT) {
        UNSENT
    } else {
        0
    };
    all += &items::property(tag::MESSAGE_FLAGS, "Integer", &(read | unsent).to_string());
    if let Some(time) = received_at {
        all += &items::property(tag::DELIVERED, "SystemTime", &time::format(time));
    }
    if flags.contains(Flags::FLAGGED) {
        all += "<t:Flag><t:FlagStatus>Flagged</t:FlagStatus></t:Flag>";
    }
    all + &format!("<t:IsRead>{seen}</t:IsRead>")
}
