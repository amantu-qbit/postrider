//! Which message is which.
//!
//! A server gives every message a unique id (UIDL), and most of them do it well. Others compute it
//! from the content, so that two copies have the same; count, so that all ids move when a message
//! is deleted; or hand out new ones after a repair. Whoever trusts them loses mail in the first two
//! cases and gets everything twice in the third. And a mistake when deleting cannot be undone.
//!
//! The address that the rest of the program knows ([`Id`]) therefore has two parts: a fingerprint
//! of the header, which no server can change, and the server's id, which is quick to look up.

use crate::reply::Refusal;
use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
use blake3::Hasher;
use bytes::Bytes;
use pr_types::Timestamp;

/// The part of a header that is looked at. A longer one is cut off here every time.
pub(crate) const MAX_HEADER: usize = 256 * 1024;
/// RFC 1939 allows 70 characters.
const MAX_UIDL: usize = 128;
/// Length of a fingerprint: 72 bits.
const FINGERPRINT: usize = 12;

/// Fields that are there from the beginning and stay as they are. The first of each counts, which
/// for `Received` is what the user's own server wrote when the message arrived.
const LASTING: [&[u8]; 5] = [b"received", b"message-id", b"date", b"from", b"subject"];
/// Fields that some servers add or change when a message is read.
const VOLATILE: [&[u8]; 7] = [
    b"status",
    b"x-status",
    b"x-uidl",
    b"x-uid",
    b"x-keywords",
    b"content-length",
    b"lines",
];

/// Recognises a message by its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Fingerprint([u8; FINGERPRINT]);

impl Fingerprint {
    /// `header` ends with the empty line or before it. It does not matter which.
    pub fn of(header: &[u8]) -> Self {
        let header = header.get(..MAX_HEADER).unwrap_or(header);
        let mut lasting = [None; LASTING.len()];
        for (name, field) in fields(header) {
            let known = LASTING.iter().zip(&mut lasting);
            for (_, first) in known.filter(|(n, _)| n.eq_ignore_ascii_case(name)) {
                first.get_or_insert(field);
            }
        }
        let mut hasher = Hasher::new();
        for field in lasting {
            hash_field(&mut hasher, field.unwrap_or_default());
        }
        if let [None, None, ..] = lasting {
            // Nothing unique so far, so everything has to help.
            let others = fields(header)
                .filter(|(name, _)| !VOLATILE.iter().any(|v| v.eq_ignore_ascii_case(name)));
            others.for_each(|(_, field)| hash_field(&mut hasher, field));
        }
        let mut hash = [0; FINGERPRINT / 4 * 3];
        hasher.finalize_xof().fill(&mut hash);
        let mut text = [b'A'; FINGERPRINT];
        // 9 bytes are 12 characters.
        let _ = BASE64_URL_SAFE_NO_PAD.encode_slice(hash, &mut text);
        Self(text)
    }
}

impl std::fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // It is made of ASCII, except if it was made by hand.
        f.write_str(str::from_utf8(&self.0).unwrap_or_default())
    }
}

/// White space is where servers differ, for example when they fold long lines again.
fn hash_field(hasher: &mut Hasher, field: &[u8]) {
    let words = field.split(u8::is_ascii_whitespace);
    for word in words.filter(|w| !w.is_empty()) {
        hasher.update(word).update(b" ");
    }
    hasher.update(b"\n");
}

/// The fields of a header with their names, folded lines included.
fn fields(header: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    let mut rest = header;
    std::iter::from_fn(move || {
        while !rest.is_empty() {
            let mut end = 0;
            loop {
                let line = rest.get(end..).unwrap_or_default();
                end += memchr::memchr(b'\n', line).map_or(line.len(), |at| at + 1);
                if !matches!(rest.get(end), Some(b' ' | b'\t')) {
                    break;
                }
            }
            let (field, next) = rest.split_at_checked(end)?;
            rest = next;
            if let Some(colon) = memchr::memchr(b':', field) {
                let name = field.get(..colon).unwrap_or_default().trim_ascii();
                return Some((name, field));
            }
        }
        None
    })
}

/// The value of the first field with this name.
pub(crate) fn value<'a>(header: &'a [u8], name: &str) -> Option<&'a [u8]> {
    fields(header)
        .find(|(n, _)| n.eq_ignore_ascii_case(name.as_bytes()))
        .and_then(|(name, field)| field.get(name.len()..))
        .map(|value| value.trim_ascii_start().strip_prefix(b":").unwrap_or(value))
}

/// Cuts the header off a message that arrives in pieces. What goes beyond [`MAX_HEADER`] is dropped.
#[derive(Debug, Default)]
pub(crate) struct HeaderReader {
    header: Vec<u8>,
    line: Line,
    is_complete: bool,
}

/// What there is of the current line.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Line {
    #[default]
    Nothing,
    /// A CR, which belongs to the line end if it is one.
    Cr,
    Text,
}

