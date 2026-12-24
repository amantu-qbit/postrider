//! Splits a stream of bytes into tags and text.

use super::{is_allowed, local};
use pr_types::{Error, Result};
use quick_xml::events::BytesStart;
use quick_xml::parser::{ElementParser, Parser};

/// Longest tag with its attributes, comment or processing instruction.
const MAX_TAG: usize = 64 * 1024;
/// Deepest nesting. Answers have about 20 levels.
const MAX_DEPTH: usize = 100;
/// Most attributes read of one tag.
const MAX_ATTRIBUTES: usize = 64;
/// Longest reference: `&#x10FFFF;` with a few leading zeros.
const MAX_REFERENCE: usize = 16;

/// What comes next in the document.
#[derive(Debug, PartialEq)]
pub(crate) enum Token<'a> {
    Start(StartTag<'a>),
    /// A piece of text with references resolved. Long text arrives in several pieces.
    Text(&'a str),
    /// The end of the innermost element, also of one written as `<a/>`.
    End,
    /// The end of the outermost element. Another document may follow.
    EndOfDocument,
}

/// An opening tag.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct StartTag<'a> {
    content: &'a str,
    name_len: usize,
}

impl<'a> StartTag<'a> {
    /// Without the prefix.
    pub fn name(&self) -> &'a str {
        local(self.content.get(..self.name_len).unwrap_or_default())
    }

    /// Hands over every attribute, the name without its prefix and the value as it was written.
    /// [`resolve`] makes sense of the value.
    pub fn each(&self, mut take: impl FnMut(&str, &str) -> Result<()>) -> Result<()> {
        // `from_content` splits off the name, so an attribute called like the element is no problem.
        let tag = BytesStart::from_content(self.content, self.name_len);
        for (count, attribute) in tag.attributes().with_checks(false).enumerate() {
            let attribute = attribute.map_err(|_| damaged())?;
            if count == MAX_ATTRIBUTES {
                return Err(damaged());
            }
            take(local(attribute.key.0), &attribute.value)?;
        }
        Ok(())
    }

    /// The value of one attribute.
    pub fn attribute(&self, name: &str) -> Result<Option<String>> {
        let mut found = None;
        self.each(|key, value| {
            if key == name && found.is_none() {
                let mut text = String::with_capacity(value.len());
                resolve(value, &mut text)?;
                found = Some(text);
            }
            Ok(())
        })?;
        Ok(found)
    }
}

/// Input that arrives in arbitrary pieces, and where we are in it.
///
/// [`feed`](Self::feed) adds bytes, [`next`](Self::next) takes tokens out until it returns `None`
/// for "more, please". At most one unfinished tag is held back.
#[derive(Default)]
pub(crate) struct Scanner {
    input: Vec<u8>,
    /// Everything before this was handed out.
    at: usize,
    /// Text with references resolved.
    text: String,
    /// The first half of a character that is written as two references.
    half: Option<u32>,
    /// The names of the open elements, one after the other, and where each begins.
    names: String,
    open: Vec<usize>,
    /// Between `<![CDATA[` and `]]>`.
    cdata: bool,
    /// `<a/>` was handed out as a start, the end is due.
    close: bool,
    /// How much of an unfinished tag was searched for its end, and what was open there.
    tag: Option<(usize, ElementParser)>,
}

