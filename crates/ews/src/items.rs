//! Messages: what to ask for, and what the answers mean.
//!
//! # What identifies a message
//!
//! `ref` is the `ItemId`. It is the only thing the server takes back, and it changes when a message
//! is moved: the new one comes with the answer to `MoveItem`, or as a new item in the other
//! folder if somebody else moved it.
//!
//! `global_id` is what recognises the message then: PidTagSearchKey, which moves and copies keep.
//! The Message-ID would not do, because every recipient in the same mailbox and every resend has
//! the same. Drafts have none, as they change with every version and never move.
//!
//! `revision` is the change key, and only drafts have it: their content changes under the same id.
//! It changes with a category as well, and to drop the body of a received message for that would be
//! a waste.

pub(crate) mod headers;
pub(crate) mod parts;
mod shape;
#[cfg(test)]
mod tests;

pub(crate) use shape::{BARE, FULL, LISTING, MINIMAL, item_ids};

use crate::labels;
use crate::time;
use crate::xml::{Element, escape};
use parts::Kind;
use pr_types::{Flags, HeaderData, RemoteChange, RemoteFlags, RemoteMessage, RemoteRef, Timestamp};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};

/// Properties without a name in the protocol, by their MAPI number.
pub(crate) mod tag {
    pub const HEADERS: u16 = 0x007d;
    pub const DELIVERED: u16 = 0x0e06;
    pub const MESSAGE_FLAGS: u16 = 0x0e07;
    pub const NATIVE_BODY: u16 = 0x1016;
    pub const ICON: u16 = 0x1080;
    /// 102 and 103 for an answer to one and to all, 104 for a forward.
    pub const LAST_VERB: u16 = 0x1081;
    pub const LAST_VERB_TIME: u16 = 0x1082;
    pub const SEARCH_KEY: u16 = 0x300b;
}

static UNKNOWN: AtomicU64 = AtomicU64::new(0);

/// What the list of a folder says about an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Listed {
    pub id: String,
    /// `None` for the few items without such a date.
    pub received: Option<Timestamp>,
    /// Something a mail client can show.
    pub is_mail: bool,
    /// A hash of the id and the change key. The same again means the same content.
    pub version: u64,
    pub flags: RemoteFlags,
    /// Ids of labels.
    pub labels: Vec<String>,
}

impl Listed {
    /// `None` for something without an id.
    pub fn read(item: Element<'_>) -> Option<Self> {
        let id = id(item)?;
        let mut hash = DefaultHasher::new();
        id.hash(&mut hash);
        match item
            .child("ItemId")
            .and_then(|id| id.attribute("ChangeKey"))
        {
            Some(key) => key.hash(&mut hash),
            // Then it is different every time.
            None => UNKNOWN.fetch_add(1, Ordering::Relaxed).hash(&mut hash),
        }
        Some(Self {
            id,
            received: received(item),
            is_mail: is_mail(item),
            version: hash.finish(),
            flags: flags(item),
            labels: categories(item).map(labels::remote_id).collect(),
        })
    }

    /// A message of which nothing is known but that it exists.
    pub fn unknown(id: String) -> Self {
        Self {
            id,
            received: None,
            is_mail: true,
            version: UNKNOWN.fetch_add(1, Ordering::Relaxed),
            flags: RemoteFlags {
                known: Flags::empty(),
                set: Flags::empty(),
            },
            labels: Vec::new(),
        }
    }

    /// What has to be told about an item whose content is known.
    pub fn update(self, folder: &str) -> RemoteChange {
        let mut mailboxes = vec![folder.to_owned()];
        mailboxes.extend(self.labels);
        RemoteChange::Update {
            r#ref: RemoteRef::Id(self.id),
            flags: Some(self.flags),
            mailboxes: Some(mailboxes),
        }
    }
}

/// The `ItemId` of an item, or of an element that contains just one.
pub(crate) fn id(item: Element<'_>) -> Option<String> {
    let id = item.child("ItemId")?.attribute("Id")?;
    (!id.is_empty()).then(|| id.to_owned())
}

/// When an item arrived, which is what folders are sorted by.
fn received(item: Element<'_>) -> Option<Timestamp> {
    item.child_text("DateTimeReceived").and_then(time::parse)
}

/// The date to show and to file under. Items that a program has put there may have no other than
/// that of their creation. Without any it is as old as can be, where no window of dates looks.
fn dated(item: Element<'_>) -> Timestamp {
    let other = || {
        ["DateTimeCreated", "DateTimeSent"]
            .iter()
            .find_map(|name| item.child_text(name).and_then(time::parse))
    };
    received(item).or_else(other).unwrap_or(0)
}

/// Contacts, appointments, tasks and notes end up in the folder for deleted items, too.
pub(crate) fn is_mail(item: Element<'_>) -> bool {
    let kind = matches!(
        item.name(),
        "Message"
            | "Item"
            | "PostItem"
            | "MeetingMessage"
            | "MeetingRequest"
            | "MeetingResponse"
            | "MeetingCancellation"
    );
    const OTHER: [&str; 7] = [
        "ipm.appointment",
        "ipm.contact",
        "ipm.distlist",
        "ipm.task",
        "ipm.stickynote",
        "ipm.activity",
        "ipm.configuration",
    ];
    let class = item
        .child_text("ItemClass")
        .unwrap_or_default()
        .to_ascii_lowercase();
    kind && !OTHER.iter().any(|other| {
        class
            .strip_prefix(other)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    })
}

