//! MIME in and out. Exchange does not keep MIME but takes it apart; what comes out of that is made
//! here from the message itself.

use super::state::File;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use pr_mime::{Parsed, Protection, parse_message, part_bytes};
use pr_types::{Address, PartRole, Timestamp};
use std::fmt::Write;

/// How Exchange files a message.
pub(super) struct Taken {
    pub parsed: Parsed,
    /// `PidTagMessageClass`
    pub class: &'static str,
    /// The type of an entity that is more than a message.
    pub event: Option<&'static str>,
    pub files: Vec<File>,
}

pub(super) fn take_apart(raw: &Bytes) -> Taken {
    let parsed = parse_message(raw);
    let file = |id: &str, name: &str, mime: &str, data: Bytes| File {
        id: format!("part-{id}="),
        name: name.to_owned(),
        mime: mime.to_owned(),
        inline: false,
        content_id: None,
        data,
    };
    let method = parsed
        .parts
        .iter()
        .find(|p| p.role == PartRole::Calendar)
        .and(parsed.body.calendar.as_deref());
    let method = method.and_then(|c| c.lines().find_map(|l| l.trim().strip_prefix("METHOD:")));
    let (class, event) = match (&parsed.protection, method) {
        // The whole body becomes one attachment, which is why the raw message is needed.
        (Some(Protection::Signed { .. }), _) => {
            let body = Bytes::copy_from_slice(body(raw));
            let files = vec![file("signed", "smime.p7m", "multipart/signed", body)];
            return Taken {
                class: "IPM.Note.SMIME.MultipartSigned",
                event: None,
                files,
                parsed,
            };
        }
        (Some(Protection::Smime { data, .. }), _) => {
            let data = part_bytes(raw, data).unwrap_or_default().into();
            let files = vec![file("sealed", "smime.p7m", "application/pkcs7-mime", data)];
            return Taken {
                class: "IPM.Note.SMIME",
                event: None,
                files,
                parsed,
            };
        }
        (_, Some("REQUEST")) => (
            "IPM.Schedule.Meeting.Request",
            Some("#microsoft.graph.eventMessageRequest"),
        ),
        (_, Some("CANCEL")) => (
            "IPM.Schedule.Meeting.Canceled",
            Some("#microsoft.graph.eventMessage"),
        ),
        (_, Some("REPLY")) => (
            "IPM.Schedule.Meeting.Resp.Pos",
            Some("#microsoft.graph.eventMessageResponse"),
        ),
        _ => ("IPM.Note", None),
    };
    let shown = |p: &pr_types::RemotePart| matches!(p.role, PartRole::Body | PartRole::Calendar);
    let files = parsed.parts.iter().filter(|p| !shown(p)).map(|p| File {
        inline: p.role == PartRole::Inline,
        content_id: p.content_id.clone(),
        ..file(
            &p.id.replace('.', "-"),
            p.name.as_deref().unwrap_or("attachment"),
            &p.mime,
            part_bytes(raw, &p.id).unwrap_or_default().into(),
        )
    });
    let files = files.collect();
    Taken {
        class,
        event,
        files,
        parsed,
    }
}

/// Messages belong together by the first one they refer to.
pub(super) fn conversation(raw: &[u8]) -> String {
    let headers = pr_mime::parse_headers(raw);
    let first = headers
        .references
        .first()
        .or(headers.in_reply_to.first())
        .or(headers.message_id.as_ref());
    format!(
        "AAQk{}=",
        BASE64
            .encode(first.map_or("none", String::as_str))
            .trim_end_matches('=')
    )
}

fn header_len(raw: &[u8]) -> usize {
    if raw.starts_with(b"\r\n") {
        return 0;
    }
    raw.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(raw.len(), |at| at + 2)
}

/// Everything after the empty line.
pub(super) fn body(raw: &[u8]) -> &[u8] {
    raw.get(header_len(raw) + 2..).unwrap_or_default()
}

/// The fields of the header, each with the lines that continue it.
pub(super) fn fields(raw: &[u8]) -> Vec<(String, String)> {
    let header = String::from_utf8_lossy(&raw[..header_len(raw)]).into_owned();
    let mut out: Vec<(String, String)> = Vec::new();
    for line in header.split("\r\n").filter(|l| !l.is_empty()) {
        if line.starts_with([' ', '\t']) {
            if let Some((_, value)) = out.last_mut() {
                value.push_str("\r\n");
                value.push_str(line);
            }
        } else if let Some((name, value)) = line.split_once(':') {
            out.push((name.trim().to_owned(), value.trim_start().to_owned()));
        }
    }
    out
}

/// The message with another value for a field of its header, or without that field.
pub(super) fn with_field(raw: &[u8], name: &str, value: Option<&str>) -> Bytes {
    let mut out = String::new();
    for (n, v) in fields(raw)
        .iter()
        .filter(|(n, _)| !n.eq_ignore_ascii_case(name))
    {
        let _ = write!(out, "{n}: {v}\r\n");
    }
    if let Some(value) = value.filter(|v| !v.is_empty()) {
        let _ = write!(out, "{name}: {value}\r\n");
    }
    out.push_str("\r\n");
    [out.as_bytes(), body(raw)].concat().into()
}

/// A date as the value of a field.
pub(super) fn date(seconds: Timestamp) -> String {
    let t = jiff::Timestamp::from_second(seconds).unwrap_or_default();
    t.strftime("%a, %d %b %Y %H:%M:%S +0000").to_string()
}

