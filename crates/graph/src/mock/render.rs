//! Objects as JSON.

use super::Damage;
use super::mime::{self, Taken};
use super::query::{Expand, Value as Q, property_id};
use super::state::{File, Folder, FolderId, Message, User};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use pr_types::Address;
use serde_json::{Map, Value, json};
use std::cell::OnceCell;

/// `api-reference/v1.0/resources/message.md`
pub(super) const MESSAGE: &[&str] = &[
    "id",
    "changeKey",
    "createdDateTime",
    "lastModifiedDateTime",
    "receivedDateTime",
    "sentDateTime",
    "hasAttachments",
    "internetMessageId",
    "internetMessageHeaders",
    "subject",
    "bodyPreview",
    "importance",
    "parentFolderId",
    "conversationId",
    "conversationIndex",
    "isDeliveryReceiptRequested",
    "isReadReceiptRequested",
    "isRead",
    "isDraft",
    "webLink",
    "inferenceClassification",
    "body",
    "uniqueBody",
    "sender",
    "from",
    "toRecipients",
    "ccRecipients",
    "bccRecipients",
    "replyTo",
    "flag",
    "categories",
];
pub(super) const FOLDER: &[&str] = &[
    "id",
    "displayName",
    "parentFolderId",
    "childFolderCount",
    "unreadItemCount",
    "totalItemCount",
    "isHidden",
];

/// How the client wants the text of messages.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Style {
    pub text: bool,
    pub unsafe_html: bool,
}

/// A message with what is made from its MIME form, which is read only when needed.
pub(super) struct View<'a> {
    pub m: &'a Message,
    pub user: &'a User,
    taken: OnceCell<Taken>,
}

pub(super) fn time(seconds: i64) -> String {
    crate::time::format(seconds)
}

fn recipient(a: &Address) -> Value {
    json!({"emailAddress": {"name": a.name.as_deref().unwrap_or(&a.email), "address": a.email}})
}

impl<'a> View<'a> {
    pub fn new(m: &'a Message, user: &'a User) -> Self {
        Self {
            m,
            user,
            taken: OnceCell::new(),
        }
    }

    pub fn taken(&self) -> &Taken {
        self.taken.get_or_init(|| mime::take_apart(&self.m.raw))
    }

    pub fn files(&self) -> Vec<File> {
        self.taken()
            .files
            .iter()
            .chain(&self.m.files)
            .cloned()
            .collect()
    }

    fn size(&self) -> usize {
        self.m.raw.len() + self.m.files.iter().map(|f| f.data.len()).sum::<usize>()
    }

    fn body(&self, style: Style) -> Value {
        let body = &self.taken().parsed.body;
        let (kind, content) = match (&body.html, &body.text) {
            (Some(html), _) if !style.text => ("html", html.clone()),
            (Some(html), None) => ("text", pr_mime::html_to_text(html)),
            (_, Some(text)) if style.text => ("text", text.clone()),
            (None, Some(text)) => {
                let text = text.replace('&', "&amp;").replace('<', "&lt;");
                (
                    "html",
                    format!("<html><body><div class=\"PlainText\">{text}</div></body></html>"),
                )
            }
            (None, None) | (Some(_), Some(_)) => {
                (if style.text { "text" } else { "html" }, String::new())
            }
        };
        // By default the service removes what it thinks is not safe.
        let content = if style.unsafe_html || kind == "text" {
            content
        } else {
            without_style(&content)
        };
        json!({"contentType": kind, "content": content})
    }

    fn property(&self, name: &str, style: Style) -> Value {
        let headers = || &self.taken().parsed.headers;
        let list = |l: &[Address]| Value::Array(l.iter().map(recipient).collect());
        let m = self.m;
        match name {
            "id" => json!(m.id),
            "changeKey" => json!(version(m.version)),
            "createdDateTime" => json!(time(m.received)),
            "lastModifiedDateTime" => json!(time(m.modified)),
            "receivedDateTime" => json!(time(m.received)),
            "sentDateTime" => json!(time(headers().date.unwrap_or(m.received))),
            // Pictures in the text do not count.
            "hasAttachments" => json!(self.files().iter().any(|f| !f.inline)),
            "internetMessageId" => json!(headers().message_id.as_ref().map(|id| format!("<{id}>"))),
            "internetMessageHeaders" if m.own && m.transport.is_none() => Value::Null,
            "internetMessageHeaders" => {
                let source = m.transport.as_ref().map(|t| format!("{t}\r\n"));
                let fields =
                    mime::fields(source.as_ref().map_or(&m.raw[..], String::as_bytes)).into_iter();
                Value::Array(
                    fields
                        .map(|(n, v)| json!({"name": n, "value": v.replace("\r\n", "")}))
                        .collect(),
                )
            }
            "subject" => json!(headers().subject),
            "bodyPreview" => {
                let body = &self.taken().parsed.body;
                let text = body
                    .text
                    .clone()
                    .or_else(|| body.html.as_deref().map(pr_mime::html_to_text));
                json!(
                    text.unwrap_or_default()
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .chars()
                        .take(255)
                        .collect::<String>()
                )
            }
            "importance" => json!(if m.high || headers().high_priority {
                "high"
            } else {
                "normal"
            }),
            "parentFolderId" => json!(self.user.folders[m.folder].id),
            "conversationId" => json!(m.conversation),
            "isRead" => json!(m.read),
            "isDraft" => json!(m.draft),
            "isDeliveryReceiptRequested" => Value::Null,
            "isReadReceiptRequested" => json!(!headers().disposition_notification_to.is_empty()),
            "body" => self.body(style),
            "sender" => json!(
                headers()
                    .sender
                    .as_ref()
                    .or(headers().from.first())
                    .map(recipient)
            ),
            "from" => json!(headers().from.first().map(recipient)),
            "toRecipients" => list(&headers().to),
            "ccRecipients" => list(&headers().cc),
            "bccRecipients" => list(&m.bcc),
            "replyTo" => list(&headers().reply_to),
            "flag" => json!({"flagStatus": m.flag}),
            "categories" => json!(m.categories),
            "inferenceClassification" => json!("focused"),
            _ => Value::Null,
        }
    }

