//! Finds one part of a message while the message streams past.
//!
//! POP3 only hands out whole messages. To save a large attachment nothing more than the part itself
//! should have to be stored, so the parts are told apart line by line. The numbers are those of
//! IMAP (RFC 3501, 6.4.5): `2.1` is the first part of the second part, and a message that has no
//! parts is `1`.

use crate::identity::{HeaderReader, value};

/// Deeper nesting than this is not mail.
const MAX_DEPTH: usize = 32;
/// A delimiter is at most 74 characters long, but not everybody knows that.
const MAX_DELIMITER: usize = 1000;

#[derive(Debug)]
struct Multipart {
    boundary: Vec<u8>,
    /// Which of its parts it is at, from 1.
    part: u32,
}

#[derive(Debug)]
enum State {
    Header(HeaderReader),
    /// In a part that is not wanted, or between parts.
    Outside,
    /// In the part that is wanted.
    Inside,
    /// Past it.
    Done,
}

/// Passes on what belongs to one part, still encoded for transfer.
#[derive(Debug)]
pub(crate) struct Section {
    wanted: Vec<u32>,
    /// From the outermost to the innermost.
    open: Vec<Multipart>,
    /// Set in a message that is a part itself: how many of `open` are outside of it, and the
    /// number of the part.
    outer: Vec<u32>,
    state: State,
    /// The beginning of a line that may become a delimiter.
    line: Vec<u8>,
    is_mid_line: bool,
    /// The last line end, which belongs to the delimiter if one follows.
    line_end: Vec<u8>,
    found: bool,
}

impl Section {
    /// `None` if this is not a number of a part.
    pub fn new(id: &str) -> Option<Self> {
        let wanted: Option<Vec<u32>> = id.split('.').map(|n| n.parse().ok()).collect();
        let wanted = wanted.filter(|w| w.len() <= MAX_DEPTH && !w.contains(&0))?;
        Some(Self {
            wanted,
            open: Vec::new(),
            outer: Vec::new(),
            state: State::Header(HeaderReader::default()),
            line: Vec::new(),
            is_mid_line: false,
            line_end: Vec::new(),
            found: false,
        })
    }

    /// The part exists and was passed on, all of it once the message has ended.
    pub fn was_found(&self) -> bool {
        self.found
    }

    /// Nothing that follows matters.
    pub fn is_done(&self) -> bool {
        matches!(self.state, State::Done)
    }

    /// Takes the next piece of the message.
    pub fn push(&mut self, piece: &[u8], out: &mut Vec<u8>) {
        let mut rest = piece;
        while !rest.is_empty() && !self.is_done() {
            let end = memchr::memchr(b'\n', rest).map_or(rest.len(), |at| at + 1);
            let (text, next) = rest.split_at_checked(end).unwrap_or((rest, b""));
            rest = next;
            let ends = text.ends_with(b"\n");
            if self.is_mid_line {
                self.content(text, out);
                self.is_mid_line = !ends;
                continue;
            }
            self.line.extend_from_slice(text);
            let could_be = self.line.starts_with(b"--") || self.line == b"-";
            if ends {
                let line = std::mem::take(&mut self.line);
                if !(could_be && self.delimiter(&line)) {
                    self.content(&line, out);
                }
            } else if !could_be || self.line.len() > MAX_DELIMITER {
                let line = std::mem::take(&mut self.line);
                self.content(&line, out);
                self.is_mid_line = true;
            }
        }
    }

