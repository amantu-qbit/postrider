//! Headers of a message.
//!
//! What came from outside has its header lines as they were. Drafts and copies of what was sent do
//! not, so there the properties have to do.

use super::parts::Kind;
use super::{extended, tag};
use crate::time;
use crate::xml::Element;
use bytes::Bytes;
use pr_types::{Address, MessageHeaders};

/// Most of the lines of one message that we pass on. Real ones stay far below.
const MAX_LINES: usize = 256 * 1024;
const MAX_REFERENCES: usize = 200;

/// The original header lines, if they are there.
///
/// Some drafts and sent messages have a few lines of their own, but not the important ones, and
/// these do not count.
pub(crate) fn original<'a>(item: Element<'a>) -> Option<std::borrow::Cow<'a, str>> {
    let mut lines = extended(item, tag::HEADERS)?.trim_start();
    // Written by old versions of Outlook and Exchange in front of the real ones.
    if lines.starts_with("Microsoft Mail Internet Headers Version") {
        lines = lines.split_once('\n').map_or("", |(_, rest)| rest);
    }
    // What follows an empty line belongs to the parts of the message.
    let end = ["\r\n\r\n", "\n\n"]
        .iter()
        .filter_map(|gap| lines.find(gap))
        .min();
    let lines = lines.get(
        ..end
            .unwrap_or(lines.len())
            .min(lines.floor_char_boundary(MAX_LINES)),
    )?;
    let has = |name: &str| {
        lines.lines().any(|line| {
            line.split_once(':')
                .is_some_and(|(n, _)| n.trim_end().eq_ignore_ascii_case(name))
        })
    };
    (has("From") && (has("Date") || has("Message-ID"))).then_some(lines.into())
}

/// The lines for the parser: each ends with CRLF, the content type says what we know about the
/// kind of message, and a copy of something sent names its hidden recipients.
pub(crate) fn lines(original: &str, item: Element<'_>, kind: Kind) -> Bytes {
    let mut out = Vec::with_capacity(original.len() + 256);
    // The field that is being left out, with its continuation lines.
    let mut skipping = false;
    let mut has_bcc = false;
    for line in original.lines() {
        let line = line.trim_end_matches('\r');
        if !line.starts_with([' ', '\t']) {
            let name = line.split_once(':').map_or("", |(name, _)| name.trim_end());
            skipping = kind.content_type().is_some() && name.eq_ignore_ascii_case("content-type");
            has_bcc = has_bcc || name.eq_ignore_ascii_case("bcc");
        }
        if !skipping && !line.is_empty() {
            out.extend_from_slice(line.as_bytes());
            out.extend_from_slice(b"\r\n");
        }
    }
    match kind.content_type() {
        Some((mime, Some(protocol))) => {
            out.extend(format!("Content-Type: {mime}; protocol=\"{protocol}\"\r\n").into_bytes());
        }
        Some((mime, None)) => out.extend(format!("Content-Type: {mime}\r\n").into_bytes()),
        None => {}
    }
    if !has_bcc {
        out.extend(hidden(item).unwrap_or_default().into_bytes());
    }
    out.into()
}

/// The hidden recipients as a line for the header, if there are any.
fn hidden(item: Element<'_>) -> Option<String> {
    let all: Vec<String> = addresses(item, "BccRecipients")
        .iter()
        .map(written)
        .collect();
    (!all.is_empty()).then(|| format!("Bcc: {}\r\n", all.join(",\r\n ")))
}

/// The line that the MIME form of a draft lacks.
///
/// Exchange leaves the hidden recipients out of it. Somebody who goes on writing would not notice,
/// and they would never get the message. Other messages stay as they are: they are only shown, or
/// passed on to people whom these names are none of their business.
pub(crate) fn missing_in_draft(item: Element<'_>) -> Option<String> {
    let is_draft = item
        .child_text("IsDraft")
        .is_some_and(|text| matches!(text.trim(), "true" | "1"));
    hidden(item).filter(|_| is_draft)
}

