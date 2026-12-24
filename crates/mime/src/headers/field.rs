//! Splitting a header block into fields, and decoding unstructured values.

use crate::charset;
use mail_parser::HeaderForm;
use std::borrow::Cow;

/// A header block larger than this is an attack; the rest is ignored.
const MAX_BLOCK: usize = 1 << 20;
const MAX_FIELDS: usize = 5000;

/// One header field. The value is as in the message, with folding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Field<'a> {
    pub name: &'a str,
    pub value: &'a [u8],
}

impl Field<'_> {
    pub(crate) fn is(&self, name: &str) -> bool {
        self.name.eq_ignore_ascii_case(name)
    }
}

/// The fields of a header block, up to the first empty line. Lines that are not fields, such as
/// the `From ` line of a mailbox file, are skipped together with their continuations.
pub(crate) fn fields(raw: &[u8]) -> impl Iterator<Item = Field<'_>> {
    let block = raw.get(..MAX_BLOCK).unwrap_or(raw);
    Fields { block, pos: 0 }.take(MAX_FIELDS)
}

struct Fields<'a> {
    block: &'a [u8],
    pos: usize,
}

/// The line at `pos` without its line ending, and where the next one starts.
fn line(block: &[u8], pos: usize) -> Option<(&[u8], usize)> {
    let rest = block.get(pos..).filter(|r| !r.is_empty())?;
    let (line, next) = match memchr::memchr(b'\n', rest) {
        Some(i) => (rest.get(..i)?, pos + i + 1),
        None => (rest, block.len()),
    };
    Some((line.strip_suffix(b"\r").unwrap_or(line), next))
}

fn is_continuation(line: &[u8]) -> bool {
    matches!(line.first(), Some(b' ' | b'\t'))
}

impl<'a> Iterator for Fields<'a> {
    type Item = Field<'a>;

    fn next(&mut self) -> Option<Field<'a>> {
        loop {
            let start = self.pos;
            let (first, mut next) = line(self.block, start)?;
            if first.is_empty() {
                self.pos = self.block.len();
                return None;
            }
            let mut end = start + first.len();
            while let Some((more, after)) = line(self.block, next) {
                if !is_continuation(more) {
                    break;
                }
                end = next + more.len();
                next = after;
            }
            self.pos = next;

            let Some(colon) = memchr::memchr(b':', first) else {
                continue;
            };
            // White space before the colon is obsolete but legal.
            let Some(name) = first.get(..colon).map(<[u8]>::trim_ascii_end) else {
                continue;
            };
            let valid = !name.is_empty() && name.iter().all(|b| (33..=126).contains(b));
            let (Some(value), Ok(name)) = (
                self.block.get(start + colon + 1..end),
                std::str::from_utf8(name),
            ) else {
                continue;
            };
            if valid {
                return Some(Field { name, value });
            }
        }
    }
}

/// Unfolds a value and makes it text, without interpreting encoded words.
pub(crate) fn unfold(value: &[u8], fallback: Option<&str>) -> String {
    let text = charset::decode_header(value, fallback);
    let mut out = String::with_capacity(text.len());
    let mut fold = false;
    for c in text.trim().chars() {
        match c {
            '\r' | '\n' => fold = true,
            ' ' | '\t' if fold => {}
            _ => {
                if fold {
                    out.push(' ');
                    fold = false;
                }
                out.push(if c == '\t' { ' ' } else { c });
            }
        }
    }
    out
}

/// Decodes an unstructured value such as the subject: folding, RFC 2047 in the forms it comes in,
/// raw 8-bit text. The result is a single line without control characters.
pub(crate) fn text(value: &[u8], fallback: Option<&str>) -> String {
    let raw = charset::decode_header(value, fallback);
    clean_line(&decode_words(&raw))
}

