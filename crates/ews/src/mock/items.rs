//! Operations on items.

use super::ids::Id;
use super::render::{self, Shape};
use super::reply::{Outcome, Refused, refuse};
use super::state::{Item, ItemId, New, UserId, World};
use super::xml::Node;
use super::{filter, folders, submit, time};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

const READ: u32 = 1;
const UNSENT: u32 = 8;

/// The item that `ItemId` names.
fn find(world: &World, user: UserId, node: &Node) -> Result<ItemId, Refused> {
    let missing = || {
        Refused::new(
            "ErrorItemNotFound",
            "The specified object was not found in the store.",
        )
    };
    let u = &world.users[user];
    match Id::read(node.attribute("Id").unwrap_or_default()) {
        Some(Id::Item {
            mailbox,
            folder,
            item,
        }) if mailbox == u.guid => {
            let found = u
                .items
                .get(&item)
                .filter(|item| u.folders[item.folder].number == folder);
            found.map(|item| item.number).ok_or_else(missing)
        }
        Some(Id::Item { .. }) => refuse("ErrorAccessDenied", "Access is denied."),
        Some(Id::Folder { .. }) => refuse(
            "ErrorCannotUseFolderIdForItemId",
            "This is the id of a folder.",
        ),
        Some(Id::Attachment { .. }) => refuse(
            "ErrorInvalidIdNotAnItemAttachmentId",
            "This is an attachment.",
        ),
        None => refuse("ErrorInvalidIdMalformed", "Id is malformed."),
    }
}

/// Only the ids of items, as operations that change them answer.
fn ids<'a>(world: &World, user: UserId, items: impl IntoIterator<Item = &'a ItemId>) -> String {
    let u = &world.users[user];
    let one = |item: &Item| render::item(world, u, item, &Shape::default());
    let all: String = items
        .into_iter()
        .filter_map(|item| u.items.get(item))
        .map(one)
        .collect();
    format!("<m:Items>{all}</m:Items>")
}

pub(super) fn get(world: &World, user: UserId, request: &Node) -> Vec<Outcome> {
    let shape = Shape::read(request.child("ItemShape"));
    let u = &world.users[user];
    let one = |node: &Node| {
        let item = &u.items[&find(world, user, node)?];
        if let Some(code) = &item.damage {
            return refuse(
                code,
                "Content conversion: something is wrong with this item.",
            );
        }
        Ok(format!(
            "<m:Items>{}</m:Items>",
            render::item(world, u, item, &shape)
        ))
    };
    request.list("ItemIds").map(one).collect()
}

/// These would come back empty, and a client that asks for them does not know that.
pub(super) fn check_list_shape(request: &Node) -> Result<(), Refused> {
    const MISSING: &str = "item:MimeContent item:Body item:Attachments message:ToRecipients \
        message:CcRecipients message:BccRecipients message:ReplyTo";
    let shape = request.child("ItemShape");
    let fields = shape
        .into_iter()
        .flat_map(|shape| shape.list("AdditionalProperties"));
    let mut names = fields.filter_map(|field| field.attribute("FieldURI"));
    if names.any(|name| MISSING.split_whitespace().any(|m| m == name)) {
        return refuse(
            "ErrorInvalidPropertyRequest",
            "This property can only be asked for with GetItem.",
        );
    }
    Ok(())
}

pub(super) fn list(world: &World, user: UserId, request: &Node) -> Vec<Outcome> {
    let shape = Shape::read(request.child("ItemShape")).for_lists();
    let one = |node: &Node| {
        check_list_shape(request)?;
        let folder = folders::find(world, user, node)?;
        let u = &world.users[user];
        let conditions = request
            .child("Restriction")
            .map_or(&[][..], |r| &r.children);
        let query = match request.child("QueryString") {
            Some(_) if !conditions.is_empty() => {
                return refuse(
                    "ErrorInvalidArgument",
                    "A restriction and a query string exclude each other.",
                );
            }
            Some(_) if world.quirks.no_index => {
                return refuse(
                    "ErrorContentIndexingNotEnabled",
                    "The mailbox has no index.",
                );
            }
            Some(query) => Some(filter::Query::read(&query.text)?),
            None => None,
        };
        let mut all = Vec::new();
        for (_, item) in u.folders[folder].index.iter().rev() {
            let item = &u.items[item];
            if filter::restriction(item, conditions)?
                && query
                    .as_ref()
                    .map_or(Ok(true), |q| q.matches(item, world.quirks.hours_ahead))?
            {
                all.push(item);
            }
        }
        match request
            .child("SortOrder")
            .and_then(|order| order.children.first())
        {
            Some(order)
                if order
                    .child("FieldURI")
                    .and_then(|f| f.attribute("FieldURI"))
                    == Some("item:DateTimeReceived") =>
            {
                if order.attribute("Order") == Some("Ascending") {
                    all.reverse();
                }
            }
            Some(_) => {
                return refuse(
                    "ErrorUnsupportedPathForSortGroup",
                    "This property cannot be sorted by.",
                );
            }
            // In the order in which they came into the folder.
            None => all.sort_by_key(|item| item.number),
        }
        let (from, to) = folders::page(
            request.child("IndexedPageItemView"),
            all.len(),
            world.quirks.list_page,
        );
        let items: String = all[from..to]
            .iter()
            .map(|item| render::item(world, u, item, &shape))
            .collect();
        Ok(format!(
            "<m:RootFolder IndexedPagingOffset=\"{to}\" TotalItemsInView=\"{}\" IncludesLastItemInRange=\"{}\">\
             <t:Items>{items}</t:Items></m:RootFolder>",
            all.len(),
            to == all.len(),
        ))
    };
    request.list("ParentFolderIds").map(one).collect()
}

