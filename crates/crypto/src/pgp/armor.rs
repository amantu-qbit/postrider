//! ASCII armor: finding blocks in text and decoding them as a stream.
//!
//! Decoding needs constant memory however large the message is, and can be started again from any
//! position by cloning the reader.

use super::packets;
use base64::Engine as _;
use base64::alphabet;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use std::io::{self, BufRead, Read, Write};

/// The kinds of block that matter for mail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Message,
    Signature,
    PublicKey,
    PrivateKey,
    /// `-----BEGIN PGP SIGNED MESSAGE-----`: readable text followed by a signature block.
    Cleartext,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Message => "PGP MESSAGE",
            Self::Signature => "PGP SIGNATURE",
            Self::PublicKey => "PGP PUBLIC KEY BLOCK",
            Self::PrivateKey => "PGP PRIVATE KEY BLOCK",
            Self::Cleartext => "PGP SIGNED MESSAGE",
        }
    }

    fn of_line(line: &[u8]) -> Option<Self> {
        // Windows marks the beginning of a file as UTF-8.
        let line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
        let name = trim(line)
            .strip_prefix(b"-----BEGIN ")?
            .strip_suffix(b"-----")?;
        [
            Self::Message,
            Self::Signature,
            Self::PublicKey,
            Self::PrivateKey,
            Self::Cleartext,
        ]
        .into_iter()
        .find(|k| k.name().as_bytes() == name)
    }

    fn ends_at(self, line: &[u8]) -> bool {
        trim(line)
            .strip_prefix(b"-----END ")
            .and_then(|l| l.strip_suffix(b"-----"))
            == Some(self.name().as_bytes())
    }
}

/// One armored block within a larger text.
#[derive(Debug, Clone, Copy)]
pub(super) struct Block<'a> {
    pub kind: Kind,
    /// Value of the `Charset` armor header, which some old clients use for the text inside.
    pub charset: Option<&'a str>,
    /// Base64 with line breaks, without headers and checksum.
    /// For [`Kind::Cleartext`] everything after the headers, to the end of the input.
    pub body: &'a [u8],
    /// Offsets of the whole block in the input. For [`Kind::Cleartext`] the end is that of the
    /// headers.
    pub start: usize,
    pub end: usize,
}

/// How OpenPGP data arrives.
pub(super) enum Form<'a> {
    Binary,
    Armored(Block<'a>),
    /// A block starts but its end line is missing.
    Truncated,
    /// Neither.
    Unknown,
}

pub(super) fn form(data: &[u8]) -> Form<'_> {
    if packets::is_binary(data) {
        return Form::Binary;
    }
    match find(data) {
        Some(Ok(block)) => Form::Armored(block),
        Some(Err(Truncated)) => Form::Truncated,
        None if may_be_binary(data) => Form::Binary,
        None => Form::Unknown,
    }
}

/// For data that begins with something unusual. A text can do so as well.
pub(super) fn may_be_binary(data: &[u8]) -> bool {
    data.first().is_some_and(|b| b & 0x80 != 0)
}

/// Finds the first block. `Some(Err(_))` means that one begins but never ends.
pub(super) fn find(text: &[u8]) -> Option<Result<Block<'_>, Truncated>> {
    let mut lines = Lines { text, at: 0 };
    let (start, kind) = loop {
        let (at, line) = lines.next()?;
        if let Some(kind) = Kind::of_line(line) {
            break (at, kind);
        }
    };

    // Armor headers end at an empty line. Some gateways remove it, but Base64 has no colon.
    let mut charset = None;
    let mut body_start = lines.at;
    while let Some((at, line)) = lines.next() {
        let line = trim(line);
        if line.is_empty() {
            body_start = lines.at;
            break;
        }
        let Some(colon) = line.iter().position(|&b| b == b':') else {
            body_start = at;
            break;
        };
        let (name, value) = line.split_at(colon);
        if name.eq_ignore_ascii_case(b"charset") {
            charset = value
                .get(1..)
                .and_then(|v| std::str::from_utf8(v).ok())
                .map(str::trim);
        }
        body_start = lines.at;
    }
    let after_headers = text.get(body_start..).unwrap_or_default();
    if kind == Kind::Cleartext {
        return Some(Ok(Block {
            kind,
            charset,
            body: after_headers,
            start,
            end: body_start,
        }));
    }

    let mut lines = Lines {
        text: after_headers,
        at: 0,
    };
    let mut body_end = 0;
    while let Some((at, line)) = lines.next() {
        if kind.ends_at(line) {
            let body = after_headers.get(..body_end).unwrap_or_default();
            return Some(Ok(Block {
                kind,
                charset,
                body,
                start,
                end: body_start + lines.at,
            }));
        }
        let line = trim(line);
        // The checksum protects against nothing an attacker does, and RFC 9580 forbids relying on
        // it, so it is only skipped.
        let checksum = line.len() == 5 && line.starts_with(b"=");
        if !line.is_empty() && !checksum {
            body_end = at + (lines.at - at);
        }
    }
    Some(Err(Truncated))
}

