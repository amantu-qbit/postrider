//! The part of a response that has several lines: a message, or a list.
//!
//! It ends with a dot on a line of its own, and dots at the start of other lines are doubled. Only
//! CRLF counts as a line end here. Lines of a message may end in other ways, and a server that
//! passes them on as they are would otherwise let the sender of a message decide where the
//! response ends, and what follows would be taken for the next one.

use pr_net::Conn;
use pr_types::{Error, Result};

/// How much is read before somebody has to take it.
const FILL: usize = 256 * 1024;
/// Lines of a list, which hold a number and an id of at most 70 characters.
const MAX_LIST_LINE: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    LineStart,
    /// After a dot at the start of a line.
    Dot,
    /// After that and a CR.
    DotCr,
    /// Somewhere in a line. `true` after a CR.
    Text(bool),
    End,
}

/// Takes the dots away and finds the end.
#[derive(Debug)]
pub(crate) struct Body(State);

impl Body {
    pub fn new() -> Self {
        Self(State::LineStart)
    }

    pub fn has_ended(&self) -> bool {
        self.0 == State::End
    }

    /// Takes the next piece and appends the content to `out`. Returns how much of the input belongs
    /// to this body.
    pub fn push(&mut self, input: &[u8], out: &mut Vec<u8>) -> usize {
        let mut rest = input;
        while let Some((&byte, after)) = rest.split_first() {
            self.0 = match (self.0, byte) {
                (State::End, _) => break,
                (State::LineStart, b'.') => {
                    rest = after;
                    State::Dot
                }
                (State::Dot, b'\r') => {
                    rest = after;
                    State::DotCr
                }
                (State::DotCr, b'\n') => {
                    rest = after;
                    State::End
                }
                // The dot was there to protect a line that begins with a CR.
                (State::DotCr, _) => {
                    out.push(b'\r');
                    State::Text(true)
                }
                (State::LineStart | State::Dot, _) => State::Text(false),
                (State::Text(cr), _) => {
                    let end = memchr::memchr(b'\n', rest).map_or(rest.len(), |at| at + 1);
                    let (text, next) = rest.split_at_checked(end).unwrap_or((rest, b""));
                    out.extend_from_slice(text);
                    rest = next;
                    match text {
                        [b'\n'] if cr => State::LineStart,
                        [.., b'\r', b'\n'] => State::LineStart,
                        [.., last] => State::Text(*last == b'\r'),
                        [] => State::Text(cr),
                    }
                }
            };
        }
        input.len() - rest.len()
    }

    /// Reads the next piece from the connection. Appends nothing if the body has ended.
    pub async fn read(&mut self, conn: &mut Conn, out: &mut Vec<u8>) -> Result<()> {
        let before = out.len();
        while !self.has_ended() && out.len() == before {
            if conn.buffer().is_empty() {
                conn.fill(FILL).await?;
            }
            let used = self.push(conn.buffer(), out);
            conn.consume(used);
        }
        Ok(())
    }
}

/// Reads a list and passes every line on. `limit` is the most it may have altogether.
pub(crate) async fn list(
    conn: &mut Conn,
    limit: usize,
    mut each: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let mut total = 0;
    loop {
        let mut rest = conn.buffer();
        let before = rest.len();
        let mut ended = false;
        while !ended && let Some((line, next)) = split_line(rest) {
            rest = next;
            match line {
                b"." => ended = true,
                line => each(line)?,
            }
        }
        let used = before - rest.len();
        conn.consume(used);
        if ended {
            return Ok(());
        }
        total += used;
        if total > limit {
            return Err(Error::protocol("The server sent an endless list"));
        }
        conn.fill(MAX_LIST_LINE).await?;
    }
}

fn split_line(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let end = memchr::memchr(b'\n', data)?;
    let (line, rest) = data.split_at_checked(end)?;
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    Some((line, rest.get(1..).unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Dice, stuffed};

    fn read(input: &[u8], piece: usize) -> (Vec<u8>, usize, bool) {
        let mut body = Body::new();
        let mut out = Vec::new();
        let mut used = 0;
        for chunk in input.chunks(piece) {
            let n = body.push(chunk, &mut out);
            used += n;
            if n < chunk.len() {
                break;
            }
        }
        (out, used, body.has_ended())
    }

    #[test]
    fn ends_and_dots() {
        for (input, content) in [
            (&b".\r\n"[..], &b""[..]),
            (b"a\r\n.\r\n", b"a\r\n"),
            (b"..\r\n...\r\n.\r\n", b".\r\n..\r\n"),
            // Not a line of its own, because the line before has no proper end.
            (b"a\n.\r\n\r\n.\r\n", b"a\n.\r\n\r\n"),
            (b"a\r.\r\n.\r\n", b"a\r.\r\n"),
            (b".\rx\r\n.\r\n", b"\rx\r\n"),
            (b".\r\r\n.\r\n", b"\r\r\n"),
            // A server that does not double the dots. Everybody loses this one.
            (b".profile\r\n.\r\n", b"profile\r\n"),
        ] {
            let following = [input, b"+OK next\r\n"].concat();
            for piece in 1..following.len() {
                let (out, used, ended) = read(&following, piece);
                assert_eq!(out, content, "{}", input.escape_ascii());
                assert!(ended && used == input.len());
            }
        }
    }

    #[test]
    fn whatever_is_sent_arrives() {
        let mut dice = Dice(5);
        for _ in 0..3000 {
            let len = dice.below(30);
            let content: Vec<u8> = (0..len).map(|_| b"\r\n.x"[dice.below(4)]).collect();
            // A server adds the line end that a message lacks.
            let content = [content.as_slice(), b"\r\n"].concat();
            let sent = stuffed(&content);
            let following = [sent.as_slice(), b"+OK\r\n"].concat();
            let (out, used, ended) = read(&following, dice.below(7) + 1);
            assert_eq!(out, content, "{}", sent.escape_ascii());
            assert!(ended && used == sent.len());
        }
    }

    #[tokio::test]
    async fn lists() {
        let (near, mut far) = tokio::io::duplex(7);
        let mut conn = Conn::local(near);
        let send = async {
            use tokio::io::AsyncWriteExt;
            far.write_all(b"1 a\r\n2 b\n\r\n.\r\n+OK").await.unwrap();
        };
        let mut lines = Vec::new();
        let read = list(&mut conn, 1000, |line| {
            lines.push(line.to_vec());
            Ok(())
        });
        let (read, ()) = tokio::join!(read, send);
        read.unwrap();
        assert_eq!(lines, [&b"1 a"[..], b"2 b", b""]);
        assert!(b"+OK".starts_with(conn.buffer()));
    }

    #[tokio::test]
    async fn lists_that_do_not_end() {
        for line in ["1 a\r\n", "1"] {
            let (near, mut far) = tokio::io::duplex(1000);
            let mut conn = Conn::local(near);
            let flood = async {
                use tokio::io::AsyncWriteExt;
                while far.write_all(line.as_bytes()).await.is_ok() {}
            };
            let outcome = tokio::select! {
                outcome = list(&mut conn, 100_000, |_| Ok(())) => outcome,
                () = flood => unreachable!(),
            };
            assert_eq!(outcome.unwrap_err().kind, pr_types::ErrorKind::Protocol);
        }
    }
}
