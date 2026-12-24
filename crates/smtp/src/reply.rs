//! Replies (RFC 5321, 4.2) and enhanced status codes (RFC 3463).

use pr_net::Conn;
use pr_types::{Error, Result};
use std::{fmt, time::Duration};
use tokio::time::timeout;

/// RFC 5321 allows 512 bytes, but some servers say more.
const MAX_LINE: usize = 4096;
/// Enough for every list of extensions and every explanation.
const MAX_LINES: usize = 100;

/// `5.7.8`, without the first number, which repeats the first digit of the code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Status(pub u16, pub u16);

/// A complete reply. Its words are only for [`Error::detail`] and never appear in `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Reply {
    pub code: u16,
    pub status: Option<Status>,
    /// The text of each line, without code and status.
    pub lines: Vec<String>,
}

impl Reply {
    /// Waits for a reply. What fails here leaves the connection in the middle of something.
    pub async fn read(conn: &mut Conn, limit: Duration) -> Result<Self> {
        // The limit is for the reply as a whole, or a server could stretch it byte by byte.
        timeout(limit, Self::read_lines(conn, limit))
            .await
            .unwrap_or_else(|_| Err(Error::timeout("The mail server did not answer in time")))
    }

    async fn read_lines(conn: &mut Conn, limit: Duration) -> Result<Self> {
        let mut reply: Option<Self> = None;
        for _ in 0..MAX_LINES {
            let line = conn.read_line_within(MAX_LINE, limit).await?;
            let (code, last, text) = parse_line(&line).ok_or_else(nonsense)?;
            let reply = reply.get_or_insert(Self {
                code,
                status: None,
                lines: Vec::new(),
            });
            // Nobody could say which of the two counts.
            if reply.code != code {
                return Err(nonsense());
            }
            let (status, text) = split_status(code, text);
            reply.status = reply.status.or(status);
            reply.lines.push(String::from_utf8_lossy(text).into_owned());
            if last {
                return Ok(reply.clone());
            }
        }
        Err(Error::protocol(
            "The mail server sent a reply that is too long",
        ))
    }

    pub fn is_success(&self) -> bool {
        self.code / 100 == 2
    }

    /// The server's answer is no, for now or for good.
    pub fn is_refusal(&self) -> bool {
        matches!(self.code / 100, 4 | 5)
    }

    pub fn is_temporary(&self) -> bool {
        self.code / 100 == 4
    }

    pub fn has_status(&self, subject: u16, detail: u16) -> bool {
        self.status == Some(Status(subject, detail))
    }

    /// The words alone, in one line.
    pub fn words(&self) -> String {
        let lines: Vec<&str> = self.lines.iter().map(|l| l.trim()).collect();
        lines.join(" ").trim().to_owned()
    }

    /// Codes and words. The codes are what people search the web for.
    pub fn said(&self) -> String {
        let mut said = self.code.to_string();
        if let Some(Status(subject, detail)) = self.status {
            said.push_str(&format!(" {}.{subject}.{detail}", self.code / 100));
        }
        said.push(' ');
        said.push_str(&self.words());
        said
    }
}

impl fmt::Debug for Reply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Reply({} {:?})", self.code, self.status)
    }
}

pub(crate) fn nonsense() -> Error {
    Error::protocol("The mail server sent something that is not a reply")
}

/// Code, whether this is the last line, and the text.
fn parse_line(line: &[u8]) -> Option<(u16, bool, &[u8])> {
    let (code, rest) = line.split_first_chunk::<3>()?;
    if !matches!(code, [b'2'..=b'5', b'0'..=b'9', b'0'..=b'9']) {
        return None;
    }
    let code = code
        .iter()
        .fold(0, |n, digit| n * 10 + u16::from(digit - b'0'));
    match rest {
        [] => Some((code, true, rest)),
        [b' ', text @ ..] => Some((code, true, text)),
        [b'-', text @ ..] => Some((code, false, text)),
        _ => None,
    }
}

