//! A message on its way into the store, and what is derived from it.

use crate::content::BodyText;
use crate::files::NewFile;
use crate::sealed::is_stand_in;
use crate::text::{base_subject, clip, one_line};
use pr_types::{
    Address, Category, MessageHeaders, PartRole, RemoteFlags, RemoteMessage, RemotePart, RemoteRef,
    Timestamp,
};
use serde::{Deserialize, Serialize};

/// Bits of `message.traits`.
pub(crate) mod traits {
    /// The content is encrypted.
    pub const ENCRYPTED: i64 = 1;
    /// Contains an invitation.
    pub const INVITE: i64 = 2;
    /// Written on this device and not seen on the server yet. The server may store it slightly
    /// changed, so its size proves nothing.
    pub const LOCAL: i64 = 4;
    /// Written on this device at some time.
    pub const OURS: i64 = 8;
    /// It has been reported as new mail.
    pub const NEWS: i64 = 128;
    /// The server vouches for the address in From.
    pub const VERIFIED: i64 = 16;
    /// In the outbox: visible in its conversation without being in a mailbox.
    pub const OUTBOX: i64 = 32;
    /// Uploaded from here, and no server has told us about it since. So its size and revision are not
    /// what the server is going to call them, and that they differ does not mean that somebody has
    /// changed it.
    pub const UNDESCRIBED: i64 = 64;
    /// Somebody has looked for it on the server, and no sync has mentioned it yet. If it comes with
    /// the next one, it is new mail nevertheless.
    pub const FOUND: i64 = 256;
    /// In the outbox too, but written by the program itself, and nothing has gone wrong with it. Its
    /// conversation says nothing about it.
    pub const SILENT: i64 = 512;
    /// Those that follow from the content.
    pub const OF_CONTENT: i64 = ENCRYPTED | INVITE;
}

/// Like [`RemoteMessage`], with parsed headers and decoded text.
#[derive(Debug)]
pub struct IncomingMessage {
    /// Where the message is.
    pub r#ref: RemoteRef,
    /// See [`RemoteMessage::global_id`].
    pub global_id: Option<String>,
    /// See [`RemoteMessage::thread_key`].
    pub thread_key: Option<String>,
    /// See [`RemoteMessage::mailboxes`].
    pub mailboxes: Vec<String>,
    /// Flags as far as the server knows them.
    pub flags: RemoteFlags,
    /// See [`RemoteMessage::revision`].
    pub revision: Option<String>,
    /// When the server received it.
    pub received_at: Timestamp,
    /// Size in bytes, 0 if unknown.
    pub size: u64,
    /// Parsed headers.
    pub headers: MessageHeaders,
    /// MIME structure, empty if it is not known yet.
    pub parts: Vec<RemotePart>,
    /// Beginning of the text, if the server offers it. Otherwise it is taken from `body`.
    pub preview: Option<String>,
    /// Tab of the inbox. What the user taught us about the sender takes precedence.
    pub category: Category,
    /// The text, if it came along.
    pub body: Option<BodyText>,
    /// The complete message, if it came along.
    pub raw: Option<NewFile>,
    /// The account's own server confirmed the sender (DMARC). Without it, mail that claims to come
    /// from the user is treated like anybody else's.
    pub from_verified: bool,
}

impl IncomingMessage {
    /// Take over everything but the content, which the caller has to decode.
    pub fn new(m: RemoteMessage, headers: MessageHeaders) -> Self {
        Self {
            r#ref: m.r#ref,
            global_id: m.global_id,
            thread_key: m.thread_key,
            mailboxes: m.mailboxes,
            flags: m.flags,
            revision: m.revision,
            received_at: m.received_at,
            size: m.size,
            headers,
            parts: m.parts,
            preview: m.preview,
            category: Category::default(),
            body: None,
            raw: None,
            from_verified: false,
        }
    }

    /// See [`tidy`].
    pub(crate) fn tidy(&mut self) {
        tidy(&mut self.headers, &mut self.parts);
    }
}

/// What opening a message needs and lists do not. Stored as compressed JSON.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Detail {
    pub headers: MessageHeaders,
    #[serde(default)]
    pub parts: Vec<RemotePart>,
}

const DAY: Timestamp = 24 * 3600;
const MAX_ADDRESSES: usize = 1000;
const MAX_REFERENCES: usize = 100;
/// Long enough for every real address and id; what is longer was made up.
const MAX_ID: usize = 1000;
pub(crate) const MAX_SUBJECT: usize = 1000;
const MAX_SNIPPET: usize = 280;
const LIST_PEOPLE: usize = 5;
const LIST_CHIPS: usize = 3;

