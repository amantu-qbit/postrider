//! Parameters of MIME headers, which is where the names of attachments are.
//!
//! A server passes them on as the sender wrote them, so all the ways to put text into a parameter
//! have to be understood here: extended values and continuations (RFC 2231), encoded words
//! (RFC 2047), which do not belong there but are most common, and plain bytes in some encoding.

use super::cursor::{Cursor, Value};
use base64::{
    Engine as _, alphabet, engine::DecodePaddingMode, engine::GeneralPurpose,
    engine::GeneralPurposeConfig,
};
use encoding_rs::{Encoding, UTF_8, WINDOWS_1252};

const MAX_PARAMS: usize = 200;
/// Longer than any file system allows.
const MAX_TEXT: usize = 1000;
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

#[derive(Debug, Default)]
pub(crate) struct Params(Vec<(String, Vec<u8>)>);

impl Params {
    /// Reads `("name" "value" …)` or `NIL`. Anything else is left where it is.
    pub fn parse(c: &mut Cursor<'_>) -> Self {
        let mut ahead = *c;
        let mut out = Self::default();
        match ahead.value() {
            Some(Value::List) => {
                while ahead.more() {
                    let Some(name) = ahead.nstring() else {
                        continue;
                    };
                    if !ahead.more() {
                        break;
                    }
                    if let Some(value) = ahead.nstring()
                        && out.0.len() < MAX_PARAMS
                    {
                        let name = String::from_utf8_lossy(&name).trim().to_ascii_lowercase();
                        out.0.push((name, value.into_owned()));
                    }
                }
                *c = ahead;
            }
            Some(Value::Nil) => *c = ahead,
            _ => {}
        }
        out
    }

    fn raw(&self, name: &str) -> Option<&[u8]> {
        self.0
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_slice())
    }

    /// A parameter that is a word, such as `charset`.
    pub fn word(&self, name: &str) -> Option<String> {
        let v = self.raw(name)?;
        let v: String = v
            .iter()
            .map(|b| char::from(*b))
            .filter(char::is_ascii_graphic)
            .take(100)
            .collect();
        let v = v.trim_matches(['"', '\'']);
        (!v.is_empty()).then(|| v.to_owned())
    }

    /// A parameter that is text for the user, such as `filename`.
    pub fn text(&self, name: &str) -> Option<String> {
        let text = self
            .extended(name)
            .or_else(|| Some(decode_words(self.raw(name)?)))?;
        clean(&text)
    }

    /// `name*=utf-8''…`, or `name*0*=…; name*1=…`.
    fn extended(&self, name: &str) -> Option<String> {
        let mut charset = String::new();
        let mut bytes = Vec::new();
        if let Some(value) = self.raw(&format!("{name}*")) {
            let (set, value) = split_charset(value);
            charset = set;
            percent_decode(value, &mut bytes);
        } else {
            for i in 0..MAX_PARAMS {
                if let Some(value) = self.raw(&format!("{name}*{i}*")) {
                    let value = if i == 0 {
                        let (set, value) = split_charset(value);
                        charset = set;
                        value
                    } else {
                        value
                    };
                    percent_decode(value, &mut bytes);
                } else if let Some(value) = self.raw(&format!("{name}*{i}")) {
                    bytes.extend_from_slice(value);
                } else {
                    break;
                }
            }
        }
        let text = decode_charset(&charset, &bytes);
        (!text.trim().is_empty()).then_some(text)
    }
}

/// Splits `utf-8'en'value`.
fn split_charset(v: &[u8]) -> (String, &[u8]) {
    let mut parts = v.splitn(3, |b| *b == b'\'');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(charset), Some(_), Some(value)) => {
            (String::from_utf8_lossy(charset).into_owned(), value)
        }
        // Somebody left the charset out.
        _ => (String::new(), v),
    }
}

fn hex(b: Option<&u8>) -> Option<u8> {
    u8::try_from(char::from(*b?).to_digit(16)?).ok()
}

