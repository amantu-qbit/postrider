//! Header fields and texts in the forms that every mail server passes on unchanged: seven bits,
//! short lines.

use crate::charset::truncate_str;
use crate::headers::address::is_dot_atom;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use pr_types::{Address, Error, Result};

/// RFC 5322 wants lines of at most 78 characters, RFC 2047 of 76 if they have encoded words.
const WIDTH: usize = 76;
/// Longest encoded word, and what is around its text: `=?utf-8?Q?` and `?=`.
const MAX_ENCODED: usize = 75;
const ENCODED_FRAME: usize = 12;
/// Longest line that is sent as it is. The limit is 998, but some servers count generously.
pub(crate) const MAX_LINE: usize = 900;
/// Raw bytes in a line of base64.
pub(crate) const BASE64_LINE: usize = 57;

/// Writes one header field and folds it where it is allowed.
pub(crate) struct Field<'a> {
    out: &'a mut String,
    column: usize,
    /// Nothing written after the name. A line with nothing but the name is legal, but confuses
    /// some programs.
    empty: bool,
}

impl<'a> Field<'a> {
    pub(crate) fn new(out: &'a mut String, name: &str) -> Self {
        out.push_str(name);
        out.push(':');
        Self {
            out,
            column: name.len() + 1,
            empty: true,
        }
    }

    /// Adds a word that is kept in one piece. The space in front of it is where a line can end.
    pub(crate) fn word(&mut self, word: &str) -> &mut Self {
        if !self.empty && self.column + 1 + word.len() > WIDTH {
            self.new_line();
        }
        self.out.push(' ');
        self.out.push_str(word);
        self.column += 1 + word.len();
        self.empty = false;
        self
    }

    fn new_line(&mut self) {
        self.out.push_str("\r\n");
        self.column = 0;
    }

    pub(crate) fn end(self) {
        self.out.push_str("\r\n");
    }

    /// Free text such as a subject. Only the part that needs it is encoded, so that `Re:` stays
    /// readable for servers that look at it.
    pub(crate) fn text(&mut self, text: &str) -> &mut Self {
        let text = one_line(text);
        let words: Vec<&str> = text.split(' ').collect();
        let Some(first) = words.iter().position(|w| !is_plain_word(w)) else {
            for w in words {
                self.word(w);
            }
            return self;
        };
        let last = words
            .iter()
            .rposition(|w| !is_plain_word(w))
            .unwrap_or(first);
        for w in words.iter().take(first) {
            self.word(w);
        }
        let middle: Vec<&str> = words.iter().take(last + 1).skip(first).copied().collect();
        self.encoded(&middle.join(" "));
        for w in words.iter().skip(last + 1) {
            self.word(w);
        }
        self
    }

    /// A display name.
    pub(crate) fn phrase(&mut self, name: &str) -> &mut Self {
        let name = one_line(name);
        let name = name.trim();
        let is_atom = |w: &str| !w.is_empty() && w.is_ascii() && !w.contains('.') && is_dot_atom(w);
        if name.contains("=?") || !name.is_ascii() || name.len() > MAX_ENCODED {
            self.encoded(name);
        } else if name.split(' ').all(is_atom) {
            for w in name.split(' ') {
                self.word(w);
            }
        } else {
            self.word(&quoted(name));
        }
        self
    }

    pub(crate) fn addresses(&mut self, list: &[Address], utf8: bool) -> Result<&mut Self> {
        for (i, a) in list.iter().enumerate() {
            let comma = if i + 1 < list.len() { "," } else { "" };
            let email = wire_address(&a.email, utf8)?;
            match a.name.as_deref().filter(|n| !n.trim().is_empty()) {
                Some(name) => self.phrase(name).word(&format!("<{email}>{comma}")),
                None => self.word(&format!("{email}{comma}")),
            };
        }
        Ok(self)
    }

