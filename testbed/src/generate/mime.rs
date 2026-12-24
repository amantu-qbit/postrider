//! Writing messages the way different programs write them.

use crate::base64;
use std::fmt::Write as _;

/// How binary data or text becomes lines of ASCII.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Transfer {
    /// As it is, declared as 7bit or 8bit.
    Plain,
    QuotedPrintable,
    Base64,
}

/// Text in the given character set, which has to have all characters of the text.
pub(super) fn encode(text: &str, charset: &str) -> Vec<u8> {
    match charset.to_ascii_lowercase().as_str() {
        "utf-8" => text.as_bytes().to_vec(),
        "us-ascii" => {
            assert!(text.is_ascii(), "not ASCII: {text}");
            text.as_bytes().to_vec()
        }
        // With a byte order mark, as RFC 2781 recommends.
        "utf-16" => [0xfeff]
            .into_iter()
            .chain(text.encode_utf16())
            .flat_map(u16::to_be_bytes)
            .collect(),
        "utf-16le" => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
        label => {
            let encoding = encoding_rs::Encoding::for_label(label.as_bytes())
                .unwrap_or_else(|| panic!("no encoder for {charset}"));
            let (bytes, _, incomplete) = encoding.encode(text);
            assert!(!incomplete, "{charset} cannot represent all of {text}");
            bytes.into_owned()
        }
    }
}

/// Quoted-printable with lines of at most 76 characters. `data` has CRLF line ends.
pub(super) fn quoted_printable(out: &mut Vec<u8>, data: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut column = 0;
    let mut i = 0;
    while i < data.len() {
        if data[i..].starts_with(b"\r\n") {
            out.extend_from_slice(b"\r\n");
            column = 0;
            i += 2;
            continue;
        }
        let byte = data[i];
        let ends_line = data[i + 1..].starts_with(b"\r\n") || i + 1 == data.len();
        let literal =
            matches!(byte, b' ' | b'\t') && !ends_line || (byte.is_ascii_graphic() && byte != b'=');
        let width = if literal { 1 } else { 3 };
        // The soft break itself takes the 76th column.
        if column + width > if ends_line { 76 } else { 75 } {
            out.extend_from_slice(b"=\r\n");
            column = 0;
        }
        if literal {
            out.push(byte);
        } else {
            out.extend([
                b'=',
                HEX[usize::from(byte >> 4)],
                HEX[usize::from(byte & 15)],
            ]);
        }
        column += width;
        i += 1;
    }
}

/// Encoded words of RFC 2047, as many as necessary, each on a line of its own.
pub(super) fn encoded_words(text: &str, charset: &str, base64: bool) -> String {
    let mut words = Vec::new();
    let mut chars = text.chars().peekable();
    while chars.peek().is_some() {
        // A word has at most 75 characters, of which `=??B??=` are 7. The first one shares its line
        // with the name of the field.
        let limit = if words.is_empty() { 59 } else { 68 } - charset.len();
        let mut piece = String::new();
        let mut data = String::new();
        while let Some(&c) = chars.peek() {
            piece.push(c);
            let bytes = encode(&piece, charset);
            let encoded = if base64 {
                base64::encode(&bytes)
            } else {
                q(&bytes)
            };
            if encoded.len() > limit {
                break;
            }
            data = encoded;
            chars.next();
        }
        words.push(format!(
            "=?{charset}?{}?{data}?=",
            if base64 { 'B' } else { 'Q' }
        ));
    }
    words.join("\r\n ")
}

/// The Q encoding, with the few literal characters that are allowed everywhere.
fn q(data: &[u8]) -> String {
    let mut out = String::new();
    for &b in data {
        match b {
            b' ' => out.push('_'),
            _ if b.is_ascii_alphanumeric() || b"!*+-/".contains(&b) => out.push(char::from(b)),
            _ => {
                let _ = write!(out, "={b:02X}");
            }
        }
    }
    out
}