impl Scanner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds input.
    pub fn feed(&mut self, data: &[u8]) {
        if self.at > 0 {
            self.input.drain(..self.at);
            self.at = 0;
        }
        if self.input.is_empty() && self.input.capacity() > 4 * MAX_TAG {
            self.input = Vec::new();
        }
        self.input.extend_from_slice(data);
    }

    /// The next token, or `None` if it has not arrived completely.
    pub fn next(&mut self) -> Result<Option<Token<'_>>> {
        if self.close {
            self.close = false;
            return Ok(Some(self.pop()));
        }
        loop {
            let rest = self.input.get(self.at..).unwrap_or_default();
            if self.cdata {
                return self.next_cdata();
            }
            match rest {
                [] => return Ok(None),
                [b'<'] => return Ok(None),
                [b'<', b'/', ..] => {
                    let Some(end) = find(rest, b">")? else {
                        return Ok(None);
                    };
                    let name = utf8(rest.get(2..end).unwrap_or_default())?.trim_end();
                    let start = self.open.last().copied().unwrap_or(usize::MAX);
                    if self.names.get(start..) != Some(name) {
                        return Err(damaged());
                    }
                    self.at += end + 1;
                    return Ok(Some(self.pop()));
                }
                [b'<', b'?', ..] => match find(rest, b"?>")? {
                    Some(end) => self.at += end + 2,
                    None => return Ok(None),
                },
                [b'<', b'!', ..] => {
                    const CDATA: &[u8] = b"<![CDATA[";
                    if rest.starts_with(b"<!--") {
                        // The end may not share dashes with the beginning.
                        match find(rest.get(4..).unwrap_or_default(), b"-->")? {
                            Some(end) => self.at += 4 + end + 3,
                            None => return Ok(None),
                        }
                    } else if rest.starts_with(CDATA) && !self.open.is_empty() {
                        self.at += CDATA.len();
                        self.cdata = true;
                    } else if CDATA.starts_with(rest) || b"<!--".starts_with(rest) {
                        return Ok(None);
                    } else {
                        return Err(damaged());
                    }
                }
                [b'<', ..] => return self.next_start(),
                _ => {
                    let len = memchr::memchr(b'<', rest);
                    let ready = len.unwrap_or_else(|| complete(rest));
                    if ready == 0 {
                        if rest.len() > MAX_REFERENCE + 4 {
                            return Err(damaged());
                        }
                        return Ok(None);
                    }
                    let piece = rest.get(..ready).unwrap_or_default();
                    if self.open.is_empty() {
                        // Around documents there are only line ends and byte order marks.
                        if piece.iter().any(|b| !b" \t\r\n\xef\xbb\xbf".contains(b)) {
                            return Err(damaged());
                        }
                        self.at += ready;
                        continue;
                    }
                    self.text.clear();
                    match std::str::from_utf8(piece) {
                        Ok(piece) => resolve_piece(piece, &mut self.half, &mut self.text)?,
                        Err(_) => {
                            let piece = String::from_utf8_lossy(piece);
                            resolve_piece(&piece, &mut self.half, &mut self.text)?;
                        }
                    }
                    self.at += ready;
                    return Ok(Some(Token::Text(&self.text)));
                }
            }
        }
    }

    fn next_start(&mut self) -> Result<Option<Token<'_>>> {
        let rest = self.input.get(self.at..).unwrap_or_default();
        // The parser wants to see what follows `<` once, however the pieces fall.
        let (seen, mut parser) = self.tag.take().unwrap_or((1, ElementParser::default()));
        let Some(found) = parser.feed(rest.get(seen..).unwrap_or_default()) else {
            if rest.len() > MAX_TAG {
                return Err(damaged());
            }
            self.tag = Some((rest.len(), parser));
            return Ok(None);
        };
        let end = seen + found;
        if end > MAX_TAG || self.open.len() >= MAX_DEPTH {
            return Err(damaged());
        }
        let start = self.at + 1;
        self.at += end + 1;
        let content = utf8(self.input.get(start..start + end - 1).unwrap_or_default())?;
        let empty = content.ends_with('/');
        let content = content.strip_suffix('/').unwrap_or(content);
        let name_len = content
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(content.len());
        let name = content.get(..name_len).unwrap_or_default();
        if name.is_empty() {
            return Err(damaged());
        }
        self.open.push(self.names.len());
        self.names.push_str(name);
        self.close = empty;
        Ok(Some(Token::Start(StartTag { content, name_len })))
    }

    fn next_cdata(&mut self) -> Result<Option<Token<'_>>> {
        const END: &[u8] = b"]]>";
        let rest = self.input.get(self.at..).unwrap_or_default();
        let end = memchr::memmem::find(rest, END);
        // Without the end, a part of it may be at the very end.
        let ready = end.unwrap_or_else(|| complete_utf8(rest, rest.len().saturating_sub(2)));
        if end.is_none() && ready == 0 {
            return Ok(None);
        }
        self.text.clear();
        let piece = String::from_utf8_lossy(rest.get(..ready).unwrap_or_default());
        self.text.extend(piece.chars().filter(|&c| is_allowed(c)));
        self.at += ready;
        if end.is_some() {
            self.at += END.len();
            self.cdata = false;
        }
        Ok(Some(Token::Text(&self.text)))
    }

    fn pop(&mut self) -> Token<'static> {
        if let Some(start) = self.open.pop() {
            self.names.truncate(start);
        }
        if self.open.is_empty() {
            Token::EndOfDocument
        } else {
            Token::End
        }
    }
}

