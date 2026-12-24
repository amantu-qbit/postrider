//! Puts responses together.
//!
//! A response is a line, but a literal in it brings raw bytes that may contain line ends, and after
//! the literal the line goes on. The [`Reader`] collects one response at a time in one buffer that
//! it uses again and again. What it has collected survives when a call is cancelled, so it can be
//! used in `select!`.
//!
//! Whole messages do not go through this buffer. [`Reader::next_into`] passes the literal of a body
//! section on as it arrives.

use crate::wire::cursor::parse_number;
use pr_net::Conn;
use pr_types::{Error, Result};
use std::time::Duration;
use tokio::io::AsyncWrite;

/// Longest response. The longest honest ones are lists of UIDs: ten bytes per message.
const MAX_FRAME: usize = 16 * 1024 * 1024;
/// How much of a literal is kept, unless the caller expects more. Headers are longer than this only
/// if somebody wants to do harm.
pub(crate) const LITERAL: usize = 256 * 1024;
/// A buffer larger than this is given back.
const KEEP: usize = 32 * 1024;
/// No message is this large. A server that announces more would keep us busy for ever.
const MAX_LITERAL: u64 = 4 << 30;

#[derive(Debug)]
pub(crate) struct Reader {
    /// The response so far, each literal with the size that was kept of it.
    frame: Vec<u8>,
    /// Where the current line begins: after the last literal.
    line: usize,
    /// So much of a literal is still to be copied, and so much to be dropped.
    copy: usize,
    skip: u64,
    /// The frame has been handed out.
    complete: bool,
    /// Limit for literals.
    pub literal: usize,
}

impl Default for Reader {
    fn default() -> Self {
        Self {
            frame: Vec::new(),
            line: 0,
            copy: 0,
            skip: 0,
            complete: true,
            literal: LITERAL,
        }
    }
}

enum Step {
    More,
    Complete,
    /// The literal of a body section comes next.
    Body(u64),
}

impl Reader {
    /// The next response, which stays available as [`frame`](Self::frame) until the next call.
    /// `wait` is how long the server may be silent.
    pub async fn next(&mut self, conn: &mut Conn, wait: Duration) -> Result<()> {
        self.start();
        while !matches!(self.step(conn, false)?, Step::Complete) {
            conn.fill_within(usize::MAX, wait).await?;
        }
        Ok(())
    }

