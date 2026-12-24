//! Packet framing: where one OpenPGP packet ends and the next begins.
//!
//! rPGP parses the content of packets well, but its message reader allocates per packet before
//! anything can be limited, and mistakes some truncated streams for complete ones. This reader
//! holds no state besides a counter and reports every premature end as an error.

use std::io::{self, BufRead, Read};
use zeroize::Zeroizing;

pub(super) mod tag {
    pub const PKESK: u8 = 1;
    pub const SIGNATURE: u8 = 2;
    pub const SKESK: u8 = 3;
    pub const ONE_PASS: u8 = 4;
    pub const SECRET_KEY: u8 = 5;
    pub const PUBLIC_KEY: u8 = 6;
    pub const SECRET_SUBKEY: u8 = 7;
    pub const COMPRESSED: u8 = 8;
    /// Encrypted without any protection against changes.
    pub const SED: u8 = 9;
    pub const MARKER: u8 = 10;
    pub const LITERAL: u8 = 11;
    /// What GnuPG thinks of the key before it, in the files that old versions kept.
    pub const TRUST: u8 = 12;
    pub const SEIPD: u8 = 18;
    /// GnuPG's own authenticated encryption, never standardised.
    pub const GNUPG_AEAD: u8 = 20;
    pub const PADDING: u8 = 21;
}

/// The header of a packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Header {
    pub tag: u8,
    length: Length,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Length {
    Fixed(u32),
    /// The first of several chunks.
    Partial(u32),
    /// Until the end of the stream. Only in the old packet format.
    ToEnd,
}

impl Header {
    /// Reads the next header. `None` at the end of the stream.
    pub fn read(src: &mut dyn BufRead) -> io::Result<Option<Self>> {
        if src.fill_buf()?.is_empty() {
            return Ok(None);
        }
        let first = byte(src)?;
        if first & 0x80 == 0 {
            return Err(malformed("not an OpenPGP packet"));
        }
        let (tag, length) = if first & 0x40 != 0 {
            (first & 0x3f, new_length(src)?)
        } else {
            let length = match first & 3 {
                0 => Length::Fixed(byte(src)?.into()),
                1 => Length::Fixed(u16::from_be_bytes(bytes(src)?).into()),
                2 => Length::Fixed(u32::from_be_bytes(bytes(src)?)),
                _ => Length::ToEnd,
            };
            ((first >> 2) & 0x0f, length)
        };
        // Only data packets may be streamed. Everything else is parsed as a whole.
        let streamable = [
            tag::COMPRESSED,
            tag::SED,
            tag::LITERAL,
            tag::SEIPD,
            tag::GNUPG_AEAD,
        ]
        .contains(&tag);
        if !streamable && !matches!(length, Length::Fixed(_)) {
            return Err(malformed("packet without a fixed length"));
        }
        Ok(Some(Self { tag, length }))
    }

    /// Whether RFC 9580 allows skipping this packet when it is not understood.
    pub fn is_ignorable(self) -> bool {
        matches!(self.tag, tag::MARKER | tag::PADDING | 40..=63)
    }

    /// The equivalent header for rPGP's packet parsers.
    pub fn for_rpgp(self) -> io::Result<pgp::packet::PacketHeader> {
        match self.length {
            Length::Fixed(len) => Ok(pgp::packet::PacketHeader::new_fixed(self.tag.into(), len)),
            _ => Err(malformed("packet without a fixed length")),
        }
    }
}

/// Whether this is binary data, and not a text that has the data further down.
///
/// A text can begin with a byte above 127 as well: with a letter such as `Ö`, or the mark that Windows puts
/// in front. But whatever a key, a signature or an encrypted message begins with says next which version it
/// has, or how it is compressed, and no text has such small numbers.
pub(super) fn is_binary(data: &[u8]) -> bool {
    let mut rest = data;
    let Ok(Some(header)) = Header::read(&mut rest) else {
        return false;
    };
    matches!(
        header.tag,
        tag::PKESK..=tag::PUBLIC_KEY | tag::COMPRESSED | tag::SEIPD
    ) && rest
        .first()
        .is_some_and(|version| (1..=6).contains(version))
}