/// A header field, folded at blanks so that lines stay below 78 characters where that is possible.
/// Values that contain line breaks already are left alone.
pub(super) fn header(out: &mut Vec<u8>, name: &str, value: &str) {
    out.extend_from_slice(name.as_bytes());
    out.push(b':');
    let mut column = name.len() + 1;
    if value.contains('\n') {
        out.push(b' ');
        out.extend_from_slice(value.as_bytes());
    } else {
        for (i, word) in value.split(' ').enumerate() {
            if i > 0 && column + 1 + word.len() > 77 && !word.is_empty() {
                out.extend_from_slice(b"\r\n");
                column = 0;
            }
            out.push(b' ');
            out.extend_from_slice(word.as_bytes());
            column += 1 + word.len();
        }
    }
    out.extend_from_slice(b"\r\n");
}

/// Free text for a header field such as Subject.
pub(super) fn unstructured(text: &str) -> String {
    if text.is_ascii() {
        return text.to_owned();
    }
    // Mostly Latin text stays readable with Q, everything else is shorter with B.
    let foreign = text.chars().filter(|c| !c.is_ascii()).count();
    encoded_words(text, "UTF-8", foreign * 4 > text.chars().count())
}

/// `"Weaver, Ann" <ann@example.org>`
pub(super) fn mailbox(name: &str, address: &str) -> String {
    let atom = |b: u8| b.is_ascii_alphanumeric() || b" !#$%&'*+-/=?^_`{|}~".contains(&b);
    if name.is_empty() {
        address.to_owned()
    } else if name.bytes().all(atom) {
        format!("{name} <{address}>")
    } else if name.is_ascii() {
        format!(
            "\"{}\" <{address}>",
            name.replace('\\', "\\\\").replace('"', "\\\"")
        )
    } else {
        format!("{} <{address}>", unstructured(name))
    }
}

/// A MIME part: its header fields and its encoded content.
#[derive(Debug, Clone)]
pub(super) struct Part {
    pub head: Vec<u8>,
    pub body: Vec<u8>,
}

impl Part {
    /// `text` uses `\n` for line ends. `charset` may be in quotes.
    pub fn text(subtype: &str, text: &str, charset: &str, transfer: Transfer) -> Self {
        Self::text_with(
            &format!("text/{subtype}; charset={charset}"),
            text,
            charset.trim_matches('"'),
            transfer,
        )
    }

    pub fn text_with(content_type: &str, text: &str, charset: &str, transfer: Transfer) -> Self {
        let data = encode(&text.replace('\n', "\r\n"), charset);
        Self::new(content_type, &data, transfer)
    }

    pub fn new(content_type: &str, data: &[u8], transfer: Transfer) -> Self {
        let mut part = Self {
            head: Vec::new(),
            body: Vec::new(),
        };
        part.add("Content-Type", content_type);
        match transfer {
            Transfer::Plain => {
                part.add(
                    "Content-Transfer-Encoding",
                    if data.is_ascii() { "7bit" } else { "8bit" },
                );
                part.body.extend_from_slice(data);
            }
            Transfer::QuotedPrintable => {
                part.add("Content-Transfer-Encoding", "quoted-printable");
                quoted_printable(&mut part.body, data);
            }
            Transfer::Base64 => {
                part.add("Content-Transfer-Encoding", "base64");
                base64::append_lines(&mut part.body, data);
            }
        }
        part.end_line();
        part
    }

    pub fn multipart(subtype: &str, boundary: &str, parts: &[Self]) -> Self {
        let mut out = Self {
            head: Vec::new(),
            body: Vec::new(),
        };
        out.add(
            "Content-Type",
            &format!("multipart/{subtype};\r\n boundary=\"{boundary}\""),
        );
        out.body.reserve(
            parts
                .iter()
                .map(|p| p.head.len() + p.body.len() + boundary.len() + 10)
                .sum(),
        );
        for part in parts {
            out.body
                .extend_from_slice(format!("--{boundary}\r\n").as_bytes());
            out.body.extend_from_slice(&part.head);
            out.body.extend_from_slice(b"\r\n");
            out.body.extend_from_slice(&part.body);
            // Belongs to the delimiter, not to the part.
            out.body.extend_from_slice(b"\r\n");
        }
        out.body
            .extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
        out
    }