/// A block starts but its end line is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Truncated;

struct Lines<'a> {
    text: &'a [u8],
    at: usize,
}

impl<'a> Lines<'a> {
    /// The next line without its line feed, and where it starts.
    fn next(&mut self) -> Option<(usize, &'a [u8])> {
        let rest = self.text.get(self.at..).filter(|r| !r.is_empty())?;
        let start = self.at;
        let line = match rest.iter().position(|&b| b == b'\n') {
            Some(n) => {
                self.at += n + 1;
                rest.get(..n)?
            }
            None => {
                self.at += rest.len();
                rest
            }
        };
        Some((start, line))
    }
}

fn trim(line: &[u8]) -> &[u8] {
    line.trim_ascii_end()
}

const DECODER: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// Characters taken from the text per step. A multiple of four, so that each step decodes alone.
const STEP: usize = 4 * 2048;

/// Decodes the body of a [`Block`] piece by piece.
#[derive(Clone)]
pub(super) struct Decoder<'a> {
    text: &'a [u8],
    decoded: Box<[u8; STEP / 4 * 3]>,
    start: usize,
    end: usize,
}

impl<'a> Decoder<'a> {
    pub fn new(body: &'a [u8]) -> Self {
        Self {
            text: body,
            decoded: Box::new([0; STEP / 4 * 3]),
            start: 0,
            end: 0,
        }
    }

    fn step(&mut self) -> io::Result<()> {
        let mut chars = [0u8; STEP];
        let mut len = 0;
        while len < STEP {
            let Some((&byte, rest)) = self.text.split_first() else {
                break;
            };
            if byte.is_ascii_whitespace() {
                self.text = rest;
                continue;
            }
            // Copy up to the next white space in one go.
            let room = STEP - len;
            let run = self
                .text
                .iter()
                .take(room)
                .position(u8::is_ascii_whitespace);
            let run = run.unwrap_or(self.text.len().min(room));
            let Some((word, rest)) = self.text.split_at_checked(run) else {
                break;
            };
            let Some(target) = chars.get_mut(len..len + run) else {
                break;
            };
            target.copy_from_slice(word);
            self.text = rest;
            len += run;
        }
        self.start = 0;
        self.end = 0;
        self.end = DECODER
            .decode_slice(chars.get(..len).unwrap_or_default(), &mut self.decoded[..])
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid Base64 in armor"))?;
        // A step that ends in padding is the last one.
        if len == STEP && self.end < self.decoded.len() && !self.text.trim_ascii().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "data after the end of the armor",
            ));
        }
        Ok(())
    }
}

impl BufRead for Decoder<'_> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.start == self.end && !self.text.is_empty() {
            self.step()?;
        }
        Ok(self.decoded.get(self.start..self.end).unwrap_or_default())
    }

    fn consume(&mut self, n: usize) {
        self.start = self.start.saturating_add(n).min(self.end);
    }
}

impl Read for Decoder<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.fill_buf()?.read(buf)?;
        self.consume(n);
        Ok(n)
    }
}

/// Turns bare line feeds into CRLF. Armor is written with LF, but mail needs CRLF.
pub(super) struct CrlfWriter<W>(pub W);

