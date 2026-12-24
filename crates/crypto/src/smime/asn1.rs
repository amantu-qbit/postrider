//! Reading BER and writing DER, as far as messages and PKCS #12 files need it.
//!
//! Certificates are always DER, and are read with `x509-cert`. What surrounds them is often BER:
//! programs that do not know the length of a message in advance leave it open and send the content
//! in pieces. The reader accepts that without copying, and never recurses, so nesting cannot
//! exhaust the stack.

use std::borrow::Cow;
use x509_cert::der::asn1::ObjectIdentifier;

/// The data does not have the expected form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Malformed;

pub(super) type Res<T> = Result<T, Malformed>;

pub(super) const INTEGER: u8 = 0x02;
pub(super) const BIT_STRING: u8 = 0x03;
pub(super) const OCTET_STRING: u8 = 0x04;
pub(super) const NULL: u8 = 0x05;
pub(super) const OID: u8 = 0x06;
pub(super) const SEQUENCE: u8 = 0x30;
pub(super) const SET: u8 = 0x31;

const CONSTRUCTED: u8 = 0x20;

/// The tag `[n]` with a primitive value.
pub(super) const fn context(n: u8) -> u8 {
    0x80 | n
}

/// The tag `[n]` with other elements inside.
pub(super) const fn context_constructed(n: u8) -> u8 {
    0x80 | CONSTRUCTED | n
}

/// Deepest nesting of elements with open length, and of strings in pieces.
const MAX_NESTING: usize = 32;

/// One element.
#[derive(Debug, Clone, Copy)]
pub(super) struct Element<'a> {
    pub tag: u8,
    pub content: &'a [u8],
    /// Tag and length included.
    pub raw: &'a [u8],
}

/// Reads one element after the other.
#[derive(Debug, Clone, Copy)]
pub(super) struct Reader<'a>(&'a [u8]);

struct Head {
    tag: u8,
    len: usize,
    /// `None` if the length is open: up to the end-of-contents mark.
    content: Option<usize>,
}

fn head(data: &[u8]) -> Res<Head> {
    let (&tag, rest) = data.split_first().ok_or(Malformed)?;
    // Tag numbers above 30 do not occur in any of the formats.
    if tag & 0x1f == 0x1f {
        return Err(Malformed);
    }
    let (&first, rest) = rest.split_first().ok_or(Malformed)?;
    let (len, content) = match first {
        0..0x80 => (2, Some(usize::from(first))),
        0x80 if tag & CONSTRUCTED != 0 => (2, None),
        0x81..=0x88 => {
            let count = usize::from(first & 0x7f);
            let bytes = rest.get(..count).ok_or(Malformed)?;
            let value = bytes.iter().fold(0u64, |n, b| n << 8 | u64::from(*b));
            (
                2 + count,
                Some(usize::try_from(value).map_err(|_| Malformed)?),
            )
        }
        _ => return Err(Malformed),
    };
    Ok(Head { tag, len, content })
}

