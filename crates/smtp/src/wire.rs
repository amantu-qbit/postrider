//! The message on its way from its source to the server.
//!
//! It is read twice. The first time to learn what the server has to be told in advance: the exact
//! size and whether there is anything but ASCII in it. The second time to send it. Neither keeps
//! more than a block of it in memory, and both check that the source is as long as it says. A
//! message that is cut short somewhere must not reach anybody.

use pr_types::{Error, MessageSource, Result};
use std::mem;
use tokio::io::{AsyncRead, AsyncReadExt};

/// How much is read at a time.
const BLOCK: usize = 32 * 1024;

/// Puts line ends right: CRLF at the end of every line, the last one included, and neither CR nor
/// LF anywhere else. That is what the standard asks for, and with anything else servers do not
/// agree where the message ends, which can be used to append another one ("SMTP smuggling").
#[derive(Debug)]
struct Lines {
    /// Double a dot at the start of a line, as DATA requires.
    stuff: bool,
    /// The input ended with a CR. The LF that belongs to it may be still to come.
    cr: bool,
    line_start: bool,
}

impl Lines {
    fn new(stuff: bool) -> Self {
        Self {
            stuff,
            cr: false,
            line_start: true,
        }
    }

    /// Takes the next piece. Returns how many dots were added.
    fn push(&mut self, mut input: &[u8], out: &mut Vec<u8>) -> u64 {
        let mut dots = 0;
        if self.cr && !input.is_empty() {
            self.end_line(out);
            input = input.strip_prefix(b"\n").unwrap_or(input);
        }
        while !input.is_empty() {
            let end = memchr::memchr2(b'\r', b'\n', input).unwrap_or(input.len());
            let (text, rest) = input.split_at_checked(end).unwrap_or((input, b""));
            if !text.is_empty() {
                if self.stuff && self.line_start && text.starts_with(b".") {
                    out.push(b'.');
                    dots += 1;
                }
                out.extend_from_slice(text);
                self.line_start = false;
            }
            input = match rest {
                [] => b"",
                [b'\r'] => {
                    self.cr = true;
                    b""
                }
                [b'\r', b'\n', next @ ..] | [_, next @ ..] => {
                    self.end_line(out);
                    next
                }
            };
        }
        dots
    }

    fn finish(&mut self, out: &mut Vec<u8>) {
        if self.cr || !self.line_start {
            self.end_line(out);
        }
    }

    fn end_line(&mut self, out: &mut Vec<u8>) {
        out.extend_from_slice(b"\r\n");
        self.cr = false;
        self.line_start = true;
    }
}

/// Reads a source and makes sure that it is as long as it says.
struct Reader {
    source: Box<dyn AsyncRead + Send + Unpin>,
    left: u64,
    block: Box<[u8]>,
}

impl Reader {
    async fn open(message: &dyn MessageSource) -> Result<Self> {
        Ok(Self {
            source: message.open().await?,
            left: message.len(),
            block: vec![0; BLOCK].into(),
        })
    }

    /// The next piece, empty at the end.
    async fn next(&mut self) -> Result<&[u8]> {
        let read = self.source.read(&mut self.block).await;
        // Not the conversion from `io::Error`, which would call it a network problem and have it
        // tried again and again.
        let read = read
            .map_err(|e| Error::storage(format!("The message could not be read: {}", e.kind())))?;
        match (read, self.left.checked_sub(read as u64)) {
            (0, Some(1..)) => Err(changed("shorter")),
            (_, None) => Err(changed("longer")),
            (_, Some(left)) => {
                self.left = left;
                Ok(self.block.get(..read).unwrap_or_default())
            }
        }
    }
}

fn changed(how: &str) -> Error {
    Error::invalid(format!(
        "The message to send is {how} than announced. Nothing was sent"
    ))
}

/// What has to be known about a message before it can be sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Facts {
    /// As RFC 1870 counts: with line ends of two bytes, without added dots.
    pub size: u64,
    /// The header contains something else than ASCII, which takes SMTPUTF8.
    pub utf8_header: bool,
    /// Something in the message does, which takes 8BITMIME.
    pub eight_bit: bool,
}

/// The first reading.
pub(crate) async fn examine(message: &dyn MessageSource) -> Result<Facts> {
    if message.is_empty() {
        return Err(Error::invalid("The message to send is empty"));
    }
    let mut reader = Reader::open(message).await?;
    let mut lines = Lines::new(false);
    let mut facts = Facts {
        size: 0,
        utf8_header: false,
        eight_bit: false,
    };
    let mut header = Header::default();
    let mut out = Vec::with_capacity(BLOCK + 2);
    loop {
        out.clear();
        let input = reader.next().await?;
        let is_end = input.is_empty();
        if is_end {
            lines.finish(&mut out);
        } else {
            lines.push(input, &mut out);
        }
        facts.size = facts.size.saturating_add(out.len() as u64);
        let ascii = out.is_ascii();
        facts.eight_bit |= !ascii;
        if !header.ended {
            let part = header.push(&out);
            facts.utf8_header |= !ascii && !out.get(..part).unwrap_or_default().is_ascii();
        }
        if is_end {
            return Ok(facts);
        }
    }
}