/// Cuts a file into its keys, each with everything that belongs to it.
///
/// rPGP stops at the first key of a version it does not know, and at the notes that old versions of GnuPG
/// put behind every part of a key.
pub(super) struct Keys<'a>(&'a [u8]);

impl<'a> Keys<'a> {
    pub fn of(data: &'a [u8]) -> Self {
        Self(data)
    }
}

/// One packet where it stands.
pub(super) struct Raw<'a> {
    pub header: Header,
    /// Without the header, unless there are partial lengths in it.
    pub body: &'a [u8],
    pub whole: &'a [u8],
}

/// Takes the first packet off.
pub(super) fn cut<'a>(data: &mut &'a [u8]) -> io::Result<Option<Raw<'a>>> {
    let start = *data;
    let Some(header) = Header::read(data)? else {
        return Ok(None);
    };
    let inside = *data;
    Body::new(data, header).skip()?;
    let until_here = |from: &'a [u8]| from.get(..from.len() - data.len()).unwrap_or_default();
    Ok(Some(Raw {
        header,
        body: until_here(inside),
        whole: until_here(start),
    }))
}

impl Iterator for Keys<'_> {
    type Item = io::Result<Zeroizing<Vec<u8>>>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut parts: Vec<&[u8]> = Vec::new();
        loop {
            let here = self.0;
            let Raw { header, whole, .. } = match cut(&mut self.0) {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(e) => {
                    self.0 = &[];
                    return Some(Err(e));
                }
            };
            let main = matches!(header.tag, tag::SECRET_KEY | tag::PUBLIC_KEY);
            if main && !parts.is_empty() {
                self.0 = here;
                break;
            }
            let note = header.tag == tag::TRUST || header.is_ignorable();
            if main || !(parts.is_empty() || note) {
                parts.push(whole);
            }
        }
        // Enough room from the start, because growing would leave copies of private keys behind.
        let mut key = Vec::with_capacity(parts.iter().map(|p| p.len()).sum());
        parts.iter().for_each(|p| key.extend_from_slice(p));
        (!key.is_empty()).then(|| Ok(Zeroizing::new(key)))
    }
}

fn new_length(src: &mut dyn BufRead) -> io::Result<Length> {
    Ok(match byte(src)? {
        n @ 0..=191 => Length::Fixed(n.into()),
        n @ 192..=223 => Length::Fixed(((u32::from(n) - 192) << 8) + u32::from(byte(src)?) + 192),
        n @ 224..=254 => Length::Partial(1 << (n & 0x1f)),
        255 => Length::Fixed(u32::from_be_bytes(bytes(src)?)),
    })
}

fn byte(src: &mut dyn BufRead) -> io::Result<u8> {
    bytes::<1>(src).map(|[b]| b)
}

fn bytes<const N: usize>(src: &mut dyn BufRead) -> io::Result<[u8; N]> {
    let mut out = [0; N];
    src.read_exact(&mut out)?;
    Ok(out)
}

fn malformed(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// The body of one packet, with partial lengths joined.
pub(super) struct Body<'a> {
    src: &'a mut dyn BufRead,
    left: u32,
    /// Another length follows once `left` is used up.
    more: bool,
    to_end: bool,
}

impl<'a> Body<'a> {
    pub fn new(src: &'a mut dyn BufRead, header: Header) -> Self {
        let (left, more, to_end) = match header.length {
            Length::Fixed(n) => (n, false, false),
            Length::Partial(n) => (n, true, false),
            Length::ToEnd => (0, false, true),
        };
        Self {
            src,
            left,
            more,
            to_end,
        }
    }