/// Length of the content that ends at the end-of-contents mark.
fn open_length(data: &[u8]) -> Res<usize> {
    let (mut at, mut open) = (0usize, 1);
    loop {
        let head = head(data.get(at..).ok_or(Malformed)?)?;
        match head.content {
            Some(0) if head.tag == 0 => {
                open -= 1;
                if open == 0 {
                    return Ok(at);
                }
                at += head.len;
            }
            Some(n) => {
                at = at
                    .checked_add(head.len)
                    .and_then(|a| a.checked_add(n))
                    .ok_or(Malformed)?
            }
            None => {
                open += 1;
                if open > MAX_NESTING {
                    return Err(Malformed);
                }
                at += head.len;
            }
        }
    }
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self(data)
    }

    /// The one element that `data` consists of.
    pub fn single(data: &'a [u8], tag: u8) -> Res<Element<'a>> {
        let mut reader = Self(data);
        let element = reader.take(tag)?;
        reader.end()?;
        Ok(element)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn peek(&self) -> Option<u8> {
        self.0.first().copied()
    }

    pub fn next(&mut self) -> Res<Element<'a>> {
        let head = head(self.0)?;
        let rest = self.0.get(head.len..).ok_or(Malformed)?;
        let (content, trailer) = match head.content {
            Some(n) => (n, 0),
            None => (open_length(rest)?, 2),
        };
        let end = head
            .len
            .checked_add(content)
            .and_then(|n| n.checked_add(trailer))
            .ok_or(Malformed)?;
        let (raw, after) = self.0.split_at_checked(end).ok_or(Malformed)?;
        self.0 = after;
        Ok(Element {
            tag: head.tag,
            content: rest.get(..content).ok_or(Malformed)?,
            raw,
        })
    }

    pub fn take(&mut self, tag: u8) -> Res<Element<'a>> {
        self.optional(tag)?.ok_or(Malformed)
    }

    /// The next element if it has this tag.
    pub fn optional(&mut self, tag: u8) -> Res<Option<Element<'a>>> {
        if self.peek() == Some(tag) {
            self.next().map(Some)
        } else {
            Ok(None)
        }
    }

    /// The next element if it is a string with this tag, in one piece or several.
    pub fn optional_string(&mut self, tag: u8) -> Res<Option<Element<'a>>> {
        if self.peek().is_some_and(|t| t & !CONSTRUCTED == tag) {
            self.next().map(Some)
        } else {
            Ok(None)
        }
    }

    pub fn string(&mut self, tag: u8) -> Res<Element<'a>> {
        self.optional_string(tag)?.ok_or(Malformed)
    }

    pub fn oid(&mut self) -> Res<ObjectIdentifier> {
        self.take(OID)?.oid()
    }

    pub fn sequence(&mut self) -> Res<Reader<'a>> {
        Ok(self.take(SEQUENCE)?.reader())
    }

    /// A small number, such as a version or an iteration count.
    pub fn number(&mut self) -> Res<u32> {
        self.take(INTEGER)?.number()
    }

    /// Nothing may follow.
    pub fn end(self) -> Res<()> {
        if self.is_empty() {
            Ok(())
        } else {
            Err(Malformed)
        }
    }
}

impl<'a> Element<'a> {
    pub fn reader(&self) -> Reader<'a> {
        Reader(self.content)
    }

    pub fn oid(&self) -> Res<ObjectIdentifier> {
        ObjectIdentifier::from_bytes(self.content).map_err(|_| Malformed)
    }

    pub fn number(&self) -> Res<u32> {
        let digits = unsigned(self.content);
        if self.content.first().is_none_or(|b| b & 0x80 != 0) || digits.len() > 4 {
            return Err(Malformed);
        }
        Ok(digits.iter().fold(0, |n, b| n << 8 | u32::from(*b)))
    }

    /// Hands the pieces of a string to `each`. There is only one unless the sender cut it up.
    pub fn pieces(&self, each: &mut dyn FnMut(&'a [u8])) -> Res<()> {
        if self.tag & CONSTRUCTED == 0 {
            each(self.content);
            return Ok(());
        }
        let mut open = vec![self.reader()];
        while let Some(reader) = open.last_mut() {
            if reader.is_empty() {
                open.pop();
                continue;
            }
            // The pieces have the plain tag, whatever the tag of the whole.
            let piece = reader.string(OCTET_STRING)?;
            if piece.tag & CONSTRUCTED == 0 {
                each(piece.content);
            } else if open.len() < MAX_NESTING {
                open.push(piece.reader());
            } else {
                return Err(Malformed);
            }
        }
        Ok(())
    }

    /// The value of a string.
    pub fn octets(&self) -> Res<Cow<'a, [u8]>> {
        if self.tag & CONSTRUCTED == 0 {
            return Ok(Cow::Borrowed(self.content));
        }
        let mut out = Vec::new();
        self.pieces(&mut |piece| out.extend_from_slice(piece))?;
        Ok(Cow::Owned(out))
    }

    /// The value of a bit string that consists of whole bytes.
    pub fn bits(&self) -> Res<&'a [u8]> {
        match self.content.split_first() {
            Some((0, bytes)) if self.tag == BIT_STRING => Ok(bytes),
            _ => Err(Malformed),
        }
    }

    /// The element in DER: known lengths, strings in one piece, sets in order.
    pub fn to_der(self) -> Res<Vec<u8>> {
        self.normalised(0)
    }

    fn normalised(&self, depth: usize) -> Res<Vec<u8>> {
        if self.tag & CONSTRUCTED == 0 {
            return Ok(element(self.tag, &[self.content]));
        }
        if depth > MAX_NESTING {
            return Err(Malformed);
        }
        if self.tag == OCTET_STRING | CONSTRUCTED {
            return Ok(octets(&self.octets()?));
        }
        let mut parts = Vec::new();
        let mut inside = self.reader();
        while !inside.is_empty() {
            parts.push(inside.next()?.normalised(depth + 1)?);
        }
        if self.tag == SET {
            parts.sort();
        }
        Ok(element(
            self.tag,
            &parts.iter().map(Vec::as_slice).collect::<Vec<_>>(),
        ))
    }
}