/// Replaces RFC 2047 encoded words.
pub(crate) fn decode_words(raw: &str) -> Cow<'_, str> {
    if !raw.contains("=?") {
        return Cow::Borrowed(raw);
    }
    let raw = close_cut_word(raw);
    let parsed = HeaderForm::Text.parse(raw.as_bytes());
    match parsed.value().as_text() {
        Some(t) => Cow::Owned(t.to_owned()),
        None => Cow::Owned(raw.into_owned()),
    }
}

/// Some mailers cut long subjects without regard for encoded words. Terminating the last one
/// recovers what is left of it.
fn close_cut_word(raw: &str) -> Cow<'_, str> {
    let Some(start) = raw.rfind("=?") else {
        return Cow::Borrowed(raw);
    };
    let word = raw.get(start + 2..).unwrap_or_default();
    // `charset?encoding?text`: complete if a terminator follows the second question mark.
    let mut parts = word.splitn(3, '?');
    let (Some(charset), Some(encoding), Some(text)) = (parts.next(), parts.next(), parts.next())
    else {
        return Cow::Borrowed(raw);
    };
    let cut = !charset.is_empty()
        && matches!(encoding, "b" | "B" | "q" | "Q")
        && !text.contains("?=")
        && !text.contains([' ', '\t', '\r', '\n']);
    if !cut {
        return Cow::Borrowed(raw);
    }
    // `=?utf-8?B?...?` lost only the last character; an escape may have been cut in half.
    let mut fixed = raw.trim_end_matches('?').to_owned();
    if encoding.eq_ignore_ascii_case("q") {
        let tail = fixed.len().saturating_sub(2);
        if let Some(i) = fixed.get(tail..).and_then(|t| t.find('=')) {
            fixed.truncate(tail + i);
        }
    }
    fixed.push_str("?=");
    Cow::Owned(fixed)
}

/// A single line fit for display: no control characters, single spaces, and none of the marks
/// that reorder the text around them, which are used to disguise names and file types.
pub(crate) fn clean_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            ' ' | '\t' | '\r' | '\n' | '\u{2028}' | '\u{2029}' => {
                if !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            c if c.is_control() || is_reordering(c) => {}
            _ => out.push(c),
        }
    }
    let trimmed = out.trim();
    if trimmed.len() == out.len() {
        out
    } else {
        trimmed.to_owned()
    }
}

