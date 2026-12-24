//! A message as `Email/get` describes it.
//!
//! Header fields are asked for in their raw form and handed on as they are, so that `pr-mime` reads
//! them with the same rules as for every other protocol. The parsed forms that JMAP offers lose
//! what those rules need: comments, unusual dates, addresses that are not quite right.

use crate::dates::{self, now};
use crate::keywords::Keywords;
use crate::structure::Structure;
use bytes::Bytes;
use pr_types::{HeaderData, RemoteMessage, RemoteRef, Timestamp};
use serde::Deserialize;
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::value::RawValue;
use std::fmt;

/// The fields that `pr_types::MessageHeaders` is made of.
const HEADERS: [&str; 29] = [
    "Authentication-Results",
    "Autocrypt",
    "Auto-Submitted",
    "Bcc",
    "Cc",
    "Content-Type",
    "Date",
    "Delivered-To",
    "Disposition-Notification-To",
    "Envelope-To",
    "From",
    "Importance",
    "In-Reply-To",
    "List-Id",
    "List-Post",
    "List-Unsubscribe",
    "List-Unsubscribe-Post",
    "Message-ID",
    "Precedence",
    "Priority",
    "References",
    "Reply-To",
    "Return-Path",
    "Sender",
    "Subject",
    "To",
    "X-Delivered-To",
    "X-Original-To",
    "X-Priority",
];
/// The header fields of one message that are kept. Everything beyond is an attempt to fill the disk.
const MAX_HEADERS: usize = 1024 * 1024;
/// Mailboxes of one message.
const MAX_MAILBOXES: usize = 1000;
/// Longer ones do not exist (RFC 8620, 1.2).
const MAX_ID: usize = 255;

/// Everything a [`RemoteMessage`] needs.
pub(crate) fn all_properties() -> Vec<String> {
    let base = [
        "id",
        "blobId",
        "threadId",
        "mailboxIds",
        "keywords",
        "size",
        "receivedAt",
        "preview",
        "bodyStructure",
    ];
    base.iter()
        .map(|p| (*p).to_owned())
        .chain(HEADERS.iter().map(|h| format!("header:{h}:all")))
        .collect()
}

/// What can change while a message exists.
pub(crate) const MUTABLE: [&str; 3] = ["id", "mailboxIds", "keywords"];

/// The members that were asked for; the others have their default.
#[derive(Debug, Clone, Default)]
pub(crate) struct Email {
    pub id: String,
    pub blob_id: Option<String>,
    pub thread_id: Option<String>,
    pub mailboxes: Vec<String>,
    pub keywords: Keywords,
    pub size: u64,
    pub received_at: Option<Timestamp>,
    pub preview: Option<String>,
    pub structure: Option<Structure>,
    /// Raw header fields.
    pub headers: Vec<u8>,
}

impl Email {
    /// Reads one message. If something about it cannot be read, that is left out. `None` if not even
    /// the id is there.
    pub fn read(raw: &RawValue) -> Option<Self> {
        let read = |json: &str| {
            serde_json::from_str::<Self>(json)
                .ok()
                .filter(|e| is_id(&e.id))
        };
        read(raw.get())
            .or_else(|| read(&without_half_characters(raw.get())))
            .or_else(|| {
                tracing::warn!("a message that cannot be read is shown without its header");
                let stub: Stub = serde_json::from_str(raw.get()).ok()?;
                Some(Self {
                    id: stub.id,
                    mailboxes: stub.mailbox_ids.0,
                    ..Self::default()
                })
                .filter(|e| is_id(&e.id))
            })
    }

    /// Bytes that were not UTF-8 have been replaced by the server. The original has them still.
    pub fn is_damaged(&self) -> bool {
        self.headers.windows(3).any(|w| w == "\u{fffd}".as_bytes())
    }

    /// Replaces the header fields by those at the start of the message itself.
    pub fn repair(&mut self, start_of_message: &[u8]) {
        let end = |separator: &[u8]| {
            start_of_message
                .windows(separator.len())
                .position(|w| w == separator)
        };
        let header = match (end(b"\r\n\r\n"), end(b"\n\n")) {
            (Some(a), Some(b)) => a.min(b),
            (a, b) => a.or(b).unwrap_or(start_of_message.len()),
        };
        self.headers = start_of_message.get(..header).unwrap_or_default().to_vec();
        self.headers.extend_from_slice(b"\r\n");
    }