/// The digits of a number that is not negative.
pub(super) fn unsigned(content: &[u8]) -> &[u8] {
    content
        .get(content.iter().take_while(|b| **b == 0).count()..)
        .unwrap_or_default()
}

/// Tag and length for a content of `len` bytes.
pub(super) fn header(tag: u8, len: usize) -> Vec<u8> {
    let mut out = vec![tag];
    match u8::try_from(len) {
        Ok(short @ 0..0x80) => out.push(short),
        _ => {
            let digits = len.to_be_bytes();
            let digits = unsigned(&digits);
            out.push(0x80 | digits.len() as u8);
            out.extend_from_slice(digits);
        }
    }
    out
}

/// An element whose content consists of `parts`.
pub(super) fn element(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let len = parts.iter().map(|p| p.len()).sum();
    let mut out = header(tag, len);
    out.reserve_exact(len);
    parts.iter().for_each(|p| out.extend_from_slice(p));
    out
}

pub(super) fn sequence(parts: &[&[u8]]) -> Vec<u8> {
    element(SEQUENCE, parts)
}

/// A set, in the order that DER demands.
pub(super) fn set(mut parts: Vec<Vec<u8>>) -> Vec<u8> {
    parts.sort();
    element(SET, &parts.iter().map(Vec::as_slice).collect::<Vec<_>>())
}

pub(super) fn oid(id: ObjectIdentifier) -> Vec<u8> {
    element(OID, &[id.as_bytes()])
}

pub(super) fn octets(value: &[u8]) -> Vec<u8> {
    element(OCTET_STRING, &[value])
}

pub(super) fn number(value: u32) -> Vec<u8> {
    let digits = value.to_be_bytes();
    match unsigned(&digits) {
        [] => element(INTEGER, &[&[0]]),
        digits if digits.first().is_some_and(|b| b & 0x80 != 0) => {
            element(INTEGER, &[&[0], digits])
        }
        digits => element(INTEGER, &[digits]),
    }
}

/// What surrounds a large content, so that it does not have to be copied for every element around
/// it. `layers` lists the elements from the outside in, each with its tag and what else is in it
/// before and after the next one.
pub(super) fn around(len: usize, layers: &[(u8, &[u8], &[u8])]) -> (Vec<u8>, Vec<u8>) {
    let (mut head, mut tail) = (Vec::new(), Vec::new());
    for (tag, before, after) in layers.iter().rev() {
        let inside = before.len() + head.len() + len + tail.len() + after.len();
        head = [&header(*tag, inside), *before, &head].concat();
        tail.extend_from_slice(after);
    }
    (head, tail)
}

