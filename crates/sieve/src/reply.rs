//! What a server says (RFC 5804, 1.2, 1.3 and 4).
//!
//! An answer is some lines of data and then `OK`, `NO` or `BYE`, perhaps with a code in brackets
//! and words for a person. A line consists of atoms and strings. A string is quoted or a literal,
//! that is `{5}`, a line break and five bytes, so that a line can go on after a line break.

use pr_net::Conn;
use pr_types::{Error, ErrorKind, Result};
use std::time::Duration;
use tokio::time::timeout;

/// How long a server may think. It translates a script before it answers.
pub(crate) const PATIENT: Duration = Duration::from_secs(60);

/// Longest line without its literals. Dovecot allows itself as much.
const MAX_LINE: usize = 64 * 1024;
/// Lists of scripts and of capabilities are far shorter.
const MAX_LINES: usize = 10_000;
/// Empty lines in a row.
const MAX_EMPTY: usize = 5;
/// Words per line, and lines per word.
const MAX_WORDS: usize = 1000;
/// For everything a server says to one command. Scripts are the only long thing here, and servers
/// do not take one of more than a megabyte.
const MAX_ANSWER: usize = 8 * 1024 * 1024;

/// A part of a line.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Word {
    /// `OK`, `ACTIVE`, `(` and `)`.
    Atom(String),
    String(String),
}

impl Word {
    pub fn is_atom(&self, name: &str) -> bool {
        matches!(self, Self::Atom(atom) if atom.eq_ignore_ascii_case(name))
    }
}

/// The end of an answer.
pub(crate) enum Reply {
    Ok(Remark),
    No(Remark),
}

/// What comes with it.
#[derive(Default)]
pub(crate) struct Remark {
    /// In upper case, without what follows it.
    code: Option<String>,
    /// The string after the code.
    pub data: Option<String>,
    text: String,
}

impl Remark {
    pub fn is(&self, code: &str) -> bool {
        // `QUOTA/MAXSIZE` is a kind of `QUOTA`.
        let own = self.code.as_deref().unwrap_or_default();
        own == code || own.split('/').next() == Some(code)
    }

    /// In the server's words. For `Error::detail` and nothing else.
    pub fn text(&self) -> &str {
        match (&self.code, self.text.trim()) {
            (Some(code), "") => code,
            (_, text) => text,
        }
    }

    /// The error for a command that was refused.
    pub fn error(&self) -> Error {
        let error = if self.is("QUOTA") {
            Error::quota("There is no room for the filters on the server")
        } else if self.is("NONEXISTENT") {
            Error::not_found("There is no such script on the server")
        } else if self.is("ACTIVE") || self.is("ALREADYEXISTS") {
            Error::conflict("The server does not do that with a script that is in use")
        } else if self.is("ENCRYPT-NEEDED") {
            Error::tls_required("The server wants an encrypted connection")
        } else if self.is("TRYLATER") {
            Error::network("The server cannot do that at the moment")
        } else {
            Error::invalid("The server does not accept the filters")
        };
        error.with_detail(self.text())
    }
}

/// One line of an answer.
pub(crate) enum Line {
    Data(Vec<Word>),
    End(Reply),
}

/// Reads an answer. `each` gets the lines before the end.
pub(crate) async fn read(
    conn: &mut Conn,
    limit: Duration,
    mut each: impl FnMut(Vec<Word>) -> Result<()>,
) -> Result<Reply> {
    let mut room = MAX_ANSWER;
    let lines = async {
        for _ in 0..MAX_LINES {
            match line(conn, &mut room).await? {
                Line::Data(words) => each(words)?,
                Line::End(reply) => return Ok(reply),
            }
        }
        Err(too_long())
    };
    // The limit is for the whole answer, or a server could stretch it byte by byte.
    timeout(limit, lines).await.unwrap_or_else(|_| Err(late()))
}

/// Reads one line, for commands that are a conversation.
pub(crate) async fn read_one(conn: &mut Conn, limit: Duration) -> Result<Line> {
    let mut room = MAX_LINE;
    let line = line(conn, &mut room);
    timeout(limit, line).await.unwrap_or_else(|_| Err(late()))
}

async fn line(conn: &mut Conn, room: &mut usize) -> Result<Line> {
    // A script ends with a line break of its own and is followed by another one.
    let mut words = Vec::new();
    for _ in 0..MAX_EMPTY {
        words = read_line(conn, room).await?;
        if !words.is_empty() {
            break;
        }
    }
    Ok(match words.first() {
        Some(first) if first.is_atom("OK") => Line::End(Reply::Ok(remark(&words))),
        Some(first) if first.is_atom("NO") => Line::End(Reply::No(remark(&words))),
        Some(first) if first.is_atom("BYE") => {
            let error = Error::network("The server has ended the connection");
            return Err(error.with_detail(remark(&words).text()));
        }
        Some(Word::String(_)) => Line::Data(words),
        // Another protocol, which would never come to an end that we know.
        _ => return Err(nonsense()),
    })
}