pub(super) fn create(world: &mut World, user: UserId, request: &Node) -> Vec<Outcome> {
    let disposition = request.attribute("MessageDisposition");
    let mut one = |node: &Node| {
        if node.local() == "SuppressReadReceipt" {
            let missing = || Refused::new("ErrorInvalidRequest", "The item is missing.");
            let item = find(
                world,
                user,
                node.child("ReferenceItemId").ok_or_else(missing)?,
            )?;
            let item = world.users[user].items.get_mut(&item).ok_or_else(missing)?;
            if !item.curious {
                return refuse(
                    "ErrorReadReceiptNotPending",
                    "Nobody has asked for a receipt.",
                );
            }
            item.curious = false;
            return Ok("<m:Items/>".to_owned());
        }
        let folder = request.child("SavedItemFolderId");
        let folder = folder
            .map(|node| folders::target(world, user, Some(node)))
            .transpose()?;
        let content = node
            .child("MimeContent")
            .map(|mime| mime.text.replace(['\r', '\n', ' '], ""));
        let Some(content) = content else {
            return refuse(
                "ErrorInvalidRequest",
                "This server creates messages from MIME only.",
            );
        };
        let raw = BASE64.decode(content).map_err(|_| {
            Refused::new(
                "ErrorMimeContentInvalidBase64String",
                "The MIME content is not valid base64.",
            )
        })?;
        if raw.is_empty() {
            return refuse("ErrorMimeContentInvalid", "The MIME content is empty.");
        }
        if world.users[user].full {
            return refuse("ErrorQuotaExceeded", "The mailbox is full.");
        }
        match disposition {
            Some("SaveOnly") => {
                let item = store(world, user, folder, node, raw.into())?;
                Ok(ids(world, user, &[item]))
            }
            Some(sending) => {
                submit::send(
                    world,
                    user,
                    raw.into(),
                    (sending == "SendAndSaveCopy").then_some(folder),
                )?;
                Ok("<m:Items/>".to_owned())
            }
            None => refuse(
                "ErrorMessageDispositionRequired",
                "MessageDisposition is required for messages.",
            ),
        }
    };
    request.list("Items").map(&mut one).collect()
}

/// The value of an extended property in a request, by its number.
fn extended(node: &Node, wanted: u16) -> Option<&str> {
    let all = node
        .children
        .iter()
        .filter(|child| child.local() == "ExtendedProperty");
    all.filter(|p| p.child("ExtendedFieldURI").and_then(render::tag) == Some(wanted))
        .find_map(|p| p.value("Value"))
}

fn store(
    world: &mut World,
    user: UserId,
    folder: Option<usize>,
    node: &Node,
    raw: bytes::Bytes,
) -> Result<ItemId, Refused> {
    let flags: Option<u32> = extended(node, 0x0e07).and_then(|flags| flags.parse().ok());
    let draft = flags.is_none_or(|flags| flags & UNSENT != 0);
    let read = match node.value("IsRead") {
        Some(read) => matches!(read, "true" | "1"),
        None => flags.is_none_or(|flags| flags & READ != 0),
    };
    let received = extended(node, 0x0e06)
        .and_then(time::parse)
        .unwrap_or_else(|| world.now());
    let drafts = || Refused::new("ErrorFolderNotFound", "There is no folder for drafts.");
    let folder = folder
        .or(world.users[user].folder("drafts"))
        .ok_or_else(drafts)?;
    let item = world.add_item(
        user,
        folder,
        New {
            raw,
            received,
            read,
            draft,
            own: draft,
        },
    );
    let flag = node
        .child("Flag")
        .and_then(|flag| flag.value("FlagStatus"))
        .unwrap_or("NotFlagged")
        .to_owned();
    let categories: Vec<String> = node
        .list("Categories")
        .map(|name| name.text.clone())
        .collect();
    if let Some(item) = world.users[user].items.get_mut(&item) {
        (item.flag, item.categories) = (flag, categories);
    }
    Ok(item)
}