impl HeaderReader {
    /// Takes the next piece and returns how much of it belongs to the header.
    pub fn push(&mut self, piece: &[u8]) -> usize {
        let mut rest = piece;
        while !self.is_complete && !rest.is_empty() {
            let end = memchr::memchr(b'\n', rest);
            let text = rest.get(..end.unwrap_or(rest.len())).unwrap_or(rest);
            self.line = match (self.line, text) {
                (line, b"") => line,
                (Line::Nothing, b"\r") => Line::Cr,
                _ => Line::Text,
            };
            let taken = text.len() + usize::from(end.is_some());
            let (text, next) = rest.split_at_checked(taken).unwrap_or((rest, b""));
            rest = next;
            let room = MAX_HEADER.saturating_sub(self.header.len());
            self.header
                .extend_from_slice(text.get(..room).unwrap_or(text));
            if end.is_some() {
                self.is_complete = self.line != Line::Text;
                self.line = Line::Nothing;
            }
        }
        piece.len() - rest.len()
    }

    pub fn is_complete(&self) -> bool {
        self.is_complete
    }

    /// With the empty line at its end, if there was one.
    pub fn finish(mut self) -> Bytes {
        self.header.shrink_to_fit();
        self.header.into()
    }
}

/// How long the header is, with the empty line at its end.
pub(crate) fn header_len(raw: &[u8]) -> usize {
    let mut at = 0;
    while let Some(n) = raw.get(at..).and_then(|rest| memchr::memchr(b'\n', rest)) {
        let line = raw.get(at..at + n).unwrap_or_default();
        at += n + 1;
        if line.is_empty() || line == b"\r" {
            return at;
        }
    }
    raw.len()
}

/// When the user's server got the message, as far as the header tells. POP3 has no other answer.
pub(crate) fn received_at(header: &[u8], now: Timestamp) -> Timestamp {
    let received = value(header, "Received").and_then(|v| {
        // The date is what follows the last semicolon.
        let at = memchr::memrchr(b';', v)?;
        date(v.get(at + 1..)?)
    });
    received
        .or_else(|| date(value(header, "Delivery-Date")?))
        .or_else(|| date(value(header, "Date")?))
        // The sender decides about some of these.
        .map_or(now, |at| at.clamp(0, now))
}

fn date(value: &[u8]) -> Option<Timestamp> {
    let line = value.split(u8::is_ascii_whitespace).collect::<Vec<_>>();
    let line = [b"Date: ", line.join(&b' ').as_slice(), b"\r\n\r\n"].concat();
    pr_mime::parse_headers(&line).date
}

/// The address of a message: the fingerprint, and the server's id after a blank if there is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Id {
    pub fingerprint: Fingerprint,
    /// Empty if the server has none.
    pub uidl: String,
}

impl Id {
    /// `None` for something that was not made by [`Display`](std::fmt::Display).
    pub fn parse(id: &str) -> Option<Self> {
        let (fingerprint, uidl) = id.split_at_checked(FINGERPRINT)?;
        if !uidl.is_empty() && !uidl.starts_with(' ') {
            return None;
        }
        Some(Self {
            fingerprint: Fingerprint(fingerprint.as_bytes().try_into().ok()?),
            uidl: uidl.trim_start_matches(' ').to_owned(),
        })
    }
}

impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.uidl.as_str() {
            "" => self.fingerprint.fmt(f),
            uidl => write!(f, "{} {uidl}", self.fingerprint),
        }
    }
}

/// What the server calls a message, made fit for an [`Id`]. Empty if it is useless.
pub(crate) fn clean_uidl(uidl: &[u8]) -> String {
    let uidl = uidl.trim_ascii();
    match str::from_utf8(uidl) {
        Ok(uidl) if uidl.len() <= MAX_UIDL && uidl.bytes().all(|b| b.is_ascii_graphic()) => {
            uidl.to_owned()
        }
        // Against the rules, but it may still be unique.
        _ => format!("#{}", blake3::hash(uidl).to_hex()),
    }
}

