//! `FindItem`: what is in a folder, newest first.

use crate::folders;
use crate::http::Lane;
use crate::items::{LISTING, Listed};
use crate::soap::{Call, Soap};
use pr_types::{Error, Result};

/// The most that Exchange gives out at once under its default policy.
pub(crate) const PAGE: usize = 1000;

/// A piece of the list.
#[derive(Debug, Default)]
pub(crate) struct Page {
    pub items: Vec<Listed>,
    /// Where the next page begins.
    pub next: usize,
    pub is_last: bool,
    /// How many items there are.
    pub total: Option<usize>,
}

pub(crate) const NEWEST_FIRST: &str = "<m:SortOrder><t:FieldOrder Order=\"Descending\">\
    <t:FieldURI FieldURI=\"item:DateTimeReceived\"/></t:FieldOrder></m:SortOrder>";

/// Items `offset..offset + count` of a folder.
pub(crate) async fn page(
    soap: &Soap,
    lane: Lane,
    folder: &str,
    offset: usize,
    count: usize,
) -> Result<Page> {
    let body = format!(
        "<m:FindItem Traversal=\"Shallow\">{LISTING}\
         <m:IndexedPageItemView MaxEntriesReturned=\"{count}\" Offset=\"{offset}\" BasePoint=\"Beginning\"/>\
         {NEWEST_FIRST}<m:ParentFolderIds>{}</m:ParentFolderIds></m:FindItem>",
        folders::by_id(folder)
    );
    let mut answer = soap
        .call(lane, |_| Call::new("FindItem", body.clone()))
        .await?;
    let message = answer.only().await?;
    let root = message
        .child("RootFolder")
        .ok_or_else(|| Error::protocol("The server did not say what is in the folder"))?;
    let number = |name: &str| {
        root.attribute(name)
            .and_then(|n| n.trim().parse::<usize>().ok())
    };
    let list = root
        .child("Items")
        .into_iter()
        .flat_map(|items| items.children());
    let mut found = 0;
    let items: Vec<Listed> = list
        .inspect(|_| found += 1)
        .filter_map(Listed::read)
        .collect();
    let next = offset.saturating_add(found);
    Ok(Page {
        items,
        next: number("IndexedPagingOffset")
            .filter(|n| *n > offset)
            .unwrap_or(next),
        // An empty page would otherwise come again and again.
        is_last: root.attribute("IncludesLastItemInRange") != Some("false") || found == 0,
        total: number("TotalItemsInView"),
    })
}
