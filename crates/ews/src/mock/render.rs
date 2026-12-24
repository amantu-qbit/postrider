//! Items and folders in XML, with the properties that were asked for in the order of the schema.

use super::ids::Id;
use super::message::{self, Attachment};
use super::state::{FolderId, Item, User, World, mailbox};
use super::time::{self, Millis};
use super::xml::{Node, element, escape};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use pr_types::Address;
use std::fmt::Write;

/// The properties that somebody wants.
#[derive(Debug, Default)]
pub(super) struct Shape {
    /// More than the id without being asked.
    by_default: bool,
    mime: bool,
    body: String,
    max_body: Option<usize>,
    fields: Vec<String>,
    /// Number and type.
    extended: Vec<(u16, String)>,
    /// Texts have 255 characters at most.
    cut: bool,
}

/// The number of a property in `ExtendedFieldURI`. Those with a name have none.
pub(super) fn tag(node: &Node) -> Option<u16> {
    let digits = node.attribute("PropertyTag")?;
    u16::from_str_radix(digits.get(2..)?, 16).ok()
}

impl Shape {
    pub fn read(shape: Option<&Node>) -> Self {
        let Some(shape) = shape else {
            return Self::default();
        };
        let mut wanted = Self {
            by_default: shape.value("BaseShape") != Some("IdOnly"),
            mime: matches!(shape.value("IncludeMimeContent"), Some("true" | "1")),
            body: shape.value("BodyType").unwrap_or("Best").to_owned(),
            max_body: shape.value("MaximumBodySize").and_then(|n| n.parse().ok()),
            ..Self::default()
        };
        for field in shape.list("AdditionalProperties") {
            match (field.attribute("FieldURI"), tag(field)) {
                (Some(name), _) => wanted.fields.push(name.to_owned()),
                (_, Some(tag)) => {
                    wanted.extended.push((
                        tag,
                        field
                            .attribute("PropertyType")
                            .unwrap_or_default()
                            .to_owned(),
                    ));
                }
                _ => {}
            }
        }
        wanted
    }

    /// For operations that list items. They cut off long texts.
    pub fn for_lists(self) -> Self {
        Self { cut: true, ..self }
    }

    /// Whether a property was asked for. Some of them come with every shape but the smallest.
    fn wants(&self, name: &str) -> bool {
        const DEFAULT: &str = "item:Subject item:Body item:Attachments item:HasAttachments item:Size \
            item:DateTimeReceived item:DateTimeSent message:ToRecipients message:From message:IsRead \
            message:InternetMessageId folder:DisplayName folder:TotalCount folder:ChildFolderCount folder:UnreadCount";
        self.fields.iter().any(|field| field == name)
            || self.by_default && DEFAULT.split_whitespace().any(|d| d == name)
    }

    fn extended(&self, value: impl Fn(u16) -> Option<String>) -> String {
        let all = self.extended.iter().filter_map(|(tag, kind)| {
            let mut value = value(*tag)?;
            if self.cut && kind == "String" {
                value = value.chars().take(255).collect();
            }
            Some(format!(
                "<t:ExtendedProperty><t:ExtendedFieldURI PropertyTag=\"0x{tag:x}\" PropertyType=\"{kind}\"/>\
                 <t:Value>{}</t:Value></t:ExtendedProperty>",
                escape(&value)
            ))
        });
        all.collect()
    }
}

/// The name of the element for items of this class.
pub(super) fn element_of(class: &str) -> &'static str {
    let is = |prefix: &str| class.starts_with(prefix);
    match class {
        _ if is("IPM.Schedule.Meeting.Request") => "MeetingRequest",
        _ if is("IPM.Schedule.Meeting.Canceled") => "MeetingCancellation",
        _ if is("IPM.Schedule.Meeting.Resp") => "MeetingResponse",
        _ if is("IPM.Appointment") => "CalendarItem",
        _ if is("IPM.Contact") => "Contact",
        _ if is("IPM.DistList") => "DistributionList",
        _ if is("IPM.Task") => "Task",
        _ if is("IPM.Post") => "PostItem",
        _ => "Message",
    }
}

