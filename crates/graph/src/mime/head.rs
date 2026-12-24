//! Header fields and their parameters.

use encoding_rs::Encoding;
use pr_types::TransferEncoding;
use std::collections::BTreeMap;

/// Fields we look at in one header. Real ones have less than a hundred.
const MAX_FIELDS: usize = 2000;
const MAX_PARAMS: usize = 100;

/// The header of a message or a part.
#[derive(Debug, Clone, Default)]
pub(crate) struct Head {
    /// Names in lower case, values without line breaks.
    fields: Vec<(String, String)>,
}

/// A value with parameters, such as `text/plain; charset=utf-8`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Value {
    /// In lower case.
    pub value: String,
    params: BTreeMap<String, String>,
}

impl Value {
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params.get(name).map(String::as_str)
    }
}

impl Head {
    pub fn parse(raw: &[u8]) -> Self {
        let mut fields: Vec<(String, String)> = Vec::new();
        for line in raw.split(|b| *b == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.starts_with(b" ") || line.starts_with(b"\t") {
                if let Some((_, value)) = fields.last_mut() {
                    value.push_str(&String::from_utf8_lossy(line));
                }
            } else if let Some(at) = line.iter().position(|b| *b == b':')
                && fields.len() < MAX_FIELDS
            {
                let (name, value) = line.split_at(at);
                let name = String::from_utf8_lossy(name).trim().to_ascii_lowercase();
                let value = String::from_utf8_lossy(value.get(1..).unwrap_or_default())
                    .trim_start()
                    .to_owned();
                fields.push((name, value));
            }
        }
        Self { fields }
    }

    pub fn get(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    fn value(&self, name: &str) -> Value {
        self.get(name).map(parameters).unwrap_or_default()
    }

    /// `text/plain` if there is none or no valid one, as RFC 2045 says.
    pub fn content_type(&self) -> Value {
        let v = self.value("content-type");
        match v.value.split_once('/') {
            Some((a, b)) if !a.is_empty() && !b.is_empty() => v,
            _ => Value {
                value: "text/plain".into(),
                ..v
            },
        }
    }

    pub fn disposition(&self) -> Value {
        self.value("content-disposition")
    }

    pub fn encoding(&self) -> TransferEncoding {
        TransferEncoding::parse(self.get("content-transfer-encoding").unwrap_or_default())
    }

    /// Without angle brackets.
    pub fn content_id(&self) -> Option<&str> {
        let id = self.get("content-id")?.trim().trim_matches(['<', '>']);
        (!id.is_empty()).then_some(id)
    }

    pub fn file_name(&self) -> Option<String> {
        let (disposition, kind) = (self.disposition(), self.content_type());
        let name = disposition.param("filename").or(kind.param("name"))?;
        Some(encoded_words(name)).filter(|n| !n.trim().is_empty())
    }
}

/// RFC 2045 with the extensions of RFC 2231: other character sets, and values in several pieces.
fn parameters(text: &str) -> Value {
    let mut pieces = Vec::new();
    let mut rest = text;
    while let Some(at) = end_of(rest) {
        let (one, more) = rest.split_at(at);
        pieces.push(one);
        rest = more.get(1..).unwrap_or_default();
    }
    pieces.push(rest);
    let mut pieces = pieces.into_iter();
    let value = pieces
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    let mut plain: BTreeMap<String, String> = BTreeMap::new();
    let mut parts: BTreeMap<String, BTreeMap<u32, (String, bool)>> = BTreeMap::new();
    for one in pieces.take(MAX_PARAMS) {
        let Some((name, value)) = one.split_once('=') else {
            continue;
        };
        let (name, value) = (name.trim().to_ascii_lowercase(), unquote(value.trim()));
        let (name, encoded) = match name.strip_suffix('*') {
            Some(name) => (name.to_owned(), true),
            None => (name, false),
        };
        match name
            .rsplit_once('*')
            .and_then(|(n, i)| Some((n.to_owned(), i.parse::<u32>().ok()?)))
        {
            Some((name, i)) => {
                parts.entry(name).or_default().insert(i, (value, encoded));
            }
            None if encoded => {
                parts.entry(name).or_default().insert(0, (value, true));
            }
            None => {
                plain.entry(name).or_insert(value);
            }
        }
    }
    // The extended form says more than the one for old programs.
    for (name, pieces) in parts {
        let mut charset = String::new();
        let mut bytes = Vec::new();
        for (n, (value, encoded)) in pieces.into_values().enumerate() {
            let mut value = value.as_str();
            if encoded && n == 0 {
                let mut it = value.splitn(3, '\'');
                if let (Some(c), Some(_), Some(v)) = (it.next(), it.next(), it.next()) {
                    (charset, value) = (c.to_owned(), v);
                }
            }
            if encoded {
                percent(value, &mut bytes)
            } else {
                bytes.extend_from_slice(value.as_bytes())
            }
        }
        plain.insert(name, decode(&bytes, Some(&charset)));
    }
    Value {
        value,
        params: plain,
    }
}

/// The next semicolon that is not inside of quotes.
fn end_of(s: &str) -> Option<usize> {
    let (mut quoted, mut escaped) = (false, false);
    for (i, b) in s.bytes().enumerate() {
        match b {
            _ if escaped => escaped = false,
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            b';' if !quoted => return Some(i),
            _ => {}
        }
    }
    None
}

fn unquote(s: &str) -> String {
    let Some(inner) = s.strip_prefix('"') else {
        // What comes after the value is a comment, or nonsense.
        return s
            .split([' ', '\t', '('])
            .next()
            .unwrap_or_default()
            .to_owned();
    };
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => break,
            '\\' => out.extend(chars.next()),
            c => out.push(c),
        }
    }
    out
}