/// The columns of a message row that follow from its headers and structure.
pub(crate) struct Columns {
    pub received_at: Timestamp,
    pub date: Timestamp,
    pub size: i64,
    pub traits: i64,
    pub from: Address,
    /// JSON `[[name, email], …]`
    pub rcpt: String,
    pub subject: String,
    /// `None` if nothing is known about the text.
    pub snippet: Option<String>,
    /// JSON `[[part, name, mime], …]`
    pub chips: Option<String>,
    pub attachments: i64,
}

/// What threading looks at.
pub(crate) struct Links {
    /// Messages it refers to, nearest last.
    pub refs: Vec<String>,
    pub base_subject: String,
    /// The subject says that this is an answer.
    pub is_reply: bool,
    /// Lower-case addresses of everyone involved, the first few.
    pub people: Vec<String>,
}

fn clip_in_place(s: &mut String, max: usize) {
    let n = clip(s, max).len();
    s.truncate(n);
}

fn tidy_address(a: &mut Address) {
    clip_in_place(&mut a.email, MAX_ID);
    if let Some(n) = &mut a.name {
        *n = one_line(n, 300);
    }
    a.name.take_if(|n| n.is_empty());
}

fn tidy_id(id: &str) -> Option<String> {
    let id = id
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim();
    (!id.is_empty() && id.len() <= MAX_ID).then(|| id.to_owned())
}

/// Bound everything a sender controls. Parsers limit a message as a whole; this limits what each
/// row costs us forever.
pub(crate) fn tidy(h: &mut MessageHeaders, parts: &mut Vec<RemotePart>) {
    for list in [
        &mut h.from,
        &mut h.reply_to,
        &mut h.to,
        &mut h.cc,
        &mut h.bcc,
        &mut h.disposition_notification_to,
    ] {
        list.truncate(MAX_ADDRESSES);
        list.iter_mut().for_each(tidy_address);
    }
    h.sender.iter_mut().for_each(tidy_address);
    h.message_id = h.message_id.as_deref().and_then(tidy_id);
    for list in [&mut h.references, &mut h.in_reply_to] {
        *list = list.iter().filter_map(|r| tidy_id(r)).collect();
        // The first one names the conversation, the last ones the nearest relatives.
        if list.len() > MAX_REFERENCES {
            list.drain(1..=list.len() - MAX_REFERENCES);
        }
    }
    h.subject = one_line(&h.subject, MAX_SUBJECT);
    h.list_unsubscribe.truncate(10);
    h.list_unsubscribe.retain(|u| u.len() <= 8192);
    h.authentication_results.truncate(20);
    h.authentication_results
        .iter_mut()
        .for_each(|a| clip_in_place(a, 8192));
    h.delivered_to.truncate(20);
    h.delivered_to
        .iter_mut()
        .for_each(|a| clip_in_place(a, MAX_ID));
    h.autocrypt.take_if(|a| a.len() > 64 * 1024);
    for s in [
        &mut h.list_id,
        &mut h.return_path,
        &mut h.content_type,
        &mut h.content_protocol,
    ]
    .into_iter()
    .flatten()
    {
        clip_in_place(s, MAX_ID);
    }

    parts.truncate(1000);
    for p in parts {
        for s in [&mut p.name, &mut p.content_id, &mut p.charset]
            .into_iter()
            .flatten()
        {
            clip_in_place(s, MAX_ID);
        }
        clip_in_place(&mut p.mime, 200);
    }
}

/// The first line of text that says something.
pub(crate) fn snippet(text: &str) -> String {
    one_line(clip(text, 4 * MAX_SNIPPET), MAX_SNIPPET)
}

fn encrypted(h: &MessageHeaders, parts: &[RemotePart]) -> bool {
    let is = |mime: &str| mime == "multipart/encrypted" || mime.ends_with("pkcs7-mime");
    h.content_type.as_deref().is_some_and(is) || parts.iter().any(|p| is(&p.mime))
}

/// The attachments a list shows, as JSON, and how many there are in total.
pub(crate) fn chips(parts: &[RemotePart]) -> (Option<String>, i64) {
    let files = || parts.iter().filter(|p| p.role == PartRole::Attachment);
    let first: Vec<_> = files()
        .take(LIST_CHIPS)
        .map(|p| (&p.id, p.name.as_deref().unwrap_or(""), &p.mime))
        .collect();
    let json = if first.is_empty() {
        None
    } else {
        serde_json::to_string(&first).ok()
    };
    (json, files().count() as i64)
}