fn people(name: &str, all: &[Address]) -> String {
    if all.is_empty() {
        return String::new();
    }
    let all: String = all
        .iter()
        .map(|a| mailbox(a.name.as_deref(), &a.email))
        .collect();
    format!("<t:{name}>{all}</t:{name}>")
}

fn date(name: &str, time: Millis) -> String {
    element(name, &time::format(time))
}

/// What a client sees of the names in To, Cc or Bcc in one line.
pub(super) fn display(all: &[Address]) -> String {
    let names: Vec<&str> = all
        .iter()
        .map(|a| a.name.as_deref().unwrap_or(&a.email))
        .collect();
    names.join("; ")
}

/// The value of a property that has only a number.
pub(super) fn extended(item: &Item, tag: u16) -> Option<String> {
    let headers = &item.message.headers;
    let from = headers.from.first();
    Some(match tag {
        0x007d if !item.own => item.message.lines.clone(),
        0x1016 => if item.message.html.is_some() {
            "3"
        } else {
            "1"
        }
        .into(),
        0x300b => BASE64.encode(item.search_key),
        0x1000 => item.message.as_text(),
        0x0037 => headers.subject.clone(),
        0x0042 => from?
            .name
            .clone()
            .unwrap_or_else(|| from.map(|a| a.email.clone()).unwrap_or_default()),
        0x5d02 => from?.email.clone(),
        0x0e04 => display(&headers.to),
        0x0e03 => display(&headers.cc),
        0x0e02 => display(&headers.bcc),
        0x1090 => match item.flag.as_str() {
            "Flagged" => "2".into(),
            "Complete" => "1".into(),
            _ => return None,
        },
        0x0e07 => {
            let bits = u32::from(item.read)
                | u32::from(item.draft) << 3
                | u32::from(item.message.has_files()) << 4;
            bits.to_string()
        }
        0x0e06 => time::format(item.received),
        other => item.properties.get(&other)?.clone(),
    })
}