/// `UIDL n` answers with the number and the id.
pub(crate) fn uidl_of(answer: Result<String, Refusal>) -> String {
    let answer = answer.unwrap_or_default();
    let uidl = answer.split_once(' ').map_or("", |(_, uidl)| uidl);
    clean_uidl(uidl.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "Return-Path: <a@example.org>\r\n\
        Received: from mx (mx [192.0.2.1])\r\n\tby mail with LMTP id ABC\r\n\t; Wed, 23 Dec 2026 10:00:00 +0100\r\n\
        Received: from elsewhere; Wed, 23 Dec 2026 09:00:00 +0000\r\n\
        Date: Tue, 22 Dec 2026 10:00:00 +0000\r\n\
        From: a@example.org\r\nSubject: x\r\nMessage-ID: <1@example.org>\r\n\r\n";

    #[test]
    fn what_a_server_changes_does_not_matter() {
        let original = Fingerprint::of(HEADER.as_bytes());
        for changed in [
            HEADER.replace("\r\n\t", " "),
            HEADER.replace(
                "Subject: x\r\n",
                "Subject:   x \r\nStatus: RO\r\nX-UIDL: 7\r\n",
            ),
            HEADER.replace("\r\n", "\n"),
            HEADER.trim_end().to_owned(),
            format!("{HEADER}body\r\nSubject: y\r\n")
                .split_inclusive("\r\n\r\n")
                .next()
                .unwrap()
                .to_owned(),
        ] {
            assert_eq!(Fingerprint::of(changed.as_bytes()), original, "{changed}");
        }
    }

    #[test]
    fn different_messages_differ() {
        let others = [
            HEADER.replace("id ABC", "id ABD"),
            HEADER.replace("<1@", "<2@"),
            HEADER.replace("Subject: x", "Subject: y"),
            // The words are the same, but not where they are.
            HEADER
                .replace("Subject: x", "Subject:")
                .replace("From: a@", "From: x a@"),
            String::new(),
            "To: a\r\n\r\n".into(),
            "To: b\r\n\r\n".into(),
            "To: b\r\nTo: b\r\n\r\n".into(),
        ];
        let mut all: Vec<_> = others
            .iter()
            .map(|h| Fingerprint::of(h.as_bytes()))
            .collect();
        all.push(Fingerprint::of(HEADER.as_bytes()));
        all.sort();
        all.dedup();
        assert_eq!(all.len(), others.len() + 1);
        let read = "To: b\r\nTo: b\r\nStatus: RO\r\n\r\n";
        assert_eq!(
            Fingerprint::of(read.as_bytes()),
            Fingerprint::of(others[7].as_bytes())
        );
    }

    #[test]
    fn a_header_of_any_length() {
        let long = format!("X: {}\r\n{HEADER}", "y".repeat(MAX_HEADER));
        let cut = Fingerprint::of(&long.as_bytes()[..MAX_HEADER]);
        assert_eq!(Fingerprint::of(long.as_bytes()), cut);
        assert_ne!(cut, Fingerprint::of(HEADER.as_bytes()));
    }

    #[test]
    fn time_of_arrival() {
        let now = 1_800_000_000;
        let at = |header: &str| received_at(header.as_bytes(), now);
        assert_eq!(at(HEADER), 1_798_016_400);
        let own = |date: &str| {
            format!("Received: by mx; {date}\r\nDate: Tue, 22 Dec 2026 10:00:00 +0000\r\n\r\n")
        };
        assert_eq!(at(&own("no date at all")), 1_797_933_600);
        assert_eq!(at("Date: Fri, 1 Jan 2100 00:00:00 +0000\r\n\r\n"), now);
        assert_eq!(at("Subject: x\r\n\r\n"), now);
        assert_eq!(at(""), now);
    }

    #[test]
    fn ends_of_headers() {
        for (raw, len) in [
            ("a: b\r\n\r\nbody", 8),
            ("a: b\n\nbody\n\n", 6),
            ("\r\nbody", 2),
            ("a: b\r\n", 6),
            ("", 0),
            ("a: b\r\n \r\nc: d\r\n\r\n", 17),
        ] {
            assert_eq!(header_len(raw.as_bytes()), len, "{raw:?}");
        }
    }

    #[test]
    fn headers_in_pieces() {
        let long = format!("X: {}\r\n\r\nbody", "y".repeat(MAX_HEADER));
        for raw in [
            HEADER,
            "a: b\n\nbody",
            "\r\nbody",
            "a: b\r\nc",
            "",
            "a\r",
            "a\r\n\r\r\nb\r\n\n",
            &long,
        ] {
            let raw = raw.as_bytes();
            let len = header_len(raw);
            for piece in [1, 2, 3, 1000, raw.len() + 1] {
                let mut header = HeaderReader::default();
                let taken: usize = raw.chunks(piece).map(|p| header.push(p)).sum();
                assert_eq!(taken, len, "{piece}");
                assert!(header.finish() == raw[..len.min(MAX_HEADER)], "{piece}");
            }
        }
    }

    #[test]
    fn addresses() {
        let fingerprint = Fingerprint::of(HEADER.as_bytes());
        for uidl in ["", "x", "whqtswO00WBw418f9t5JxYwZ", "#", "a b"] {
            let id = Id {
                fingerprint,
                uidl: uidl.replace(' ', "_"),
            };
            assert_eq!(Id::parse(&id.to_string()), Some(id));
        }
        for bad in ["", "abc", "ABCDEFGHIJKLM", "ABCDEFGHIJKé x"] {
            assert_eq!(Id::parse(bad), None, "{bad}");
        }
        assert_eq!(clean_uidl(b" 0000002a5f3c1d22 "), "0000002a5f3c1d22");
        assert_eq!(clean_uidl(b""), "");
        for strange in [&b"a b"[..], b"\xff\xfe", &[b'x'; 129]] {
            let clean = clean_uidl(strange);
            assert!(clean.starts_with('#') && clean.len() == 65);
        }
    }
}
