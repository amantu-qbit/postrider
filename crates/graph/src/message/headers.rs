//! Headers of a message.
//!
//! Received mail has them as they came, in `internetMessageHeaders`. Drafts and sent mail do not, so
//! there the properties have to do.

use super::parts::Kind;
use super::{IN_REPLY_TO, REFERENCES};
use crate::model::{Message, Recipient};
use bytes::Bytes;
use pr_types::{Address, MessageHeaders};

/// What `pr-mime` reads, in lower case. A message has some fifty fields, most of them about its way
/// through the servers of Microsoft.
const WANTED: &[&str] = &[
    "authentication-results",
    "autocrypt",
    "auto-submitted",
    "bcc",
    "cc",
    "content-type",
    "date",
    "delivered-to",
    "disposition-notification-to",
    "envelope-to",
    "from",
    "importance",
    "in-reply-to",
    "list-id",
    "list-post",
    "list-unsubscribe",
    "list-unsubscribe-post",
    "message-id",
    "precedence",
    "priority",
    "references",
    "reply-to",
    "return-path",
    "sender",
    "subject",
    "to",
    "x-delivered-to",
    "x-original-to",
    "x-priority",
];
/// For one message. Real ones stay below a tenth of it.
const MAX_BYTES: usize = 256 << 10;

/// The original header lines, if they are there.
pub(crate) fn raw(m: &Message, kind: Kind) -> Option<Bytes> {
    let has = |name: &str| {
        m.internet_message_headers
            .iter()
            .any(|h| h.name.eq_ignore_ascii_case(name))
    };
    // Some drafts and sent messages have a few lines of their own, but not these.
    if !has("From") || !(has("Date") || has("Message-ID")) {
        return None;
    }
    let mut out = Vec::with_capacity(2048);
    for h in &m.internet_message_headers {
        let name = h.name.trim().to_ascii_lowercase();
        let ours = name == "content-type" && kind.content_type().is_some();
        if !WANTED.contains(&name.as_str()) || ours || out.len() + h.value.len() > MAX_BYTES {
            continue;
        }
        line(&mut out, h.name.trim(), &h.value);
    }
    if let Some(value) = kind.content_type() {
        line(&mut out, "Content-Type", value);
    }
    if !has("Bcc") && !m.bcc_recipients.is_empty() {
        // A copy in Sent. Who else got it is in the properties only.
        let list: Vec<String> = addresses(&m.bcc_recipients).iter().map(written).collect();
        line(&mut out, "Bcc", &list.join(", "));
    }
    Some(out.into())
}

/// A value can contain line breaks where the line was folded. Nothing may begin a new line but us.
fn line(out: &mut Vec<u8>, name: &str, value: &str) {
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(b": ");
    for part in value.split(['\r', '\n', '\0']).filter(|p| !p.is_empty()) {
        out.extend_from_slice(part.as_bytes());
    }
    out.extend_from_slice(b"\r\n");
}

fn written(a: &Address) -> String {
    match &a.name {
        Some(name) => format!(
            "\"{}\" <{}>",
            name.replace('\\', "\\\\").replace('"', "\\\""),
            a.email
        ),
        None => a.email.clone(),
    }
}

pub(crate) fn from_properties(m: &Message, kind: Kind) -> MessageHeaders {
    let one = |r: &Option<Recipient>| r.as_ref().and_then(Recipient::address);
    let from = one(&m.from).or_else(|| one(&m.sender));
    let sender = one(&m.sender).filter(|s| from.as_ref().is_some_and(|f| f.email != s.email));
    let reply_to = addresses(&m.reply_to);
    // Exchange fills this in with the sender.
    let same = reply_to.len() == 1
        && reply_to.first().map(|a| &a.email) == from.as_ref().map(|a| &a.email);
    MessageHeaders {
        message_id: m
            .internet_message_id
            .as_deref()
            .and_then(|id| message_ids(id).into_iter().next()),
        in_reply_to: m.extended(IN_REPLY_TO).map(message_ids).unwrap_or_default(),
        references: m.extended(REFERENCES).map(message_ids).unwrap_or_default(),
        subject: m.subject.clone().unwrap_or_default(),
        sender,
        reply_to: if same { Vec::new() } else { reply_to },
        from: from.into_iter().collect(),
        to: addresses(&m.to_recipients),
        cc: addresses(&m.cc_recipients),
        bcc: addresses(&m.bcc_recipients),
        date: m.sent_date_time.as_deref().and_then(crate::time::parse),
        high_priority: m
            .importance
            .as_deref()
            .is_some_and(|i| i.eq_ignore_ascii_case("high")),
        content_type: kind
            .content_type()
            .and_then(|c| c.split(';').next())
            .map(str::to_owned),
        content_protocol: kind.protocol().map(str::to_owned),
        ..MessageHeaders::default()
    }
}