fn percent_decode(v: &[u8], out: &mut Vec<u8>) {
    escape_decode(v, b'%', out);
}

/// Two hex digits after `mark` are a byte.
fn escape_decode(v: &[u8], mark: u8, out: &mut Vec<u8>) {
    let mut rest = v;
    while let Some((b, tail)) = rest.split_first() {
        rest = tail;
        if *b == mark
            && let (Some(h), Some(l)) = (hex(tail.first()), hex(tail.get(1)))
        {
            out.push(h << 4 | l);
            rest = tail.get(2..).unwrap_or_default();
        } else {
            out.push(*b);
        }
    }
}

/// Unknown charsets are treated as what they most often are.
fn decode_charset(label: &str, bytes: &[u8]) -> String {
    // RFC 2231 allows a language after the charset of an encoded word.
    let label = label.split('*').next().unwrap_or_default();
    match Encoding::for_label(label.trim().as_bytes()) {
        Some(e) if e != UTF_8 => e.decode_without_bom_handling(bytes).0.into_owned(),
        _ => plain(bytes),
    }
}

/// Bytes without a declared encoding.
fn plain(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => WINDOWS_1252
            .decode_without_bom_handling(bytes)
            .0
            .into_owned(),
    }
}

/// A header field that is text for the user, such as a subject.
pub(crate) fn header_text(v: &[u8]) -> Option<String> {
    clean(&decode_words(v))
}