/// A message with this line in its header, unless there is one like it.
pub(crate) fn completed(message: Vec<u8>, line: &str) -> Vec<u8> {
    let end = memchr::memmem::find(&message, b"\r\n\r\n").unwrap_or(message.len());
    let mut lines = message
        .get(..end)
        .unwrap_or_default()
        .split(|byte| *byte == b'\n');
    let has_one = lines.any(|line| {
        line.get(..4)
            .is_some_and(|name| name.eq_ignore_ascii_case(b"bcc:"))
    });
    if has_one {
        return message;
    }
    [line.as_bytes(), &message].concat()
}

fn written(address: &Address) -> String {
    let clean = |text: &str| text.replace(['\r', '\n', '\0'], " ");
    match &address.name {
        Some(name) => {
            let name = clean(name).replace('\\', "\\\\").replace('"', "\\\"");
            format!("\"{name}\" <{}>", clean(&address.email))
        }
        None => clean(&address.email),
    }
}

/// The headers of a message that has lost its own.
pub(crate) fn from_properties(item: Element<'_>, kind: Kind) -> MessageHeaders {
    let one = |name: &str| addresses(item, name).into_iter().next();
    let from = one("From").or_else(|| one("Sender"));
    let sender = one("Sender").filter(|s| from.as_ref().is_some_and(|f| f.email != s.email));
    let reply_to = addresses(item, "ReplyTo");
    // Exchange fills this in with the sender.
    let same = reply_to.len() == 1
        && reply_to.first().map(|a| &a.email) == from.as_ref().map(|a| &a.email);
    let ids = |name: &str| item.child_text(name).map(message_ids).unwrap_or_default();
    MessageHeaders {
        message_id: ids("InternetMessageId").into_iter().next(),
        in_reply_to: ids("InReplyTo"),
        references: ids("References"),
        subject: item.child_text("Subject").unwrap_or_default().to_owned(),
        sender,
        reply_to: if same { Vec::new() } else { reply_to },
        from: from.into_iter().collect(),
        to: addresses(item, "ToRecipients"),
        cc: addresses(item, "CcRecipients"),
        bcc: addresses(item, "BccRecipients"),
        date: item.child_text("DateTimeSent").and_then(time::parse),
        high_priority: item
            .child_text("Importance")
            .is_some_and(|i| i.trim() == "High"),
        content_type: kind.content_type().map(|(mime, _)| mime.to_owned()),
        content_protocol: kind
            .content_type()
            .and_then(|(_, protocol)| protocol)
            .map(str::to_owned),
        ..MessageHeaders::default()
    }
}

/// The addresses in a property. Entries of the directory that have no address on the internet are
/// left out.
pub(crate) fn addresses(item: Element<'_>, name: &str) -> Vec<Address> {
    let mailboxes = item
        .child(name)
        .into_iter()
        .flat_map(|list| list.children());
    mailboxes.filter_map(address).collect()
}

/// `Mailbox` as an address.
pub(crate) fn address(mailbox: Element<'_>) -> Option<Address> {
    let email = mailbox.child_text("EmailAddress")?.trim();
    // Others are "EX" with a path in the directory.
    let is_internet = mailbox
        .child_text("RoutingType")
        .is_none_or(|r| r.eq_ignore_ascii_case("SMTP"));
    let name = mailbox
        .child_text("Name")
        .map(str::trim)
        .filter(|n| !n.is_empty() && *n != email);
    (is_internet && email.contains('@')).then(|| Address::new(name, email))
}

/// `<a@b> <c@d>` without the brackets.
pub(crate) fn message_ids(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in text.split(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | ',')) {
        if !id.is_empty() && !out.iter().any(|o| o == id) && out.len() < MAX_REFERENCES {
            out.push(id.to_owned());
        }
    }
    out
}
