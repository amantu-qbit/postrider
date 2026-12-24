//! Taking a message apart the way Exchange does: into properties, one text, and a list of
//! attachments.

use super::time::Millis;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use md5::{Digest, Md5};
use pr_mime::{Parsed, Protection, parse_message, part_bytes};
use pr_types::{Address, MessageHeaders, PartRole, RemotePart};

pub(super) struct Attachment {
    pub name: String,
    pub mime: String,
    pub content_id: Option<String>,
    pub inline: bool,
    /// Another message, not a file.
    pub is_item: bool,
    pub data: Bytes,
}

pub(super) struct Message {
    pub headers: MessageHeaders,
    pub class: &'static str,
    pub text: Option<String>,
    pub html: Option<String>,
    pub attachments: Vec<Attachment>,
    pub conversation: String,
    /// The header lines as they arrived.
    pub lines: String,
    pub sent: Option<Millis>,
}

impl Message {
    pub fn read(raw: &Bytes) -> Self {
        let Parsed {
            headers,
            parts,
            body,
            protection,
            ..
        } = parse_message(raw);
        let method = parts
            .iter()
            .find(|p| p.role == PartRole::Calendar)
            .and(body.calendar.as_deref());
        let method = method.and_then(|c| c.lines().find_map(|l| l.trim().strip_prefix("METHOD:")));
        let whole = |name: &str, mime: &str, data: Bytes| {
            vec![Attachment {
                name: name.to_owned(),
                mime: mime.to_owned(),
                content_id: None,
                inline: false,
                is_item: false,
                data,
            }]
        };
        let (class, attachments) = match (&protection, method) {
            // Everything signed becomes one attachment, so that the signature stays good.
            (Some(Protection::Signed { .. }), _)
                if headers.content_type.as_deref() == Some("multipart/signed") =>
            {
                let inner = Bytes::copy_from_slice(after_header(raw));
                (
                    "IPM.Note.SMIME.MultipartSigned",
                    whole("smime.p7m", "multipart/signed", inner),
                )
            }
            (Some(Protection::Smime { data, .. }), _) => {
                let data = part_bytes(raw, data).unwrap_or_default().into();
                (
                    "IPM.Note.SMIME",
                    whole("smime.p7m", "application/pkcs7-mime", data),
                )
            }
            (_, Some("REQUEST")) => ("IPM.Schedule.Meeting.Request", files(raw, &parts)),
            (_, Some("CANCEL")) => ("IPM.Schedule.Meeting.Canceled", files(raw, &parts)),
            (_, Some("REPLY")) => ("IPM.Schedule.Meeting.Resp.Pos", files(raw, &parts)),
            _ => ("IPM.Note", files(raw, &parts)),
        };
        let first = headers
            .references
            .first()
            .or(headers.in_reply_to.first())
            .or(headers.message_id.as_ref());
        let thread = Md5::digest(first.map_or("none", String::as_str));
        let lines = String::from_utf8_lossy(&raw[..raw.len() - after_header(raw).len()]);
        Self {
            class,
            attachments,
            conversation: BASE64.encode([&[0, 4, 0x24][..], &thread, &[0; 5]].concat()),
            lines: lines.into_owned(),
            sent: headers.date.map(|seconds| seconds * 1000),
            text: body.text,
            html: body.html,
            headers,
        }
    }

    /// The text without formatting.
    pub fn as_text(&self) -> String {
        match (&self.text, &self.html) {
            (Some(text), _) => text.clone(),
            (None, Some(html)) => pr_mime::html_to_text(html),
            (None, None) => String::new(),
        }
    }

    pub fn as_html(&self) -> String {
        match (&self.html, &self.text) {
            (Some(html), _) => html.clone(),
            (None, Some(text)) => {
                format!("<html><body>{}</body></html>", pr_mime::text_to_html(text))
            }
            (None, None) => String::new(),
        }
    }

    pub fn has_files(&self) -> bool {
        self.attachments.iter().any(|a| !a.inline)
    }
}

fn files(raw: &[u8], parts: &[RemotePart]) -> Vec<Attachment> {
    let shown = |p: &&RemotePart| !matches!(p.role, PartRole::Body | PartRole::Calendar);
    let attachment = |p: &RemotePart| {
        let is_item = p.mime == "message/rfc822";
        let data: Bytes = part_bytes(raw, &p.id).unwrap_or_default().into();
        // An attached message is shown with its subject.
        let name = if is_item {
            pr_mime::parse_headers(&data).subject
        } else {
            p.name.clone().unwrap_or_else(|| "attachment".into())
        };
        Attachment {
            name,
            mime: p.mime.clone(),
            content_id: p.content_id.clone(),
            inline: p.role == PartRole::Inline,
            is_item,
            data,
        }
    };
    parts.iter().filter(shown).map(attachment).collect()
}

/// Everything after the first empty line.
fn after_header(raw: &[u8]) -> &[u8] {
    if let Some(body) = raw.strip_prefix(b"\r\n") {
        return body;
    }
    memchr::memmem::find(raw, b"\r\n\r\n")
        .and_then(|at| raw.get(at + 4..))
        .unwrap_or_default()
}

/// The header with its lines unfolded: names and values.
fn fields(raw: &[u8]) -> Vec<(String, String)> {
    let header = String::from_utf8_lossy(&raw[..raw.len() - after_header(raw).len()]).into_owned();
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in header.split("\r\n").filter(|line| !line.is_empty()) {
        if line.starts_with([' ', '\t'])
            && let Some((_, value)) = fields.last_mut()
        {
            value.push_str("\r\n");
            value.push_str(line);
        } else if let Some((name, value)) = line.split_once(':') {
            fields.push((name.to_owned(), value.to_owned()));
        }
    }
    fields
}

/// The message without the fields with these names, and with more lines at the end of its header.
fn with_fields(raw: &[u8], without: &[&str], more: &str) -> Bytes {
    let mut out = String::new();
    for (name, value) in fields(raw) {
        if !without
            .iter()
            .any(|w| name.trim_end().eq_ignore_ascii_case(w))
        {
            out += &format!("{name}:{value}\r\n");
        }
    }
    [out.as_bytes(), more.as_bytes(), b"\r\n", after_header(raw)]
        .concat()
        .into()
}

/// What the recipients get. Nobody learns who was in Bcc.
pub(super) fn outgoing(raw: &[u8]) -> Bytes {
    with_fields(raw, &["Bcc"], "")
}

/// The message as from another address of the same user, which Exchange replaces by the main one.
pub(super) fn sent_from(raw: &[u8], address: &Address) -> Bytes {
    let from = match &address.name {
        Some(name) => format!(
            "From: \"{}\" <{}>\r\n",
            name.replace(['"', '\\', '\r', '\n'], ""),
            address.email
        ),
        None => format!("From: {}\r\n", address.email),
    };
    with_fields(raw, &["From"], &from)
}