    /// RFC 2047 in UTF-8, broken between characters.
    fn encoded(&mut self, text: &str) {
        let q_len: usize = text.bytes().map(|b| if is_q_safe(b) { 1 } else { 3 }).sum();
        // Q stays readable, which is worth some bytes.
        let base64 = q_len > text.len().div_ceil(3) * 6;
        let mut rest = text;
        while !rest.is_empty() {
            let mut room = WIDTH.saturating_sub(self.column + 1);
            if room < 2 * ENCODED_FRAME + 6 {
                self.new_line();
                room = MAX_ENCODED;
            }
            let room = room.min(MAX_ENCODED) - ENCODED_FRAME;
            let (mut len, mut used) = (0, 0);
            for c in rest.chars() {
                let bytes = c.len_utf8();
                let size = if base64 {
                    used += bytes;
                    used.div_ceil(3) * 4
                } else {
                    used += if c == ' ' || (c.is_ascii() && is_q_safe(c as u8)) {
                        1
                    } else {
                        3 * bytes
                    };
                    used
                };
                if size > room {
                    break;
                }
                len += bytes;
            }
            let (chunk, tail) = rest.split_at_checked(len).unwrap_or((rest, ""));
            let word = if base64 {
                format!("=?utf-8?B?{}?=", STANDARD.encode(chunk))
            } else {
                format!("=?utf-8?Q?{}?=", q(chunk))
            };
            self.word(&word);
            rest = tail;
        }
    }

    /// A parameter of a structured field. The field has to go on after a `;`.
    pub(crate) fn param(&mut self, name: &str, value: &str) -> &mut Self {
        let value = one_line(value);
        if value.is_ascii() {
            return self.word(&format!("{name}={}", quoted(&value)));
        }
        // RFC 2231. In one line even if it gets long, because not everybody knows how to put the
        // pieces together.
        let mut out = format!("{name}*=utf-8''");
        for b in value.bytes() {
            if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                out.push(char::from(b));
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        self.word(&out)
    }

    /// The file name for programs that do not understand RFC 2231. An encoded word in quotes is
    /// against the rules and understood by everybody.
    pub(crate) fn old_name(&mut self, value: &str) -> &mut Self {
        if value.is_ascii() {
            return self.param("name", value);
        }
        let mut inner = String::new();
        let mut field = Field {
            out: &mut inner,
            column: 7,
            empty: true,
        };
        field.encoded(&one_line(value));
        self.word(&format!("name=\"{}\"", inner.trim_start()))
    }
}

/// Replaces what could start a new line, or a new field, by a space.
fn one_line(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') {
                ' '
            } else {
                c
            }
        })
        .collect()
}

/// Whether a word can stay as it is. An empty one stands for a second space in a row, which would
/// get lost when a line ends there.
fn is_plain_word(word: &str) -> bool {
    !word.is_empty()
        && word.len() < MAX_LINE
        && word.bytes().all(|b| b.is_ascii_graphic())
        && !word.contains("=?")
}

/// Allowed in encoded words everywhere, also in names.
fn is_q_safe(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!*+-/".contains(&b) || b == b' '
}

fn q(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for b in text.bytes() {
        match b {
            b' ' => out.push('_'),
            b if is_q_safe(b) => out.push(char::from(b)),
            b => out.push_str(&format!("={b:02X}")),
        }
    }
    out
}

fn quoted(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// An address the way servers expect it: the domain in ASCII, special characters before the `@`
/// quoted.
///
/// Letters outside ASCII before the `@` can only be sent to servers with SMTPUTF8 (RFC 6531), and
/// all servers up to the recipient have to know it. Without `smtputf8` they are an error.
pub fn wire_address(email: &str, smtputf8: bool) -> Result<String> {
    let invalid = || Error::invalid("This is not a valid email address");
    let (local, domain) = email.trim().rsplit_once('@').ok_or_else(invalid)?;
    let is_bad = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    if local.is_empty() || domain.is_empty() || email.len() > 1000 || email.contains(is_bad) {
        return Err(invalid());
    }
    let is_quoted = local.len() > 2 && local.starts_with('"') && local.ends_with('"');
    let local = match local {
        l if is_dot_atom(l) => l.to_owned(),
        // Quoted already.
        l if is_quoted => quoted(&unquote(l)),
        l => quoted(l),
    };
    if !local.is_ascii() && !smtputf8 {
        return Err(Error::unsupported(
            "This server cannot send to addresses with special letters before the @",
        ));
    }
    if let Some(literal) = domain.strip_prefix('[').and_then(|d| d.strip_suffix(']')) {
        let fine = !literal.is_empty()
            && literal
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".:-".contains(&b));
        return if fine {
            Ok(format!("{local}@{domain}"))
        } else {
            Err(invalid())
        };
    }
    let domain = idna::domain_to_ascii(domain).map_err(|_| invalid())?;
    let domain = domain.strip_suffix('.').unwrap_or(&domain);
    let is_label = |l: &str| {
        !l.is_empty()
            && l.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    };
    if !domain.split('.').all(is_label) {
        return Err(invalid());
    }
    Ok(format!("{local}@{domain}"))
}