fn remark(words: &[Word]) -> Remark {
    let mut remark = Remark::default();
    let mut rest = words.get(1..).unwrap_or_default();
    if let Some((open, inner)) = rest.split_first()
        && open.is_atom("(")
    {
        let end = inner.iter().position(|w| w.is_atom(")"));
        let (code, after) = inner.split_at(end.unwrap_or(inner.len()));
        if let Some(Word::Atom(name)) = code.first() {
            remark.code = Some(name.to_ascii_uppercase());
        }
        remark.data = code.iter().find_map(|w| match w {
            Word::String(data) => Some(data.clone()),
            Word::Atom(_) => None,
        });
        rest = after.get(1..).unwrap_or_default();
    }
    if let Some(Word::String(text) | Word::Atom(text)) = rest.first() {
        remark.text.clone_from(text);
    }
    remark
}

/// Reads a line with its literals. `room` is what may still come.
async fn read_line(conn: &mut Conn, room: &mut usize) -> Result<Vec<Word>> {
    let mut words = Vec::new();
    // Unfinished, if some server breaks a line within quotes.
    let mut open: Option<String> = None;
    for _ in 0..MAX_WORDS {
        let line = conn.read_line_within(MAX_LINE, PATIENT).await;
        let line = line.map_err(|e| match e.kind {
            ErrorKind::Protocol => nonsense(),
            _ => e,
        })?;
        *room = room.checked_sub(line.len() + 1).ok_or_else(too_long)?;
        let literal = split(&String::from_utf8_lossy(&line), &mut words, &mut open)?;
        if let Some(length) = literal {
            *room = room.checked_sub(length).ok_or_else(too_long)?;
            let bytes = conn.read_bytes(length, MAX_ANSWER).await?;
            // Replacing what is not UTF-8 may triple the length, which is still bounded.
            words.push(Word::String(String::from_utf8_lossy(&bytes).into_owned()));
        } else if open.is_none() {
            return Ok(words);
        }
        if words.len() > MAX_WORDS {
            break;
        }
    }
    Err(too_long())
}

/// Splits a line. If it ends with the length of a literal, that is returned.
fn split(line: &str, words: &mut Vec<Word>, open: &mut Option<String>) -> Result<Option<usize>> {
    let mut rest = line;
    if let Some(mut text) = open.take() {
        text.push('\n');
        rest = match quoted(rest, &mut text) {
            Some(rest) => {
                words.push(Word::String(text));
                rest
            }
            None => {
                *open = Some(text);
                return Ok(None);
            }
        };
    }
    loop {
        rest = rest.trim_start_matches(' ');
        let Some(first) = rest.chars().next() else {
            return Ok(None);
        };
        if words.len() > MAX_WORDS {
            return Err(too_long());
        }
        match first {
            '"' => {
                let mut text = String::new();
                match quoted(&rest[1..], &mut text) {
                    Some(after) => {
                        words.push(Word::String(text));
                        rest = after;
                    }
                    None => {
                        *open = Some(text);
                        return Ok(None);
                    }
                }
            }
            '(' | ')' => {
                words.push(Word::Atom(first.into()));
                rest = &rest[1..];
            }
            '{' => {
                let length = rest[1..].strip_suffix('}').ok_or_else(nonsense)?;
                let length = length.strip_suffix('+').unwrap_or(length);
                return length.parse().map(Some).map_err(|_| nonsense());
            }
            _ => {
                let end = rest.find([' ', '(', ')', '"', '{']).unwrap_or(rest.len());
                let (atom, after) = rest.split_at(end);
                words.push(Word::Atom(atom.to_owned()));
                rest = after;
            }
        }
    }
}

/// Takes the text up to the closing quote and returns what follows. `None` if it is not there.
fn quoted<'a>(rest: &'a str, text: &mut String) -> Option<&'a str> {
    let mut chars = rest.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Some(&rest[at + 1..]),
            '\\' => text.extend(chars.next().map(|(_, c)| c)),
            c => text.push(c),
        }
    }
    None
}

pub(crate) fn nonsense() -> Error {
    Error::protocol("The server for filters says something that makes no sense")
}

fn late() -> Error {
    Error::timeout("The server for filters did not answer in time")
}

fn too_long() -> Error {
    Error::protocol("The server for filters does not stop talking")
}