/// Finds the empty line after the header.
#[derive(Default)]
struct Header {
    ended: bool,
    /// Something is in the current line.
    in_line: bool,
}

impl Header {
    /// Returns how much of `lines`, whose line ends are right, belongs to the header.
    fn push(&mut self, lines: &[u8]) -> usize {
        for (at, byte) in lines.iter().enumerate() {
            match byte {
                b'\r' => {}
                b'\n' if self.in_line => self.in_line = false,
                b'\n' => {
                    self.ended = true;
                    return at;
                }
                _ => self.in_line = true,
            }
        }
        lines.len()
    }
}

/// The second reading: the message in blocks, ready for the wire.
///
/// It stays one block ahead, so that the last one is only handed out when the source has turned
/// out to be complete.
pub(crate) struct Upload {
    reader: Reader,
    lines: Lines,
    /// What is still to come according to [`Facts::size`].
    left: u64,
    ahead: Vec<u8>,
    ended: bool,
}

/// A piece of a message.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Block {
    pub data: Vec<u8>,
    /// With this the message is complete, and that has been checked.
    pub is_last: bool,
}

impl Upload {
    /// `stuff` doubles dots at the start of lines.
    pub async fn open(message: &dyn MessageSource, facts: &Facts, stuff: bool) -> Result<Self> {
        let mut upload = Self {
            reader: Reader::open(message).await?,
            lines: Lines::new(stuff),
            left: facts.size,
            ahead: Vec::new(),
            ended: false,
        };
        upload.ahead = upload.read().await?;
        Ok(upload)
    }

    /// The next block. There is none after the last.
    pub async fn next(&mut self) -> Result<Block> {
        let next = if self.ended {
            Vec::new()
        } else {
            self.read().await?
        };
        Ok(Block {
            is_last: next.is_empty(),
            data: mem::replace(&mut self.ahead, next),
        })
    }