fn unquote(quoted: &str) -> String {
    let inner = quoted
        .strip_prefix('"')
        .and_then(|q| q.strip_suffix('"'))
        .unwrap_or(quoted);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        out.extend(if c == '\\' { chars.next() } else { Some(c) });
    }
    out
}

/// A message id with its brackets. `None` if it cannot be written into a header.
pub(crate) fn message_id(id: &str) -> Option<String> {
    let id = id.trim().trim_start_matches('<').trim_end_matches('>');
    let fine = |b: u8| (b.is_ascii_graphic() || b == b' ') && !b"<>".contains(&b);
    (!id.is_empty() && id.len() < MAX_LINE && id.bytes().all(fine)).then(|| format!("<{id}>"))
}

/// Whether a line gets through as it is. Signatures would break if a server changed anything, and
/// some put a `>` in front of `From `.
fn is_safe_line(line: &str) -> bool {
    line.len() < MAX_LINE
        && !line.ends_with([' ', '\t'])
        && !line.starts_with("From ")
        && line
            .bytes()
            .all(|b| b.is_ascii_graphic() || b == b' ' || b == b'\t')
}

/// Encodes a text with LF line ends. Returns the transfer encoding and the result, which ends with
/// a line break.
pub(crate) fn text_body(text: &str) -> (&'static str, String) {
    let text = text.strip_suffix('\n').unwrap_or(text);
    if text.split('\n').all(is_safe_line) {
        let mut out = text.replace('\n', "\r\n");
        out.push_str("\r\n");
        return ("7bit", out);
    }
    let mut crlf = text.replace('\n', "\r\n");
    crlf.push_str("\r\n");
    let printable = quoted_printable(text);
    // Quoted-printable stays readable, which is worth some bytes.
    if printable.len() as u64 <= base64_len(crlf.len() as u64) * 5 / 4 {
        return ("quoted-printable", printable);
    }
    let mut out = Vec::new();
    base64_lines(crlf.as_bytes(), &mut out);
    ("base64", String::from_utf8(out).unwrap_or_default())
}

/// RFC 2045, 6.7.
fn quoted_printable(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + text.len() / 4);
    for line in text.split('\n') {
        let bytes = line.as_bytes();
        let mut column = 0;
        for (i, &b) in bytes.iter().enumerate() {
            let is_last = i + 1 == bytes.len();
            let starts_from = |at: usize| bytes.get(at..).is_some_and(|r| r.starts_with(b"From "));
            let literal = |at_start: bool| match b {
                b'=' => false,
                b' ' | b'\t' => !is_last,
                b'F' if at_start && starts_from(i) => false,
                _ => b.is_ascii_graphic(),
            };
            let mut width = if literal(column == 0) { 1 } else { 3 };
            // The `=` that continues a line needs a place as well.
            if column + width > if is_last { 76 } else { 75 } {
                out.push_str("=\r\n");
                column = 0;
                width = if literal(true) { 1 } else { 3 };
            }
            if width == 1 {
                out.push(char::from(b));
            } else {
                out.push_str(&format!("={b:02X}"));
            }
            column += width;
        }
        out.push_str("\r\n");
    }
    out
}

/// Appends base64 in lines, each with a line break. All but the last call have to pass a multiple
/// of [`BASE64_LINE`] bytes.
pub(crate) fn base64_lines(data: &[u8], out: &mut Vec<u8>) {
    out.reserve(base64_len(data.len() as u64) as usize);
    let mut line = [0; BASE64_LINE / 3 * 4];
    for chunk in data.chunks(BASE64_LINE) {
        let len = STANDARD.encode_slice(chunk, &mut line).unwrap_or(0);
        out.extend_from_slice(line.get(..len).unwrap_or_default());
        out.extend_from_slice(b"\r\n");
    }
}

/// Length of the result of [`base64_lines`].
pub(crate) fn base64_len(len: u64) -> u64 {
    len.div_ceil(3) * 4 + len.div_ceil(BASE64_LINE as u64) * 2
}