    /// Labels included.
    pub fn places(&self) -> Vec<String> {
        self.mailboxes
            .iter()
            .chain(&self.keywords.labels)
            .cloned()
            .collect()
    }

    pub fn into_message(self) -> RemoteMessage {
        RemoteMessage {
            r#ref: RemoteRef::Id(self.id.clone()),
            mailboxes: self.places(),
            flags: self.keywords.remote_flags(),
            parts: self
                .structure
                .as_ref()
                .map(Structure::parts)
                .unwrap_or_default(),
            global_id: Some(self.id),
            thread_key: self.thread_id,
            // Only mailboxes and keywords can change. A new version of a draft is another message.
            revision: None,
            // One without a time was sent by a server that has trouble with it, not in 1970.
            received_at: self.received_at.unwrap_or_else(now),
            size: self.size,
            headers: HeaderData::Raw(Bytes::from(self.headers)),
            preview: self.preview,
            content: None,
        }
    }
}

pub(crate) fn is_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID
}

/// What remains of a message that cannot be read.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stub {
    id: String,
    #[serde(default)]
    mailbox_ids: Set,
}

/// Servers that count in UTF-16 can cut a preview in the middle of a character. The half that is
/// left has no meaning, and the JSON parser refuses it.
pub(crate) fn without_half_characters(json: &str) -> String {
    let unit = |s: &str| -> Option<u16> {
        let hex = s.strip_prefix("\\u")?.get(..4)?;
        u16::from_str_radix(hex, 16).ok()
    };
    let mut out = String::with_capacity(json.len());
    let mut rest = json;
    while let Some(at) = rest.find('\\') {
        let (before, escape) = rest.split_at(at);
        out.push_str(before);
        let paired = || {
            escape
                .get(6..)
                .and_then(unit)
                .is_some_and(|low| (0xdc00..0xe000).contains(&low))
        };
        let (len, whole) = match unit(escape) {
            Some(0xd800..=0xdbff) if paired() => (12, true),
            Some(0xd800..=0xdfff) => (6, false),
            Some(_) => (6, true),
            // Skips the second one of two backslashes, which begins nothing.
            None => (escape.chars().take(2).map(char::len_utf8).sum(), true),
        };
        let (escape, after) = escape.split_at_checked(len).unwrap_or((escape, ""));
        out.push_str(if whole { escape } else { "\\ufffd" });
        rest = after;
    }
    out.push_str(rest);
    out
}

/// A JSON object that stands for a set: `{"a": true, "b": true}`.
#[derive(Debug, Default)]
pub(crate) struct Set(pub Vec<String>);

impl<'de> Deserialize<'de> for Set {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Members;
        impl<'de> Visitor<'de> for Members {
            type Value = Set;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object that stands for a set")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Set, A::Error> {
                let mut set = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, Option<bool>>()? {
                    if value == Some(true)
                        && set.len() < MAX_MAILBOXES
                        && !key.is_empty()
                        && key.len() <= MAX_ID
                    {
                        set.push(key);
                    }
                }
                Ok(Set(set))
            }
            fn visit_unit<E>(self) -> Result<Set, E> {
                Ok(Set::default())
            }
        }
        d.deserialize_any(Members)
    }
}

enum Member {
    Id,
    BlobId,
    ThreadId,
    MailboxIds,
    Keywords,
    Size,
    ReceivedAt,
    Preview,
    BodyStructure,
    Header(&'static str),
    Other,
}

impl<'de> Deserialize<'de> for Member {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Name;
        impl Visitor<'_> for Name {
            type Value = Member;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("the name of a property")
            }
            fn visit_str<E>(self, name: &str) -> Result<Member, E> {
                Ok(match name {
                    "id" => Member::Id,
                    "blobId" => Member::BlobId,
                    "threadId" => Member::ThreadId,
                    "mailboxIds" => Member::MailboxIds,
                    "keywords" => Member::Keywords,
                    "size" => Member::Size,
                    "receivedAt" => Member::ReceivedAt,
                    "preview" => Member::Preview,
                    "bodyStructure" => Member::BodyStructure,
                    _ => {
                        let field = name
                            .strip_prefix("header:")
                            .and_then(|n| n.split(':').next())
                            .unwrap_or_default();
                        let known = HEADERS.iter().find(|h| h.eq_ignore_ascii_case(field));
                        known.map_or(Member::Other, |h| Member::Header(h))
                    }
                })
            }
        }
        d.deserialize_identifier(Name)
    }
}