/// Where `what` begins. `None` if it has not arrived, an error if it should have.
fn find(input: &[u8], what: &[u8]) -> Result<Option<usize>> {
    match memchr::memmem::find(input, what) {
        Some(at) if at <= MAX_TAG => Ok(Some(at)),
        None if input.len() <= MAX_TAG => Ok(None),
        _ => Err(damaged()),
    }
}

/// How much text at the start of `input` ends neither inside a character nor inside a reference.
fn complete(input: &[u8]) -> usize {
    let tail = input.len().saturating_sub(MAX_REFERENCE);
    let end = match input.get(tail..).and_then(|t| memchr::memrchr(b'&', t)) {
        Some(at) if memchr::memchr(b';', input.get(tail + at..).unwrap_or_default()).is_none() => {
            tail + at
        }
        _ => input.len(),
    };
    complete_utf8(input, end)
}

/// `end`, moved back if it is inside a character.
fn complete_utf8(input: &[u8], end: usize) -> usize {
    let from = end.saturating_sub(4);
    let tail = input.get(from..end).unwrap_or_default();
    match std::str::from_utf8(tail.get(first_boundary(tail)..).unwrap_or_default()) {
        // Unfinished, as opposed to wrong.
        Err(e) if e.error_len().is_none() => from + first_boundary(tail) + e.valid_up_to(),
        _ => end,
    }
}

/// Skips the rest of a character that begins before `tail`.
fn first_boundary(tail: &[u8]) -> usize {
    tail.iter()
        .take(3)
        .take_while(|b| (**b & 0xc0) == 0x80)
        .count()
}

/// Appends `raw` to `out` with references replaced and forbidden characters left out.
pub(super) fn resolve(raw: &str, out: &mut String) -> Result<()> {
    resolve_piece(raw, &mut None, out)
}

/// [`resolve`] for text in pieces. Some writers send characters outside the basic plane as two
/// references, and then `half` is the first of them.
fn resolve_piece(raw: &str, half: &mut Option<u32>, out: &mut String) -> Result<()> {
    let clean = |piece: &str, out: &mut String| {
        // Rare enough to look for first: most of what passes here is base64.
        if piece
            .bytes()
            .any(|b| (b < b' ' && !matches!(b, b'\t' | b'\n' | b'\r')) || b == 0xef)
        {
            out.extend(piece.chars().filter(|&c| is_allowed(c)));
        } else {
            out.push_str(piece);
        }
    };
    let mut rest = raw;
    while let Some((text, after)) = rest.split_once('&') {
        clean(text, out);
        if !text.is_empty() {
            *half = None;
        }
        let (name, after) = after.split_once(';').ok_or_else(damaged)?;
        rest = after;
        let number = match name.strip_prefix('#') {
            Some(number) => match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16),
                None => number.parse(),
            }
            .map_err(|_| damaged())?,
            None => u32::from(match name {
                "lt" => '<',
                "gt" => '>',
                "amp" => '&',
                "quot" => '"',
                "apos" => '\'',
                _ => return Err(damaged()),
            }),
        };
        let before = half.take();
        match number {
            0xd800..=0xdbff => *half = Some(number),
            0xdc00..=0xdfff => {
                if let Some(high) = before {
                    let c = 0x10000 + ((high - 0xd800) << 10) + (number - 0xdc00);
                    out.extend(char::from_u32(c));
                }
            }
            _ => out.extend(char::from_u32(number).filter(|&c| is_allowed(c))),
        }
    }
    if !rest.is_empty() {
        *half = None;
    }
    clean(rest, out);
    Ok(())
}

fn utf8(input: &[u8]) -> Result<&str> {
    std::str::from_utf8(input).map_err(|_| damaged())
}