/// Takes the enhanced status off the text, if there is one and it does not contradict the code.
fn split_status(code: u16, text: &[u8]) -> (Option<Status>, &[u8]) {
    let end = text
        .iter()
        .position(|b| !b.is_ascii_digit() && *b != b'.')
        .unwrap_or(text.len());
    let (number, rest) = text.split_at_checked(end).unwrap_or((text, b""));
    let status = std::str::from_utf8(number).ok().and_then(|number| {
        let mut parts = number.split('.');
        let class: u16 = parts.next()?.parse().ok()?;
        let short = |part: &str| (part.len() <= 3).then(|| part.parse().ok()).flatten();
        let status = Status(short(parts.next()?)?, short(parts.next()?)?);
        (parts.next().is_none() && class == code / 100).then_some(status)
    });
    match (status, rest) {
        (Some(status), [] | [b' ', ..]) => (Some(status), rest.trim_ascii_start()),
        _ => (None, text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::ErrorKind;
    use tokio::io::AsyncWriteExt;

    /// What becomes of these bytes, however the network splits them.
    async fn read(bytes: &[u8]) -> Result<Reply> {
        let mut outcomes = Vec::new();
        for size in [1, 2, 7, bytes.len().max(1)] {
            let (near, mut far) = tokio::io::duplex(size);
            let mut conn = Conn::local(near);
            let write = async {
                let _ = far.write_all(bytes).await;
                drop(far);
            };
            let (outcome, ()) = tokio::join!(
                async {
                    let outcome = Reply::read(&mut conn, Duration::from_secs(5)).await;
                    drop(conn);
                    outcome
                },
                write
            );
            outcomes.push(outcome);
        }
        let first = outcomes.pop().unwrap();
        for other in outcomes {
            assert_eq!(
                other.as_ref().map_err(|e| e.kind),
                first.as_ref().map_err(|e| e.kind)
            );
        }
        first
    }

    #[tokio::test]
    async fn one_line_and_several() {
        let reply = read(b"250 2.1.0 Ok\r\n").await.unwrap();
        assert_eq!((reply.code, reply.status), (250, Some(Status(1, 0))));
        assert_eq!(reply.said(), "250 2.1.0 Ok");

        let google =
            b"550-5.4.5 Daily user sending limit exceeded. For more information on Google\r\n\
            550-5.4.5 sending limits go to\r\n\
            550 5.4.5  https://support.example/a/answer/166852 a1b2 - gsmtp\r\n";
        let reply = read(google).await.unwrap();
        assert!(reply.has_status(4, 5));
        assert_eq!(
            reply.words(),
            "Daily user sending limit exceeded. For more information on Google sending limits go to \
             https://support.example/a/answer/166852 a1b2 - gsmtp"
        );
        assert_eq!(read(b"354\n").await.unwrap().lines, [""]);
        assert_eq!(
            read(b"250\xff\r\n").await.unwrap_err().kind,
            ErrorKind::Protocol
        );
        assert_eq!(read(b"250 \xff\r\n").await.unwrap().words(), "\u{fffd}");
    }

    #[test]
    fn a_status_has_to_look_like_one_and_agree_with_the_code() {
        for (code, text, status, rest) in [
            (
                550,
                "5.1.1 No such user",
                Some(Status(1, 1)),
                "No such user",
            ),
            (550, "5.1.90 limit", Some(Status(1, 90)), "limit"),
            (250, "2.0.0", Some(Status(0, 0)), ""),
            (250, "5.1.1 fine", None, "5.1.1 fine"),
            (220, "2.0 beta", None, "2.0 beta"),
            (220, "2.0.0.1 is my version", None, "2.0.0.1 is my version"),
            (250, "2.0.0-beta", None, "2.0.0-beta"),
            (250, "2.0000.0 x", None, "2.0000.0 x"),
            (250, "2..0 x", None, "2..0 x"),
            (250, ". x", None, ". x"),
            (250, "", None, ""),
        ] {
            let (got, left) = split_status(code, text.as_bytes());
            assert_eq!((got, left), (status, rest.as_bytes()), "{text}");
        }
    }

    #[tokio::test]
    async fn what_is_not_a_reply_is_an_error_and_not_a_guess() {
        for bad in [
            &b"* OK IMAP4rev1 ready\r\n"[..],
            b"+OK ready\r\n",
            b"\r\n",
            b"25\r\n",
            b"2500 ok\r\n",
            b"150 what\r\n",
            b"650 what\r\n",
            b"250-one\r\n550 two\r\n",
            b"250-one\r\n\r\n250 two\r\n",
            b"\x16\x03\x01\x02\r\n",
        ] {
            let kind = read(bad).await.unwrap_err().kind;
            assert_eq!(kind, ErrorKind::Protocol, "{}", bad.escape_ascii());
        }
        for cut in [&b""[..], b"25", b"250 ok", b"250-ok\r\n", b"250-ok\r\n25"] {
            let kind = read(cut).await.unwrap_err().kind;
            assert_eq!(kind, ErrorKind::Network, "{}", cut.escape_ascii());
        }
    }

    #[tokio::test]
    async fn endless_replies_end() {
        let long = [b"250 ".as_slice(), &vec![b'x'; 100_000]].concat();
        assert_eq!(read(&long).await.unwrap_err().kind, ErrorKind::Protocol);
        let many = b"250-x\r\n".repeat(1000);
        assert_eq!(read(&many).await.unwrap_err().kind, ErrorKind::Protocol);
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_drips_does_not_stretch_the_limit() {
        let (near, mut far) = tokio::io::duplex(64);
        let mut conn = Conn::local(near);
        let drip = async {
            loop {
                tokio::time::sleep(Duration::from_secs(50)).await;
                far.write_all(b"2").await.unwrap();
            }
        };
        let start = tokio::time::Instant::now();
        let outcome = tokio::select! {
            r = Reply::read(&mut conn, Duration::from_secs(300)) => r,
            () = drip => unreachable!(),
        };
        assert_eq!(outcome.unwrap_err().kind, ErrorKind::Timeout);
        assert_eq!(start.elapsed().as_secs(), 300);
    }

    #[test]
    fn debug_does_not_repeat_the_server() {
        let reply = Reply {
            code: 550,
            status: Some(Status(1, 1)),
            lines: vec!["<secret@example.org> unknown".into()],
        };
        assert!(!format!("{reply:?}").contains("secret"));
    }
}