    /// Reads the whole body into memory if it is no longer than `max`.
    pub fn collect(mut self, max: usize) -> io::Result<Vec<u8>> {
        if self.left as usize > max {
            return Err(malformed("packet is too large"));
        }
        let mut out = Vec::new();
        (&mut self).take(max as u64 + 1).read_to_end(&mut out)?;
        if out.len() > max {
            return Err(malformed("packet is too large"));
        }
        Ok(out)
    }

    /// Reads and drops what is left, so that the source is at the next packet.
    pub fn skip(mut self) -> io::Result<()> {
        loop {
            let n = self.fill_buf()?.len();
            if n == 0 {
                return Ok(());
            }
            self.consume(n);
        }
    }

    pub fn array<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        bytes(self)
    }
}

impl BufRead for Body<'_> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.to_end {
            return self.src.fill_buf();
        }
        while self.left == 0 {
            if !self.more {
                return Ok(&[]);
            }
            match new_length(self.src)? {
                Length::Partial(n) => self.left = n,
                Length::Fixed(n) => (self.left, self.more) = (n, false),
                Length::ToEnd => return Err(malformed("packet without a fixed length")),
            }
        }
        let available = self.src.fill_buf()?;
        if available.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "packet is cut off",
            ));
        }
        let n = available.len().min(self.left as usize);
        Ok(available.get(..n).unwrap_or_default())
    }

    fn consume(&mut self, n: usize) {
        if !self.to_end {
            self.left = self
                .left
                .saturating_sub(u32::try_from(n).unwrap_or(u32::MAX));
        }
        self.src.consume(n);
    }
}

impl Read for Body<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.fill_buf()?.read(buf)?;
        self.consume(n);
        Ok(n)
    }
}

