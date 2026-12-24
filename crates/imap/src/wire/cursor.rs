//! Walks over one response.
//!
//! The reader has already put the pieces of a response together, so a literal is found in the
//! middle of the text: `{5}\r\nhello` and then the rest of the line. A line end that is not part of
//! a literal does not occur.
//!
//! Every method makes progress or says that there is nothing left, whatever the input is, and none
//! of them recurses.

use std::borrow::Cow;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Cursor<'a> {
    rest: &'a [u8],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Value<'a> {
    Nil,
    Text(Cow<'a, [u8]>),
    /// The opening parenthesis of a list.
    List,
}

impl<'a> Cursor<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { rest: data }
    }

    /// What has not been read yet.
    pub fn rest(&self) -> &'a [u8] {
        self.rest
    }

    pub fn is_done(&self) -> bool {
        self.rest.is_empty()
    }

    pub fn peek(&self) -> Option<u8> {
        self.rest.first().copied()
    }

    fn advance(&mut self, n: usize) -> &'a [u8] {
        let (taken, rest) = self.rest.split_at_checked(n).unwrap_or((self.rest, &[]));
        self.rest = rest;
        taken
    }

    pub fn skip_spaces(&mut self) {
        while matches!(self.rest.first(), Some(b' ' | b'\t')) {
            self.advance(1);
        }
    }

    /// Consumes `b` if it is next, after any spaces.
    pub fn eat(&mut self, b: u8) -> bool {
        self.skip_spaces();
        let found = self.peek() == Some(b);
        if found {
            self.advance(1);
        }
        found
    }

    /// Whether a list that was opened goes on. Consumes its end. A list that is never closed ends
    /// with the response.
    pub fn more(&mut self) -> bool {
        !(self.eat(b')') || self.is_done())
    }

    /// Everything up to the next space or parenthesis, at least one byte if there is one.
    pub fn word(&mut self) -> &'a [u8] {
        self.skip_spaces();
        let end = self
            .rest
            .iter()
            .position(|b| matches!(b, b' ' | b'(' | b')' | b'\t'));
        self.advance(end.unwrap_or(self.rest.len()).max(1))
    }

    /// The size a literal announces and the number of bytes of the announcement, if one is next.
    fn literal_header(&self) -> Option<(usize, usize)> {
        let start: usize = if self.rest.first() == Some(&b'~') {
            2
        } else {
            1
        };
        if self.rest.get(start.saturating_sub(1)) != Some(&b'{') {
            return None;
        }
        let inner = self.rest.get(start..)?;
        let digits = inner.iter().take(20).position(|b| !b.is_ascii_digit())?;
        let size = parse_number(inner.get(..digits)?)?;
        let mut at = start.saturating_add(digits);
        if matches!(self.rest.get(at), Some(b'+' | b'-')) {
            at = at.saturating_add(1);
        }
        let end = at.saturating_add(3);
        (self.rest.get(at..end)? == b"}\r\n").then_some((usize::try_from(size).ok()?, end))
    }

    fn quoted(&mut self) -> Cow<'a, [u8]> {
        self.advance(1);
        let mut at = 0_usize;
        let mut escaped = false;
        loop {
            match self.rest.get(at) {
                None => break,
                Some(b'\\') => {
                    escaped = true;
                    at = at.saturating_add(2);
                }
                // Some servers do not escape quotes. One that ends the string is followed by
                // something that separates values.
                Some(b'"') if ends_string(self.rest.get(at.saturating_add(1)).copied()) => break,
                Some(_) => at = at.saturating_add(1),
            }
        }
        let raw = self.advance(at);
        self.advance(1);
        if !escaped {
            return Cow::Borrowed(raw);
        }
        let mut out = Vec::with_capacity(raw.len());
        let mut bytes = raw.iter().copied().peekable();
        while let Some(b) = bytes.next() {
            // Only these two are escapes. Others come from servers that forgot to escape the
            // backslash itself, as in `C:\Users`.
            if b == b'\\' && matches!(bytes.peek(), Some(b'\\' | b'"')) {
                out.extend(bytes.next());
            } else {
                out.push(b);
            }
        }
        Cow::Owned(out)
    }

    /// The next value. A list is only opened: its elements follow until [`more`](Self::more) says
    /// that it is over. `None` at the end of the surrounding list.
    pub fn value(&mut self) -> Option<Value<'a>> {
        self.skip_spaces();
        match self.peek()? {
            b')' => None,
            b'(' => {
                self.advance(1);
                Some(Value::List)
            }
            b'"' => Some(Value::Text(self.quoted())),
            _ => Some(match self.literal_header() {
                Some((size, header)) => {
                    self.advance(header);
                    Value::Text(Cow::Borrowed(self.advance(size)))
                }
                None => {
                    let word = self.word();
                    if word.eq_ignore_ascii_case(b"NIL") {
                        Value::Nil
                    } else {
                        Value::Text(Cow::Borrowed(word))
                    }
                }
            }),
        }
    }

    // The following consume one value, whether or not it is what was expected.

    /// A string in any of its forms, `None` for `NIL` and for anything else.
    pub fn nstring(&mut self) -> Option<Cow<'a, [u8]>> {
        match self.value()? {
            Value::Text(s) => Some(s),
            Value::Nil => None,
            Value::List => {
                self.skip_to_close();
                None
            }
        }
    }

    /// A string in any of its forms, where the word `NIL` is one like any other.
    pub fn string(&mut self) -> Option<Cow<'a, [u8]>> {
        self.skip_spaces();
        let start = self.rest;
        match self.value()? {
            Value::Text(s) => Some(s),
            Value::Nil => Some(Cow::Borrowed(start.get(..3).unwrap_or_default())),
            Value::List => {
                self.skip_to_close();
                None
            }
        }
    }

    /// A number, also one in quotes. `None` for everything else, such as negative numbers.
    pub fn number(&mut self) -> Option<u64> {
        parse_number(&self.nstring()?)
    }

    /// Skips one value, however deep it is nested. At the end of a list nothing is skipped.
    pub fn skip(&mut self) {
        let mut depth = 0_usize;
        loop {
            self.skip_spaces();
            match self.peek() {
                None => return,
                Some(b'(') => {
                    self.advance(1);
                    depth = depth.saturating_add(1);
                }
                Some(b')') => {
                    if depth == 0 {
                        return;
                    }
                    self.advance(1);
                    depth = depth.saturating_sub(1);
                }
                Some(_) => {
                    self.value();
                }
            }
            if depth == 0 {
                return;
            }
        }
    }

    /// Everything up to the end of the list that has been opened, which is consumed as well.
    pub fn skip_to_close(&mut self) {
        while self.more() {
            self.skip();
        }
    }

    /// The name of a FETCH item: `FLAGS`, `BODY[HEADER.FIELDS (FROM "TO")]<0>`. Returns what is
    /// before the bracket, and what is in it.
    pub fn attribute(&mut self) -> (&'a [u8], Option<&'a [u8]>) {
        self.skip_spaces();
        let end = self
            .rest
            .iter()
            .position(|b| matches!(b, b' ' | b'(' | b')' | b'['));
        let name = self.advance(end.unwrap_or(self.rest.len()));
        if self.peek() != Some(b'[') {
            if name.is_empty() {
                // An opening parenthesis where a name should be. The caller has to get past it.
                self.skip();
            }
            return (name, None);
        }
        self.advance(1);
        let start = self.rest;
        // Field names may be strings, and a string may contain a bracket.
        loop {
            match self.peek() {
                None | Some(b']') => break,
                Some(b'"') => {
                    self.quoted();
                }
                Some(_) => match self.literal_header() {
                    Some((size, header)) => {
                        self.advance(header.saturating_add(size));
                    }
                    None => {
                        self.advance(1);
                    }
                },
            }
        }
        let inside = start
            .get(..start.len().saturating_sub(self.rest.len()))
            .unwrap_or_default();
        self.advance(1);
        if self.peek() == Some(b'<') {
            let end = self.rest.iter().position(|b| *b == b'>').unwrap_or(0);
            self.advance(end.saturating_add(1));
        }
        (name, Some(inside))
    }
}