impl<W: Write> Write for CrlfWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for piece in buf.split_inclusive(|&b| b == b'\n') {
            match piece.strip_suffix(b"\n") {
                Some(line) => {
                    self.0.write_all(line)?;
                    self.0.write_all(b"\r\n")?;
                }
                None => self.0.write_all(piece)?,
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;

    fn decode(text: &str) -> Vec<u8> {
        let block = find(text.as_bytes()).unwrap().unwrap();
        let mut out = Vec::new();
        Decoder::new(block.body).read_to_end(&mut out).unwrap();
        out
    }

    fn armor(data: &[u8], width: usize, eol: &str) -> String {
        let encoded = STANDARD.encode(data);
        let lines: Vec<_> = encoded
            .as_bytes()
            .chunks(width)
            .map(|c| std::str::from_utf8(c).unwrap())
            .collect();
        format!(
            "-----BEGIN PGP MESSAGE-----{eol}Version: x{eol}{eol}{}{eol}=AbCd{eol}-----END PGP MESSAGE-----{eol}",
            lines.join(eol)
        )
    }

    #[test]
    fn decodes_every_length_and_line_width() {
        let data: Vec<u8> = (0..20_000u32).map(|n| (n * 7 + n / 251) as u8).collect();
        for len in (0..200).chain([6143, 6144, 6145, 12_287, 12_288, 20_000]) {
            for (width, eol) in [(64, "\n"), (76, "\r\n"), (3, "\n"), (100_000, "\r\n")] {
                assert_eq!(
                    decode(&armor(&data[..len], width, eol)),
                    &data[..len],
                    "{len} {width}"
                );
            }
        }
    }

    #[test]
    fn finds_a_block_inside_other_text() {
        let text = format!("Hello,\r\n\r\n{}bye\r\n", armor(b"inner", 64, "\r\n"));
        let block = find(text.as_bytes()).unwrap().unwrap();
        assert_eq!(&text[..block.start], "Hello,\r\n\r\n");
        assert_eq!(&text[block.end..], "bye\r\n");
        assert_eq!(decode(&text), b"inner");
    }

    #[test]
    fn tolerates_a_missing_blank_line_and_trailing_spaces() {
        assert_eq!(
            decode(
                "-----BEGIN PGP MESSAGE-----  \nVersion: x\naGVs \nbG8= \n-----END PGP MESSAGE----- \n"
            ),
            b"hello"
        );
        assert_eq!(
            decode("-----BEGIN PGP MESSAGE-----\naGVsbG8=\n-----END PGP MESSAGE-----"),
            b"hello"
        );
        // Padding pushed onto a line of its own is not a checksum.
        assert_eq!(
            decode("-----BEGIN PGP MESSAGE-----\n\naGVsbA\n==\n-----END PGP MESSAGE-----"),
            b"hell"
        );
    }

    #[test]
    fn reads_the_charset_header() {
        let block = find(
            b"-----BEGIN PGP MESSAGE-----\nCharset: iso-8859-1\n\nAA==\n-----END PGP MESSAGE-----",
        )
        .unwrap()
        .unwrap();
        assert_eq!(block.charset, Some("iso-8859-1"));
    }

    #[test]
    fn refuses_what_is_not_armor() {
        assert!(find(b"plain text\n-----BEGIN CERTIFICATE-----\n").is_none());
        assert!(find(b"").is_none());
        assert!(matches!(
            find(b"-----BEGIN PGP MESSAGE-----\n\nAAAA\n"),
            Some(Err(Truncated))
        ));
        assert!(matches!(
            find(b"-----BEGIN PGP MESSAGE-----\n\nAAAA\n-----END PGP SIGNATURE-----\n"),
            Some(Err(Truncated))
        ));
        let bad = |body: &str| {
            let text =
                format!("-----BEGIN PGP MESSAGE-----\n\n{body}\n-----END PGP MESSAGE-----\n");
            let block = find(text.as_bytes()).unwrap().unwrap();
            Decoder::new(block.body)
                .read_to_end(&mut Vec::new())
                .is_err()
        };
        assert!(bad("AA*A"));
        assert!(bad("AA==AAAA"));
        assert!(bad(&format!("{}AA==\nAAAA", "A".repeat(STEP - 4))));
    }

    #[test]
    fn a_clone_continues_where_the_original_was() {
        let data: Vec<u8> = (0..50_000u32).map(|n| n as u8).collect();
        let text = armor(&data, 64, "\n");
        let mut reader = Decoder::new(find(text.as_bytes()).unwrap().unwrap().body);
        let mut head = vec![0; 7001];
        reader.read_exact(&mut head).unwrap();
        let mut again = Vec::new();
        reader.clone().read_to_end(&mut again).unwrap();
        assert_eq!(again, &data[7001..]);
    }

    #[test]
    fn crlf_across_write_calls() {
        let mut out = Vec::new();
        let mut w = CrlfWriter(&mut out);
        for piece in ["a", "\nb\n", "\n", "c"] {
            w.write_all(piece.as_bytes()).unwrap();
        }
        assert_eq!(out, b"a\r\nb\r\n\r\nc");
    }
}
