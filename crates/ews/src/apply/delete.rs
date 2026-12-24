//! Deleting for good. The items stay in the store of "recoverable items" for as long as the
//! administrator has set; nothing we could do about that.

use super::{Apply, Fate, Tally, ids};
use crate::folders;
use crate::items::{self, LISTING, Listed};
use crate::soap::Call;
use crate::time;
use pr_types::{Error, OpOutcome, RemoteRef, Result, Timestamp};
use std::collections::HashSet;

/// Items listed at a time while emptying a folder.
const PAGE: usize = 500;

impl Apply<'_> {
    pub(super) async fn delete(&self, refs: &[RemoteRef]) -> Result<OpOutcome> {
        let ids = ids(refs)?;
        let mut tally = Tally::default();
        for (r, fate) in refs.iter().zip(self.delete_items(&ids).await) {
            tally.add(r, fate);
        }
        tally.finish()
    }

    /// Without letting senders know that their messages were deleted before anybody read them.
    pub(super) async fn delete_items(&self, ids: &[&str]) -> Vec<Fate<()>> {
        if let Err(e) = self.keep_quiet(ids).await {
            return ids.iter().map(|_| Fate::Failed(e.clone())).collect();
        }
        let build = |some: &[&str]| {
            format!(
                "<m:DeleteItem DeleteType=\"HardDelete\" SendMeetingCancellations=\"SendToNone\" \
                 AffectedTaskOccurrences=\"SpecifiedOccurrenceOnly\"{}>{}</m:DeleteItem>",
                self.no_receipts(),
                items::item_ids(some.iter().copied())
            )
        };
        self.each("DeleteItem", ids, build, |_| (), true).await
    }

    /// Deletes the mail in a folder that was received up to then, and nothing else that may be
    /// there: contacts and appointments go into the same folder for deleted items, and here nobody
    /// has seen them.
    pub(super) async fn empty(&self, folder: &str, until: Timestamp) -> Result<OpOutcome> {
        let mut outcome = OpOutcome::default();
        // Stays where it is, because it is no mail or cannot be deleted.
        let mut left: HashSet<String> = HashSet::new();
        let mut any = false;
        loop {
            let body = format!(
                "<m:FindItem Traversal=\"Shallow\">{LISTING}\
                 <m:IndexedPageItemView MaxEntriesReturned=\"{PAGE}\" Offset=\"{}\" BasePoint=\"Beginning\"/>\
                 <m:Restriction>{}</m:Restriction>{}\
                 <m:ParentFolderIds>{}</m:ParentFolderIds></m:FindItem>",
                left.len(),
                // Its times have fractions of a second, ours are cut off.
                received("IsLessThan", until.saturating_add(1)),
                crate::find::NEWEST_FIRST,
                folders::by_id(folder)
            );
            let mut answer = self
                .soap
                .call(Self::LANE, |_| Call::new("FindItem", body.clone()))
                .await?;
            let message = answer.only().await?;
            let items: Vec<Listed> = message
                .descendant("Items")
                .into_iter()
                .flat_map(|items| items.children())
                .filter_map(Listed::read)
                .collect();
            drop(answer);
            let new: Vec<Listed> = items
                .into_iter()
                .filter(|item| !left.contains(&item.id))
                .collect();
            if new.is_empty() {
                break;
            }
            let (mail, other): (Vec<Listed>, Vec<Listed>) = new
                .into_iter()
                .partition(|item| item.is_mail && item.received.is_none_or(|time| time <= until));
            left.extend(other.into_iter().map(|item| item.id));
            let ids: Vec<&str> = mail.iter().map(|item| item.id.as_str()).collect();
            let mut trouble = None;
            for (id, fate) in ids.iter().zip(self.delete_items(&ids).await) {
                match fate {
                    Fate::Done(()) | Fate::Missing => any = true,
                    Fate::Conflict(e) | Fate::Failed(e) => {
                        left.insert((*id).to_owned());
                        if e.is_transient() {
                            trouble = Some(e.clone());
                        }
                        outcome.failed.push((RemoteRef::Id((*id).to_owned()), e));
                    }
                }
            }
            if trouble.is_some() {
                break;
            }
        }
        match outcome.failed.first() {
            Some((_, e)) if !any => Err(e.clone()),
            _ => Ok(outcome),
        }
    }
}

/// A restriction on the time of arrival.
pub(crate) fn received(comparison: &str, time: Timestamp) -> String {
    format!(
        "<t:{comparison}><t:FieldURI FieldURI=\"item:DateTimeReceived\"/><t:FieldURIOrConstant>\
         <t:Constant Value=\"{}\"/></t:FieldURIOrConstant></t:{comparison}>",
        time::format(time)
    )
}

impl Apply<'_> {
    /// Deletes an item if it is still this version. Used for the old version of a draft, which
    /// somebody may have edited elsewhere: then both stay. `false` if it is not there any more: it was
    /// deleted, or moved, which gives it another id.
    pub(super) async fn delete_version(&self, id: &str, version: Option<&str>) -> Result<bool> {
        if let Some(version) = version {
            let body = format!(
                "<m:GetItem>{}{}</m:GetItem>",
                items::BARE,
                items::item_ids([id])
            );
            let mut answer = self
                .soap
                .call(Self::LANE, |_| Call::new("GetItem", body.clone()))
                .await?;
            let reply = answer.next().await?;
            let message = match reply.map(|reply| reply.check()) {
                Some(Ok(message)) => message,
                Some(Err(refusal)) if refusal.is_missing_item() => return Ok(false),
                Some(Err(refusal)) => return Err(refusal.error()),
                None => {
                    return Err(Error::protocol(
                        "The server did not say which version this is",
                    ));
                }
            };
            let now = message
                .descendant("ItemId")
                .and_then(|id| id.attribute("ChangeKey"));
            if now != Some(version) {
                return Err(Error::conflict("The draft was changed at the same time"));
            }
        }
        match self.delete_items(&[id]).await.pop() {
            Some(Fate::Failed(e) | Fate::Conflict(e)) => Err(e),
            Some(Fate::Missing) => Ok(false),
            _ => Ok(true),
        }
    }
}