    pub fn add(&mut self, name: &str, value: &str) {
        header(&mut self.head, name, value);
    }

    pub fn with(mut self, name: &str, value: &str) -> Self {
        self.add(name, value);
        self
    }

    fn end_line(&mut self) {
        if !self.body.ends_with(b"\r\n") {
            self.body.extend_from_slice(b"\r\n");
        }
    }

    /// Appends the rest of the header and the content to the header fields of a message.
    pub fn finish(&self, mut message: Vec<u8>) -> Vec<u8> {
        message.reserve(self.head.len() + self.body.len() + 2);
        message.extend_from_slice(&self.head);
        message.extend_from_slice(b"\r\n");
        message.extend_from_slice(&self.body);
        message
    }
}

/// Text for HTML.
pub(super) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// Breaks long lines at blanks. Lines that start with a blank are code and stay as they are.
pub(super) fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.split('\n') {
        if line.starts_with(' ') || line.starts_with('>') || line.len() <= width {
            out.push(line.to_owned());
            continue;
        }
        let mut current = String::new();
        let mut columns = 0;
        for word in line.split(' ') {
            let length = word.chars().count();
            if columns > 0 && columns + 1 + length > width {
                out.push(std::mem::take(&mut current));
                columns = 0;
            }
            if columns > 0 {
                current.push(' ');
                columns += 1;
            }
            current.push_str(word);
            columns += length;
        }
        out.push(current);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn qp(data: &str) -> String {
        let mut out = Vec::new();
        quoted_printable(&mut out, data.as_bytes());
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn quoted_printable_protects_what_mail_servers_change() {
        assert_eq!(qp("a=b é\r\n"), "a=3Db =C3=A9\r\n");
        assert_eq!(qp("trailing \r\ntab\t"), "trailing=20\r\ntab=09");
        assert_eq!(qp(&"x".repeat(76)), "x".repeat(76));
        let long = qp(&"é".repeat(100));
        assert!(long.split("\r\n").all(|line| line.len() <= 76), "{long}");
        assert_eq!(long.replace("=\r\n", ""), "=C3=A9".repeat(100));
    }

    #[test]
    fn encoded_words_are_short_and_never_split_a_character() {
        let text = "Grüße aus Köln, 日本語 und 🎉 – ".repeat(5);
        for (charset, base64) in [("UTF-8", true), ("UTF-8", false)] {
            let words = encoded_words(&text, charset, base64);
            for word in words.split("\r\n ") {
                assert!(word.len() <= 75, "{word}");
            }
        }
        assert_eq!(
            encoded_words("é a", "iso-8859-1", false),
            "=?iso-8859-1?Q?=E9_a?="
        );
        assert_eq!(
            encoded_words("日", "ISO-2022-JP", true),
            "=?ISO-2022-JP?B?GyRCRnwbKEI=?="
        );
    }

    #[test]
    fn headers_are_folded_at_blanks() {
        let mut out = Vec::new();
        header(&mut out, "Subject", &"word ".repeat(40));
        let text = String::from_utf8(out).unwrap();
        assert!(text.lines().all(|l| l.len() <= 78), "{text}");
        assert_eq!(
            text.replace("\r\n ", " "),
            format!("Subject: {}\r\n", "word ".repeat(40))
        );
    }

    #[test]
    fn long_lines_are_wrapped_and_code_is_not() {
        assert_eq!(
            wrap("aa bb cc\n    code that is long", 5),
            ["aa bb", "cc", "    code that is long"]
        );
        assert_eq!(wrap("averylongword b", 5), ["averylongword", "b"]);
    }
}