fn addresses(list: &[Recipient]) -> Vec<Address> {
    list.iter().filter_map(Recipient::address).collect()
}

/// `<a@b> <c@d>` without the brackets.
pub(crate) fn message_ids(s: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in s.split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | ',')) {
        if !id.is_empty() && !out.iter().any(|o| o == id) && out.len() < 200 {
            out.push(id.to_owned());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(json: serde_json::Value) -> Message {
        serde_json::from_str(&json.to_string()).unwrap()
    }
    fn lines(m: &Message) -> String {
        String::from_utf8(raw(m, Kind::of(m)).unwrap().to_vec()).unwrap()
    }

    #[test]
    fn original_lines_are_passed_on() {
        let m = message(
            serde_json::json!({"id": "a", "subject": "other", "internetMessageHeaders": [
                {"name": "Received", "value": "from x"},
                {"name": "From", "value": "=?utf-8?q?J=C3=B6rg?= <j@example.org>"},
                {"name": "Message-ID", "value": "<1@example.org>"},
                {"name": "X-MS-Exchange-Whatever", "value": "x"},
                {"name": "List-Id", "value": "List\r\n\t<list.example.org>"},
                {"name": "Subject", "value": "a\r\nBcc: hidden@example.org"},
            ]}),
        );
        assert_eq!(
            lines(&m),
            "From: =?utf-8?q?J=C3=B6rg?= <j@example.org>\r\nMessage-ID: <1@example.org>\r\n\
             List-Id: List\t<list.example.org>\r\nSubject: aBcc: hidden@example.org\r\n"
        );
    }

    #[test]
    fn hidden_recipients_of_sent_mail() {
        let m = message(serde_json::json!({"id": "a", "internetMessageHeaders": [
            {"name": "from", "value": "a@example.org"}, {"name": "date", "value": "x"}],
            "bccRecipients": [{"emailAddress": {"name": "O\"Neil, B", "address": "b@example.org"}},
                {"emailAddress": {"address": "c@example.org"}}]}));
        assert!(lines(&m).ends_with("Bcc: \"O\\\"Neil, B\" <b@example.org>, c@example.org\r\n"));
    }

    #[test]
    fn properties_have_to_do_without_them() {
        let m = message(
            serde_json::json!({"id": "a", "subject": "Hi", "importance": "high",
            "internetMessageHeaders": [{"name": "X-Mailer", "value": "x"}],
            "internetMessageId": "<1@example.org>", "sentDateTime": "1970-01-01T00:01:00Z",
            "from": {"emailAddress": {"name": "A", "address": "a@Example.org"}},
            "sender": {"emailAddress": {"name": "A", "address": "a@example.org"}},
            "replyTo": [{"emailAddress": {"address": "a@example.org"}}],
            "toRecipients": [{"emailAddress": {"address": "b@example.org"}}, {"emailAddress": {"name": "gone"}}],
            "singleValueExtendedProperties": [{"id": "String 0x1039", "value": "<x@y> <z@y>\r\n <x@y>"}]}),
        );
        assert!(raw(&m, Kind::of(&m)).is_none());
        let h = from_properties(&m, Kind::of(&m));
        assert_eq!(h.message_id.as_deref(), Some("1@example.org"));
        assert_eq!(h.references, ["x@y", "z@y"]);
        assert_eq!(h.from, [Address::new(Some("A"), "a@example.org")]);
        assert_eq!(
            (h.sender, h.reply_to.len(), h.to.len(), h.date),
            (None, 0, 1, Some(60))
        );
        assert!(h.high_priority);
    }
}