    /// Reads until there is something to send. Empty at the end.
    async fn read(&mut self) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(BLOCK + 2);
        while out.is_empty() && !self.ended {
            let input = self.reader.next().await?;
            let mut dots = 0;
            if input.is_empty() {
                self.ended = true;
                self.lines.finish(&mut out);
            } else {
                dots = self.lines.push(input, &mut out);
            }
            let size = (out.len() as u64).saturating_sub(dots);
            // Something else than was examined, although the length is right.
            let left = self.left.checked_sub(size);
            self.left = left.ok_or_else(|| changed("longer"))?;
            if self.ended && self.left > 0 {
                return Err(changed("shorter"));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Dice, Source};
    use bytes::Bytes;
    use pr_types::ErrorKind;

    async fn send(message: &[u8], stuff: bool) -> Vec<u8> {
        let source = Bytes::copy_from_slice(message);
        let facts = examine(&source).await.unwrap();
        let mut upload = Upload::open(&source, &facts, stuff).await.unwrap();
        let mut out = Vec::new();
        loop {
            let block = upload.next().await.unwrap();
            out.extend_from_slice(&block.data);
            if block.is_last {
                return out;
            }
        }
    }

    #[tokio::test]
    async fn line_ends_and_dots() {
        for (message, plain, stuffed) in [
            ("a\r\nb\r\n", "a\r\nb\r\n", "a\r\nb\r\n"),
            ("a\nb", "a\r\nb\r\n", "a\r\nb\r\n"),
            ("a\rb\r", "a\r\nb\r\n", "a\r\nb\r\n"),
            ("a\r\r\nb\n\r", "a\r\n\r\nb\r\n\r\n", "a\r\n\r\nb\r\n\r\n"),
            ("\n", "\r\n", "\r\n"),
            (".", ".\r\n", "..\r\n"),
            ("a\r\n.\r\nb", "a\r\n.\r\nb\r\n", "a\r\n..\r\nb\r\n"),
            ("a\n.\nb", "a\r\n.\r\nb\r\n", "a\r\n..\r\nb\r\n"),
            ("a\r.\rb", "a\r\n.\r\nb\r\n", "a\r\n..\r\nb\r\n"),
            (
                "..\r\n. \r\na.\r\n",
                "..\r\n. \r\na.\r\n",
                "...\r\n.. \r\na.\r\n",
            ),
        ] {
            assert_eq!(
                send(message.as_bytes(), false).await,
                plain.as_bytes(),
                "{message:?}"
            );
            assert_eq!(
                send(message.as_bytes(), true).await,
                stuffed.as_bytes(),
                "{message:?}"
            );
        }
    }

    /// The straightforward way, for comparison: everything in memory.
    fn slowly(message: &[u8]) -> Vec<Vec<u8>> {
        let text = String::from_utf8_lossy(message).into_owned();
        assert!(!text.contains('\u{fffd}'));
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let text = text.strip_suffix('\n').unwrap_or(&text);
        text.split('\n').map(|l| l.as_bytes().to_vec()).collect()
    }

    #[test]
    fn the_result_does_not_depend_on_where_the_input_is_split() {
        let mut dice = Dice(5);
        for _ in 0..3000 {
            let length = 1 + dice.below(14);
            let message: Vec<u8> = (0..length).map(|_| b"\r\n..ab"[dice.below(6)]).collect();
            for stuff in [false, true] {
                let mut expected = Vec::new();
                for line in slowly(&message) {
                    if stuff && line.starts_with(b".") {
                        expected.push(b'.');
                    }
                    expected.extend_from_slice(&line);
                    expected.extend_from_slice(b"\r\n");
                }
                let (mut lines, mut out, mut dots) = (Lines::new(stuff), Vec::new(), 0);
                let mut rest = message.as_slice();
                while !rest.is_empty() {
                    let (piece, next) = rest.split_at(1 + dice.below(rest.len()));
                    dots += lines.push(piece, &mut out);
                    rest = next;
                }
                lines.finish(&mut out);
                assert_eq!(out, expected, "{}", message.escape_ascii());
                let added = slowly(&message)
                    .iter()
                    .filter(|l| l.starts_with(b"."))
                    .count();
                assert_eq!(dots, if stuff { added as u64 } else { 0 });
            }
        }
    }

    #[tokio::test]
    async fn facts() {
        for (message, size, utf8_header, eight_bit) in [
            ("Subject: x\r\n\r\nbody\r\n", 20, false, false),
            ("Subject: x\n\nbody", 20, false, false),
            ("Subject: x\r\n\r\nbödy\r\n", 21, false, true),
            ("Subject: ü\r\n\r\nbody\r\n", 21, true, true),
            ("Subject: ü", 13, true, true),
            ("\r\nü\r\n", 6, false, true),
            ("a: b\r\n c\r\n\r\n", 12, false, false),
        ] {
            let facts = examine(&Bytes::from(message)).await.unwrap();
            let expected = Facts {
                size,
                utf8_header,
                eight_bit,
            };
            assert_eq!(facts, expected, "{message:?}");
        }
        let far = format!("X: {}\r\n\r\nü", "x".repeat(100_000));
        assert!(!examine(&Bytes::from(far)).await.unwrap().utf8_header);
        let far = format!("X: {}ü\r\n\r\n", "x".repeat(100_000));
        assert!(examine(&Bytes::from(far)).await.unwrap().utf8_header);
        let empty = examine(&Bytes::new()).await.unwrap_err();
        assert_eq!(empty.kind, ErrorKind::Invalid);
    }

    /// What is handed out of a source that does not keep its word, and the error.
    async fn faulty(first: &[u8], second: Source) -> (usize, Option<ErrorKind>) {
        let facts = examine(&Bytes::copy_from_slice(first)).await.unwrap();
        let mut upload = match Upload::open(&second, &facts, true).await {
            Ok(upload) => upload,
            Err(e) => return (0, Some(e.kind)),
        };
        let mut sent = 0;
        loop {
            match upload.next().await {
                Err(e) => return (sent, Some(e.kind)),
                Ok(block) => {
                    sent += block.data.len();
                    if block.is_last {
                        return (sent, None);
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn a_source_that_does_not_keep_its_word_is_never_complete() {
        let message = "0123456789abcdef\r\n".repeat(5000).into_bytes();
        let length = message.len();
        assert_eq!(
            faulty(&message, Source::new(&message)).await,
            (length, None)
        );

        let mut cut = Source::new(&message);
        cut.data.truncate(length - 1);
        let mut long = Source::new(&message);
        long.data.push(b'x');
        let broken = Source {
            fails_at: Some(70_000),
            ..Source::new(&message)
        };
        let mut other = message.clone();
        // As long as before in the file, but not on the wire.
        other[17] = b'\n';
        other[16] = b'\n';
        for (source, kind) in [
            (cut, ErrorKind::Invalid),
            (long, ErrorKind::Invalid),
            (broken, ErrorKind::Storage),
            (Source::new(&other), ErrorKind::Invalid),
        ] {
            let on_first = examine(&source).await.err().map(|e| e.kind);
            assert!(on_first.is_none_or(|k| k == kind));
            let (sent, error) = faulty(&message, source).await;
            assert_eq!(error, Some(kind));
            assert!(sent < length);
        }
    }

    #[tokio::test]
    async fn slow_sources_and_small_pieces() {
        let message = b"Subject: x\r\n\r\n.\r\n..\r\nend";
        for piece in [1, 2, 3, 5] {
            let source = Source {
                piece,
                ..Source::new(message)
            };
            let facts = examine(&source).await.unwrap();
            assert_eq!(facts.size, message.len() as u64 + 2);
            let mut upload = Upload::open(&source, &facts, true).await.unwrap();
            let mut out = Vec::new();
            loop {
                let block = upload.next().await.unwrap();
                out.extend(block.data);
                if block.is_last {
                    break;
                }
            }
            assert_eq!(out, b"Subject: x\r\n\r\n..\r\n...\r\nend\r\n");
        }
    }
}