fn ends_string(next: Option<u8>) -> bool {
    matches!(
        next,
        None | Some(b' ' | b'(' | b')' | b'"' | b']' | b'\t' | b'\r' | b'\n')
    )
}

/// Digits only, and at most what fits.
pub(crate) fn parse_number(s: &[u8]) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    s.iter().try_fold(0_u64, |n, b| {
        let digit = b.checked_sub(b'0').filter(|d| *d < 10)?;
        n.checked_mul(10)?.checked_add(u64::from(digit))
    })
}

/// A number that has to fit into 32 bits, as UIDs and counts do.
pub(crate) fn parse_u32(s: &[u8]) -> Option<u32> {
    u32::try_from(parse_number(s)?).ok()
}

/// Text from a server. Mail is UTF-8 or something unknown.
pub(crate) fn lossy(s: &[u8]) -> String {
    String::from_utf8_lossy(s).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(s: &str) -> Vec<Option<String>> {
        let mut c = Cursor::new(s.as_bytes());
        let mut out = Vec::new();
        while c.more() {
            out.push(c.nstring().map(|s| lossy(&s)));
        }
        out
    }

    #[test]
    fn strings_in_every_form() {
        let got = strings(
            "atom \"quo\\\"ted\\\\\" {3}\r\na)b NIL \"NIL\" nil {3}\r\nNIL ~{2+}\r\n\0x  \"\")",
        );
        let want = [
            Some("atom"),
            Some("quo\"ted\\"),
            Some("a)b"),
            None,
            Some("NIL"),
            None,
            Some("NIL"),
            Some("\0x"),
            Some(""),
        ];
        assert_eq!(got, want.map(|s| s.map(str::to_owned)));
    }

    #[test]
    fn strings_as_broken_servers_write_them() {
        assert_eq!(strings("\"C:\\Users\\me\""), [Some("C:\\Users\\me".into())]);
        assert_eq!(
            strings("\"a \"b\"c\" d"),
            [Some("a \"b\"c".into()), Some("d".into())]
        );
        assert_eq!(strings("\"a\"\"b\""), [Some("a".into()), Some("b".into())]);
        assert_eq!(strings("\"never closed"), [Some("never closed".into())]);
        assert_eq!(strings("\"ends in \\"), [Some("ends in \\".into())]);
        assert_eq!(strings("{99}\r\nshort"), [Some("short".into())]);
        assert_eq!(
            strings("{x} {} {5} {5"),
            [Some("{x}"), Some("{}"), Some("{5}"), Some("{5")].map(|s| s.map(str::to_owned))
        );
        assert_eq!(strings("{99999999999999999999999}\r\nx").len(), 1);
    }

    #[test]
    fn skipping_a_value_is_not_fooled_by_what_is_inside() {
        let mut c = Cursor::new(b"(a (b \")\" {2}\r\n)) c)) d) e");
        c.skip();
        assert_eq!(c.word(), b"d");
        c.skip();
        assert_eq!(c.rest(), b") e", "the end of the surrounding list stays");
        assert!(!c.more());
        assert_eq!(c.word(), b"e");
        c.skip();
        assert!(c.is_done());
    }

    #[test]
    fn deep_nesting_costs_no_stack() {
        let deep = vec![b'('; 5_000_000];
        let mut c = Cursor::new(&deep);
        c.skip();
        assert!(c.is_done());
    }

    #[test]
    fn attributes_with_sections() {
        let mut c = Cursor::new(b"FLAGS () BODY[HEADER.FIELDS (\"X]\" To)]<0> {1}\r\nx BODY[] NIL BODY[1.2]<5>NIL BODY[");
        assert_eq!(c.attribute(), (&b"FLAGS"[..], None));
        c.skip();
        assert_eq!(
            c.attribute(),
            (&b"BODY"[..], Some(&b"HEADER.FIELDS (\"X]\" To)"[..]))
        );
        assert_eq!(c.nstring().as_deref(), Some(&b"x"[..]));
        assert_eq!(c.attribute(), (&b"BODY"[..], Some(&b""[..])));
        assert_eq!(c.nstring(), None);
        assert_eq!(c.attribute(), (&b"BODY"[..], Some(&b"1.2"[..])));
        assert_eq!(c.nstring(), None);
        assert_eq!(c.attribute(), (&b"BODY"[..], Some(&b""[..])));
        assert!(c.is_done());
    }

    #[test]
    fn numbers() {
        assert_eq!(parse_number(b"9223372036854775807"), Some(i64::MAX as u64));
        assert_eq!(parse_number(b"18446744073709551616"), None);
        assert_eq!(parse_number(b"-1"), None);
        assert_eq!(parse_number(b""), None);
        assert_eq!(parse_u32(b"4294967296"), None);
        assert_eq!(Cursor::new(b" \"42\"").number(), Some(42));
        assert_eq!(Cursor::new(b"NIL").number(), None);
        let mut c = Cursor::new(b"(1 2) -3 4");
        assert_eq!(
            [c.number(), c.number(), c.number(), c.number()],
            [None, None, Some(4), None]
        );
    }

    /// Whatever the input, a loop over a list ends.
    #[test]
    fn always_makes_progress() {
        let alphabet = b"()\"\\{}[]<>~5+-\r\n aN%*\x80";
        let mut seed = 7_u64;
        for _ in 0..20_000 {
            let mut data = Vec::new();
            for _ in 0..24 {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                data.push(alphabet[(seed >> 33) as usize % alphabet.len()]);
            }
            for how in 0..4 {
                let mut c = Cursor::new(&data);
                let mut steps = 0;
                while c.more() {
                    match how {
                        0 => c.skip(),
                        1 => {
                            c.attribute();
                        }
                        2 => {
                            c.nstring();
                        }
                        _ => {
                            c.word();
                        }
                    }
                    steps += 1;
                    assert!(
                        steps <= data.len(),
                        "stuck in {:?} with {how}",
                        lossy(&data)
                    );
                }
            }
        }
    }
}
