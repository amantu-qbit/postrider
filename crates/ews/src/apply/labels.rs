//! Labels. An item has a list of categories that can only be written as a whole, so it has to be
//! read first, and it must not have changed when it is written.

use super::flags::{ROUNDS, change};
use super::{Apply, Fate, Tally, ids};
use crate::folders;
use crate::items;
use crate::labels as names;
use crate::soap::{Call, Trouble};
use crate::xml::escape;
use pr_types::{Error, OpOutcome, RemoteRef, Result};

const CATEGORIES: &str = "<m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>\
    <t:FieldURI FieldURI=\"item:Categories\"/></t:AdditionalProperties></m:ItemShape>";

/// Where one item stands.
struct Item<'a> {
    r: &'a RemoteRef,
    id: &'a str,
    fate: Option<Fate<()>>,
}

fn categories(ids: &[String]) -> Result<Vec<&str>> {
    let name = |id: &String| -> Result<_> {
        names::name(id)
            .map(str::to_owned)
            .ok_or_else(|| Error::invalid("This is not a label"))
    };
    ids.iter().map(name).collect::<Result<Vec<_>>>()?;
    Ok(ids.iter().filter_map(|id| names::name(id)).collect())
}

impl Apply<'_> {
    pub(super) async fn set_labels(
        &self,
        refs: &[RemoteRef],
        add: &[String],
        remove: &[String],
    ) -> Result<OpOutcome> {
        let (add, remove) = (categories(add)?, categories(remove)?);
        let ids = ids(refs)?;
        let mut items: Vec<Item<'_>> = refs
            .iter()
            .zip(ids)
            .map(|(r, id)| Item { r, id, fate: None })
            .collect();
        for _ in 0..ROUNDS {
            let mut open: Vec<&mut Item<'_>> = items
                .iter_mut()
                .filter(|item| matches!(item.fate, None | Some(Fate::Conflict(_))))
                .collect();
            if open.is_empty() {
                break;
            }
            self.round(&mut open, &add, &remove).await;
        }
        let mut tally = Tally::default();
        for item in items {
            tally.add(item.r, item.fate.unwrap_or(Fate::Missing));
        }
        tally.finish()
    }

    async fn round(&self, open: &mut [&mut Item<'_>], add: &[&str], remove: &[&str]) {
        let ids: Vec<&str> = open.iter().map(|item| item.id).collect();
        let build = |some: &[&str]| {
            format!(
                "<m:GetItem>{CATEGORIES}{}</m:GetItem>",
                items::item_ids(some.iter().copied())
            )
        };
        let read = |message: crate::xml::Element<'_>| {
            let item = message.child("Items")?.children().next()?;
            let key = item.child("ItemId")?.attribute("ChangeKey")?;
            let list: Vec<String> = items::categories(item).map(str::to_owned).collect();
            Some((key.to_owned(), list))
        };
        let found = self.each("GetItem", &ids, build, read, true).await;

        let mut changes: Vec<(usize, String)> = Vec::new();
        for (index, (item, fate)) in open.iter_mut().zip(found).enumerate() {
            item.fate = match fate {
                Fate::Done(Some((key, old))) => {
                    let new = change_list(&old, add, remove);
                    if new == old {
                        Some(Fate::Done(()))
                    } else {
                        changes.push((index, change(item.id, Some(&key), &update(&new))));
                        None
                    }
                }
                Fate::Done(None) => Some(Fate::Failed(Error::protocol(
                    "The server did not say which version this is",
                ))),
                Fate::Missing => Some(Fate::Missing),
                Fate::Conflict(e) | Fate::Failed(e) => Some(Fate::Failed(e)),
            };
        }
        // Here `each` goes through finished changes instead of ids.
        let finished: Vec<&str> = changes.iter().map(|(_, change)| change.as_str()).collect();
        let build = |some: &[&str]| self.update("NeverOverwrite", &some.concat());
        let fates = self
            .each("UpdateItem", &finished, build, |_| (), true)
            .await;
        for ((index, _), fate) in changes.iter().zip(fates) {
            if let Some(item) = open.get_mut(*index) {
                item.fate = Some(fate);
            }
        }
    }

    /// Forgets a label that no message has. There is nothing to delete: it is only a name.
    pub(super) async fn delete_label(&self, name: &str) -> Result<OpOutcome> {
        let list = self.folders.current(self.soap, Self::LANE).await?;
        for some in list.chunks(super::BATCH) {
            let ids: String = some.iter().map(|m| folders::by_id(&m.remote_id)).collect();
            let body = format!(
                "<m:FindItem Traversal=\"Shallow\">{}\
                 <m:IndexedPageItemView MaxEntriesReturned=\"1\" Offset=\"0\" BasePoint=\"Beginning\"/>\
                 <m:Restriction>{}</m:Restriction>\
                 <m:ParentFolderIds>{ids}</m:ParentFolderIds></m:FindItem>",
                items::BARE,
                has_category(name),
            );
            let mut answer = match self
                .soap
                .call(Self::LANE, |_| Call::new("FindItem", body.clone()))
                .await
            {
                Ok(answer) => answer,
                Err(Trouble::Fault(refusal)) if !refusal.error().is_transient() => break,
                Err(trouble) => return Err(trouble.into()),
            };
            while let Some(reply) = answer.next().await? {
                match reply.check() {
                    Ok(message) if message.descendant("ItemId").is_some() => {
                        return Err(Error::invalid("There are still messages with this label"));
                    }
                    // A server that cannot look for categories does not make the label stay.
                    // Should a message have it, it will bring it back.
                    Err(refusal) if refusal.error().is_transient() => return Err(refusal.error()),
                    _ => {}
                }
            }
        }
        self.labels.forget(name);
        Ok(OpOutcome::default())
    }
}

/// A restriction for items with this category.
pub(crate) fn has_category(name: &str) -> String {
    format!(
        "<t:IsEqualTo><t:FieldURI FieldURI=\"item:Categories\"/><t:FieldURIOrConstant>\
         <t:Constant Value=\"{}\"/></t:FieldURIOrConstant></t:IsEqualTo>",
        escape(name)
    )
}

fn change_list(old: &[String], add: &[&str], remove: &[&str]) -> Vec<String> {
    let mut new: Vec<String> = old
        .iter()
        .filter(|name| !remove.contains(&name.as_str()))
        .cloned()
        .collect();
    for name in add {
        if !new.iter().any(|old| old == name) {
            new.push((*name).to_owned());
        }
    }
    new
}

fn update(categories: &[String]) -> String {
    const FIELD: &str = "<t:FieldURI FieldURI=\"item:Categories\"/>";
    if categories.is_empty() {
        return format!("<t:DeleteItemField>{FIELD}</t:DeleteItemField>");
    }
    format!(
        "<t:SetItemField>{FIELD}<t:Message>{}</t:Message></t:SetItemField>",
        items::write_categories(categories.iter().map(String::as_str))
    )
}