pub(super) fn item(world: &World, user: &User, item: &Item, shape: &Shape) -> String {
    let (quirks, message, headers) = (&world.quirks, &item.message, &item.message.headers);
    let mut out = String::new();
    // Every property at its place, which is where the schema wants it.
    macro_rules! put {
        ($field:literal, $value:expr) => {
            if shape.wants($field) {
                out += &$value;
            }
        };
    }
    if shape.mime || shape.wants("item:MimeContent") {
        let raw = if headers.bcc.is_empty() || world.quirks.bcc_in_mime {
            item.raw.clone()
        } else {
            message::outgoing(&item.raw)
        };
        let _ = write!(
            out,
            "<t:MimeContent CharacterSet=\"UTF-8\">{}</t:MimeContent>",
            BASE64.encode(&raw)
        );
    }
    out += &user.item_ref(item);
    put!(
        "item:ParentFolderId",
        format!(
            "<t:ParentFolderId Id=\"{}\" ChangeKey=\"AQAAAA==\"/>",
            user.folder_id(item.folder)
        )
    );
    put!("item:ItemClass", element("ItemClass", &item.class));
    put!("item:Subject", element("Subject", &headers.subject));
    put!("item:Body", body(item, shape));
    if shape.wants("item:Attachments") && !message.attachments.is_empty() {
        let list = message.attachments.iter().enumerate();
        let list: String = list
            .map(|(at, a)| attachment(user, item, at, a, None, quirks.nothing_is_inline))
            .collect();
        let _ = write!(out, "<t:Attachments>{list}</t:Attachments>");
    }
    put!(
        "item:DateTimeReceived",
        date("DateTimeReceived", item.received)
    );
    put!(
        "item:Size",
        element("Size", &(item.raw.len() + 500).to_string())
    );
    if shape.wants("item:Categories") && !item.categories.is_empty() {
        let names: String = item
            .categories
            .iter()
            .map(|name| element("String", name))
            .collect();
        let _ = write!(out, "<t:Categories>{names}</t:Categories>");
    }
    put!(
        "item:Importance",
        element(
            "Importance",
            if headers.high_priority {
                "High"
            } else {
                "Normal"
            }
        )
    );
    if shape.wants("item:InReplyTo") && !headers.in_reply_to.is_empty() {
        out += &element("InReplyTo", &ids(&headers.in_reply_to));
    }
    put!("item:IsSubmitted", element("IsSubmitted", "false"));
    put!(
        "item:IsDraft",
        element("IsDraft", if item.draft { "true" } else { "false" })
    );
    put!(
        "item:DateTimeSent",
        date("DateTimeSent", message.sent.unwrap_or(item.received))
    );
    put!(
        "item:DateTimeCreated",
        date("DateTimeCreated", item.created)
    );
    put!(
        "item:DisplayCc",
        element("DisplayCc", &display(&headers.cc))
    );
    put!(
        "item:DisplayTo",
        element("DisplayTo", &display(&headers.to))
    );
    put!(
        "item:HasAttachments",
        element(
            "HasAttachments",
            if message.has_files() { "true" } else { "false" }
        )
    );
    let is_missing = |tag| match tag {
        0x007d => quirks.no_header_lines,
        0x300b => quirks.no_search_key,
        _ => false,
    };
    out += &shape.extended(|tag| extended(item, tag).filter(|_| !is_missing(tag)));
    put!(
        "item:ConversationId",
        format!("<t:ConversationId Id=\"{}\"/>", message.conversation)
    );
    if shape.wants("item:Flag") {
        let _ = write!(
            out,
            "<t:Flag>{}</t:Flag>",
            element("FlagStatus", &item.flag)
        );
    }
    if shape.wants("item:Preview") && !quirks.no_preview {
        let start: String = message.as_text().chars().take(255).collect();
        out += &element("Preview", &start);
    }

    let from = headers.from.first();
    if shape.wants("message:Sender") {
        out += &people(
            "Sender",
            headers
                .sender
                .as_ref()
                .or(from)
                .map(std::slice::from_ref)
                .unwrap_or_default(),
        );
    }
    put!("message:ToRecipients", people("ToRecipients", &headers.to));
    put!("message:CcRecipients", people("CcRecipients", &headers.cc));
    put!(
        "message:BccRecipients",
        people("BccRecipients", &headers.bcc)
    );
    let curious = if item.curious { "true" } else { "false" };
    put!(
        "message:IsReadReceiptRequested",
        element("IsReadReceiptRequested", curious)
    );
    put!(
        "message:From",
        people("From", from.map(std::slice::from_ref).unwrap_or_default())
    );
    if shape.wants("message:InternetMessageId")
        && let Some(id) = &headers.message_id
    {
        out += &element("InternetMessageId", &format!("<{id}>"));
    }
    put!(
        "message:IsRead",
        element("IsRead", if item.read { "true" } else { "false" })
    );
    if shape.wants("message:References") && !headers.references.is_empty() {
        out += &element("References", &ids(&headers.references));
    }
    put!("message:ReplyTo", people("ReplyTo", &headers.reply_to));
    let name = element_of(&item.class);
    format!("<t:{name}>{out}</t:{name}>")
}