    /// The message has ended.
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        let line = std::mem::take(&mut self.line);
        if !self.is_done() && !self.delimiter(&line) {
            self.content(&line, out);
        }
        if let State::Inside = self.state {
            out.append(&mut self.line_end);
        }
        self.state = State::Done;
    }

    /// A line, or a part of one, that is not a delimiter.
    fn content(&mut self, text: &[u8], out: &mut Vec<u8>) {
        match &mut self.state {
            State::Header(reader) => {
                // It ends with a line, and this is one or a part of one.
                reader.push(text);
                if reader.is_complete() {
                    let header = std::mem::take(reader).finish();
                    self.begin(&header);
                }
            }
            State::Inside if text == b"\n" && self.line_end == b"\r" => {
                self.line_end.extend_from_slice(text);
            }
            State::Inside => {
                out.append(&mut self.line_end);
                let end = match text {
                    [.., b'\r', b'\n'] => 2,
                    [.., b'\n'] | [.., b'\r'] => 1,
                    _ => 0,
                };
                let (text, end) = text.split_at_checked(text.len() - end).unwrap_or_default();
                out.extend_from_slice(text);
                self.line_end.extend_from_slice(end);
            }
            State::Outside | State::Done => {}
        }
    }

    /// The header of a part has ended.
    fn begin(&mut self, header: &[u8]) {
        let content_type = value(header, "Content-Type").unwrap_or_default();
        let (mime, boundary) = parse_content_type(content_type);
        let mut number = self.number();
        self.state = State::Outside;
        if mime.starts_with("multipart/")
            && let Some(boundary) = boundary
            && self.open.len() < MAX_DEPTH
        {
            let part = 0;
            self.open.push(Multipart { boundary, part });
            return;
        }
        if number.len() == self.outer.len() {
            // A message without parts is its own first part.
            number.push(1);
        }
        if number == self.wanted {
            self.state = State::Inside;
            self.found = true;
        } else if mime == "message/rfc822" && self.wanted.starts_with(&number) {
            // What is wanted is in a message that was forwarded as an attachment.
            self.outer = number;
            self.state = State::Header(HeaderReader::default());
        }
    }

    /// Where we are. In a message that is a part, its own number comes first.
    fn number(&self) -> Vec<u32> {
        let own = self.open.iter().skip(self.outer.len());
        self.outer
            .iter()
            .copied()
            .chain(own.map(|m| m.part))
            .collect()
    }

    /// Whether this line is a delimiter of one of the open multiparts, and what follows from it.
    fn delimiter(&mut self, line: &[u8]) -> bool {
        let Some(line) = line.strip_prefix(b"--") else {
            return false;
        };
        let line = line.trim_ascii_end();
        let is_last = |m: &Multipart| {
            let rest = line.strip_prefix(m.boundary.as_slice())?;
            matches!(rest, b"" | b"--").then_some(rest == b"--")
        };
        let ends = self.open.iter().map(is_last).collect::<Vec<_>>();
        let Some(level) = ends.iter().rposition(Option::is_some) else {
            return false;
        };
        let is_last = ends.get(level).copied().flatten().unwrap_or(false);
        self.line_end.clear();
        if let State::Inside = self.state {
            self.state = State::Done;
            return true;
        }
        self.open.truncate(level + 1);
        if is_last {
            self.open.pop();
            self.state = State::Outside;
        } else if let Some(multipart) = self.open.last_mut() {
            multipart.part = multipart.part.saturating_add(1);
            self.state = State::Header(HeaderReader::default());
        }
        true
    }
}

/// Type and boundary. Both are lenient, because the sender wrote them.
fn parse_content_type(value: &[u8]) -> (String, Option<Vec<u8>>) {
    let mut parts = split_params(value).into_iter();
    let mime = parts.next().unwrap_or_default();
    let mime = String::from_utf8_lossy(mime.trim_ascii()).to_ascii_lowercase();
    let boundary = parts.find_map(|param| {
        let at = memchr::memchr(b'=', param)?;
        let (name, value) = param.split_at_checked(at)?;
        if !name.trim_ascii().eq_ignore_ascii_case(b"boundary") {
            return None;
        }
        Some(unquote(value.get(1..)?.trim_ascii()))
    });
    (mime, boundary.filter(|b| !b.is_empty()))
}