/// Addresses as the value of a field.
pub(super) fn list(all: &[Address]) -> String {
    let one = |a: &Address| match a.name.as_deref().filter(|n| *n != a.email) {
        Some(name) => format!(
            "\"{}\" <{}>",
            name.replace(['"', '\\', '\r', '\n'], ""),
            a.email
        ),
        None => a.email.clone(),
    };
    all.iter().map(one).collect::<Vec<_>>().join(", ")
}

/// What the recipients get: nobody sees who was in Bcc.
pub(super) fn outgoing(raw: &[u8], files: &[File]) -> Bytes {
    let mut out = String::new();
    let mut content = String::new();
    for (name, value) in fields(raw) {
        if name.eq_ignore_ascii_case("bcc") {
            continue;
        }
        let of_body = name.to_ascii_lowercase().starts_with("content-");
        let to = if of_body && !files.is_empty() {
            &mut content
        } else {
            &mut out
        };
        let _ = write!(to, "{name}: {value}\r\n");
    }
    if files.is_empty() {
        out.push_str("\r\n");
        return [out.as_bytes(), body(raw)].concat().into();
    }
    let boundary = "=_added_by_exchange_";
    let _ = write!(
        out,
        "Content-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n--{boundary}\r\n{content}\r\n"
    );
    let mut all = [out.as_bytes(), body(raw)].concat();
    for f in files {
        let disposition = if f.inline { "inline" } else { "attachment" };
        let mut head = format!(
            "\r\n--{boundary}\r\nContent-Type: {}\r\nContent-Disposition: {disposition}; filename*=utf-8''{}\r\n\
             Content-Transfer-Encoding: base64\r\n",
            f.mime,
            encode(&f.name),
        );
        if let Some(id) = &f.content_id {
            let _ = write!(head, "Content-ID: <{id}>\r\n");
        }
        head.push_str("\r\n");
        all.extend_from_slice(head.as_bytes());
        for line in BASE64.encode(&f.data).as_bytes().chunks(76) {
            all.extend_from_slice(line);
            all.extend_from_slice(b"\r\n");
        }
    }
    all.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    all.into()
}

fn encode(name: &str) -> String {
    name.bytes().fold(String::new(), |mut out, b| {
        let _ = if b.is_ascii_alphanumeric() || b == b'.' || b == b'-' {
            write!(out, "{}", b as char)
        } else {
            write!(out, "%{b:02X}")
        };
        out
    })
}

/// A message made of properties, as `POST /me/messages` with JSON makes it. `more` are fields that
/// come from elsewhere.
pub(super) fn from_json(message: &serde_json::Value, more: &[(&str, String)]) -> Bytes {
    let text = |p: &str| {
        message
            .pointer(p)
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let people = |p: &str| list(&super::routes::addresses(&message[p]));
    let one = |p: &str| match &message[p] {
        serde_json::Value::Null => String::new(),
        one => list(&super::routes::addresses(&serde_json::json!([one]))),
    };
    let mut out = String::new();
    let known = [
        ("From", one("from")),
        (
            "Sender",
            if message["sender"] == message["from"] {
                String::new()
            } else {
                one("sender")
            },
        ),
        ("To", people("toRecipients")),
        ("Cc", people("ccRecipients")),
        ("Bcc", people("bccRecipients")),
        ("Reply-To", people("replyTo")),
        ("Subject", text("/subject")),
    ];
    for (name, value) in known.iter().chain(more) {
        if !value.is_empty() {
            let _ = write!(out, "{name}: {}\r\n", value.replace(['\r', '\n'], " "));
        }
    }
    let kind = if text("/body/contentType").eq_ignore_ascii_case("html") {
        "html"
    } else {
        "plain"
    };
    let _ = write!(
        out,
        "MIME-Version: 1.0\r\nContent-Type: text/{kind}; charset=utf-8\r\n\r\n{}\r\n",
        text("/body/content")
    );
    out.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_sees_the_hidden_recipients() {
        let raw = b"From: a@x\r\nBcc: b@x,\r\n c@x\r\nTo: d@x\r\n\r\nBcc: body\r\n";
        assert_eq!(
            &outgoing(raw, &[])[..],
            b"From: a@x\r\nTo: d@x\r\n\r\nBcc: body\r\n"
        );
    }

    #[test]
    fn fields_can_be_replaced() {
        let raw = b"To: a@x\r\nSubject: long\r\n one\r\n\r\nTo: body\r\n";
        assert_eq!(
            &with_field(raw, "to", Some("b@x"))[..],
            b"Subject: long\r\n one\r\nto: b@x\r\n\r\nTo: body\r\n"
        );
        assert_eq!(
            &with_field(raw, "Subject", None)[..],
            b"To: a@x\r\n\r\nTo: body\r\n"
        );
    }

    #[test]
    fn files_are_added() {
        let raw = b"From: a@x\r\nContent-Type: text/plain\r\n\r\nHello\r\n";
        let file = File {
            id: "1".into(),
            name: "ä b.bin".into(),
            mime: "application/octet-stream".into(),
            inline: false,
            content_id: None,
            data: Bytes::from(vec![7; 1000]),
        };
        let out = outgoing(raw, &[file]);
        let parsed = parse_message(&out);
        assert_eq!(parsed.body.text.as_deref().map(str::trim), Some("Hello"));
        let part = parsed
            .parts
            .iter()
            .find(|p| p.role == PartRole::Attachment)
            .unwrap();
        assert_eq!(part.name.as_deref(), Some("ä b.bin"));
        assert_eq!(part_bytes(&out, &part.id).unwrap(), vec![7; 1000]);
    }
}
