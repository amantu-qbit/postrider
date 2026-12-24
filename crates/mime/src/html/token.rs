//! An HTML tokenizer for mail.
//!
//! It follows the tokenization rules of the HTML standard for everything that matters to us, and
//! differs from a browser's in what it leaves out: comments, processing instructions and
//! declarations are skipped, and raw text elements such as `<style>` are taken by the caller with
//! [`Tokenizer::raw_text`]. Text and attribute values are slices of the input until an entity
//! forces a copy, and the work done is linear in the input, which the tokenizer of html5ever
//! cannot guarantee for a tag with many thousands of attributes.
//!
//! Security does not depend on this code reading HTML like a browser does: only what our own
//! serialiser writes reaches one.

use html5ever::data::{C1_REPLACEMENTS, NAMED_ENTITIES};
use std::borrow::Cow;

/// Attributes of one tag that are looked at. Real mail stays below 30.
const MAX_ATTRS: usize = 64;
/// Longest element or attribute name that means something to us.
const MAX_NAME: usize = 24;
/// Longest named entity, `CounterClockwiseContourIntegral;`.
const MAX_ENTITY: usize = 33;

/// A lower-case ASCII name. Longer or stranger names are empty, which matches nothing.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Name {
    len: u8,
    buf: [u8; MAX_NAME],
}

impl Name {
    fn new(raw: &str) -> Self {
        let mut name = Self {
            len: 0,
            buf: [0; MAX_NAME],
        };
        if raw.len() <= MAX_NAME && raw.is_ascii() {
            for (to, from) in name.buf.iter_mut().zip(raw.bytes()) {
                *to = from.to_ascii_lowercase();
            }
            name.len = raw.len() as u8;
        }
        name
    }

    pub(crate) fn as_str(&self) -> &str {
        let bytes = self.buf.get(..usize::from(self.len)).unwrap_or_default();
        std::str::from_utf8(bytes).unwrap_or_default()
    }
}

impl std::fmt::Debug for Name {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.as_str().fmt(f)
    }
}

/// An attribute with its value as written.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Attr<'a> {
    pub name: Name,
    raw: &'a str,
}

impl<'a> Attr<'a> {
    pub(crate) fn value(&self) -> Cow<'a, str> {
        decode(self.raw, true)
    }
}

#[derive(Debug)]
pub(crate) enum Token<'a> {
    Text(Cow<'a, str>),
    /// Its attributes are in [`Tokenizer::attrs`] until the next call.
    Start(Name),
    End(Name),
}

pub(crate) struct Tokenizer<'a> {
    src: &'a str,
    pos: usize,
    attrs: Vec<Attr<'a>>,
    raw_attrs: &'a str,
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0c)
}

impl<'a> Tokenizer<'a> {
    pub(crate) fn new(src: &'a str) -> Self {
        Self {
            src,
            pos: 0,
            attrs: Vec::new(),
            raw_attrs: "",
        }
    }

    pub(crate) fn position(&self) -> usize {
        self.pos
    }

    /// The attributes of the start tag just returned. Of duplicates only the first is there.
    pub(crate) fn attrs(&self) -> &[Attr<'a>] {
        &self.attrs
    }

