//! Splits a message into its parts while it comes in.
//!
//! Every byte is passed on exactly once and in order, so whoever writes all of them down again has
//! the same message.

use super::head::Head;
use pr_types::{Error, Result};

/// More than any program writes. The rest of a longer header is taken for the body.
const MAX_HEAD: usize = 1 << 20;
/// Deeper ones are not looked into.
const MAX_DEPTH: usize = 60;
const MAX_PARTS: u32 = 20_000;
/// RFC 2046 allows 70 characters. A line that is longer than this is no boundary, so it does not have
/// to be complete to be passed on.
const MAX_BOUNDARY: usize = 400;

pub(crate) enum Event<'a> {
    /// The line that begins a part, with the line break before it.
    Delimiter(&'a [u8]),
    /// The header of a multipart, with the empty line that ends it. The number of the outermost is
    /// empty.
    Multipart {
        section: String,
        head: &'a Head,
        raw: &'a [u8],
    },
    /// The header of a part that has a body, with the empty line that ends it.
    Part {
        section: String,
        head: &'a Head,
        raw: &'a [u8],
    },
    /// The body of the last part, still encoded.
    Data(&'a [u8]),
    /// What belongs to no part: the end of a multipart, and text for old programs around the parts.
    Other(&'a [u8]),
}

#[derive(Debug, PartialEq, Eq)]
enum State {
    Head,
    Body,
    /// Before the first part of a multipart or after the last.
    Between,
}

struct Level {
    boundary: Vec<u8>,
    /// Number of the current part, from 1.
    part: u32,
}

pub(crate) struct Splitter {
    state: State,
    levels: Vec<Level>,
    head: Vec<u8>,
    /// The beginning of a line whose end has not come yet.
    line: Vec<u8>,
    /// The line began earlier, and that part of it has been passed on.
    within: bool,
    /// The line break after the last line. It belongs to a boundary, if one follows.
    end: &'static [u8],
    parts: u32,
}

impl Splitter {
    pub fn new() -> Self {
        Self {
            state: State::Head,
            levels: Vec::new(),
            head: Vec::new(),
            line: Vec::new(),
            within: false,
            end: b"",
            parts: 0,
        }
    }

    pub fn push(
        &mut self,
        mut data: &[u8],
        out: &mut dyn FnMut(Event<'_>) -> Result<()>,
    ) -> Result<()> {
        while let Some(at) = data.iter().position(|b| *b == b'\n') {
            let (line, rest) = data.split_at(at + 1);
            data = rest;
            if self.line.is_empty() {
                self.line(line, out)?;
            } else {
                let mut whole = std::mem::take(&mut self.line);
                whole.extend_from_slice(line);
                self.line(&whole, out)?;
                // Keep the memory for the next one.
                whole.clear();
                self.line = whole;
            }
        }
        self.line.extend_from_slice(data);
        if self.line.len() > MAX_BOUNDARY && self.state != State::Head {
            // The carriage return may belong to the line break.
            let held = usize::from(self.line.ends_with(b"\r"));
            let whole = std::mem::take(&mut self.line);
            let (now, later) = whole.split_at(whole.len() - held);
            self.flush(out)?;
            self.pass(now, out)?;
            self.within = true;
            self.line = later.to_vec();
        }
        Ok(())
    }

    /// The message ends here.
    pub fn finish(mut self, out: &mut dyn FnMut(Event<'_>) -> Result<()>) -> Result<()> {
        let line = std::mem::take(&mut self.line);
        if !line.is_empty() {
            self.line(&line, out)?;
        }
        if self.state == State::Head {
            self.begin(out)?;
        }
        self.flush(out)
    }

    /// One line with its end, unless it is the last.
    fn line(&mut self, line: &[u8], out: &mut dyn FnMut(Event<'_>) -> Result<()>) -> Result<()> {
        let end: &'static [u8] = if line.ends_with(b"\r\n") {
            b"\r\n"
        } else if line.ends_with(b"\n") {
            b"\n"
        } else {
            b""
        };
        let text = line.strip_suffix(end).unwrap_or(line);
        let first = !std::mem::take(&mut self.within);
        if first && let Some((level, closing)) = self.boundary(text) {
            if self.state == State::Head {
                // A part without a body, or a header without its empty line.
                self.begin(out)?;
            }
            let delimiter = [self.end, line].concat();
            self.end = b"";
            if closing {
                // What comes now belongs to the multipart around it.
                self.levels.truncate(level);
                self.state = State::Between;
                return out(Event::Other(&delimiter));
            }
            self.levels.truncate(level + 1);
            if let Some(level) = self.levels.last_mut() {
                level.part = level.part.saturating_add(1);
            }
            self.parts += 1;
            if self.parts > MAX_PARTS {
                return Err(Error::protocol(
                    "The message has more parts than can be real",
                ));
            }
            self.state = State::Head;
            return out(Event::Delimiter(&delimiter));
        }
        if self.state == State::Head {
            self.head.extend_from_slice(line);
            if text.is_empty() && first || self.head.len() > MAX_HEAD {
                self.begin(out)?;
            }
            return Ok(());
        }
        self.flush(out)?;
        self.pass(text, out)?;
        self.end = end;
        Ok(())
    }

    /// The level that a line is a boundary of, and whether it ends it.
    fn boundary(&self, line: &[u8]) -> Option<(usize, bool)> {
        let rest = line.strip_prefix(b"--")?;
        self.levels.iter().enumerate().rev().find_map(|(i, level)| {
            let rest = rest.strip_prefix(level.boundary.as_slice())?;
            let (closing, rest) = match rest.strip_prefix(b"--") {
                Some(rest) => (true, rest),
                None => (false, rest),
            };
            // Blanks may have been added on the way.
            rest.iter()
                .all(|b| matches!(b, b' ' | b'\t'))
                .then_some((i, closing))
        })
    }

    /// The header is complete.
    fn begin(&mut self, out: &mut dyn FnMut(Event<'_>) -> Result<()>) -> Result<()> {
        let raw = std::mem::take(&mut self.head);
        let head = Head::parse(&raw);
        let kind = head.content_type();
        let numbers: Vec<String> = self.levels.iter().map(|l| l.part.to_string()).collect();
        let boundary = kind.param("boundary").filter(|b| {
            kind.value.starts_with("multipart/")
                && !b.is_empty()
                && b.len() < MAX_BOUNDARY - 10
                && self.levels.len() < MAX_DEPTH
        });
        if let Some(boundary) = boundary {
            // Boundaries can end in blanks, which nobody writes at the end of a line.
            let boundary = boundary.trim_end().as_bytes().to_vec();
            self.levels.push(Level { boundary, part: 0 });
            self.state = State::Between;
            return out(Event::Multipart {
                section: numbers.join("."),
                head: &head,
                raw: &raw,
            });
        }
        self.state = State::Body;
        let section = if numbers.is_empty() {
            "1".to_owned()
        } else {
            numbers.join(".")
        };
        out(Event::Part {
            section,
            head: &head,
            raw: &raw,
        })
    }

    fn flush(&mut self, out: &mut dyn FnMut(Event<'_>) -> Result<()>) -> Result<()> {
        let end = std::mem::take(&mut self.end);
        self.pass(end, out)
    }

    fn pass(&self, data: &[u8], out: &mut dyn FnMut(Event<'_>) -> Result<()>) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        out(if self.state == State::Body {
            Event::Data(data)
        } else {
            Event::Other(data)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Section, type and body of a part.
    type Part = (String, String, Vec<u8>);

    /// The parts, and everything that was passed on.
    fn split(raw: &[u8], chunk: usize) -> (Vec<Part>, Vec<u8>) {
        let (mut parts, mut all) = (Vec::new(), Vec::new());
        let mut out = |e: Event<'_>| {
            match e {
                Event::Part { section, head, raw } => {
                    parts.push((section, head.content_type().value, Vec::new()));
                    all.extend_from_slice(raw);
                }
                Event::Multipart { raw, .. } => all.extend_from_slice(raw),
                Event::Data(d) => {
                    parts.last_mut().unwrap().2.extend_from_slice(d);
                    all.extend_from_slice(d);
                }
                Event::Delimiter(d) | Event::Other(d) => all.extend_from_slice(d),
            }
            Ok(())
        };
        let mut s = Splitter::new();
        raw.chunks(chunk.max(1))
            .for_each(|c| s.push(c, &mut out).unwrap());
        s.finish(&mut out).unwrap();
        (parts, all)
    }

    const NESTED: &[u8] = b"Subject: x\r\nContent-Type: multipart/mixed; boundary=\"a\"\r\n\r\npreamble\r\n--a\r\n\
        Content-Type: multipart/alternative; boundary=ab\r\n\r\n--ab\r\nContent-Type: text/plain\r\n\r\nHello\r\n\r\n--ab\r\n\
        Content-Type: text/html\r\n\r\n<p>--a</p>\r\n--ab-- \r\n\r\n--a\r\nContent-Type: image/png\r\n\r\n\r\n--a\r\n\
        Content-Type: message/rfc822\r\n\r\nSubject: inner\r\n\r\n--ax\r\n--a--\r\nepilogue\r\n--a\r\n";

    #[test]
    fn parts_and_their_numbers() {
        for chunk in [1, 2, 7, 1000] {
            let (parts, all) = split(NESTED, chunk);
            let show: Vec<String> = parts
                .iter()
                .map(|(s, t, b)| format!("{s} {t} {:?}", String::from_utf8_lossy(b)))
                .collect();
            assert_eq!(
                show,
                [
                    "1.1 text/plain \"Hello\\r\\n\"",
                    "1.2 text/html \"<p>--a</p>\"",
                    "2 image/png \"\"",
                    "3 message/rfc822 \"Subject: inner\\r\\n\\r\\n--ax\"",
                ]
            );
            assert_eq!(all, NESTED);
        }
    }

    #[test]
    fn a_message_without_parts() {
        let raw = b"Subject: x\r\n\r\nbody\r\n--\r\n";
        let (parts, all) = split(raw, 3);
        assert_eq!(
            parts,
            [(
                "1".to_owned(),
                "text/plain".to_owned(),
                b"body\r\n--\r\n".to_vec()
            )]
        );
        assert_eq!(all, raw);
        assert_eq!(split(b"", 1).0.len(), 1);
        assert_eq!(
            split(b"Subject: only", 1),
            (
                vec![("1".into(), "text/plain".into(), Vec::new())],
                b"Subject: only".to_vec()
            )
        );
    }

    #[test]
    fn long_lines_do_not_pile_up() {
        let mut raw = b"Content-Type: multipart/mixed; boundary=a\r\n\r\n--a\r\n\r\n".to_vec();
        raw.extend_from_slice(&vec![b'x'; 300_000]);
        raw.extend_from_slice(b"--a\r\n--a--\r\n");
        for chunk in [1000, 4096, 400_000] {
            let (parts, all) = split(&raw, chunk);
            assert_eq!(
                parts[0].2.len(),
                300_003,
                "the boundary was not at the beginning of a line"
            );
            assert_eq!(all, raw);
        }
    }

    #[test]
    fn whatever_comes_is_passed_on_unchanged() {
        let mut x = 7u32;
        let mut next = |n: usize| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 16) as usize % n
        };
        let pieces: [&[u8]; 12] = [
            b"--a",
            b"--b",
            b"--",
            b"\r\n",
            b"\n",
            b"\r",
            b"x",
            b"Content-Type: multipart/mixed; boundary=a\r\n\r\n",
            b"Content-Type: multipart/mixed; boundary=b\r\n\r\n",
            b"\r\n\r\n",
            b" ",
            b"Content-Type: text/html\r\n\r\n",
        ];
        for _ in 0..3000 {
            let raw: Vec<u8> = (0..next(30))
                .flat_map(|_| pieces[next(pieces.len())])
                .copied()
                .collect();
            let whole = split(&raw, usize::MAX >> 1);
            let chunk = 1 + next(9);
            assert_eq!(whole.1, raw);
            assert_eq!(split(&raw, chunk), whole);
        }
    }
}