/// Splits at semicolons outside of quotes.
fn split_params(value: &[u8]) -> Vec<&[u8]> {
    let (mut quoted, mut escaped) = (false, false);
    value
        .split(|byte| {
            let was_escaped = std::mem::replace(&mut escaped, false);
            match byte {
                _ if was_escaped => {}
                b'\\' if quoted => escaped = true,
                b'"' => quoted = !quoted,
                b';' if !quoted => return true,
                _ => {}
            }
            false
        })
        .collect()
}

fn unquote(value: &[u8]) -> Vec<u8> {
    let Some(inner) = value.strip_prefix(b"\"") else {
        let end = value.iter().position(u8::is_ascii_whitespace);
        return value
            .get(..end.unwrap_or(value.len()))
            .unwrap_or_default()
            .to_vec();
    };
    let mut out = Vec::new();
    let mut bytes = inner.iter().copied();
    while let Some(byte) = bytes.next() {
        match byte {
            b'"' => break,
            b'\\' => out.extend(bytes.next()),
            b'\r' | b'\n' => {}
            _ => out.push(byte),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(raw: &str, id: &str, piece: usize) -> Option<String> {
        let mut section = Section::new(id)?;
        let mut out = Vec::new();
        for piece in raw.as_bytes().chunks(piece) {
            section.push(piece, &mut out);
        }
        section.finish(&mut out);
        section.was_found().then(|| String::from_utf8(out).unwrap())
    }

    #[track_caller]
    fn check(raw: &str, expected: &[(&str, Option<&str>)]) {
        for (id, content) in expected {
            for piece in [1, 2, 3, 7, 20, raw.len()] {
                let found = part(raw, id, piece);
                assert_eq!(found.as_deref(), *content, "part {id} in pieces of {piece}");
            }
        }
    }

    #[test]
    fn a_message_without_parts() {
        let raw = "Subject: x\r\n\r\none\r\n--two\r\n";
        check(
            raw,
            &[("1", Some("one\r\n--two\r\n")), ("2", None), ("1.1", None)],
        );
        check("Subject: x\r\n", &[("1", None)]);
        check("\r\nbody", &[("1", Some("body"))]);
    }

    const NESTED: &str = "Content-Type: multipart/mixed;\r\n boundary=\"a b\"\r\n\r\n\
        preamble\r\n--a b\r\n\r\nfirst\r\n\r\n--a b \r\n\
        content-type: MULTIPART/alternative; x=\";\"; Boundary=in\r\n\r\n\
        --in\r\nContent-Type: text/plain\r\n\r\ntext\r\n--inner\r\n--in\r\n\r\n\r\n--in--\r\n\
        between\r\n--a b\r\nContent-Type: message/rfc822\r\n\r\n\
        Content-Type: multipart/mixed; boundary=deep\r\n\r\n--deep\r\n\r\ninside\r\n--deep--\r\n\
        --a b\r\nContent-Type: text/plain\r\n\r\nlast\r\n--a b--\r\nepilogue\r\n--a b\r\n\r\nno part\r\n";

    #[test]
    fn parts_in_parts() {
        let attached =
            "Content-Type: multipart/mixed; boundary=deep\r\n\r\n--deep\r\n\r\ninside\r\n--deep--";
        check(
            NESTED,
            &[
                ("1", Some("first\r\n")),
                ("2.1", Some("text\r\n--inner")),
                ("2.2", Some("")),
                ("2.3", None),
                ("2", None),
                ("3", Some(attached)),
                ("3.1", Some("inside")),
                ("3.1.1", None),
                ("4", Some("last")),
                ("5", None),
                ("0", None),
                ("x", None),
                ("", None),
            ],
        );
    }

    #[test]
    fn a_message_that_was_cut_off() {
        let raw =
            "Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\r\none\r\n--b\r\n\r\ntwo\r\n";
        check(
            raw,
            &[("1", Some("one")), ("2", Some("two\r\n")), ("3", None)],
        );
        let raw = "Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\r\none\r\n--b";
        check(raw, &[("1", Some("one")), ("2", None)]);
        // The end of an outer multipart ends the inner one.
        let raw = "Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\
            Content-Type: multipart/mixed; boundary=c\r\n\r\n--c\r\n\r\none\r\n--b\r\n\r\ntwo\r\n--b--\r\n";
        check(raw, &[("1.1", Some("one")), ("2", Some("two"))]);
    }

    #[test]
    fn nesting_ends_somewhere() {
        let mut raw = String::new();
        for n in 0..5000 {
            raw += &format!("Content-Type: multipart/mixed; boundary=b{n}\r\n\r\n--b{n}\r\n");
        }
        raw += "\r\nx\r\n";
        assert_eq!(part(&raw, "1.1.1", 1000), None);
        let long = format!(
            "Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\r\n--{}",
            "-".repeat(100_000)
        );
        assert_eq!(part(&long, "1", 100).unwrap().len(), 100_002);
    }

    /// The parts of these messages that are not what `pr_mime` finds, and how many are.
    fn compare(messages: impl Iterator<Item = (String, Vec<u8>)>) -> (Vec<String>, usize) {
        let mut dice = crate::testing::Dice(3);
        let (mut wrong, mut right) = (Vec::new(), 0);
        for (name, raw) in messages {
            // A server sends CRLF.
            let raw = pr_mime::canonical_line_endings(&raw);
            for part in pr_mime::parse_message(&raw).parts {
                let mut section = Section::new(&part.id).unwrap();
                let (mut out, mut rest) = (Vec::new(), &raw[..]);
                while !rest.is_empty() {
                    let (piece, next) = rest.split_at(rest.len().min(dice.below(5000) + 1));
                    section.push(piece, &mut out);
                    rest = next;
                }
                section.finish(&mut out);
                let out = pr_types::transfer::TransferDecoder::decode(part.encoding, &out);
                if section.was_found() && Some(out) == pr_mime::part_bytes(&raw, &part.id) {
                    right += 1;
                } else {
                    wrong.push(format!("{name} {}", part.id));
                }
            }
        }
        (wrong, right)
    }

    #[test]
    fn finds_what_the_parser_finds() {
        use pr_testbed::generate::{Mailbox, Options, broken, foreign};
        let mut options = Options::new(5, 1_798_000_000, 600);
        options.max_attachment = 20_000;
        options.broken = false;
        let mailbox = Mailbox::new(options);
        let foreign = foreign().into_iter().map(|f| f.raw);
        let healthy = mailbox.messages().map(|m| m.raw).chain(foreign);
        let (wrong, right) = compare((0..).map(|n: u32| n.to_string()).zip(healthy));
        assert!(
            wrong.is_empty() && right > 1000,
            "{right} are right, but not {wrong:?}"
        );

        // There is no right answer for some broken messages, so it is only not the same.
        let broken = broken().into_iter().map(|b| (b.name.to_owned(), b.raw));
        let (wrong, right) = compare(broken);
        println!("{right} parts of broken messages are the same, not {wrong:?}");
        assert!(wrong.len() < 6 && right > 1000);
    }

    #[test]
    fn content_types() {
        for (value, mime, boundary) in [
            (
                "multipart/mixed; boundary=\"a;\\\"b\"",
                "multipart/mixed",
                Some("a;\"b"),
            ),
            (
                " Multipart/Mixed ;charset=x;BOUNDARY = b c",
                "multipart/mixed",
                Some("b"),
            ),
            ("multipart/mixed; boundary=\"\"", "multipart/mixed", None),
            (
                "multipart/mixed; boundary=\"open",
                "multipart/mixed",
                Some("open"),
            ),
            ("text/plain", "text/plain", None),
            ("", "", None),
        ] {
            let (m, b) = parse_content_type(value.as_bytes());
            assert_eq!(
                (m.as_str(), b.as_deref()),
                (mime, boundary.map(str::as_bytes))
            );
        }
    }
}
