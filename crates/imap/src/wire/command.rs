//! Builds commands.

use super::{names::wire_from_id, response::TAG};
use zeroize::{Zeroize, Zeroizing};

/// A command without its tag. Text that does not fit into a quoted string becomes a literal, for
/// which old servers want to be asked first, so a command is a list of pieces.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Command {
    pieces: Vec<Piece>,
    /// The names and words in it that are not our own.
    pub names: Vec<String>,
    /// The mailbox it opens, and whether only for reading.
    pub opens: Option<(String, bool)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece {
    Text(Vec<u8>),
    Literal(Vec<u8>),
}

impl Command {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            pieces: vec![Piece::Text(text.into().into_bytes())],
            names: Vec::new(),
            opens: None,
        }
    }

    /// `SELECT` or `EXAMINE`. `parameters` is what follows the name, such as ` (CONDSTORE)`.
    pub fn open(id: &str, read_only: bool, utf8: bool, parameters: &str) -> Self {
        let mut command = Self::new(if read_only { "EXAMINE " } else { "SELECT " })
            .string(&wire_from_id(id, utf8))
            .text(parameters);
        command.opens = Some((id.to_owned(), read_only));
        command
    }

    /// Adds text as it is. For what we have written ourselves.
    pub fn text(mut self, s: &str) -> Self {
        self.push(s.as_bytes());
        self
    }

    fn push(&mut self, s: &[u8]) {
        match self.pieces.last_mut() {
            Some(Piece::Text(t)) => t.extend_from_slice(s),
            _ => self.pieces.push(Piece::Text(s.to_vec())),
        }
    }

    /// Takes note of a name that is written as plain text.
    pub fn naming(mut self, name: &str) -> Self {
        self.names.push(name.to_owned());
        self
    }

    /// Adds a string of any content.
    pub fn string(mut self, s: &[u8]) -> Self {
        if s.len() < 900 {
            self.names.push(String::from_utf8_lossy(s).into_owned());
        }
        self.write(s);
        self
    }

    /// Adds a string that is not to be remembered. [`wipe`](Self::wipe) has to follow.
    pub fn secret(mut self, s: &[u8]) -> Self {
        self.write(s);
        self
    }

    fn write(&mut self, s: &[u8]) {
        // NUL cannot be sent at all.
        let plain = |b: &u8| (0x20..0x7f).contains(b);
        if s.len() < 900 && s.iter().all(plain) {
            let mut quoted = Zeroizing::new(Vec::with_capacity(
                s.len().saturating_mul(2).saturating_add(2),
            ));
            quoted.push(b'"');
            for b in s {
                if matches!(b, b'"' | b'\\') {
                    quoted.push(b'\\');
                }
                quoted.push(*b);
            }
            quoted.push(b'"');
            self.push(&quoted);
        } else {
            self.pieces.push(Piece::Literal(
                s.iter().copied().filter(|b| *b != 0).collect(),
            ));
        }
    }

    /// Overwrites what is in it.
    pub fn wipe(&mut self) {
        for piece in &mut self.pieces {
            match piece {
                Piece::Text(bytes) | Piece::Literal(bytes) => bytes.zeroize(),
            }
        }
    }

    /// The bytes to send up to each point where the server has to agree first. `size_ok` tells for
    /// which literals it does not have to be asked.
    pub fn segments(&self, tag: u32, size_ok: impl Fn(usize) -> bool) -> Vec<Vec<u8>> {
        // There is room for everything, because a buffer that grows would leave a copy of a
        // password behind.
        let size = self.pieces.iter().fold(32_usize, |sum, piece| match piece {
            Piece::Text(b) | Piece::Literal(b) => sum.saturating_add(b.len()).saturating_add(32),
        });
        let mut out = Vec::new();
        let mut open = Vec::with_capacity(size);
        open.extend_from_slice(format!("{TAG}{tag} ").as_bytes());
        for piece in &self.pieces {
            match piece {
                Piece::Text(t) => open.extend_from_slice(t),
                Piece::Literal(l) if size_ok(l.len()) => {
                    open.extend_from_slice(format!("{{{}+}}\r\n", l.len()).as_bytes());
                    open.extend_from_slice(l);
                }
                Piece::Literal(l) => {
                    open.extend_from_slice(format!("{{{}}}\r\n", l.len()).as_bytes());
                    out.push(std::mem::replace(&mut open, Vec::with_capacity(size)));
                    open.extend_from_slice(l);
                }
            }
        }
        open.extend_from_slice(b"\r\n");
        out.push(open);
        out
    }

    /// The first word, for logs.
    pub fn name(&self) -> String {
        let text = match self.pieces.first() {
            Some(Piece::Text(t)) => t.as_slice(),
            _ => &[],
        };
        let mut words = text
            .split(|b| *b == b' ')
            .map(|w| String::from_utf8_lossy(w).into_owned());
        let first = words.next().unwrap_or_default();
        if first == "UID" {
            format!("UID {}", words.next().unwrap_or_default())
        } else {
            first
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(c: &Command, literal_plus: bool) -> Vec<String> {
        c.segments(7, |_| literal_plus)
            .iter()
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect()
    }

    #[test]
    fn strings_are_quoted_or_literals() {
        let c = Command::new("SELECT ")
            .string(b"a \"b\" \\c")
            .text(" (CONDSTORE)");
        assert_eq!(
            all(&c, false),
            ["p7 SELECT \"a \\\"b\\\" \\\\c\" (CONDSTORE)\r\n"]
        );
        let c = Command::new("UID SEARCH TEXT ")
            .string("ä\0\r\n".as_bytes())
            .text(" UNSEEN ")
            .string(b"\x7f");
        assert_eq!(
            all(&c, true),
            ["p7 UID SEARCH TEXT {4+}\r\nä\r\n UNSEEN {1+}\r\n\u{7f}\r\n"]
        );
        assert_eq!(
            all(&c, false),
            [
                "p7 UID SEARCH TEXT {4}\r\n",
                "ä\r\n UNSEEN {1}\r\n",
                "\u{7f}\r\n"
            ]
        );
        assert_eq!(
            all(&Command::new("X ").string(b""), false),
            ["p7 X \"\"\r\n"]
        );
    }

    /// Nothing that comes from outside can end a command and begin another one.
    #[test]
    fn injection_is_not_possible() {
        let c = Command::new("DELETE ").string(b"x\"\r\np8 DELETE \"INBOX");
        assert_eq!(
            all(&c, true),
            ["p7 DELETE {20+}\r\nx\"\r\np8 DELETE \"INBOX\r\n"]
        );
    }

    #[test]
    fn names_for_logs() {
        assert_eq!(Command::new("UID FETCH 1:5 (FLAGS)").name(), "UID FETCH");
        assert_eq!(Command::new("NOOP").name(), "NOOP");
        assert_eq!(Command::new("LOGIN ").string(b"me").name(), "LOGIN");
    }
}