/// An algorithm with its parameters, already encoded, if it has any.
pub(super) fn algorithm(id: ObjectIdentifier, parameters: &[u8]) -> Vec<u8> {
    sequence(&[&oid(id), parameters])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths() {
        for len in [0, 1, 0x7f, 0x80, 0xff, 0x100, 0xffff, 0x1_0000] {
            let der = octets(&vec![7; len]);
            let read = Reader::single(&der, OCTET_STRING).unwrap();
            assert_eq!((read.content.len(), read.raw.len()), (len, der.len()));
            for cut in [0, 1, der.len() - 1] {
                assert!(
                    Reader::single(&der[..cut], OCTET_STRING).is_err(),
                    "{len} cut at {cut}"
                );
            }
        }
        // More digits than needed, which BER allows, and absurd ones.
        assert_eq!(
            Reader::new(&[4, 0x82, 0, 1, 9]).next().unwrap().content,
            [9]
        );
        assert!(
            Reader::new(&[4, 0x88, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 9])
                .next()
                .is_err()
        );
        assert!(
            Reader::new(&[4, 0x89, 0, 0, 0, 0, 0, 0, 0, 0, 1, 9])
                .next()
                .is_err()
        );
        assert!(Reader::new(&[4, 0xff, 9]).next().is_err());
        // An open length needs other elements inside.
        assert!(Reader::new(&[4, 0x80, 0, 0]).next().is_err());
        assert!(Reader::new(&[0x1f, 1, 1]).next().is_err());
    }

    #[test]
    fn open_lengths_and_strings_in_pieces() {
        // SEQUENCE { OCTET STRING "ab" "c" { "" "d" } , NULL } NULL
        let ber = [
            0x30, 0x80, 0x24, 0x80, 4, 2, b'a', b'b', 4, 1, b'c', 0x24, 5, 4, 0, 4, 1, b'd', 0, 0,
            5, 0, 0, 0, 5, 0,
        ];
        let mut reader = Reader::new(&ber);
        let sequence = reader.take(SEQUENCE).unwrap();
        assert_eq!(sequence.raw.len(), ber.len() - 2);
        let mut inside = sequence.reader();
        let string = inside.string(OCTET_STRING).unwrap();
        assert_eq!(string.octets().unwrap(), &b"abcd"[..]);
        inside.take(NULL).unwrap();
        inside.end().unwrap();
        reader.take(NULL).unwrap();
        assert_eq!(
            sequence.to_der().unwrap(),
            [0x30, 8, 4, 4, b'a', b'b', b'c', b'd', 5, 0]
        );
        for cut in 0..sequence.raw.len() {
            assert!(Reader::new(&ber[..cut]).next().is_err(), "cut at {cut}");
        }
        // Something else among the pieces.
        assert!(
            Reader::new(&[0x24, 2, 5, 0])
                .next()
                .unwrap()
                .octets()
                .is_err()
        );
    }

    #[test]
    fn content_with_surroundings() {
        let content = vec![7; 300];
        let nested = sequence(&[
            &number(1),
            &element(0xa0, &[&octets(&content), &number(2)]),
            &number(3),
        ]);
        let (head, tail) = around(
            content.len(),
            &[
                (SEQUENCE, &number(1), &number(3)),
                (0xa0, &[], &number(2)),
                (OCTET_STRING, &[], &[]),
            ],
        );
        assert_eq!([head, content, tail].concat(), nested);
    }

    #[test]
    fn nesting_is_bounded() {
        let deep = [0x30, 0x80].repeat(100_000);
        assert!(Reader::new(&deep).next().is_err());
        let pieces = (0..1000).fold(Vec::new(), |inner, _| element(0x24, &[&inner]));
        assert!(Reader::new(&pieces).next().unwrap().octets().is_err());
        let sequences = (0..1000).fold(Vec::new(), |inner, _| sequence(&[&inner]));
        assert!(Reader::new(&sequences).next().unwrap().to_der().is_err());
    }

    #[test]
    fn numbers_and_sets() {
        for n in [0, 1, 127, 128, 255, 256, 65_535, u32::MAX] {
            assert_eq!(Reader::new(&number(n)).number().unwrap(), n);
        }
        assert_eq!(number(128), [2, 2, 0, 128]);
        assert!(Reader::new(&[2, 1, 0xff]).number().is_err());
        assert!(Reader::new(&[2, 5, 1, 0, 0, 0, 0]).number().is_err());
        assert!(Reader::new(&[2, 0]).number().is_err());
        assert_eq!(
            set(vec![octets(b"b"), octets(b"a"), number(9)]),
            [0x31, 9, 2, 1, 9, 4, 1, b'a', 4, 1, b'b']
        );
        let unsorted = [0x31, 6, 4, 1, b'b', 4, 1, b'a'];
        assert_eq!(
            Reader::new(&unsorted).next().unwrap().to_der().unwrap(),
            [0x31, 6, 4, 1, b'a', 4, 1, b'b']
        );
    }
}