    /// Everything between the name and the `>` of the start tag just returned. Two tags with the
    /// same name and the same text here have the same attributes.
    pub(crate) fn raw_attrs(&self) -> &'a str {
        self.raw_attrs
    }

    pub(crate) fn attr(&self, name: &str) -> Option<Cow<'a, str>> {
        self.attrs
            .iter()
            .find(|a| a.name.as_str() == name)
            .map(Attr::value)
    }

    fn rest(&self) -> &'a str {
        self.src.get(self.pos..).unwrap_or_default()
    }

    fn byte(&self, at: usize) -> Option<u8> {
        self.src.as_bytes().get(at).copied()
    }

    /// Position of the next `b` at or after `from`.
    fn find(&self, b: u8, from: usize) -> Option<usize> {
        let rest = self.src.as_bytes().get(from..)?;
        memchr::memchr(b, rest).map(|i| from + i)
    }

    /// The next token, `None` at the end. A tag that is cut off by the end is not reported.
    pub(crate) fn next(&mut self) -> Option<Token<'a>> {
        loop {
            if self.byte(self.pos)? != b'<' {
                return Some(self.text());
            }
            match self.byte(self.pos + 1) {
                Some(b) if b.is_ascii_alphabetic() => return self.tag(self.pos + 1),
                Some(b'/') => match self.byte(self.pos + 2) {
                    Some(b) if b.is_ascii_alphabetic() => return self.tag(self.pos + 2),
                    Some(b'>') => self.pos += 3,
                    Some(_) => self.skip_to_gt(self.pos + 2),
                    None => return Some(self.text()),
                },
                Some(b'!') => self.declaration(),
                Some(b'?') => self.skip_to_gt(self.pos + 1),
                _ => return Some(self.text()),
            }
        }
    }

    /// Text up to the next markup. A `<` that starts no markup is text.
    fn text(&mut self) -> Token<'a> {
        let start = self.pos;
        let mut from = start;
        let end = loop {
            let Some(lt) = self.find(b'<', from) else {
                break self.src.len();
            };
            let markup = match self.byte(lt + 1) {
                Some(b) if b.is_ascii_alphabetic() => true,
                Some(b'!' | b'?') => true,
                Some(b'/') => self.byte(lt + 2).is_some(),
                _ => false,
            };
            if markup && lt > start {
                break lt;
            }
            from = lt + 1;
        };
        self.pos = end;
        Token::Text(decode(self.src.get(start..end).unwrap_or_default(), false))
    }

    fn skip_to_gt(&mut self, from: usize) {
        self.pos = self.find(b'>', from).map_or(self.src.len(), |i| i + 1);
    }

    /// `<!--` comments; anything else after `<!` ends at the next `>`.
    fn declaration(&mut self) {
        let Some(body) = self.rest().strip_prefix("<!--") else {
            self.skip_to_gt(self.pos + 2);
            return;
        };
        let start = self.pos + 4;
        if body.starts_with('>') {
            self.pos = start + 1;
            return;
        }
        if body.starts_with("->") {
            self.pos = start + 2;
            return;
        }
        let mut from = start;
        while let Some(gt) = self.find(b'>', from) {
            let before = self.src.as_bytes().get(start..gt).unwrap_or_default();
            if before.ends_with(b"--") || before.ends_with(b"--!") {
                self.pos = gt + 1;
                return;
            }
            from = gt + 1;
        }
        self.pos = self.src.len();
    }

    /// `name` is the position of the tag name.
    fn tag(&mut self, name: usize) -> Option<Token<'a>> {
        self.attrs.clear();
        let is_end = name > self.pos + 1;
        let mut at = name;
        while self
            .byte(at)
            .is_some_and(|b| !is_space(b) && b != b'/' && b != b'>')
        {
            at += 1;
        }
        let tag = Name::new(self.src.get(name..at).unwrap_or_default());
        let done = self.attributes(at);
        self.pos = done.unwrap_or(self.src.len());
        self.raw_attrs = self.src.get(at..done? - 1).unwrap_or_default();
        Some(if is_end {
            Token::End(tag)
        } else {
            Token::Start(tag)
        })
    }

    /// Reads attributes from `at` and returns the position after the `>`.
    fn attributes(&mut self, mut at: usize) -> Option<usize> {
        loop {
            while self.byte(at).is_some_and(|b| is_space(b) || b == b'/') {
                at += 1;
            }
            if self.byte(at)? == b'>' {
                return Some(at + 1);
            }
            // The first character belongs to the name even if it is an equals sign.
            let name = at;
            at += 1;
            while self
                .byte(at)
                .is_some_and(|b| !is_space(b) && !matches!(b, b'/' | b'>' | b'='))
            {
                at += 1;
            }
            let name_end = at;
            while self.byte(at).is_some_and(is_space) {
                at += 1;
            }
            let (mut start, mut end) = (at, at);
            if self.byte(at) == Some(b'=') {
                at += 1;
                while self.byte(at).is_some_and(is_space) {
                    at += 1;
                }
                match self.byte(at)? {
                    q @ (b'"' | b'\'') => {
                        start = at + 1;
                        end = self.find(q, start)?;
                        at = end + 1;
                    }
                    _ => {
                        start = at;
                        while self.byte(at).is_some_and(|b| !is_space(b) && b != b'>') {
                            at += 1;
                        }
                        end = at;
                    }
                }
            }
            // A name can start inside a multi-byte character only if we advanced by one byte
            // into it, in which case the slice does not exist.
            let name = Name::new(self.src.get(name..name_end).unwrap_or_default());
            if name.len > 0
                && self.attrs.len() < MAX_ATTRS
                && !self.attrs.iter().any(|a| a.name == name)
            {
                self.attrs.push(Attr {
                    name,
                    raw: self.src.get(start..end).unwrap_or_default(),
                });
            }
        }
    }

    /// After the start tag of a raw text element: its content, up to and including the end tag.
    pub(crate) fn raw_text(&mut self, name: &str) -> &'a str {
        let start = self.pos;
        let mut from = start;
        while let Some(lt) = self.find(b'<', from) {
            let tag = self.src.as_bytes().get(lt + 1..lt + 2 + name.len());
            let matches = tag.is_some_and(|t| {
                t.first() == Some(&b'/')
                    && t.get(1..)
                        .is_some_and(|t| t.eq_ignore_ascii_case(name.as_bytes()))
            });
            let after = lt + 2 + name.len();
            if matches
                && self
                    .byte(after)
                    .is_none_or(|b| is_space(b) || b == b'/' || b == b'>')
            {
                self.skip_to_gt(after);
                return self.src.get(start..lt).unwrap_or_default();
            }
            from = lt + 1;
        }
        self.pos = self.src.len();
        self.src.get(start..).unwrap_or_default()
    }
}

