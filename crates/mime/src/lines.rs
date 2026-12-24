//! Content lines: the syntax that iCalendar (RFC 5545) and vCard (RFC 6350) share.

use crate::charset::truncate_str;
use crate::headers::field::is_reordering;
use std::borrow::Cow;

const MAX_PARAMS: usize = 50;
/// Octets in a line that we write, without the line break.
const WIDTH: usize = 75;

/// `GROUP.NAME;PARAM=value,"value":value`
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Line {
    /// Lower-case. Address books use it to attach a label to another line.
    pub group: Option<String>,
    /// Upper-case.
    pub name: String,
    /// Names in upper case. One without a value, as in vCard 2.1, has the name `TYPE`.
    pub params: Vec<(String, String)>,
    /// As it was sent, unfolded.
    pub value: String,
}

impl Line {
    pub(crate) fn new(name: &str, value: impl Into<String>) -> Self {
        Self {
            group: None,
            name: name.to_owned(),
            params: Vec::new(),
            value: value.into(),
        }
    }

    pub(crate) fn with(mut self, param: &str, value: &str) -> Self {
        self.params.push((param.to_owned(), value.to_owned()));
        self
    }

    pub(crate) fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// The value as text of several lines.
    pub(crate) fn text(&self) -> String {
        clean_text(&unescape(&self.value))
    }

    /// Appends the line, folded.
    pub(crate) fn write(&self, out: &mut String) {
        let mut line = String::new();
        if let Some(group) = &self.group {
            line.push_str(group);
            line.push('.');
        }
        line.push_str(&self.name);
        for (name, value) in &self.params {
            // A quote cannot be written at all, other than with the escapes of RFC 6868, which
            // few programs know.
            let value: String = value
                .chars()
                .map(|c| if c == '"' { '\'' } else { c })
                .filter(|c| !c.is_control())
                .collect();
            let quote = if value.contains([',', ';', ':']) {
                "\""
            } else {
                ""
            };
            line.push_str(&format!(";{name}={quote}{value}{quote}"));
        }
        line.push(':');
        line.extend(self.value.chars().filter(|c| is_allowed(*c)));
        fold(&line, out);
    }
}

/// Appends a line that is complete except for being folded.
pub(crate) fn fold(line: &str, out: &mut String) {
    let mut rest = line;
    let mut width = WIDTH;
    loop {
        let chunk = truncate_str(rest, width);
        out.push_str(chunk);
        out.push_str("\r\n");
        rest = rest.get(chunk.len()..).unwrap_or_default();
        if rest.is_empty() {
            break;
        }
        out.push(' ');
        width = WIDTH - 1;
    }
}

/// Joins folded lines while they are still bytes. Some programs fold in the middle of a character,
/// which could not be decoded any more.
pub(crate) fn unfold(data: &[u8]) -> Cow<'_, [u8]> {
    let is_utf16 = data.starts_with(b"\xff\xfe") || data.starts_with(b"\xfe\xff");
    let is_fold = |rest: &[u8]| matches!(rest, [b'\n', b' ' | b'\t', ..]);
    if is_utf16 || !memchr::memchr_iter(b'\n', data).any(|at| data.get(at..).is_some_and(is_fold)) {
        return Cow::Borrowed(data);
    }
    let mut out = Vec::with_capacity(data.len());
    let mut rest = data;
    while let Some((line, end)) =
        memchr::memchr(b'\n', rest).and_then(|at| rest.split_at_checked(at))
    {
        if is_fold(end) {
            out.extend_from_slice(line.strip_suffix(b"\r").unwrap_or(line));
            rest = end.get(2..).unwrap_or_default();
        } else {
            out.extend_from_slice(line);
            out.push(b'\n');
            rest = end.get(1..).unwrap_or_default();
        }
    }
    out.extend_from_slice(rest);
    Cow::Owned(out)
}