impl std::fmt::Debug for Body<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Body")
            .field("left", &self.left)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(mut data: &[u8]) -> io::Result<Vec<(u8, Vec<u8>)>> {
        let mut out = Vec::new();
        while let Some(h) = Header::read(&mut data)? {
            out.push((h.tag, Body::new(&mut data, h).collect(1 << 20)?));
        }
        Ok(out)
    }

    #[test]
    fn every_length_encoding() {
        let body = |n: usize| (0..n).map(|i| i as u8).collect::<Vec<_>>();
        let packet = |head: &[u8], n: usize| [head, &body(n)].concat();
        // New format: one, two and five octets.
        assert_eq!(
            read_all(&packet(&[0xcb, 191], 191)).unwrap(),
            [(11, body(191))]
        );
        assert_eq!(
            read_all(&packet(&[0xcb, 192, 0], 192)).unwrap(),
            [(11, body(192))]
        );
        assert_eq!(
            read_all(&packet(&[0xcb, 223, 255], 8383)).unwrap(),
            [(11, body(8383))]
        );
        assert_eq!(
            read_all(&packet(&[0xcb, 255, 0, 0, 0x20, 0xc0], 8384)).unwrap(),
            [(11, body(8384))]
        );
        // Old format: one, two, four octets and "until the end".
        assert_eq!(read_all(&packet(&[0xac, 5], 5)).unwrap(), [(11, body(5))]);
        assert_eq!(
            read_all(&packet(&[0xad, 1, 0], 256)).unwrap(),
            [(11, body(256))]
        );
        assert_eq!(
            read_all(&packet(&[0xae, 0, 0, 1, 0], 256)).unwrap(),
            [(11, body(256))]
        );
        assert_eq!(read_all(&packet(&[0xaf], 77)).unwrap(), [(11, body(77))]);
        // Partial chunks of 512, 1 and 2 bytes, then a final one of 3, then another packet.
        let mut data = vec![0xcb, 224 + 9];
        data.extend(vec![1; 512]);
        data.extend([224, 2, 225, 3, 3, 3, 4, 4, 4, 0xca, 1, 9]);
        let first = [vec![1; 512], vec![2, 3, 3, 4, 4, 4]].concat();
        assert_eq!(read_all(&data).unwrap(), [(11, first), (10, vec![9])]);
    }

    #[test]
    fn every_truncation_is_an_error() {
        let mut data = vec![0xcb, 224 + 9];
        data.extend(vec![1; 512]);
        data.extend([3, 4, 4, 4, 0xad, 0, 2, 7, 7]);
        assert_eq!(read_all(&data).unwrap().len(), 2);
        let boundary = data.len() - 5;
        for len in 1..data.len() {
            assert_eq!(
                read_all(&data[..len]).is_ok(),
                len == boundary,
                "cut at {len}"
            );
        }
    }

    #[test]
    fn data_and_text() {
        // Keys, a signature and an encrypted message, in both forms of the header.
        for data in [
            &[0xc6, 51, 4][..],
            &[0x98, 51, 4],
            &[0x99, 1, 13, 4],
            &[0xc2, 80, 4],
            &[0xc1, 94, 3],
            &[0xd2, 255, 0, 0, 1, 0, 1],
            &[0xd2, 224 + 9, 2],
        ] {
            assert!(is_binary(data), "{data:?}");
        }
        for text in [
            "",
            "-----BEGIN PGP MESSAGE-----",
            "\u{feff}-----BEGIN PGP MESSAGE-----",
            "\u{feff}",
            "Öffentlicher Schlüssel",
            "Škoda",
            "Žižek",
            "Ключ",
            "Κλειδί",
            "鍵",
            "«Key»",
            "\u{a0}key",
        ] {
            assert!(!is_binary(text.as_bytes()), "{text}");
        }
        let latin1 = |text: &str| text.chars().map(|c| c as u8).collect::<Vec<_>>();
        for text in ["Öffentlicher Schlüssel", "Élan", "Åsa", "Ærlig", "Òpera"] {
            assert!(!is_binary(&latin1(text)), "{text}");
        }
    }

    #[test]
    fn keys_in_a_file() {
        let cut = |data: &[u8]| -> Vec<Option<Vec<u8>>> {
            Keys::of(data).map(|k| k.ok().map(|k| k.to_vec())).collect()
        };
        let (one, two) = ([0xc6, 2, 4, 1, 0xcd, 1, b'A'], [0x98, 1, 5, 0xcd, 1, b'B']);
        assert_eq!(cut(&[]), []);
        assert_eq!(cut(&one), [Some(one.to_vec())]);
        assert_eq!(
            cut(&[&one[..], &two].concat()),
            [Some(one.to_vec()), Some(two.to_vec())]
        );
        // Notes of GnuPG, a marker and padding are not part of a key, and what comes before the first is none.
        let noted = [
            0xcd, 1, b'X', 0xc6, 2, 4, 1, 0xcc, 1, 9, 0xcd, 1, b'A', 0xb0, 1, 9, 0xca, 3, b'P',
            b'G', b'P', 0xd5, 1, 0,
        ];
        assert_eq!(cut(&noted), [Some(one.to_vec())]);
        assert_eq!(cut(&[0xcd, 1, b'X']), []);
        // The last one is cut off.
        assert_eq!(
            cut(&[&one[..], &two[..5]].concat()),
            [Some(one.to_vec()), None]
        );
    }

    #[test]
    fn hostile_headers() {
        assert!(read_all(b"Hello").is_err());
        // A length of 4 GiB costs nothing.
        assert!(read_all(&[0xcb, 255, 255, 255, 255, 255, 0]).is_err());
        // A key packet cannot be streamed.
        assert!(read_all(&[0xc6, 224, 0, 0]).is_err());
        assert!(read_all(&[0x9b, 0]).is_err());
        // An endless row of empty chunks must neither recurse nor allocate.
        let mut data = vec![0xcb];
        data.extend([224, 0].repeat(100_000));
        assert!(read_all(&data).is_err());
    }
}