pub(crate) fn part_traits(h: &MessageHeaders, parts: &[RemotePart]) -> i64 {
    let mut t = 0;
    if encrypted(h, parts) {
        t |= traits::ENCRYPTED;
    }
    if parts.iter().any(|p| p.role == PartRole::Calendar) {
        t |= traits::INVITE;
    }
    t
}

impl Columns {
    /// `now` limits dates: a message from the future would stay on top of every list.
    pub fn of(m: &IncomingMessage, now: Timestamp) -> Self {
        let h = &m.headers;
        let received = if m.received_at > 0 {
            m.received_at
        } else {
            h.date.unwrap_or(0)
        };
        let from = h
            .from
            .first()
            .or(h.sender.as_ref())
            .cloned()
            .unwrap_or_default();
        let rcpt: Vec<_> =
            h.to.iter()
                .chain(&h.cc)
                .chain(&h.bcc)
                .take(LIST_PEOPLE)
                .map(|a| (&a.name, &a.email))
                .collect();
        let text = m
            .preview
            .as_deref()
            .or(m.body.as_ref().and_then(|b| b.text.as_deref()));
        let (chips, attachments) = chips(&m.parts);
        Self {
            received_at: m.received_at,
            date: received.clamp(0, now.saturating_add(DAY)),
            size: i64::try_from(m.size).unwrap_or(i64::MAX),
            traits: part_traits(h, &m.parts) | if m.from_verified { traits::VERIFIED } else { 0 },
            from,
            rcpt: serde_json::to_string(&rcpt).unwrap_or_else(|_| "[]".into()),
            subject: h.subject.clone(),
            snippet: text.map(snippet),
            chips,
            attachments,
        }
    }
}

impl Links {
    pub fn of(h: &MessageHeaders) -> Self {
        let (mut base, is_reply) = base_subject(&h.subject);
        if is_stand_in(&base) {
            // Otherwise all encrypted messages would seem to be about the same thing.
            base.clear();
        }
        let mut refs = Vec::new();
        for r in h.references.iter().chain(&h.in_reply_to) {
            if Some(r) != h.message_id.as_ref() && !refs.contains(r) {
                refs.push(r.clone());
            }
        }
        let people = h.from.iter().chain(&h.sender).chain(&h.to).chain(&h.cc);
        Self {
            refs,
            base_subject: base,
            is_reply,
            people: people.take(100).map(|a| a.email.to_lowercase()).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::Flags;

    #[test]
    fn hostile_headers_are_bounded() {
        let long = "x".repeat(1_000_000);
        let person = || Address {
            name: Some(long.clone()),
            email: format!("{}@example.com", "é".repeat(5000)),
        };
        let mut h = MessageHeaders {
            message_id: Some(long.clone()),
            references: (0..5000).map(|i| format!(" <{i}@x> ")).collect(),
            subject: long.clone(),
            from: vec![person()],
            to: vec![Address::default(); 100_000],
            disposition_notification_to: vec![Address::default(); 100_000],
            authentication_results: vec![long.clone(); 30],
            autocrypt: Some(long.clone()),
            list_unsubscribe: vec![long.clone(); 3],
            ..MessageHeaders::default()
        };
        tidy(&mut h, &mut Vec::new());
        assert_eq!(h.message_id, None);
        assert_eq!(h.references.len(), MAX_REFERENCES);
        assert_eq!(
            (h.references[0].as_str(), h.references[1].as_str()),
            ("0@x", "4901@x")
        );
        assert_eq!(h.references.last().unwrap(), "4999@x");
        assert!(serde_json::to_vec(&h).unwrap().len() < 300_000);
    }

    #[test]
    fn a_message_from_the_future_is_brought_back() {
        let m = |received_at, date| {
            let remote = RemoteMessage {
                r#ref: RemoteRef::Id("1".into()),
                global_id: None,
                thread_key: None,
                mailboxes: vec![],
                flags: RemoteFlags {
                    known: Flags::empty(),
                    set: Flags::empty(),
                },
                revision: None,
                received_at,
                size: 0,
                headers: pr_types::HeaderData::Parsed(Box::default()),
                parts: vec![],
                preview: None,
                content: None,
            };
            let m = IncomingMessage::new(
                remote,
                MessageHeaders {
                    date,
                    ..MessageHeaders::default()
                },
            );
            Columns::of(&m, 1_000_000).date
        };
        assert_eq!(m(999_999, Some(5)), 999_999);
        assert_eq!(m(i64::MAX, None), 1_000_000 + DAY);
        assert_eq!(
            m(0, Some(5)),
            5,
            "without a date from the server, the header has to do"
        );
        assert_eq!(m(0, Some(i64::MIN)), 0);
        assert_eq!(m(-1, None), 0);
    }
}