/// Splits a text into its lines. What is not a content line is left out.
pub(crate) fn lines(text: &str) -> impl Iterator<Item = Line> + '_ {
    let mut raw = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .peekable();
    std::iter::from_fn(move || {
        let mut line = raw.next()?.to_owned();
        while let Some(more) = raw.next_if(|l| l.starts_with([' ', '\t'])) {
            line.push_str(more.get(1..).unwrap_or_default());
        }
        // vCard 2.1 folds quoted-printable in its own way.
        let params = line.split(':').next().unwrap_or_default();
        if line.ends_with('=') && params.to_ascii_uppercase().contains("QUOTED-PRINTABLE") {
            while line.ends_with('=') {
                line.pop();
                match raw.next() {
                    Some(more) => line.push_str(more),
                    None => break,
                }
            }
        }
        line.retain(is_allowed);
        Some(line)
    })
    .filter_map(|line| parse(&line))
}

fn is_allowed(c: char) -> bool {
    !c.is_control() || c == '\t'
}

fn parse(line: &str) -> Option<Line> {
    let end = line.find([';', ':'])?;
    let (name, mut rest) = line.split_at_checked(end)?;
    let (group, name) = match name.rsplit_once('.') {
        Some((group, name)) => (Some(group.trim().to_ascii_lowercase()), name),
        None => (None, name),
    };
    let name = name
        .trim_start_matches('\u{feff}')
        .trim()
        .to_ascii_uppercase();
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    let mut params = Vec::new();
    while let Some(after) = rest.strip_prefix(';') {
        let end = after.find(['=', ';', ':']).unwrap_or(after.len());
        let (param, tail) = after.split_at_checked(end)?;
        let (value, tail) = match tail.strip_prefix('=') {
            Some(value) => param_value(value),
            None => (param.trim().to_owned(), tail),
        };
        let param = if param.trim() == value {
            "TYPE".to_owned()
        } else {
            param.trim().to_ascii_uppercase()
        };
        if params.len() < MAX_PARAMS {
            params.push((param, value));
        }
        rest = tail;
    }
    let value = rest.strip_prefix(':')?.to_owned();
    Some(Line {
        group,
        name,
        params,
        value,
    })
}

/// A list of values, some of them in quotes. The list is returned as it is, without the quotes.
fn param_value(text: &str) -> (String, &str) {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find(['"', ';', ':']) {
        let (before, tail) = rest.split_at_checked(i).unwrap_or((rest, ""));
        out.push_str(before);
        let Some(inner) = tail.strip_prefix('"') else {
            return (uncaret(&out), tail);
        };
        match inner.split_once('"') {
            Some((quoted, after)) => {
                out.push_str(quoted);
                rest = after;
            }
            // A stray quote.
            None => rest = inner,
        }
    }
    out.push_str(rest);
    (uncaret(&out), "")
}

/// RFC 6868.
fn uncaret(value: &str) -> String {
    if !value.contains('^') {
        return value.trim().to_owned();
    }
    value
        .replace("^'", "\"")
        .replace("^n", " ")
        .replace("^^", "^")
        .trim()
        .to_owned()
}

pub(crate) fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n' | 'N') => out.push('\n'),
            Some(c @ ('\\' | ',' | ';' | ':' | '"')) => out.push(c),
            Some(c) => out.extend(['\\', c]),
            None => out.push('\\'),
        }
    }
    out
}

pub(crate) fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.replace("\r\n", "\n").chars() {
        match c {
            '\\' | ',' | ';' => out.extend(['\\', c]),
            '\n' | '\r' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out
}

/// Splits a value at a separator that is not escaped.
pub(crate) fn split(value: &str, separator: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut escaped = false;
    for (i, c) in value.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == separator {
            out.push(value.get(start..i).unwrap_or_default());
            start = i + c.len_utf8();
        }
    }
    out.push(value.get(start..).unwrap_or_default());
    out
}