/// The value of a MAPI property.
pub(crate) fn extended<'a>(item: Element<'a>, tag: u16) -> Option<&'a str> {
    item.children()
        .filter(|child| child.name() == "ExtendedProperty")
        .find_map(|property| {
            let number = property
                .child("ExtendedFieldURI")?
                .attribute("PropertyTag")?;
            let number = number
                .trim()
                .trim_start_matches("0x")
                .trim_start_matches("0X");
            let found = u16::from_str_radix(number, 16).ok()? == tag;
            property.child_text("Value").filter(|_| found)
        })
}

/// Names a MAPI property in a request.
pub(crate) fn field(tag: u16, kind: &str) -> String {
    format!("<t:ExtendedFieldURI PropertyTag=\"0x{tag:04X}\" PropertyType=\"{kind}\"/>")
}

/// A MAPI property with its value, for an item to be created or changed.
pub(crate) fn property(tag: u16, kind: &str, value: &str) -> String {
    format!(
        "<t:ExtendedProperty>{}<t:Value>{}</t:Value></t:ExtendedProperty>",
        field(tag, kind),
        escape(value)
    )
}

/// `Categories` with these names.
pub(crate) fn write_categories<'a>(names: impl Iterator<Item = &'a str>) -> String {
    let names: String = names
        .map(|name| format!("<t:String>{}</t:String>", escape(name)))
        .collect();
    format!("<t:Categories>{names}</t:Categories>")
}

fn truth(item: Element<'_>, name: &str) -> Option<bool> {
    match item.child_text(name)?.trim() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

/// Flags, as far as the server has them.
pub(crate) fn flags(item: Element<'_>) -> RemoteFlags {
    let (mut known, mut set) = (Flags::empty(), Flags::empty());
    let mut put = |flag: Flags, value: Option<bool>| {
        if let Some(value) = value {
            known |= flag;
            set.set(flag, value);
        }
    };
    put(Flags::SEEN, truth(item, "IsRead"));
    put(Flags::DRAFT, truth(item, "IsDraft"));
    // "Complete" means that the task is done and the flag gone.
    let flagged = item
        .child("Flag")
        .and_then(|flag| flag.child_text("FlagStatus"));
    put(
        Flags::FLAGGED,
        flagged.map(|status| status.trim() == "Flagged"),
    );
    // Only the last one is kept, so an answered message that was forwarded later says nothing about
    // the answer.
    if let Some(verb) = last_verb(item) {
        put(verb, Some(true));
    }
    RemoteFlags { known, set }
}

/// "Answered" or "forwarded", whichever was later.
pub(crate) fn last_verb(item: Element<'_>) -> Option<Flags> {
    match extended(item, tag::LAST_VERB)?.trim() {
        "102" | "103" => Some(Flags::ANSWERED),
        "104" => Some(Flags::FORWARDED),
        _ => None,
    }
}

/// The names of the categories.
pub(crate) fn categories(item: Element<'_>) -> impl Iterator<Item = &str> {
    item.child("Categories")
        .into_iter()
        .flat_map(|list| list.children())
        .map(|name| name.text())
        .filter(|name| !name.is_empty())
}

/// The folder of an item and its labels. `folder` is where it was found.
pub(crate) fn mailboxes(item: Element<'_>, folder: Option<&str>) -> Vec<String> {
    let parent = item
        .child("ParentFolderId")
        .and_then(|parent| parent.attribute("Id"));
    let mut list: Vec<String> = folder.or(parent).map(str::to_owned).into_iter().collect();
    for name in categories(item) {
        let label = labels::remote_id(name);
        if !list.contains(&label) {
            list.push(label);
        }
    }
    list
}

/// A complete message, from an answer to a request for [`FULL`]. `None` if it is not mail.
pub(crate) fn convert(item: Element<'_>, folder: Option<&str>) -> Option<RemoteMessage> {
    let id = id(item)?;
    if !is_mail(item) {
        return None;
    }
    let raw = headers::original(item);
    let kind = Kind::of(item, raw.as_deref());
    let size = item
        .child_text("Size")
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    let flags = flags(item);
    let is_draft = flags.set.contains(Flags::DRAFT);
    let change_key = item
        .child("ItemId")
        .and_then(|id| id.attribute("ChangeKey"));
    let text = |value: Option<&str>| {
        value
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    Some(RemoteMessage {
        r#ref: RemoteRef::Id(id),
        global_id: text(extended(item, tag::SEARCH_KEY)).filter(|_| !is_draft),
        thread_key: text(item.child("ConversationId").and_then(|c| c.attribute("Id"))),
        mailboxes: mailboxes(item, folder),
        flags,
        revision: text(change_key).filter(|_| is_draft),
        received_at: dated(item),
        size,
        parts: parts::list(item, kind, size),
        headers: match raw {
            Some(raw) => HeaderData::Raw(headers::lines(&raw, item, kind)),
            None => HeaderData::Parsed(Box::new(headers::from_properties(item, kind))),
        },
        preview: text(item.child_text("Preview")).filter(|_| !kind.is_encrypted()),
        content: None,
    })
}