pub(super) fn damaged() -> Error {
    Error::protocol("The server sent damaged XML")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All tokens of `document`, fed in pieces of `size` bytes, with neighbouring text joined.
    fn tokens(document: &[u8], size: usize) -> Result<Vec<String>> {
        let mut scanner = Scanner::new();
        let mut found: Vec<String> = Vec::new();
        for piece in document.chunks(size) {
            scanner.feed(piece);
            while let Some(token) = scanner.next()? {
                match token {
                    Token::Start(tag) => {
                        let mut text = format!("<{}", tag.name());
                        tag.each(|key, value| {
                            text += &format!(" {key}=");
                            resolve(value, &mut text)
                        })?;
                        found.push(text + ">");
                    }
                    Token::Text(text) => match found.last_mut() {
                        Some(last) if last.starts_with('"') => last.push_str(text),
                        _ => found.push(format!("\"{text}")),
                    },
                    Token::End => found.push("/".into()),
                    Token::EndOfDocument => found.push("//".into()),
                }
            }
        }
        found.retain(|token| token != "\"");
        Ok(found)
    }

    #[test]
    fn gives_the_same_tokens_however_the_input_is_cut() {
        let document = "\u{feff}<?xml version=\"1.0\"?>\n<!-- a > b -- c --><s:A xmlns:s='u' s:Id=\"a&gt;b>c\">\
             x &amp; y&#x20;z<b/><t:c  Name = 'q\"' >\u{1f600}&#x1F600;&#xD83D;&#xDE00;&#1;é</t:c>\
             <![CDATA[<raw> & ]] ]]></s:A>\r\n<?xml version=\"1.0\"?><next></next>";
        let whole = tokens(document.as_bytes(), usize::MAX).unwrap();
        assert_eq!(
            whole,
            [
                "<A s=u Id=a>b>c>",
                "\"x & y z",
                "<b>",
                "/",
                "<c Name=q\">",
                "\"\u{1f600}\u{1f600}\u{1f600}é",
                "/",
                "\"<raw> & ]] ",
                "//",
                "<next>",
                "//",
            ]
        );
        for size in 1..40 {
            assert_eq!(
                tokens(document.as_bytes(), size).unwrap(),
                whole,
                "in pieces of {size}"
            );
        }
    }

    #[test]
    fn refuses_what_is_not_xml_or_defines_entities() {
        for bad in [
            "<!DOCTYPE a [<!ENTITY x 'y'>]><a>&x;</a>",
            "<a>&x;</a>",
            "<a>& b</a>",
            "<a>&#xZZ;</a>",
            "<a></b>",
            "<a></a></a>",
            "</a>",
            "text",
            "<html><br></html>",
            "< a></a>",
        ] {
            assert!(tokens(bad.as_bytes(), 7).is_err(), "{bad}");
            assert!(tokens(bad.as_bytes(), usize::MAX).is_err(), "{bad}");
        }
    }

    #[test]
    fn bounds_nesting_and_tags() {
        let deep = "<a>".repeat(MAX_DEPTH + 1);
        assert!(tokens(deep.as_bytes(), usize::MAX).is_err());
        for endless in ["<a b='", "<!--", "<?x ", "</a"] {
            let mut scanner = Scanner::new();
            scanner.feed(b"<a>");
            scanner.next().unwrap();
            scanner.feed(endless.as_bytes());
            let mut refused = false;
            for _ in 0..100 {
                scanner.feed(&[b'x'; 1024]);
                refused = refused || scanner.next().is_err();
            }
            assert!(refused, "{endless}");
        }
        let mut scanner = Scanner::new();
        scanner.feed(b"<a>&");
        scanner.next().unwrap();
        scanner.feed(&[b'x'; 40]);
        assert!(scanner.next().is_err());
    }

    #[test]
    fn long_text_passes_in_pieces_and_leaves_nothing_behind() {
        let mut scanner = Scanner::new();
        scanner.feed(b"<a>");
        assert!(matches!(scanner.next(), Ok(Some(Token::Start(_)))));
        let mut total = 0;
        for _ in 0..1000 {
            scanner.feed(&[b'Q'; 16 * 1024]);
            while let Ok(Some(Token::Text(text))) = scanner.next() {
                total += text.len();
            }
            assert!(scanner.input.capacity() < 64 * 1024);
        }
        assert_eq!(total, 1000 * 16 * 1024);
    }

    #[test]
    fn invalid_utf8_does_not_lose_the_message() {
        let found = tokens(b"<a>caf\xe9 au lait</a>", 3).unwrap();
        assert_eq!(found[1], "\"caf\u{fffd} au lait");
    }
}
