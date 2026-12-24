//! Streaming decoders for base64 and quoted-printable.
//!
//! Attachments are decoded while they are written to disk, so a 50 MB file never has to fit into
//! memory. Both decoders are lenient in the ways real mail needs: they skip junk, accept missing
//! padding and pass malformed escapes through instead of failing.

use crate::TransferEncoding;

pub struct TransferDecoder(State);

enum State {
    Identity,
    Base64 { acc: u32, bits: u8 },
    Qp(Qp),
}

#[derive(Default)]
struct Qp {
    /// An escape in progress: `=`, `=` and a hex digit, or `=` and blanks.
    escape: Vec<u8>,
    /// Spaces and tabs that must be dropped if the line ends here.
    blanks: Vec<u8>,
}

const INVALID: u8 = 0xff;
static B64: [u8; 256] = {
    let mut t = [INVALID; 256];
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut i = 0;
    while i < 64 {
        t[alphabet[i] as usize] = i as u8;
        i += 1;
    }
    t
};

fn hex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

impl TransferDecoder {
    pub fn new(encoding: TransferEncoding) -> Self {
        Self(match encoding {
            TransferEncoding::Identity => State::Identity,
            TransferEncoding::Base64 => State::Base64 { acc: 0, bits: 0 },
            TransferEncoding::QuotedPrintable => State::Qp(Qp::default()),
        })
    }

    /// Decode a chunk of any size, appending to `out`.
    pub fn push(&mut self, input: &[u8], out: &mut Vec<u8>) {
        match &mut self.0 {
            State::Identity => out.extend_from_slice(input),
            State::Base64 { acc, bits } => {
                out.reserve(input.len() / 4 * 3 + 3);
                for &b in input {
                    if b == b'=' {
                        // End of a segment. Some mailers concatenate several.
                        (*acc, *bits) = (0, 0);
                        continue;
                    }
                    let v = B64[b as usize];
                    if v == INVALID {
                        continue;
                    }
                    *acc = (*acc << 6) | u32::from(v);
                    *bits += 6;
                    if *bits >= 8 {
                        *bits -= 8;
                        out.push((*acc >> *bits) as u8);
                        *acc &= (1 << *bits) - 1;
                    }
                }
            }
            State::Qp(q) => {
                out.reserve(input.len());
                for &b in input {
                    q.byte(b, out);
                }
            }
        }
    }

    /// Flush what is left at the end of the part.
    pub fn finish(self, out: &mut Vec<u8>) {
        if let State::Qp(q) = self.0 {
            // `=` at the very end is a soft line break without the line break.
            if q.escape.len() > 1 && hex(q.escape[1]).is_some() {
                out.extend_from_slice(&q.escape);
            }
        }
    }

    /// Decode a complete part.
    pub fn decode(encoding: TransferEncoding, input: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut d = Self::new(encoding);
        d.push(input, &mut out);
        d.finish(&mut out);
        out
    }
}

impl Qp {
    fn byte(&mut self, b: u8, out: &mut Vec<u8>) {
        match self.escape.as_slice() {
            [] => self.plain(b, out),
            [_] => match b {
                b'\n' => self.escape.clear(),
                // `=\r`, or blanks a relay added between `=` and the line break.
                b'\r' | b' ' | b'\t' => self.escape.push(b),
                _ if hex(b).is_some() => self.escape.push(b),
                _ => self.literal(b, out),
            },
            [_, b'\r' | b' ' | b'\t', ..] => match b {
                b'\n' => self.escape.clear(),
                b'\r' | b' ' | b'\t' => self.escape.push(b),
                _ => self.literal(b, out),
            },
            [_, hi, ..] => match (hex(*hi), hex(b)) {
                (Some(h), Some(l)) => {
                    out.push(h << 4 | l);
                    self.escape.clear();
                }
                _ => self.literal(b, out),
            },
        }
    }

    /// It was not an escape after all.
    fn literal(&mut self, b: u8, out: &mut Vec<u8>) {
        out.append(&mut self.escape);
        self.plain(b, out);
    }

    fn plain(&mut self, b: u8, out: &mut Vec<u8>) {
        match b {
            b' ' | b'\t' => self.blanks.push(b),
            b'\r' | b'\n' => {
                self.blanks.clear();
                out.push(b);
            }
            b'=' => {
                out.append(&mut self.blanks);
                self.escape.push(b'=');
            }
            _ => {
                out.append(&mut self.blanks);
                out.push(b);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TransferEncoding::*;
    use base64::Engine;

    /// The result must not depend on where the network happened to split the data.
    fn check(encoding: TransferEncoding, input: &[u8], want: &[u8]) {
        for size in [1, 2, 3, 5, 7, 76, input.len().max(1)] {
            let mut out = Vec::new();
            let mut d = TransferDecoder::new(encoding);
            for c in input.chunks(size) {
                d.push(c, &mut out);
            }
            d.finish(&mut out);
            assert_eq!(
                out,
                want,
                "chunk size {size}, input {:?}",
                String::from_utf8_lossy(input)
            );
        }
    }

    #[test]
    fn base64_matches_the_reference_for_every_length() {
        for n in 0..200usize {
            let data: Vec<u8> = (0..n).map(|i| (i * 37 + n) as u8).collect();
            let enc = base64::engine::general_purpose::STANDARD.encode(&data);
            check(Base64, enc.as_bytes(), &data);
            let folded: String = enc
                .as_bytes()
                .chunks(19)
                .map(|c| std::str::from_utf8(c).unwrap().to_owned() + "\r\n")
                .collect();
            check(Base64, folded.as_bytes(), &data);
            check(Base64, enc.trim_end_matches('=').as_bytes(), &data);
        }
    }

    #[test]
    fn base64_survives_junk_and_joined_segments() {
        check(Base64, b"SGVs\0bG8*h", b"Hello!");
        check(Base64, b"SGk=\r\nIQ==\r\n", b"Hi!");
    }

    #[test]
    fn quoted_printable() {
        check(QuotedPrintable, b"caf=C3=A9 =3D 1", "café = 1".as_bytes());
        check(QuotedPrintable, b"soft=\r\nbreak=\nhere", b"softbreakhere");
        check(QuotedPrintable, b"soft= \t\r\nblank", b"softblank");
        check(
            QuotedPrintable,
            b"trailing  \t\r\nblank kept inside",
            b"trailing\r\nblank kept inside",
        );
        check(QuotedPrintable, b"kept =20\r\nx", b"kept  \r\nx");
        check(QuotedPrintable, b"=c3=a9 lower", "é lower".as_bytes());
        check(QuotedPrintable, b"100=% =ZZ =4", b"100=% =ZZ =4");
        check(QuotedPrintable, b"a = b", b"a = b");
        check(QuotedPrintable, b"end=", b"end");
    }
}