/// One line without anything that cannot be seen. `None` if nothing is left.
fn clean(text: &str) -> Option<String> {
    let mut text: String = text.chars().filter(|c| !c.is_control()).collect();
    text.truncate(text.floor_char_boundary(MAX_TEXT));
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// Text with encoded words such as `=?utf-8?B?…?=`.
fn decode_words(v: &[u8]) -> String {
    let mut out = String::new();
    let mut rest = v;
    // The bytes of adjacent words with the same charset are put together first, because some
    // mailers cut characters in half.
    let mut open: Option<(String, Vec<u8>)> = None;
    let close = |open: &mut Option<(String, Vec<u8>)>, out: &mut String| {
        if let Some((charset, bytes)) = open.take() {
            out.push_str(&decode_charset(&charset, &bytes));
        }
    };
    while !rest.is_empty() {
        if let Some((charset, bytes, after)) = encoded_word(rest) {
            match &mut open {
                Some((c, b)) if c.eq_ignore_ascii_case(&charset) => b.extend(bytes),
                _ => {
                    close(&mut open, &mut out);
                    open = Some((charset, bytes));
                }
            }
            rest = after;
            continue;
        }
        let next = (1..rest.len())
            .find(|i| rest.get(*i..).is_some_and(|r| r.starts_with(b"=?")))
            .unwrap_or(rest.len());
        let (between, after) = rest.split_at_checked(next).unwrap_or((rest, &[]));
        // Space between two encoded words does not count.
        let is_gap =
            open.is_some() && between.trim_ascii().is_empty() && encoded_word(after).is_some();
        if !is_gap {
            close(&mut open, &mut out);
            out.push_str(&plain(between));
        }
        rest = after;
    }
    close(&mut open, &mut out);
    out
}

/// The word at the start of `v`: its charset, its content, and what follows.
fn encoded_word(v: &[u8]) -> Option<(String, Vec<u8>, &[u8])> {
    let mut parts = v.strip_prefix(b"=?")?.splitn(3, |b| *b == b'?');
    let (charset, encoding, tail) = (parts.next()?, parts.next()?, parts.next()?);
    let end = tail.windows(2).position(|w| w == b"?=")?;
    let (text, after) = tail.split_at_checked(end)?;
    let bytes = match encoding {
        b"b" | b"B" => BASE64
            .decode(
                text.iter()
                    .copied()
                    .filter(|b| !b.is_ascii_whitespace())
                    .collect::<Vec<u8>>(),
            )
            .ok()?,
        b"q" | b"Q" => {
            let text: Vec<u8> = text
                .iter()
                .map(|b| if *b == b'_' { b' ' } else { *b })
                .collect();
            let mut out = Vec::with_capacity(text.len());
            escape_decode(&text, b'=', &mut out);
            out
        }
        _ => return None,
    };
    Some((
        String::from_utf8_lossy(charset).into_owned(),
        bytes,
        after.get(2..).unwrap_or_default(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(list: &[u8]) -> Option<String> {
        Params::parse(&mut Cursor::new(list)).text("filename")
    }

    #[test]
    fn names_of_files_in_every_encoding() {
        for (list, want) in [
            (&br#"("filename" "a b.txt")"#[..], "a b.txt"),
            (br#"("FILENAME*" "UTF-8''%e2%82%ac%20rates.txt")"#, "€ rates.txt"),
            (br#"("filename*" "iso-8859-1'en'%A3%20rates")"#, "£ rates"),
            (br#"("filename*0*" "us-ascii'en'This%20is" "filename*1*" "%20***fun*** " "filename*2" "isn't it!")"#, "This is ***fun*** isn't it!"),
            (br#"("filename*1" "b.txt" "filename*0" "a")"#, "ab.txt"),
            (br#"("filename" "fallback.txt" "filename*" "UTF-8''r%C3%A9al.txt")"#, "réal.txt"),
            (br#"("filename" "good.txt" "filename*" "")"#, "good.txt"),
            (br#"("filename" "=?utf-8?Q?R=C3=A9sum=C3=A9_1.pdf?=")"#, "Résumé 1.pdf"),
            (br#"("filename" "=?UTF-8?B?w4RyZ2Vy?= =?UTF-8?B?LnBkZg==?=")"#, "Ärger.pdf"),
            (br#"("filename" "=?utf-8?B?w4Q?= x =?utf-8?Q?=C3?= =?utf-8?Q?=96?=")"#, "Ä x Ö"),
            (br#"("filename" "=?koi8-r?B?8NLJ18XU?=.doc")"#, "Привет.doc"),
            (br#"("filename" "=?utf-8?X?nonsense?= =?broken")"#, "=?utf-8?X?nonsense?= =?broken"),
            ("(\"filename\" \"Übung.txt\")".as_bytes(), "Übung.txt"),
            (b"(\"filename\" \"\xdcbung.txt\")", "Übung.txt"),
            (b"(\"filename\" {9}\r\na\"b\r\n.txt)", "a\"b.txt"),
            (br#"("filename*" "utf-8''100%.txt")"#, "100%.txt"),
        ] {
            assert_eq!(name(list).as_deref(), Some(want), "{}", String::from_utf8_lossy(list));
        }
        assert_eq!(name(b"(\"filename\" \"\")"), None);
        assert_eq!(name(b"(\"filename\" NIL \"name\")"), None);
        assert_eq!(name(b"NIL"), None);
    }

    #[test]
    fn what_is_no_list_is_not_consumed() {
        let mut c = Cursor::new(b"\"id\" NIL rest");
        Params::parse(&mut c);
        assert_eq!(c.nstring().as_deref(), Some(&b"id"[..]));
        Params::parse(&mut c);
        assert_eq!(c.word(), b"rest");
    }

    #[test]
    fn words() {
        let p = Params::parse(&mut Cursor::new(
            br#"("charset" "'utf-8'" "x" "" "method" REQUEST)"#,
        ));
        assert_eq!(p.word("charset").as_deref(), Some("utf-8"));
        assert_eq!(p.word("x"), None);
        assert_eq!(p.word("method").as_deref(), Some("REQUEST"));
    }

    #[test]
    fn long_names_are_cut_between_characters() {
        let long = format!("(\"filename\" \"{}\")", "ä".repeat(2000));
        assert_eq!(name(long.as_bytes()).map(|n| n.len()), Some(1000));
    }
}
