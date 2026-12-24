//! Moving and copying.

use super::delete::received;
use super::{Apply, Fate, Tally, ids};
use crate::folders;
use crate::items::{self, extended, tag};
use crate::soap::Call;
use crate::time;
use crate::xml::{Element, escape};
use pr_types::{OpOutcome, RemoteRef, Result};
use std::collections::{HashMap, HashSet};

/// Messages looked for in one request.
const TESTS: usize = 50;

/// The id of an item after it was moved or created.
pub(super) fn new_id(message: Element<'_>) -> Option<RemoteRef> {
    let item = message.child("Items")?.children().next()?;
    items::id(item).map(RemoteRef::Id)
}

impl Apply<'_> {
    pub(super) async fn move_to(
        &self,
        refs: &[RemoteRef],
        from: &str,
        to: &str,
    ) -> Result<OpOutcome> {
        let ids = ids(refs)?;
        if from == to {
            return Ok(OpOutcome::default());
        }
        let build = |some: &[&str]| to_folder("MoveItem", some, to);
        let mut tally = Tally::default();
        for (r, fate) in refs
            .iter()
            .zip(self.each("MoveItem", &ids, build, new_id, true).await)
        {
            if let Some(new) = tally.add(r, fate) {
                tally.outcome.moved.push((r.clone(), new));
            }
        }
        tally.finish()
    }

    pub(super) async fn copy_to(
        &self,
        refs: &[RemoteRef],
        to: &str,
        retry: bool,
    ) -> Result<OpOutcome> {
        let all = ids(refs)?;
        let there = if retry {
            self.copied(&all, to).await?
        } else {
            HashSet::new()
        };
        let (refs, ids): (Vec<&RemoteRef>, Vec<&str>) = refs
            .iter()
            .zip(all)
            .filter(|(_, id)| !there.contains(*id))
            .unzip();
        let build = |some: &[&str]| to_folder("CopyItem", some, to);
        // Not repeated on a new connection: that would make two copies.
        let fates = self.each("CopyItem", &ids, build, |_| (), false).await;
        let mut tally = Tally {
            total: there.len(),
            ..Tally::default()
        };
        for (r, fate) in refs.into_iter().zip(fates) {
            tally.add(r, fate);
        }
        tally.finish()
    }

    /// Which of these have a copy in the folder. On Exchange a copy has the search key of the
    /// original. Not every server can look for that, but all can look for a Message-ID or a time.
    /// That has to be the same as well: a draft that was copied and then edited still has the
    /// search key. Where there are no search keys, it has to do alone.
    async fn copied(&self, ids: &[&str], folder: &str) -> Result<HashSet<String>> {
        let shape = format!(
            "<m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:AdditionalProperties>\
             <t:FieldURI FieldURI=\"item:DateTimeReceived\"/>\
             <t:FieldURI FieldURI=\"message:InternetMessageId\"/>{}\
             </t:AdditionalProperties></m:ItemShape>",
            items::field(tag::SEARCH_KEY, "Binary")
        );
        let build = |some: &[&str]| {
            format!(
                "<m:GetItem>{shape}{}</m:GetItem>",
                items::item_ids(some.iter().copied())
            )
        };
        let read = |message: Element<'_>| mark(message.child("Items")?.children().next()?);
        // Two of them can be copies of each other.
        let mut originals: HashMap<Mark, Vec<&str>> = HashMap::new();
        let mut tests = Vec::new();
        for (id, fate) in ids
            .iter()
            .zip(self.each("GetItem", ids, build, read, true).await)
        {
            match fate {
                Fate::Done(Some(mark)) => {
                    tests.push(mark.test.clone());
                    originals.entry(mark).or_default().push(id);
                }
                Fate::Failed(e) => return Err(e),
                _ => {}
            }
        }
        tests.sort_unstable();
        tests.dedup();
        let mut found = HashSet::new();
        for some in tests.chunks(TESTS) {
            let some = some.concat();
            let mut offset = 0;
            loop {
                let body = format!(
                    "<m:FindItem Traversal=\"Shallow\">{shape}<m:IndexedPageItemView \
                     MaxEntriesReturned=\"1000\" Offset=\"{offset}\" BasePoint=\"Beginning\"/>\
                     <m:Restriction><t:Or>{some}</t:Or></m:Restriction>\
                     <m:ParentFolderIds>{}</m:ParentFolderIds></m:FindItem>",
                    folders::by_id(folder)
                );
                let mut answer = self
                    .soap
                    .call(Self::LANE, |_| Call::new("FindItem", body.clone()))
                    .await?;
                let message = answer.only().await?;
                let root = message.child("RootFolder");
                let items = root.and_then(|root| root.child("Items"));
                let items: Vec<_> = items
                    .into_iter()
                    .flat_map(|items| items.children())
                    .collect();
                offset += items.len();
                // Each copy stands for one original.
                for item in &items {
                    let same = mark(*item).and_then(|mark| originals.get_mut(&mark));
                    found.extend(same.and_then(Vec::pop).map(str::to_owned));
                }
                let more = root.and_then(|root| root.attribute("IncludesLastItemInRange"))
                    == Some("false");
                if !more || items.is_empty() {
                    break;
                }
            }
        }
        Ok(found)
    }
}

/// What an item and its copies have in common.
#[derive(PartialEq, Eq, Hash)]
struct Mark {
    search_key: Option<String>,
    /// A restriction that few other items pass.
    test: String,
}

fn mark(item: Element<'_>) -> Option<Mark> {
    let search_key = extended(item, tag::SEARCH_KEY).map(|key| key.trim().to_owned());
    let id = item.child_text("InternetMessageId");
    let test = match id.filter(|id| !id.trim().is_empty()) {
        Some(id) => has_message_id(id),
        None => {
            let time = item.child_text("DateTimeReceived").and_then(time::parse)?;
            format!(
                "<t:And>{}{}</t:And>",
                received("IsGreaterThan", time.saturating_sub(1)),
                received("IsLessThan", time.saturating_add(1)),
            )
        }
    };
    Some(Mark { search_key, test })
}

/// A restriction for the message with this Message-ID, which is written with its angle brackets.
pub(super) fn has_message_id(id: &str) -> String {
    format!(
        "<t:IsEqualTo><t:FieldURI FieldURI=\"message:InternetMessageId\"/>\
         <t:FieldURIOrConstant><t:Constant Value=\"{}\"/></t:FieldURIOrConstant></t:IsEqualTo>",
        escape(id)
    )
}

/// The new ids are part of the answer unless a request says that they are not wanted. So it does
/// not say that they are: there is a server that takes `ReturnNewItemIds` for the opposite.
fn to_folder(operation: &str, some: &[&str], to: &str) -> String {
    format!(
        "<m:{operation}><m:ToFolderId>{}</m:ToFolderId>{}</m:{operation}>",
        folders::by_id(to),
        items::item_ids(some.iter().copied())
    )
}