/// Looks at the version that a change is based on.
fn check_version(
    world: &World,
    item: &Item,
    node: &Node,
    resolution: Option<&str>,
) -> Result<(), Refused> {
    let key = node.attribute("ChangeKey");
    let current = super::ids::change_key(item.version.max(item.read_version));
    let always = resolution == Some("AlwaysOverwrite");
    match key {
        None if !always || world.quirks.needs_change_key => refuse(
            "ErrorChangeKeyRequiredForWriteOperations",
            "The change key is required for this operation.",
        ),
        Some(key) if !always && key != current => refuse(
            "ErrorIrresolvableConflict",
            "The send or update operation could not be performed because the change key passed in the request \
             does not match the current change key for the item.",
        ),
        _ => Ok(()),
    }
}

/// One property to write or to remove.
enum Change {
    Read(bool),
    Flag(String),
    Categories(Vec<String>),
    Property(u16, Option<String>),
}

fn changes(updates: &Node) -> Result<Vec<Change>, Refused> {
    let mut all = Vec::new();
    for update in &updates.children {
        let (Some(path), content) = (update.children.first(), update.children.get(1)) else {
            return refuse("ErrorInvalidRequest", "The property is missing.");
        };
        if let Some(content) = content
            && content.children.len() != 1
        {
            return refuse(
                "ErrorIncorrectUpdatePropertyCount",
                "A change sets exactly one property.",
            );
        }
        let mismatch = || {
            Refused::new(
                "ErrorUpdatePropertyMismatch",
                "The property is not the one that the path names.",
            )
        };
        // What is given, which has to be this property.
        let value = |name: &str| {
            content
                .map(|c| c.child(name).ok_or_else(mismatch))
                .transpose()
        };
        if let Some(tag) = render::tag(path) {
            if matches!(tag, 0x0e07 | 0x0e06 | 0x007d | 0x300b) {
                return refuse(
                    "ErrorInvalidPropertySet",
                    "This property cannot be changed.",
                );
            }
            let value = value("ExtendedProperty")?;
            if value.is_some_and(|v| {
                v.child("ExtendedFieldURI").map(|f| &f.attributes) != Some(&path.attributes)
            }) {
                return Err(mismatch());
            }
            all.push(Change::Property(
                tag,
                value.and_then(|v| v.value("Value")).map(str::to_owned),
            ));
            continue;
        }
        all.push(match path.attribute("FieldURI") {
            Some("message:IsRead") => match value("IsRead")? {
                Some(read) => Change::Read(matches!(read.text.trim(), "true" | "1")),
                None => {
                    return refuse(
                        "ErrorInvalidPropertyDelete",
                        "This property cannot be deleted.",
                    );
                }
            },
            Some("item:Flag") => {
                let flag = value("Flag")?;
                Change::Flag(
                    flag.and_then(|f| f.value("FlagStatus"))
                        .unwrap_or("NotFlagged")
                        .to_owned(),
                )
            }
            Some("item:Categories") => {
                let names = value("Categories")?;
                Change::Categories(
                    names
                        .into_iter()
                        .flat_map(|n| &n.children)
                        .map(|n| n.text.clone())
                        .collect(),
                )
            }
            _ => {
                return refuse(
                    "ErrorInvalidPropertySet",
                    "This property cannot be changed.",
                );
            }
        });
    }
    Ok(all)
}

pub(super) fn update(world: &mut World, user: UserId, request: &Node) -> Vec<Outcome> {
    let resolution = request.attribute("ConflictResolution");
    let quietly = matches!(
        request.attribute("SuppressReadReceipts"),
        Some("true" | "1")
    );
    let mut one = |change: &Node| {
        let (Some(id), Some(updates)) = (change.child("ItemId"), change.child("Updates")) else {
            return refuse("ErrorInvalidRequest", "The item is missing.");
        };
        let number = find(world, user, id)?;
        check_version(world, &world.users[user].items[&number], id, resolution)?;
        if request.attribute("MessageDisposition").is_none() {
            return refuse(
                "ErrorMessageDispositionRequired",
                "MessageDisposition is required for messages.",
            );
        }
        let all = changes(updates)?;
        let (read, other): (Vec<_>, Vec<_>) = all
            .into_iter()
            .partition(|change| matches!(change, Change::Read(_)));
        if !other.is_empty() {
            world.change(user, number, |item| {
                for change in other {
                    match change {
                        Change::Flag(status) => item.flag = status,
                        Change::Categories(names) => item.categories = names,
                        Change::Property(tag, Some(value)) => {
                            item.properties.insert(tag, value);
                        }
                        Change::Property(tag, None) => {
                            item.properties.remove(&tag);
                        }
                        Change::Read(_) => {}
                    }
                }
            });
        }
        for change in read {
            if let Change::Read(read) = change {
                world.set_read(user, number, read, quietly);
            }
        }
        Ok(ids(world, user, &[number])
            + "<m:ConflictResults><t:Count>0</t:Count></m:ConflictResults>")
    };
    request.list("ItemChanges").map(&mut one).collect()
}