fn percent(s: &str, out: &mut Vec<u8>) {
    let mut bytes = s.bytes();
    while let Some(b) = bytes.next() {
        let hex = |b: u8| (b as char).to_digit(16);
        let mut ahead = bytes.clone();
        match (b, ahead.next().and_then(hex), ahead.next().and_then(hex)) {
            (b'%', Some(a), Some(b)) => {
                out.push((a * 16 + b) as u8);
                bytes = ahead;
            }
            _ => out.push(b),
        }
    }
}

/// Encoded words (RFC 2047) have no place in a parameter, but many programs put them there.
pub(crate) fn encoded_words(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(at) = rest.find("=?") {
        let (before, word) = rest.split_at(at);
        let mut it = word.get(2..).unwrap_or_default().splitn(4, '?');
        let (Some(charset), Some(kind), Some(text), Some(after)) =
            (it.next(), it.next(), it.next(), it.next())
        else {
            break;
        };
        let Some(after) = after.strip_prefix('=') else {
            break;
        };
        if !(before.trim().is_empty() && !out.is_empty()) {
            out.push_str(before);
        }
        let bytes = if kind.eq_ignore_ascii_case("b") {
            pr_types::transfer::TransferDecoder::decode(TransferEncoding::Base64, text.as_bytes())
        } else {
            let mut bytes = Vec::new();
            percent(&text.replace('_', " ").replace('=', "%"), &mut bytes);
            bytes
        };
        out.push_str(&decode(&bytes, Some(charset)));
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Text in its declared character set. Without one, or with one that nobody knows, it is UTF-8 if it
/// can be, and else what most old programs used.
pub(crate) fn decode(bytes: &[u8], charset: Option<&str>) -> String {
    let declared = charset.and_then(|c| Encoding::for_label(c.trim().as_bytes()));
    if let Ok(text) = std::str::from_utf8(bytes)
        && declared.is_none_or(|e| e.is_ascii_compatible())
        && (declared.is_none() || declared == Some(encoding_rs::UTF_8) || text.is_ascii())
        && declared != Some(encoding_rs::ISO_2022_JP)
    {
        return text.strip_prefix('\u{feff}').unwrap_or(text).to_owned();
    }
    let encoding = declared.unwrap_or(encoding_rs::WINDOWS_1252);
    encoding.decode(bytes).0.into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(header: &str) -> Option<String> {
        Head::parse(header.as_bytes()).file_name()
    }

    #[test]
    fn names_of_files() {
        for (header, expected) in [
            (
                "Content-Disposition: attachment; filename=\"a;b \\\"c\\\".txt\"\r\n",
                Some("a;b \"c\".txt"),
            ),
            (
                "Content-Disposition: attachment; filename*=utf-8''%C3%A4%20b.txt; filename=\"x\"\r\n",
                Some("ä b.txt"),
            ),
            (
                "Content-Disposition: attachment;\r\n filename*0*=iso-8859-1'de'%E4;\r\n filename*1=\"b.txt\"\r\n",
                Some("äb.txt"),
            ),
            (
                "Content-Type: image/png; name=\"=?utf-8?B?w6QucG5n?=\"\r\n",
                Some("ä.png"),
            ),
            (
                "Content-Type: image/png; name=\"=?utf-8?Q?a_b?= =?utf-8?Q?c=2Epng?=\"\r\n",
                Some("a bc.png"),
            ),
            (
                "Content-Type: image/png; name=x.png (comment)\r\n",
                Some("x.png"),
            ),
            ("Content-Type: image/png; name=\"\"\r\n", None),
            ("Content-Type: image/png\r\n", None),
            (
                "Content-Disposition: attachment; filename=\"=?broken\"\r\n",
                Some("=?broken"),
            ),
        ] {
            assert_eq!(name(header).as_deref(), expected, "{header}");
        }
    }

    #[test]
    fn types() {
        let kind = |h: &str| Head::parse(h.as_bytes()).content_type();
        assert_eq!(kind("").value, "text/plain");
        assert_eq!(kind("Content-Type: text\r\n").value, "text/plain");
        let v = kind("content-type: Multipart/Mixed;\r\n\tBoundary=\"a b\"; charset = UTF-8\r\n");
        assert_eq!(
            (v.value.as_str(), v.param("boundary"), v.param("charset")),
            ("multipart/mixed", Some("a b"), Some("UTF-8"))
        );
        let head = Head::parse(b"Content-ID: <a@b>\r\nContent-Transfer-Encoding: BASE64\r\n");
        assert_eq!(
            (head.content_id(), head.encoding()),
            (Some("a@b"), TransferEncoding::Base64)
        );
    }

    #[test]
    fn character_sets() {
        assert_eq!(decode(b"\xe4", Some("iso-8859-1")), "ä");
        assert_eq!(decode("ä".as_bytes(), None), "ä");
        assert_eq!(decode("ä".as_bytes(), Some("us-ascii")), "Ã¤");
        assert_eq!(decode(b"\xe4", Some("nonsense")), "ä");
        assert_eq!(decode(b"\x1b$B$\"\x1b(B", Some("iso-2022-jp")), "あ");
        assert_eq!(decode(b"\xff\xfea\0", Some("utf-16")), "a");
        assert_eq!(decode(b"\xef\xbb\xbfa", Some("utf-8")), "a");
    }

    #[test]
    fn nothing_panics() {
        let alphabet = b"=?*;\"\\'% a0:\r\n\xe4B/-";
        let mut x = 1u32;
        let mut next = |n: usize| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 16) as usize % n
        };
        for _ in 0..20_000 {
            let line: Vec<u8> = (0..next(40))
                .map(|_| alphabet[next(alphabet.len())])
                .collect();
            let head = Head::parse(&[b"Content-Disposition: x;filename", &line[..]].concat());
            let _ = (head.file_name(), head.content_type(), head.content_id());
        }
    }
}