/// Appends a string as a client sends it: quoted if that is possible, else as a literal that does
/// not wait for the server's permission.
pub(crate) fn push_string(out: &mut Vec<u8>, text: &str) {
    let is_plain = |b: u8| b >= b' ' && b != 0x7f;
    if text.len() > 1000 || !text.bytes().all(is_plain) {
        out.extend_from_slice(format!("{{{}+}}\r\n", text.len()).as_bytes());
        out.extend_from_slice(text.as_bytes());
        return;
    }
    out.push(b'"');
    for b in text.bytes() {
        if matches!(b, b'"' | b'\\') {
            out.push(b'\\');
        }
        out.push(b);
    }
    out.push(b'"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    /// `a` for atoms, `"a"` for strings.
    fn show(words: &[Word]) -> String {
        let show = |w: &Word| match w {
            Word::Atom(a) => a.clone(),
            Word::String(s) => format!("{s:?}"),
        };
        words.iter().map(show).collect::<Vec<_>>().join(" ")
    }

    async fn say(what: &str) -> (Vec<String>, Result<Reply>) {
        let (mut server, client) = tokio::io::duplex(what.len().max(1));
        server.write_all(what.as_bytes()).await.unwrap();
        drop(server);
        let mut conn = Conn::local(client);
        let mut lines = Vec::new();
        let each = |words: Vec<Word>| {
            lines.push(show(&words));
            Ok(())
        };
        let reply = read(&mut conn, PATIENT, each).await;
        (lines, reply)
    }

    #[tokio::test]
    async fn answers_of_real_servers() {
        let (lines, reply) =
            say("\"a\" ACTIVE\r\n\"b \\\"c\\\\\"\r\n{3}\r\nd\r\n\r\nOK \"Done.\"\r\n").await;
        assert_eq!(lines, ["\"a\" ACTIVE", r#""b \"c\\""#, r#""d\r\n""#]);
        assert!(matches!(reply, Ok(Reply::Ok(r)) if r.text() == "Done."));

        for (what, code, text) in [
            ("NO (QUOTA/MAXSIZE) \"Too large\"\r\n", "QUOTA", "Too large"),
            ("no (Quota)\r\n", "QUOTA", "QUOTA"),
            ("NO (TAG {3}\r\ntag) \"Done\"\r\n", "TAG", "Done"),
            ("NO {12}\r\nline 1: bad\n\r\n", "", "line 1: bad"),
            ("NO \"two\r\nlines\"\r\n", "", "two\nlines"),
            ("NO\r\n", "", ""),
            ("NO (\r\n", "", ""),
        ] {
            let (_, reply) = say(what).await;
            let Ok(Reply::No(remark)) = reply else {
                panic!("{what:?}")
            };
            assert_eq!(remark.text(), text, "{what:?}");
            assert!(
                code.is_empty() == remark.code.is_none() && (code.is_empty() || remark.is(code))
            );
        }
        let (_, reply) = say("OK (SASL \"dj1x\") \"in\"\r\n").await;
        assert!(matches!(reply, Ok(Reply::Ok(r)) if r.data.as_deref() == Some("dj1x")));
        let (_, reply) = say("BYE (TRYLATER) \"too many\"\r\n").await;
        let error = reply.err().unwrap();
        assert_eq!(
            (error.kind, error.detail.as_deref()),
            (ErrorKind::Network, Some("too many"))
        );
    }

    #[tokio::test]
    async fn nothing_goes_on_for_ever() {
        let endless = [
            "\"x\" \"y\"\r\n".repeat(MAX_LINES + 1),
            format!("NO {}\r\n", "x ".repeat(MAX_WORDS + 2)),
            format!("NO {}\r\n", "(".repeat(MAX_WORDS + 2)),
            format!("NO \"{}\r\n", "x\r\n".repeat(MAX_WORDS + 2)),
            "{1}\r\nx".repeat(MAX_WORDS + 2),
            "{0}\r\n".repeat(MAX_WORDS + 2),
            "\r\n".repeat(MAX_ANSWER),
            "x".repeat(MAX_LINE + 2),
            "{99999999}\r\n".into(),
            "{18446744073709551615}\r\n".into(),
            "{99999999999999999999999}\r\n".into(),
            "{-1}\r\n".into(),
            "{1 }\r\n".into(),
            "{".into(),
        ];
        for what in endless {
            let start: String = what.chars().take(30).collect();
            let (_, reply) = say(&what).await;
            let kind = reply.err().unwrap().kind;
            assert!(
                matches!(kind, ErrorKind::Protocol | ErrorKind::Network),
                "{start:?} {kind:?}"
            );
        }
    }

    #[tokio::test]
    async fn strings_come_back_as_they_were() {
        for text in [
            "",
            "a b",
            "\"",
            "\\",
            "a\r\nb",
            "\0",
            "ä",
            &"x".repeat(5000),
        ] {
            let mut line = Vec::new();
            push_string(&mut line, text);
            line.extend_from_slice(b"\r\nOK\r\n");
            let (lines, reply) = say(&String::from_utf8(line).unwrap()).await;
            assert_eq!(lines, [format!("{text:?}")]);
            assert!(reply.is_ok());
        }
    }
}