impl<'de> Deserialize<'de> for Email {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Members;
        impl<'de> Visitor<'de> for Members {
            type Value = Email;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a message")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Email, A::Error> {
                let mut email = Email::default();
                while let Some(member) = map.next_key()? {
                    match member {
                        Member::Id => email.id = map.next_value()?,
                        Member::BlobId => email.blob_id = map.next_value()?,
                        Member::ThreadId => email.thread_id = map.next_value()?,
                        Member::MailboxIds => email.mailboxes = map.next_value::<Set>()?.0,
                        Member::Keywords => map
                            .next_value::<Set>()?
                            .0
                            .iter()
                            .for_each(|k| email.keywords.add(k)),
                        Member::Size => email.size = map.next_value::<Option<u64>>()?.unwrap_or(0),
                        Member::ReceivedAt => {
                            email.received_at = map
                                .next_value::<Option<String>>()?
                                .as_deref()
                                .and_then(dates::parse);
                        }
                        Member::Preview => email.preview = map.next_value()?,
                        Member::BodyStructure => {
                            let raw: Option<&'de RawValue> = map.next_value()?;
                            email.structure = raw.and_then(Structure::read);
                        }
                        Member::Header(name) => map.next_value_seed(Lines {
                            name,
                            out: &mut email.headers,
                        })?,
                        Member::Other => drop(map.next_value::<IgnoredAny>()?),
                    }
                }
                Ok(email)
            }
        }
        d.deserialize_map(Members)
    }
}

/// Appends each value as a line of a header.
struct Lines<'a> {
    name: &'static str,
    out: &'a mut Vec<u8>,
}