/// Moves or copies.
pub(super) fn relocate(world: &mut World, user: UserId, request: &Node) -> Vec<Outcome> {
    let copy = request.local() == "CopyItem";
    let tell = request
        .value("ReturnNewItemIds")
        .is_none_or(|tell| matches!(tell, "true" | "1"));
    let mut one = |node: &Node| {
        let to = folders::target(world, user, request.child("ToFolderId")).map_err(|refused| {
            Refused {
                code: refused
                    .code
                    .replace("ErrorFolderNotFound", "ErrorToFolderNotFound"),
                ..refused
            }
        })?;
        let item = find(world, user, node)?;
        if copy && world.users[user].full {
            return refuse("ErrorQuotaExceeded", "The mailbox is full.");
        }
        let new = if copy {
            world.copy_item(user, item, to)
        } else {
            world.move_item(user, item, to)
        };
        let missing = || Refused::new("ErrorMoveCopyFailed", "The operation failed.");
        let new = new.ok_or_else(missing)?;
        Ok(if tell {
            ids(world, user, &[new])
        } else {
            "<m:Items/>".to_owned()
        })
    };
    request.list("ItemIds").map(&mut one).collect()
}

pub(super) fn delete(world: &mut World, user: UserId, request: &Node) -> Vec<Outcome> {
    let quietly = matches!(
        request.attribute("SuppressReadReceipts"),
        Some("true" | "1")
    );
    let to_bin = request.attribute("DeleteType") == Some("MoveToDeletedItems");
    let mut one = |node: &Node| {
        let item = find(world, user, node)?;
        let class = &world.users[user].items[&item].class;
        if render::element_of(class) == "Task"
            && request.attribute("AffectedTaskOccurrences").is_none()
        {
            return refuse(
                "ErrorAffectedTaskOccurrencesRequired",
                "AffectedTaskOccurrences is required for tasks.",
            );
        }
        if render::element_of(class).starts_with("Meeting")
            && request.attribute("SendMeetingCancellations").is_none()
        {
            return refuse(
                "ErrorSendMeetingCancellationsRequired",
                "SendMeetingCancellations is required for these.",
            );
        }
        let bin = world.users[user].folder("deleteditems").filter(|_| to_bin);
        match bin {
            Some(bin) => {
                world.move_item(user, item, bin);
            }
            None => {
                world.delete_item(user, item, quietly);
            }
        }
        Ok(String::new())
    };
    request.list("ItemIds").map(&mut one).collect()
}

pub(super) fn attachments(world: &World, user: UserId, request: &Node) -> Vec<Outcome> {
    let mime = request
        .child("AttachmentShape")
        .and_then(|shape| shape.value("IncludeMimeContent"));
    let mime = matches!(mime, Some("true" | "1"));
    let u = &world.users[user];
    let one = |node: &Node| {
        let missing = || Refused::new("ErrorInvalidAttachmentId", "The attachment does not exist.");
        let (item, index) = match Id::read(node.attribute("Id").unwrap_or_default()) {
            Some(Id::Attachment {
                mailbox,
                folder,
                item,
                index,
            }) if mailbox == u.guid => {
                let item = u
                    .items
                    .get(&item)
                    .filter(|item| u.folders[item.folder].number == folder);
                (item.ok_or_else(missing)?, index)
            }
            Some(_) => return Err(missing()),
            None => return refuse("ErrorInvalidIdMalformed", "Id is malformed."),
        };
        let attachment = item.message.attachments.get(index).ok_or_else(missing)?;
        let content = render::attachment(
            u,
            item,
            index,
            attachment,
            Some(mime),
            world.quirks.nothing_is_inline,
        );
        Ok(format!("<m:Attachments>{content}</m:Attachments>"))
    };
    request.list("AttachmentIds").map(one).collect()
}