/// A field for a value that is long and has no spaces, such as a key.
pub(crate) fn long_field(out: &mut String, name: &str, value: &str) {
    let value = one_line(value);
    let mut field = Field::new(out, name);
    for word in value.split_ascii_whitespace() {
        let mut rest = word;
        while !rest.is_empty() {
            let chunk = truncate_str(rest, WIDTH - 1);
            field.word(chunk);
            rest = rest.get(chunk.len()..).unwrap_or_default();
        }
    }
    field.end();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::headers::address;
    use crate::headers::field::text as decode;

    fn field(write: impl FnOnce(&mut Field<'_>)) -> String {
        let mut out = String::new();
        let mut f = Field::new(&mut out, "Subject");
        write(&mut f);
        f.end();
        for line in out.lines() {
            assert!(line.len() <= 78, "{line}");
            assert!(!line.trim().is_empty(), "{out}");
        }
        assert!(out.is_ascii());
        out
    }

    fn value(field: &str) -> &str {
        field
            .strip_prefix("Subject:")
            .and_then(|v| v.strip_suffix("\r\n"))
            .unwrap()
    }

    #[test]
    fn subjects_survive() {
        let long = "ein sehr langer Betreff mit Umlauten: \u{e4}\u{f6}\u{fc} und noch viel mehr Text, der nicht in eine Zeile passt, \u{1f4a9}".repeat(3);
        for text in [
            "",
            "Hello",
            "Re: Gr\u{fc}\u{df}e aus K\u{f6}ln (2)",
            "two  spaces",
            " lead",
            "trail ",
            "=?utf-8?Q?x?=",
            "a =?b",
            "\u{65e5}\u{672c}\u{8a9e}\u{306e}\u{4ef6}\u{540d}",
            "100% _under_ =equals= ?what?",
            &"word ".repeat(40),
            &long,
            &"\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}".repeat(30),
            &"\u{e4}".repeat(300),
        ] {
            let f = field(|f| {
                f.text(text);
            });
            let words: Vec<&str> = f
                .split_ascii_whitespace()
                .filter(|w| w.starts_with("=?") && w.ends_with("?="))
                .collect();
            assert!(words.iter().all(|w| w.len() <= 75), "{f}");
            // The parser joins white space on purpose, so compare without it.
            let squeeze = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
            assert_eq!(decode(value(&f).as_bytes(), None), squeeze(text), "{f}");
        }
        assert_eq!(
            field(|f| {
                f.text("Re: Gr\u{fc}\u{df}e aus K\u{f6}ln (2)");
            }),
            "Subject: Re: =?utf-8?Q?Gr=C3=BC=C3=9Fe_aus_K=C3=B6ln?= (2)\r\n"
        );
    }

    #[test]
    fn nothing_starts_a_new_field() {
        for evil in [
            "a\r\nBcc: x@y.z",
            "a\nBcc: x",
            "a\rBcc: x",
            "a\u{85}b",
            "a\u{2028}b",
            "a\0b",
            "\r\n\r\nbody",
        ] {
            for f in [
                field(|f| {
                    f.text(evil);
                }),
                field(|f| {
                    f.phrase(evil);
                }),
                field(|f| {
                    f.param("name", evil);
                }),
                field(|f| {
                    f.old_name(evil);
                }),
            ] {
                assert!(
                    f.trim_end()
                        .split("\r\n")
                        .skip(1)
                        .all(|l| l.starts_with(' ')),
                    "{f:?}"
                );
                assert_eq!(f.matches('\n').count(), f.matches("\r\n").count());
                assert_eq!(f.matches('\r').count(), f.matches("\r\n").count());
            }
            let list = [Address {
                name: None,
                email: evil.to_owned() + "@x.org",
            }];
            let mut out = String::new();
            assert!(Field::new(&mut out, "To").addresses(&list, true).is_err());
        }
    }

    #[test]
    fn names_and_addresses_survive() {
        let people: Vec<Address> = [
            ("Ann Example", "ann@x.org"), ("Doe, John", "john@x.org"), ("J. \"Q\" \\ Public", "q@x.org"),
            ("J\u{fc}rgen M\u{fc}ller, Dr.", "j@xn--mnchen-3ya.de"), ("a@b.c", "real@x.org"), ("(comment)", "c@x.org"),
            ("\u{674e}\u{96f7}", "l@x.org"), ("Very Long Name That Does Not Fit Into A Single Line Because Someone Put Everything There", "v@x.org"),
            ("Group: a;", "g@x.org"), ("", "bare@x.org"), ("x", "\"with space\"@x.org"), ("=?utf-8?Q?x?=", "e@x.org"),
        ].iter().map(|(n, e)| Address::new(Some(n), e)).collect();
        let f = field(|f| {
            f.addresses(&people, false).unwrap();
        });
        let back = address::parse(&crate::headers::field::unfold(value(&f).as_bytes(), None));
        let pairs = |l: &[Address]| {
            l.iter()
                .map(|a| (a.name.clone(), a.email.clone()))
                .collect::<Vec<_>>()
        };
        let mut want = pairs(&people);
        want[3].1 = "j@m\u{fc}nchen.de".into();
        assert_eq!(pairs(&back), want, "{f}");
    }

    #[test]
    fn addresses_for_servers() {
        for (email, want) in [
            ("a@x.org", "a@x.org"),
            (" a.b+c@X.org ", "a.b+c@x.org"),
            ("a@m\u{fc}nchen.de", "a@xn--mnchen-3ya.de"),
            ("john doe@x.org", "\"john doe\"@x.org"),
            ("\"john doe\"@x.org", "\"john doe\"@x.org"),
            ("a..b@x.org", "\"a..b\"@x.org"),
            ("a\"b@x.org", "\"a\\\"b\"@x.org"),
            ("a@[127.0.0.1]", "a@[127.0.0.1]"),
            ("a@[IPv6:::1]", "a@[IPv6:::1]"),
            ("root@localhost", "root@localhost"),
            ("a@x\u{3002}org.", "a@x.org"),
            ("a>b@x.org", "\"a>b\"@x.org"),
        ] {
            assert_eq!(wire_address(email, false).unwrap(), want);
        }
        for bad in [
            "",
            "a",
            "@x.org",
            "a@",
            "a@x org",
            "a@x.org>",
            "a@.org",
            "a@<x>",
            "a\r\n@x.org",
            "a@[x]y]",
            "a@x..y",
            "a@x/y",
            "a@[]",
        ] {
            assert!(wire_address(bad, true).is_err(), "{bad}");
        }
        assert!(wire_address("j\u{fc}rgen@x.org", false).is_err());
        assert_eq!(
            wire_address("j\u{fc}rgen@m\u{fc}nchen.de", true).unwrap(),
            "j\u{fc}rgen@xn--mnchen-3ya.de"
        );
    }

    fn decode_qp(text: &str) -> Vec<u8> {
        // A second implementation, straight from the grammar.
        let text = text.replace("=\r\n", "");
        let mut out = Vec::new();
        let mut bytes = text.bytes();
        while let Some(b) = bytes.next() {
            if b == b'=' {
                let hex = [bytes.next().unwrap(), bytes.next().unwrap()];
                out.push(u8::from_str_radix(std::str::from_utf8(&hex).unwrap(), 16).unwrap());
            } else {
                out.push(b);
            }
        }
        out
    }

    #[test]
    fn texts_get_through_unchanged() {
        let cases = [
            ("7bit", "plain\ntext"),
            ("7bit", ""),
            ("quoted-printable", "-- \nAnn"),
            ("quoted-printable", "tab\t"),
            ("quoted-printable", "From here"),
            ("quoted-printable", "caf\u{e9} and a lot of other text"),
            (
                "base64",
                "\u{43f}\u{440}\u{438}\u{432}\u{435}\u{442} \u{43c}\u{438}\u{440}",
            ),
            ("quoted-printable", &"x".repeat(1000)),
            ("quoted-printable", &"=   x".repeat(500)),
            (
                "quoted-printable",
                &format!("\u{e9}{}From x", "a".repeat(69)),
            ),
            ("quoted-printable", &format!("\u{e9}{}", "ab c".repeat(100))),
            ("quoted-printable", "nul\0bell\x07"),
        ];
        for (encoding, text) in cases {
            let (got, body) = text_body(text);
            assert_eq!(got, encoding, "{text}");
            assert!(body.ends_with("\r\n") && body.is_ascii());
            for line in body.split("\r\n") {
                assert!(
                    line.len() <= if got == "7bit" { MAX_LINE } else { 76 },
                    "{line}"
                );
                assert!(
                    !line.ends_with([' ', '\t']) && !line.starts_with("From "),
                    "{line:?}"
                );
                assert!(!line.contains(['\r', '\n']));
            }
            let decoded = match got {
                "7bit" => body.clone().into_bytes(),
                "base64" => STANDARD.decode(body.replace("\r\n", "")).unwrap(),
                _ => decode_qp(&body),
            };
            assert_eq!(
                String::from_utf8(decoded).unwrap(),
                format!("{}\r\n", text.replace('\n', "\r\n"))
            );
        }
    }

    #[test]
    fn length_of_base64_is_known_beforehand() {
        for len in [0, 1, 2, 3, 56, 57, 58, 113, 114, 115, 1000] {
            let mut out = Vec::new();
            base64_lines(&vec![7; len], &mut out);
            assert_eq!(out.len() as u64, base64_len(len as u64), "{len}");
        }
    }
}