    /// Like [`next`](Self::next), but the literal of a body section goes to `out`, and an empty one
    /// takes its place. Returns its size, if there was one. The connection is lost if this is
    /// cancelled.
    pub async fn next_into(
        &mut self,
        conn: &mut Conn,
        wait: Duration,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<Option<u64>> {
        self.start();
        let mut size = None;
        loop {
            match self.step(conn, true)? {
                Step::Complete => return Ok(size),
                Step::More => {
                    conn.fill_within(usize::MAX, wait).await?;
                }
                Step::Body(n) => {
                    conn.read_to(n, out).await?;
                    size = Some(n.saturating_add(size.unwrap_or(0)));
                }
            }
        }
    }

    pub fn frame(&self) -> &[u8] {
        &self.frame
    }

    /// Nothing of the next response has been read yet.
    pub fn is_between_responses(&self) -> bool {
        self.complete
    }

    fn start(&mut self) {
        if self.complete {
            self.complete = false;
            self.line = 0;
            if self.frame.capacity() > KEEP {
                self.frame = Vec::new();
            } else {
                self.frame.clear();
            }
        }
    }

    /// Takes what the connection has buffered, up to the end of the response.
    fn step(&mut self, conn: &mut Conn, stream: bool) -> Result<Step> {
        loop {
            let input = conn.buffer();
            if input.is_empty() {
                // An empty literal at the end of the input still has to be passed over.
                return Ok(Step::More);
            }
            if self.copy > 0 {
                let n = self.copy.min(input.len());
                self.frame
                    .extend_from_slice(input.get(..n).unwrap_or_default());
                conn.consume(n);
                self.copy = self.copy.saturating_sub(n);
                self.line = self.frame.len();
                continue;
            }
            if self.skip > 0 {
                let n = usize::try_from(self.skip)
                    .unwrap_or(usize::MAX)
                    .min(input.len());
                conn.consume(n);
                self.skip = self.skip.saturating_sub(n as u64);
                continue;
            }
            // Half a line is moved, too, so that no byte is looked at twice.
            let end = input.iter().position(|b| *b == b'\n');
            let taken = end.map_or(input.len(), |i| i.saturating_add(1));
            if self.frame.len().saturating_add(taken) > MAX_FRAME {
                return Err(Error::protocol(
                    "The server sent a response that is too long",
                ));
            }
            self.frame
                .extend_from_slice(input.get(..taken).unwrap_or_default());
            conn.consume(taken);
            if end.is_none() {
                return Ok(Step::More);
            }
            self.frame.pop();
            if self.frame.last() == Some(&b'\r') {
                self.frame.pop();
            }
            let Some((size, start)) = self.literal_ahead() else {
                self.complete = true;
                return Ok(Step::Complete);
            };
            if size > MAX_LITERAL {
                return Err(Error::protocol(
                    "The server announced more data than any message has",
                ));
            }
            let body = stream && self.is_body(start);
            let kept = match usize::try_from(size) {
                Ok(n) if body && n > 0 => 0,
                Ok(n) => n.min(self.literal),
                Err(_) => self.literal,
            };
            if self.frame.len().saturating_add(kept) > MAX_FRAME.saturating_add(self.literal) {
                return Err(Error::protocol(
                    "The server sent a response that is too long",
                ));
            }
            self.frame.truncate(start);
            self.frame
                .extend_from_slice(format!("{{{kept}}}\r\n").as_bytes());
            self.line = self.frame.len();
            if body && size > 0 {
                return Ok(Step::Body(size));
            }
            self.copy = kept;
            self.skip = size.saturating_sub(kept as u64);
        }
    }

    /// The size of the literal that the current line announces at its end, and where the
    /// announcement begins.
    fn literal_ahead(&self) -> Option<(u64, usize)> {
        // Only these consist of data. A status text may end in anything.
        let data = self.frame.strip_prefix(b"* ")?;
        let word = data.split(|b| *b == b' ').next()?;
        if [&b"OK"[..], b"NO", b"BAD", b"BYE", b"PREAUTH"]
            .iter()
            .any(|s| s.eq_ignore_ascii_case(word))
        {
            return None;
        }
        let line = self.frame.get(self.line..)?;
        let inner = line.strip_suffix(b"}")?;
        let open = inner.iter().rposition(|b| *b == b'{')?;
        let digits = inner.get(open.checked_add(1)?..)?;
        let digits = digits
            .strip_suffix(b"+")
            .or_else(|| digits.strip_suffix(b"-"))
            .unwrap_or(digits);
        Some((parse_number(digits)?, self.line.checked_add(open)?))
    }

    /// Whether the literal at `start` is the content of `BODY[…]` or `BINARY[…]`, but not headers.
    fn is_body(&self, start: usize) -> bool {
        let line = self
            .frame
            .get(self.line..start)
            .unwrap_or_default()
            .trim_ascii_end();
        let line = line.strip_suffix(b"~").unwrap_or(line).trim_ascii_end();
        let Some(open) = line.iter().rposition(|b| *b == b'[') else {
            let last = line
                .rsplit(|b| matches!(b, b' ' | b'('))
                .next()
                .unwrap_or_default();
            return last.eq_ignore_ascii_case(b"RFC822");
        };
        let (name, section) = line.split_at_checked(open).unwrap_or_default();
        let name = name.to_ascii_uppercase();
        let is_section = matches!(section.last(), Some(b']' | b'>'));
        let is_header = section
            .get(1..7)
            .is_some_and(|s| s.eq_ignore_ascii_case(b"HEADER"));
        is_section && !is_header && (name.ends_with(b"BODY") || name.ends_with(b"BINARY"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{fetch::Fetch, response::Response};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const WAIT: Duration = Duration::from_secs(5);

    /// All responses in `input`, sent in pieces of `piece` bytes.
    async fn read(input: &[u8], piece: usize, literal: usize) -> Vec<Vec<u8>> {
        let (client, mut server) = tokio::io::duplex(1 << 20);
        let mut conn = Conn::local(client);
        let input = input.to_vec();
        let writer = tokio::spawn(async move {
            for p in input.chunks(piece) {
                server.write_all(p).await.unwrap();
                tokio::task::yield_now().await;
            }
        });
        let mut r = Reader {
            literal,
            ..Reader::default()
        };
        let mut out = Vec::new();
        while r.next(&mut conn, WAIT).await.is_ok() {
            out.push(r.frame().to_vec());
        }
        writer.await.unwrap();
        out
    }

    #[tokio::test]
    async fn responses_are_complete_however_they_arrive() {
        let input = b"* OK hi {5}\r\n* 1 FETCH (BODY[] {5}\r\na\r\nb) FLAGS ())\r\n* 2 FETCH (X {0}\r\n Y {3+}\r\n{1} Z ~{2}\r\n\r\n)\n\
                      p1 OK {3}\r\n+ go {1}\r\n\r\n* LIST () \"/\" {3}\r\nfoo\r\n";
        let want: Vec<&[u8]> = vec![
            b"* OK hi {5}",
            b"* 1 FETCH (BODY[] {5}\r\na\r\nb) FLAGS ())",
            b"* 2 FETCH (X {0}\r\n Y {3}\r\n{1} Z ~{2}\r\n\r\n)",
            b"p1 OK {3}",
            b"+ go {1}",
            b"",
            b"* LIST () \"/\" {3}\r\nfoo",
        ];
        for piece in [1, 2, 3, 7, 1000] {
            assert_eq!(read(input, piece, LITERAL).await, want, "pieces of {piece}");
        }
    }

    #[tokio::test]
    async fn what_exceeds_the_limit_is_cut_and_not_kept() {
        let input = b"* 1 FETCH (BODY[HEADER] {10}\r\n0123456789 UID 7)\r\n* 5 EXISTS\r\n";
        for piece in [1, 4, 100] {
            let got = read(input, piece, 4).await;
            assert_eq!(
                got,
                [
                    &b"* 1 FETCH (BODY[HEADER] {4}\r\n0123 UID 7)"[..],
                    b"* 5 EXISTS"
                ]
            );
        }
        // The connection ends in the middle of it, or the size is one nobody can mean.
        assert!(
            read(b"* 1 FETCH (BODY[HEADER] {1000}\r\nxyz", 100, 4)
                .await
                .is_empty()
        );
        assert!(
            read(
                b"* 1 FETCH (BODY[HEADER] {18446744073709551615}\r\nxyz",
                100,
                4
            )
            .await
            .is_empty()
        );
        // More digits than a number has: not a literal.
        assert_eq!(
            read(b"* X {99999999999999999999}\r\n", 100, 4).await.len(),
            1
        );
    }

    #[tokio::test]
    async fn endless_lines_are_refused() {
        let (client, mut server) = tokio::io::duplex(1 << 16);
        let mut conn = Conn::local(client);
        let flood = tokio::spawn(async move {
            let chunk = vec![b'x'; 1 << 16];
            while server.write_all(&chunk).await.is_ok() {}
        });
        let e = Reader::default().next(&mut conn, WAIT).await.unwrap_err();
        assert_eq!(e.kind, pr_types::ErrorKind::Protocol);
        drop(conn);
        flood.await.unwrap();
    }

    #[tokio::test]
    async fn a_dropped_call_loses_nothing() {
        let (client, mut server) = tokio::io::duplex(1 << 16);
        let mut conn = Conn::local(client);
        let mut r = Reader::default();
        let input = b"* 1 FETCH (UID 5 BODY[HEADER] {4}\r\nabcd FLAGS (\\Seen))\r\n";
        for b in input {
            let waiting = r.next(&mut conn, WAIT);
            assert!(
                tokio::time::timeout(Duration::from_millis(1), waiting)
                    .await
                    .is_err()
            );
            server.write_all(&[*b]).await.unwrap();
        }
        r.next(&mut conn, WAIT).await.unwrap();
        assert_eq!(r.frame(), &input[..input.len() - 2]);
    }

    #[tokio::test]
    async fn bodies_are_streamed() {
        let (client, mut server) = tokio::io::duplex(1 << 16);
        let mut conn = Conn::local(client);
        let big = vec![b'z'; 300_000];
        let mut input =
            b"* 3 EXISTS\r\n* 1 FETCH (BODY[HEADER] {2}\r\nhh BODY[1.2]<0> {300000}\r\n".to_vec();
        input.extend(&big);
        input.extend(
            b" UID 9)\r\n* 1 FETCH (BODY[] {0}\r\n UID 9)\r\n* 1 FETCH (RFC822 {1}\r\nx UID 9)\r\n",
        );
        tokio::spawn(async move { server.write_all(&input).await });
        let mut r = Reader::default();
        let mut out = Vec::new();
        assert_eq!(r.next_into(&mut conn, WAIT, &mut out).await.unwrap(), None);
        assert_eq!(
            r.next_into(&mut conn, WAIT, &mut out).await.unwrap(),
            Some(300_000)
        );
        assert!(out == big);
        assert!(r.frame.capacity() < 10_000);
        let Response::Fetch(1, c) = Response::parse(r.frame()) else {
            panic!()
        };
        let f = Fetch::parse(1, c);
        assert_eq!((f.uid, f.header.as_deref()), (Some(9), Some(&b"hh"[..])));
        assert_eq!(f.sections, [("1.2".to_owned(), Some(bytes::Bytes::new()))]);
        assert_eq!(r.next_into(&mut conn, WAIT, &mut out).await.unwrap(), None);
        assert_eq!(
            r.next_into(&mut conn, WAIT, &mut out).await.unwrap(),
            Some(1)
        );
        let mut rest = Vec::new();
        conn.shutdown().await;
        let _ = tokio::io::empty().read_to_end(&mut rest).await;
    }
}