fn clean_text(text: &str) -> String {
    let mut out: String = text
        .replace("\r\n", "\n")
        .chars()
        .filter(|c| (!c.is_control() || matches!(c, '\n' | '\t')) && !is_reordering(*c))
        .collect();
    out.truncate(out.trim_end().len());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(text: &str) -> Line {
        lines(text).next().unwrap()
    }

    #[test]
    fn folded_quoted_and_escaped() {
        let l = one(
            "ATTENDEE;CN=\"Doe, John; Dr.\";role=REQ-PARTICIPANT;X=\"a:b\",c:mai\r\n lto:j@x.org\r\nX:y",
        );
        assert_eq!(l.name, "ATTENDEE");
        assert_eq!(l.param("CN"), Some("Doe, John; Dr."));
        assert_eq!(l.param("ROLE"), Some("REQ-PARTICIPANT"));
        assert_eq!(l.param("X"), Some("a:b,c"));
        assert_eq!(l.value, "mailto:j@x.org");
        assert_eq!(
            one("DESCRIPTION:a\\, b\\; c\\nd \\\\n \\x\\").text(),
            "a, b; c\nd \\n \\x\\"
        );
        assert_eq!(
            one("item1.TEL;HOME;type=voice:1").params,
            [
                ("TYPE".into(), "HOME".into()),
                ("TYPE".into(), "voice".into())
            ]
        );
        assert_eq!(one("item1.TEL:1").group.as_deref(), Some("item1"));
        assert_eq!(one("X;CN=a^'b^':v").param("CN"), Some("a\"b\""));
    }

    #[test]
    fn quoted_printable_goes_on_in_the_next_line() {
        let mut l = lines("N;ENCODING=QUOTED-PRINTABLE:M=C3=\n=BC=\nx\nTEL:1=\nNOTE:x");
        assert_eq!(l.next().unwrap().value, "M=C3=BCx");
        assert_eq!(l.next().unwrap().value, "1=");
        assert_eq!(l.next().unwrap().value, "x");
        assert_eq!(lines("FN:QUOTED-PRINTABLE=\nTEL:1").count(), 2);
    }

    #[test]
    fn damaged_lines_are_skipped() {
        for text in [
            "", ":", "x", ";", "A;", "A;B", "A;B=", "A;B=\"", "\u{e4}:x", " :x", "A;=:",
        ] {
            for l in lines(text) {
                assert!(!l.name.is_empty());
            }
        }
        assert_eq!(lines("junk\nA:1\n\nB;C:2").count(), 2);
    }

    #[test]
    fn what_we_write_can_be_read() {
        let l = Line::new(
            "SUMMARY",
            escape("a,b;c\\d\ne \u{e4}\u{f6}\u{fc}".repeat(20).as_str()),
        )
        .with("CN", "x \"y\"; z")
        .with("L", "de");
        let mut out = String::new();
        l.write(&mut out);
        assert!(out.lines().all(|l| l.len() <= 75), "{out}");
        let back = one(&out);
        assert_eq!(back.text(), "a,b;c\\d\ne \u{e4}\u{f6}\u{fc}".repeat(20));
        assert_eq!(back.param("CN"), Some("x 'y'; z"));
    }

    #[test]
    fn nothing_written_starts_a_new_line() {
        let mut out = String::new();
        Line::new("UID", "a\r\nBEGIN:VEVENT")
            .with("CN", "x\r\ny")
            .write(&mut out);
        assert_eq!(out, "UID;CN=xy:aBEGIN:VEVENT\r\n");
    }

    #[test]
    fn splits_at_plain_separators_only() {
        assert_eq!(split("a\\;b;c;;", ';'), ["a\\;b", "c", "", ""]);
        assert_eq!(split("\\\\;b", ';'), ["\\\\", "b"]);
    }
    #[test]
    fn unfolding_restores_characters() {
        let text = "SUMMARY:Gr\u{fc}\u{df}e \u{1f384}\r\nX:1\r\n";
        // Folded at every position within the first line.
        for at in 1..text.find('\r').unwrap() {
            let (a, b) = text.as_bytes().split_at(at);
            for fold in ["\r\n ", "\n\t"] {
                let folded = [a, fold.as_bytes(), b].concat();
                assert_eq!(*unfold(&folded), *text.as_bytes(), "{at}");
            }
        }
        assert!(matches!(unfold(b"A:1\r\nB:2"), Cow::Borrowed(_)));
        assert_eq!(*unfold(b"A:\n \n  x\n \n"), *b"A: x\n");
        assert_eq!(*unfold(b"\n "), *b"");
        let utf16 = b"\xfe\xff\x00A\x0a\x20";
        assert_eq!(*unfold(utf16), *utf16);
    }
}