/// Resolves character references, and removes control characters, which have no business in text
/// and would not survive a second pass through a parser. A carriage return becomes a newline.
pub(crate) fn decode(raw: &str, in_attribute: bool) -> Cow<'_, str> {
    let special = |b: u8| b == b'&' || (b < 0x20 && !matches!(b, b'\t' | b'\n')) || b == 0x7f;
    if !raw.bytes().any(special) {
        return Cow::Borrowed(raw);
    }
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.bytes().position(special) {
        let (before, tail) = rest.split_at_checked(at).unwrap_or((rest, ""));
        out.push_str(before);
        let after = tail.get(1..).unwrap_or_default();
        rest = after;
        match tail.bytes().next() {
            Some(b'&') => match reference(after, in_attribute) {
                Some((len, chars)) => {
                    out.extend(chars.into_iter().flatten().filter_map(allowed));
                    rest = after.get(len..).unwrap_or_default();
                }
                None => out.push('&'),
            },
            Some(b'\r') => {
                out.push('\n');
                rest = after.strip_prefix('\n').unwrap_or(after);
            }
            Some(0x0c) => out.push(' '),
            _ => {}
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

fn allowed(c: char) -> Option<char> {
    match c {
        '\r' => Some('\n'),
        '\u{c}' => Some(' '),
        '\t' | '\n' => Some(c),
        c if c.is_control() => None,
        c => Some(c),
    }
}

/// A character reference after the `&`: its length and what it stands for.
fn reference(s: &str, in_attribute: bool) -> Option<(usize, [Option<char>; 2])> {
    let bytes = s.as_bytes();
    if bytes.first() == Some(&b'#') {
        return numeric(s);
    }
    // The ones that make up nearly all of real mail.
    for (name, c) in [
        ("nbsp;", '\u{a0}'),
        ("amp;", '&'),
        ("lt;", '<'),
        ("gt;", '>'),
        ("quot;", '"'),
    ] {
        if s.starts_with(name) {
            return Some((name.len(), [Some(c), None]));
        }
    }
    let mut best = None;
    for len in 1..=MAX_ENTITY.min(s.len()) {
        // The table contains every prefix of every name, with zeros.
        let Some(&(a, b)) = s.get(..len).and_then(|name| NAMED_ENTITIES.get(name)) else {
            break;
        };
        if a != 0 {
            best = Some((
                len,
                [char::from_u32(a), char::from_u32(b).filter(|c| *c != '\0')],
            ));
        }
    }
    let (len, _) = best?;
    // `?a=1&copy=2` in a link is not a copyright sign.
    let terminated = bytes.get(len - 1) == Some(&b';');
    let next = bytes.get(len).copied().unwrap_or_default();
    if in_attribute && !terminated && (next == b'=' || next.is_ascii_alphanumeric()) {
        return None;
    }
    best
}

fn numeric(s: &str) -> Option<(usize, [Option<char>; 2])> {
    let (prefix, radix) = match s.as_bytes().get(1) {
        Some(b'x' | b'X') => (2, 16),
        _ => (1, 10),
    };
    let digits = s.get(prefix..)?;
    let len = digits
        .bytes()
        .position(|b| !char::from(b).is_digit(radix))
        .unwrap_or(digits.len());
    if len == 0 {
        return None;
    }
    let mut code = 0u32;
    for d in digits.get(..len)?.chars().filter_map(|c| c.to_digit(radix)) {
        code = code.saturating_mul(radix).saturating_add(d);
    }
    let c = match code {
        0x80..=0x9f => C1_REPLACEMENTS.get(code as usize - 0x80).copied().flatten(),
        0 => None,
        _ => char::from_u32(code),
    };
    let end = prefix + len;
    let semicolon = usize::from(s.as_bytes().get(end) == Some(&b';'));
    Some((
        end + semicolon,
        [Some(c.unwrap_or(char::REPLACEMENT_CHARACTER)), None],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One line per token: text quoted, tags with their attributes.
    fn show(html: &str) -> Vec<String> {
        let mut t = Tokenizer::new(html);
        let mut out = Vec::new();
        while let Some(token) = t.next() {
            out.push(match token {
                Token::Text(s) => format!("{s:?}"),
                Token::End(n) => format!("/{}", n.as_str()),
                Token::Start(n) => {
                    let mut s = n.as_str().to_owned();
                    for a in t.attrs() {
                        s += &format!(" {}={}", a.name.as_str(), a.value());
                    }
                    s
                }
            });
        }
        out
    }

    #[test]
    fn tags_and_attributes() {
        assert_eq!(
            show("<A HREF='x y' b=c/d e  f = \"g>h\"disabled/>t</A  x=1>"),
            ["a href=x y b=c/d e= f=g>h disabled=", "\"t\"", "/a"]
        );
        assert_eq!(show("<a =b c>"), ["a =b= c="]);
        assert_eq!(show("<a b=>x"), ["a b=", "\"x\""]);
        assert_eq!(show("<a b=1 B=2>"), ["a b=1"]);
        assert_eq!(show("<br/><br /><hr>"), ["br", "br", "hr"]);
    }

    #[test]
    fn less_than_signs_that_are_text() {
        assert_eq!(show("1 < 2 <3 <"), ["\"1 < 2 <3 <\""]);
        assert_eq!(show("a</"), ["\"a</\""]);
        assert_eq!(show("<<b>"), ["\"<\"", "b"]);
    }

    #[test]
    fn comments_and_declarations_disappear() {
        assert_eq!(
            show("a<!-- <b> -->c<!-->d<!--->e<!----!>f"),
            ["\"a\"", "\"c\"", "\"d\"", "\"e\"", "\"f\""]
        );
        assert_eq!(
            show("<!DOCTYPE html><?xml x?></ x><![if !mso]>a<![endif]>"),
            ["\"a\""]
        );
        assert_eq!(
            show("<!--[if mso]>x<![endif]-->a<!--[if !mso]><!-->b<!--<![endif]-->"),
            ["\"a\"", "\"b\""]
        );
        assert!(show("<!-- never closed <b>").is_empty());
    }

    #[test]
    fn cut_off_tags_are_dropped() {
        assert_eq!(show("a<b href="), ["\"a\""]);
        assert_eq!(show("a<b href=\"x>y"), ["\"a\""]);
        assert_eq!(show("a<b"), ["\"a\""]);
    }

    #[test]
    fn character_references() {
        let d = |s| decode(s, false).into_owned();
        assert_eq!(
            d("&lt;&amp;&nbsp;&#65;&#x41;&eacute;&hellip;"),
            "<&\u{a0}AAé…"
        );
        assert_eq!(
            d("&copy &notit; &unknown; &; & &# &#x;"),
            "© ¬it; &unknown; &; & &# &#x;"
        );
        assert_eq!(
            d("&#150;&#0;&#xD800;&#x110000;&#99999999999;"),
            "–\u{fffd}\u{fffd}\u{fffd}\u{fffd}"
        );
        assert_eq!(d("&NotEqualTilde;"), "≂\u{338}");
        assert_eq!(
            decode("?a=1&copy=2&lt=3&gt;&amp;x&ampy", true),
            "?a=1&copy=2&lt=3>&x&ampy"
        );
    }

    #[test]
    fn control_characters_are_removed_and_newlines_unified() {
        assert_eq!(decode("a\0b\u{1}\r\nc\rd&#13;e&#1;", false), "ab\nc\nd\ne");
    }

    #[test]
    fn raw_text_ends_at_its_end_tag() {
        let mut t = Tokenizer::new("<style>a{}</styles></STYLE x>b");
        assert!(matches!(t.next(), Some(Token::Start(_))));
        assert_eq!(t.raw_text("style"), "a{}</styles>");
        assert!(matches!(t.next(), Some(Token::Text(s)) if s == "b"));
        let mut t = Tokenizer::new("<script>x");
        t.next();
        assert_eq!(t.raw_text("script"), "x");
        assert!(t.next().is_none());
    }

    #[test]
    fn many_attributes_cost_linear_time() {
        let html = format!(
            "<a {}>x",
            (0..300_000).map(|i| format!("a{i}=1 ")).collect::<String>()
        );
        let took = crate::busy::busy(|| assert_eq!(show(&html).len(), 2));
        assert!(took.as_secs() < 3, "{took:?}");
    }
}