fn ids(all: &[String]) -> String {
    all.iter()
        .map(|id| format!("<{id}>"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn body(item: &Item, shape: &Shape) -> String {
    let as_text = match shape.body.as_str() {
        "Text" => true,
        "HTML" => false,
        _ => item.message.html.is_none(),
    };
    let text = if as_text {
        item.message.as_text()
    } else {
        item.message.as_html()
    };
    // Zero is no limit.
    let limit = shape
        .max_body
        .filter(|limit| *limit > 0)
        .unwrap_or(usize::MAX);
    let cut = text.char_indices().nth(limit).map(|(at, _)| at);
    format!(
        "<t:Body BodyType=\"{}\" IsTruncated=\"{}\">{}</t:Body>",
        if as_text { "Text" } else { "HTML" },
        cut.is_some(),
        escape(&text[..cut.unwrap_or(text.len())])
    )
}

/// An attachment, with its content if a message asks for it with this shape.
pub(super) fn attachment(
    user: &User,
    item: &Item,
    index: usize,
    a: &Attachment,
    content: Option<bool>,
    never_inline: bool,
) -> String {
    let id = Id::Attachment {
        mailbox: user.guid,
        folder: user.folders[item.folder].number,
        item: item.number,
        index,
    };
    let mut out = format!(
        "<t:AttachmentId Id=\"{}\"/>{}",
        id.write(),
        element("Name", &a.name)
    );
    let _ = write!(out, "{}", element("ContentType", &a.mime));
    if let Some(id) = &a.content_id {
        out += &element("ContentId", id);
    }
    let inline = a.inline && !never_inline;
    let _ = write!(
        out,
        "{}{}",
        element("Size", &a.data.len().to_string()),
        element("IsInline", &inline.to_string())
    );
    match (a.is_item, content) {
        (true, None) => format!("<t:ItemAttachment>{out}</t:ItemAttachment>"),
        (true, Some(mime)) => {
            let mime = if mime {
                format!("<t:MimeContent>{}</t:MimeContent>", BASE64.encode(&a.data))
            } else {
                String::new()
            };
            format!(
                "<t:ItemAttachment>{out}<t:Message>{mime}{}</t:Message></t:ItemAttachment>",
                element("Subject", &a.name)
            )
        }
        (false, None) => format!("<t:FileAttachment>{out}</t:FileAttachment>"),
        (false, Some(_)) => {
            format!(
                "<t:FileAttachment>{out}<t:Content>{}</t:Content></t:FileAttachment>",
                BASE64.encode(&a.data)
            )
        }
    }
}

pub(super) fn folder(world: &World, user: &User, folder: FolderId, shape: &Shape) -> String {
    let f = &user.folders[folder];
    let mut out = format!(
        "<t:FolderId Id=\"{}\" ChangeKey=\"AQAAAA==\"/>",
        user.folder_id(folder)
    );
    if shape.wants("folder:ParentFolderId") {
        let _ = write!(
            out,
            "<t:ParentFolderId Id=\"{}\" ChangeKey=\"AQAAAA==\"/>",
            user.folder_id(f.parent)
        );
    }
    if shape.wants("folder:FolderClass") && !f.class.is_empty() {
        out += &element("FolderClass", &f.class);
    }
    if shape.wants("folder:DisplayName") {
        out += &element("DisplayName", &f.name);
    }
    if shape.wants("folder:TotalCount") {
        out += &element("TotalCount", &f.index.len().to_string());
    }
    if shape.wants("folder:ChildFolderCount") {
        out += &element(
            "ChildFolderCount",
            &user.children(folder).count().to_string(),
        );
    }
    let quirks = &world.quirks;
    out += &shape.extended(|tag| match tag {
        0x10f4 => Some(f.hidden.to_string()),
        0x670a if !quirks.no_folder_times => Some(time::format(f.changed)),
        0x670b if !quirks.no_folder_times => Some(f.removed.to_string()),
        _ => None,
    });
    if shape.wants("folder:DistinguishedFolderId") && !f.named.is_empty() && !quirks.no_folder_names
    {
        out += &element("DistinguishedFolderId", f.named);
    }
    if shape.wants("folder:UnreadCount") && !f.search {
        out += &element("UnreadCount", &f.unread.to_string());
    }
    let name = match f.class.as_str() {
        _ if f.search => "SearchFolder",
        "IPF.Appointment" => "CalendarFolder",
        "IPF.Contact" => "ContactsFolder",
        "IPF.Task" => "TasksFolder",
        _ => "Folder",
    };
    format!("<t:{name}>{out}</t:{name}>")
}