/// Embeddings, overrides and isolates, plus the byte order mark. Directional *marks* stay: they
/// are needed for correct Hebrew and Arabic and cannot flip other text.
pub(crate) fn is_reordering(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(raw: &str) -> Vec<(String, String)> {
        fields(raw.as_bytes())
            .map(|f| (f.name.to_owned(), unfold(f.value, None)))
            .collect()
    }

    #[test]
    fn raw_bytes_in_encoded_words_have_the_charset_of_the_word() {
        for (raw, fallback) in [
            (&b"=?iso-8859-1?Q?Gr\xfc=DFe_an_J\xf6rg?="[..], None),
            (b"=?iso-8859-1?q?Gr\xfc=DFe_an_J\xf6rg?=", Some("koi8-r")),
            // One of them outside.
            (b"=?iso-8859-1?Q?Gr=FC=DFe_an?= J\xf6rg", Some("iso-8859-1")),
            (
                b"=?iso-8859-1?Q?Gr\xfc=DFe_an_J?= =?iso-8859-1?Q?\xf6rg?=",
                None,
            ),
            ("=?utf-8?Q?Grüße_an_Jörg?=".as_bytes(), Some("koi8-r")),
        ] {
            assert_eq!(text(raw, fallback), "Grüße an Jörg", "{raw:x?}");
        }
        assert_eq!(text(b"=?koi8-r?Q?\xf0\xd2\xc9?= \xf6", None), "При ö");
    }

    #[test]
    fn many_raw_words_cost_linear_time() {
        for word in [
            &b"=?u?q?\xff"[..],
            b"=?u?q?\xff?=",
            b"\xff=?",
            b"=?\xff?",
            b"=?u?b?\xff?= ",
        ] {
            let value = word.repeat(200_000);
            let took = crate::busy::busy(|| drop(text(&value, None)));
            assert!(took.as_secs() < 3, "{word:x?}: {took:?}");
        }
    }

    #[test]
    fn fields_are_split_and_unfolded() {
        let raw = "From mbox@x Mon Jan  1 00:00:00 2024\r\nSubject: one\r\n two\r\n\t three \r\nX-Empty:\r\nTo : a@x.org\r\n\r\nBody: no\r\n";
        assert_eq!(
            list(raw),
            [
                ("Subject".into(), "one two three".into()),
                ("X-Empty".into(), String::new()),
                ("To".into(), "a@x.org".into()),
            ]
        );
    }

    #[test]
    fn junk_lines_do_not_end_the_header_or_leak_into_it() {
        let raw = "A: 1\nthis is junk\n continued junk: x\n:no name\nbad name: x\nB: 2\n";
        assert_eq!(
            list(raw),
            [("A".into(), "1".into()), ("B".into(), "2".into())]
        );
        assert!(list("").is_empty());
        assert!(list("\r\nA: 1\r\n").is_empty());
        assert_eq!(list(" orphan\r\nA: 1"), [("A".into(), "1".into())]);
    }

    #[test]
    fn line_of_white_space_continues_the_field() {
        assert_eq!(list("A: 1\r\n \r\n 2\r\nB: 3\r\n")[0].1, "1 2");
    }

    #[test]
    fn number_and_size_of_fields_are_bounded() {
        let many = "X: 1\r\n".repeat(MAX_FIELDS * 2);
        assert_eq!(fields(many.as_bytes()).count(), MAX_FIELDS);
        let huge = format!("X: {}\r\nY: 1\r\n", "a".repeat(MAX_BLOCK));
        assert_eq!(fields(huge.as_bytes()).count(), 1);
    }

    #[test]
    fn encoded_words_in_all_their_broken_forms() {
        for (raw, want) in [
            ("=?utf-8?Q?caf=C3=A9?=", "café"),
            ("=?utf-8?q?a?= =?utf-8?q?b?=\r\n =?utf-8?q?c?= d", "abc d"),
            // A character split across two words.
            ("=?utf-8?B?8J+Y?= =?utf-8?B?gA==?=", "😀"),
            // No padding, no space around, language tag, spaces inside.
            ("x=?utf-8?B?w6k?=y", "xéy"),
            ("=?utf-8*en?Q?tagged?=", "tagged"),
            ("=?utf-8?Q?with space?=", "with space"),
            // Quoted although RFC 2047 forbids it.
            ("\"=?iso-8859-1?Q?Andr=E9?=\"", "\"André\""),
            // Cut off by a mailer that counts bytes.
            ("Re: =?utf-8?Q?caf=C3=A9_au_la", "Re: café au la"),
            ("=?utf-8?Q?caf=C3=A9_=C", "café"),
            ("=?utf-8?B?w6k=?=\r\n =?utf-8?B?w6k", "éé"),
            // Not encoded words at all.
            ("a =? b ?= c", "a =? b ?= c"),
            ("=?utf-8?X?abc?=", "=?utf-8?X?abc?="),
            ("1 + 1 =?", "1 + 1 =?"),
        ] {
            assert_eq!(text(raw.as_bytes(), None), want, "{raw:?}");
        }
    }

    #[test]
    fn control_and_reordering_characters_are_removed() {
        assert_eq!(text(b"=?utf-8?Q?a=0D=0ABcc:_x=00=07?=", None), "a Bcc: x");
        assert_eq!(
            text("invoice\u{202e}fdp.exe".as_bytes(), None),
            "invoicefdp.exe"
        );
        assert_eq!(text(b"  spaced \t out  ", None), "spaced out");
    }
}