    /// Only properties that exist are returned.
    fn extended(&self, id: &str) -> Option<Value> {
        let headers = || &self.taken().parsed.headers;
        let ids = |l: &[String]| {
            l.iter()
                .map(|i| format!("<{i}>"))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let some = |s: String| (!s.is_empty()).then_some(s);
        let (kind, tag) = property_id(id)?;
        let value = match tag {
            0x0E08 => self.size().to_string(),
            0x001A => self.taken().class.to_owned(),
            0x1081 => self.m.verb?.to_string(),
            0x1016 => if self.taken().parsed.body.html.is_some() {
                "3"
            } else {
                "1"
            }
            .to_owned(),
            0x0E1B => if self.files().is_empty() {
                "false"
            } else {
                "true"
            }
            .to_owned(),
            0x1039 => some(ids(&headers().references))?,
            0x1042 => some(ids(&headers().in_reply_to))?,
            0x007D => self.m.transport.clone()?,
            _ => return None,
        };
        Some(json!({"id": format!("{kind} 0x{tag:x}"), "value": value}))
    }

    pub fn json(
        &self,
        select: Option<&[String]>,
        expand: &Expand,
        style: Style,
        whole_files: bool,
    ) -> Map<String, Value> {
        let mut out = Map::new();
        out.insert(
            "@odata.etag".into(),
            json!(format!("W/\"{}\"", version(self.m.version))),
        );
        if let Some(event) = self.event(select, expand) {
            out.insert("@odata.type".into(), json!(event));
        }
        let all = || {
            MESSAGE
                .iter()
                .filter(|n| !matches!(**n, "internetMessageHeaders" | "uniqueBody"))
        };
        match select {
            Some(names) => {
                out.insert("id".into(), json!(self.m.id));
                for n in names.iter().filter(|n| *n != "id") {
                    out.insert(n.clone(), self.property(n, style));
                }
            }
            None => all().for_each(|n| {
                out.insert((*n).into(), self.property(n, style));
            }),
        }
        if !expand.properties.is_empty() {
            let list: Vec<Value> = expand
                .properties
                .iter()
                .filter_map(|id| self.extended(id))
                .collect();
            if !list.is_empty() {
                out.insert("singleValueExtendedProperties".into(), Value::Array(list));
            }
        }
        if let Some(names) = &expand.attachments {
            let files = self.files();
            let list = files
                .iter()
                .map(|f| file(f, Some(names), whole_files))
                .collect();
            out.insert("attachments".into(), Value::Array(list));
        }
        out
    }

    /// Whether this would show something that cannot be read any more.
    pub fn is_damaged(&self, select: Option<&[String]>, expand: &Expand) -> bool {
        const LIGHT: &[&str] = &[
            "id",
            "changeKey",
            "parentFolderId",
            "receivedDateTime",
            "isRead",
            "flag",
            "categories",
        ];
        let expands = !expand.properties.is_empty() || expand.attachments.is_some();
        match self.m.damage {
            None => false,
            Some(Damage::Headers) => {
                expands || select.is_some_and(|s| s.iter().any(|n| n == "internetMessageHeaders"))
            }
            Some(Damage::Everything) => {
                expands || select.is_none_or(|s| s.iter().any(|n| !LIGHT.contains(&n.as_str())))
            }
        }
    }

    /// An invitation says that it is one, but there is no need to take every message apart for it.
    fn event(&self, select: Option<&[String]>, expand: &Expand) -> Option<&'static str> {
        let only_state = select.is_some_and(|s| !s.iter().any(|n| n == "subject"))
            && expand.properties.is_empty();
        if only_state { None } else { self.taken().event }
    }