impl<'de> DeserializeSeed<'de> for Lines<'_> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Lines<'_> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the raw values of a header field")
    }
    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut values: A) -> Result<(), A::Error> {
        while values
            .next_element_seed(Lines {
                name: self.name,
                out: self.out,
            })?
            .is_some()
        {}
        Ok(())
    }
    fn visit_str<E>(self, value: &str) -> Result<(), E> {
        let size = self.out.len().saturating_add(value.len());
        if size > MAX_HEADERS {
            return Ok(());
        }
        self.out.extend_from_slice(self.name.as_bytes());
        self.out.push(b':');
        // A value ends where its line does, but one can be folded. A line break that folds nothing
        // would begin another field, and which fields there are is not for a value to say.
        let mut bytes = value.trim_end_matches(['\r', '\n']).bytes().peekable();
        while let Some(b) = bytes.next() {
            if !matches!(b, b'\r' | b'\n') {
                self.out.push(b);
                continue;
            }
            while bytes.next_if(|b| matches!(b, b'\r' | b'\n')).is_some() {}
            if matches!(bytes.peek(), Some(b' ' | b'\t')) {
                self.out.extend_from_slice(b"\r\n");
            } else {
                self.out.push(b' ');
            }
        }
        self.out.extend_from_slice(b"\r\n");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::Flags;

    fn read(json: &str) -> Option<Email> {
        Email::read(&RawValue::from_string(json.to_owned()).unwrap())
    }

    #[test]
    fn a_message() {
        let m = read(
            r#"{"id":"M1","blobId":"B1","threadId":"T1","mailboxIds":{"in":true,"no":false},"keywords":{"$seen":true,"work":true},
                "size":1234,"receivedAt":"2024-01-01T00:00:01Z","preview":"Hé\n","x":[{"y":1}],"hasAttachment":false,
                "bodyStructure":{"partId":"1","blobId":"b1","type":"text/plain","size":5},
                "header:subject:all":[" =?utf-8?q?Hi?=\r\n there"],"header:To:all":[],"header:Date":" x","header:Sender:all":null,
                "header:Delivered-To:all":[" a@x"," b@x"]}"#,
        )
        .unwrap();
        assert_eq!(m.headers, b"Subject: =?utf-8?q?Hi?=\r\n there\r\nDate: x\r\nDelivered-To: a@x\r\nDelivered-To: b@x\r\n");
        let m = m.into_message();
        assert_eq!(m.r#ref, RemoteRef::Id("M1".into()));
        assert_eq!(
            (m.global_id.as_deref(), m.thread_key.as_deref()),
            (Some("M1"), Some("T1"))
        );
        assert_eq!(m.mailboxes, ["in", "kw:work"]);
        assert_eq!(
            (m.flags.set, m.flags.known.contains(Flags::DELETED)),
            (Flags::SEEN, false)
        );
        assert_eq!(
            (m.size, m.received_at, m.preview.as_deref()),
            (1234, 1_704_067_201, Some("Hé\n"))
        );
        assert_eq!(m.parts[0].id, "b1");
    }

    #[test]
    fn a_value_cannot_add_fields() {
        let m = read(r#"{"id":"M","header:Subject:all":[" a\r\nBcc: evil@x\r\n\r\nBody\n\tfolded\r\r\n x\r\n"]}"#).unwrap();
        assert_eq!(
            m.headers,
            b"Subject: a Bcc: evil@x Body\r\n\tfolded\r\n x\r\n"
        );
    }

    #[test]
    fn one_broken_property_does_not_lose_the_message() {
        let m = read(r#"{"id":"M","mailboxIds":{"a":true},"header:Subject:all":[" x"],"preview":"cut \ud83d"}"#).unwrap();
        assert_eq!(
            (m.preview.as_deref(), m.headers.as_slice()),
            (Some("cut \u{fffd}"), &b"Subject: x\r\n"[..])
        );
        let m = read(r#"{"id":"M","mailboxIds":{"a":true},"size":"many","keywords":7}"#).unwrap();
        assert_eq!((m.id.as_str(), m.mailboxes), ("M", vec!["a".to_owned()]));
        assert!(read(r#"{"mailboxIds":{"a":true}}"#).is_none());
        assert!(read(r#"{"id":"","size":1}"#).is_none());
        assert!(read("[]").is_none());
        assert!(read(&format!(r#"{{"id":"{}"}}"#, "x".repeat(300))).is_none());
    }

    #[test]
    fn half_characters() {
        for (json, want) in [
            (r#""a\ud83d\ude00b""#, "a😀b"),
            (r#""a\ud83db""#, "a\u{fffd}b"),
            (r#""\ude00\ud83d""#, "\u{fffd}\u{fffd}"),
            (r#""\ud83d\ud83d\ude00""#, "\u{fffd}😀"),
            (r#""\\ud83d \n\"é\u00e9""#, "\\ud83d \n\"éé"),
        ] {
            assert_eq!(
                serde_json::from_str::<String>(&without_half_characters(json)).unwrap(),
                want,
                "{json}"
            );
        }
        for odd in ["\\", "\\u", "\\ud8", "\\ud83d", "\\u\u{e9}", "é\\é"] {
            without_half_characters(odd);
        }
    }

    #[test]
    fn damaged_headers_are_repaired_from_the_message() {
        let mut m = read(r#"{"id":"M","header:Subject:all":[" Gr\ufffd\ufffde"]}"#).unwrap();
        assert!(m.is_damaged());
        m.repair(
            b"Subject: Gr\xfc\xdfe\r\nContent-Type: text/plain; charset=latin1\r\n\r\nBody\n\n",
        );
        assert_eq!(
            m.headers,
            b"Subject: Gr\xfc\xdfe\r\nContent-Type: text/plain; charset=latin1\r\n"
        );
        m.repair(b"A: 1\nB: 2\n\nBody\r\n\r\n");
        assert_eq!(m.headers, b"A: 1\nB: 2\r\n");
        m.repair(b"A: cut");
        assert_eq!(m.headers, b"A: cut\r\n");
    }

    #[test]
    fn headers_have_an_end() {
        let long = "x".repeat(600_000);
        let m = read(&format!(
            r#"{{"id":"M","header:To:all":["{long}","{long}"],"header:From:all":[" a@b"]}}"#
        ))
        .unwrap();
        assert!(m.headers.len() < MAX_HEADERS);
        assert!(
            m.headers.ends_with(b"\r\nFrom: a@b\r\n"),
            "a later field is still there"
        );
    }
}