    /// For filters.
    pub fn value(&self, path: &str) -> Q {
        let m = self.m;
        match path {
            "receivedDateTime" | "createdDateTime" => Q::Time(m.received),
            "lastModifiedDateTime" => Q::Time(m.modified),
            "sentDateTime" => Q::Time(self.taken().parsed.headers.date.unwrap_or(m.received)),
            "isRead" => Q::Bool(m.read),
            "isDraft" => Q::Bool(m.draft),
            "conversationId" => Q::Text(m.conversation.clone()),
            "flag/flagStatus" => Q::Text(m.flag.to_owned()),
            "categories" => Q::List(m.categories.clone()),
            path if path.contains(' ') => match self
                .extended(path)
                .and_then(|e| e["value"].as_str().map(str::to_owned))
            {
                Some(v) if path.starts_with("Integer") => v.parse().map_or(Q::Null, Q::Number),
                Some(v) => Q::Text(v),
                None => Q::Null,
            },
            path => {
                let (first, rest) = path.split_once('/').unwrap_or((path, ""));
                let value = self.property(first, Style::default());
                match if rest.is_empty() {
                    Some(&value)
                } else {
                    value.pointer(&format!("/{rest}"))
                } {
                    Some(Value::String(s)) => Q::Text(s.clone()),
                    Some(Value::Bool(b)) => Q::Bool(*b),
                    _ => Q::Null,
                }
            }
        }
    }
}

pub(super) fn version(n: u64) -> String {
    format!("CQAAABYAAAD{}", BASE64.encode(n.to_be_bytes()))
}

fn without_style(html: &str) -> String {
    match (html.find("<style"), html.find("</style>")) {
        (Some(a), Some(b)) if a < b => format!("{}{}", &html[..a], &html[b + 8..]),
        _ => html.to_owned(),
    }
}

pub(super) fn file(f: &File, select: Option<&[String]>, whole: bool) -> Value {
    let message = f.mime == "message/rfc822";
    let link = f.mime == "message/external-body";
    let kind = match () {
        () if message => "#microsoft.graph.itemAttachment",
        () if link => "#microsoft.graph.referenceAttachment",
        () => "#microsoft.graph.fileAttachment",
    };
    let mut out = Map::new();
    out.insert("@odata.type".into(), json!(kind));
    let is_file = !message && !link;
    let mut put = |name: &str| {
        let value = match name {
            "id" => json!(f.id),
            "name" => json!(f.name),
            "contentType" if is_file => json!(f.mime),
            "contentType" => Value::Null,
            "size" => json!(f.data.len() + 200),
            "isInline" => json!(f.inline),
            "lastModifiedDateTime" => json!(time(0)),
            "contentId" if is_file => json!(f.content_id),
            _ => return,
        };
        out.insert(name.to_owned(), value);
    };
    match select {
        Some(names) if !names.iter().any(|n| n == "*") => {
            for n in names {
                put(n.rsplit('/').next().unwrap_or(n));
            }
            put("id");
        }
        _ => [
            "id",
            "name",
            "contentType",
            "size",
            "isInline",
            "lastModifiedDateTime",
            "contentId",
        ]
        .map(put)
        .into_iter()
        .for_each(drop),
    }
    let everything = select.is_none_or(|s| s.iter().any(|n| n == "*"));
    if is_file && (everything || whole) {
        out.insert("contentBytes".into(), json!(BASE64.encode(&f.data)));
    }
    Value::Object(out)
}

pub(super) fn folder(user: &User, id: FolderId, select: Option<&[String]>, class: bool) -> Value {
    let f: &Folder = &user.folders[id];
    let mut out = Map::new();
    if f.search {
        out.insert(
            "@odata.type".into(),
            json!("#microsoft.graph.mailSearchFolder"),
        );
    }
    let children = || {
        user.children(id)
            .filter(|c| !user.folders[*c].hidden)
            .count()
    };
    let unread = || {
        f.index
            .iter()
            .filter(|(_, id)| user.messages.get(id).is_some_and(|m| !m.read))
            .count()
    };
    let names = select.map_or_else(
        || FOLDER.iter().map(|n| (*n).to_owned()).collect(),
        <[String]>::to_vec,
    );
    for name in names.iter().map(String::as_str).chain(["id"]) {
        let value = match name {
            "id" => json!(f.id),
            "displayName" => json!(f.name),
            "parentFolderId" => json!(f.parent.map_or(&f.id, |p| &user.folders[p].id)),
            "childFolderCount" => json!(children()),
            "unreadItemCount" => json!(unread()),
            "totalItemCount" => json!(f.index.len() + f.others),
            "isHidden" => json!(f.hidden),
            _ => continue,
        };
        out.insert(name.to_owned(), value);
    }
    if class {
        let class = json!([{"id": "String 0x3613", "value": f.class}]);
        out.insert("singleValueExtendedProperties".into(), class);
    }
    Value::Object(out)
}
