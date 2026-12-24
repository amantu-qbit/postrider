//! Mailbox names.
//!
//! On the wire a name is in modified UTF-7 (RFC 3501, 5.1.3), or in UTF-8 on connections where that
//! was agreed. `remote_id` is always the first form, exactly as the server wrote it, so that it
//! stays the same whatever a connection is like. Old servers also send names in neither encoding.
//! Their bytes are kept in a private part of Unicode, so that such a mailbox can still be opened.

use base64::{
    Engine as _, alphabet, engine::DecodePaddingMode, engine::GeneralPurpose,
    engine::GeneralPurposeConfig,
};

/// `,` in place of `/`, and no padding.
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::IMAP_MUTF7,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// Where bytes that are no text are kept: U+F780 to U+F7FF.
const PRIVATE: u32 = 0xF700;

/// The `remote_id` for a name as it was received.
pub(crate) fn id_from_wire(name: &[u8], utf8: bool) -> String {
    if name.eq_ignore_ascii_case(b"INBOX") {
        // The only name that does not depend on case.
        return "INBOX".into();
    }
    text_from_wire(name, utf8)
}

/// The same for a part of a name.
pub(crate) fn text_from_wire(name: &[u8], utf8: bool) -> String {
    let mut id = String::with_capacity(name.len());
    for chunk in name.utf8_chunks() {
        id.push_str(chunk.valid());
        id.extend(
            chunk
                .invalid()
                .iter()
                .filter_map(|b| char::from_u32(PRIVATE | u32::from(*b))),
        );
    }
    if utf8 { encode(&id) } else { id }
}

/// The opposite of [`id_from_wire`].
pub(crate) fn wire_from_id(id: &str, utf8: bool) -> Vec<u8> {
    if utf8 && let Some(name) = decode(id) {
        return name.into_bytes();
    }
    let mut out = Vec::with_capacity(id.len());
    for c in id.chars() {
        match private_byte(c) {
            Some(b) => out.push(b),
            None => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
    }
    out
}

fn private_byte(c: char) -> Option<u8> {
    let n = u32::from(c).checked_sub(PRIVATE)?;
    u8::try_from(n).ok().filter(|b| !b.is_ascii())
}

/// One level of a name as the user should see it.
pub(crate) fn display(part: &str) -> String {
    let name = decode(part).unwrap_or_else(|| part.to_owned());
    name.chars()
        .map(|c| {
            if private_byte(c).is_some() {
                char::REPLACEMENT_CHARACTER
            } else {
                c
            }
        })
        .collect()
}

/// Modified UTF-7.
pub(crate) fn encode(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut pending: Vec<u8> = Vec::new();
    let flush = |pending: &mut Vec<u8>, out: &mut String| {
        if !pending.is_empty() {
            out.push('&');
            BASE64.encode_string(&pending, out);
            out.push('-');
            pending.clear();
        }
    };
    for c in name.chars() {
        if (' '..='~').contains(&c) {
            flush(&mut pending, &mut out);
            out.push(c);
            if c == '&' {
                out.push('-');
            }
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                pending.extend_from_slice(&unit.to_be_bytes());
            }
        }
    }
    flush(&mut pending, &mut out);
    out
}

/// `None` if this is not modified UTF-7.
fn decode(name: &str) -> Option<String> {
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some((before, shifted)) = rest.split_once('&') {
        out.push_str(before);
        let (code, after) = shifted.split_once('-')?;
        rest = after;
        if code.is_empty() {
            out.push('&');
            continue;
        }
        let bytes = BASE64.decode(code).ok()?;
        let (units, odd) = bytes.as_chunks::<2>();
        if units.is_empty() || !odd.is_empty() {
            return None;
        }
        for c in char::decode_utf16(units.iter().map(|u| u16::from_be_bytes(*u))) {
            out.push(c.ok()?);
        }
    }
    out.push_str(rest);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The examples from RFC 3501, and names real servers sent.
    #[test]
    fn known_names() {
        for (wire, shown) in [
            ("~peter/mail/&U,BTFw-/&ZeVnLIqe-", "~peter/mail/台北/日本語"),
            ("Entw&APw-rfe", "Entwürfe"),
            ("Gel&APY-schte Elemente", "Gelöschte Elemente"),
            ("&BB4EQgQ,BEAEMAQyBDsENQQ9BD0ESwQ1-", "Отправленные"),
            ("&2D3eAA-", "😀"),
            ("Q&-A", "Q&A"),
            ("plain", "plain"),
        ] {
            assert_eq!(display(wire), shown);
            assert_eq!(encode(shown), wire);
            assert_eq!(
                id_from_wire(shown.as_bytes(), true),
                wire,
                "the id does not depend on the connection"
            );
            assert_eq!(wire_from_id(wire, true), shown.as_bytes());
            assert_eq!(id_from_wire(wire.as_bytes(), false), wire);
            assert_eq!(wire_from_id(wire, false), wire.as_bytes());
        }
    }

    #[test]
    fn names_that_are_not_what_they_should_be_can_still_be_used() {
        // An ampersand nobody encoded, UTF-7 cut in the middle, half a character, plain UTF-8,
        // Latin 1.
        let names: [&[u8]; 8] = [
            b"R&D",
            b"&Jjo",
            b"&Jjo!",
            b"&2D0-",
            b"&AA-",
            "Entwürfe".as_bytes(),
            b"Entw\xfcrfe",
            b"\xff\x80",
        ];
        for name in names {
            let id = id_from_wire(name, false);
            assert_eq!(wire_from_id(&id, false), name, "{id}");
        }
        assert_eq!(display("R&D"), "R&D");
        assert_eq!(
            display(&id_from_wire(b"Entw\xfcrfe", false)),
            "Entw\u{fffd}rfe"
        );
        assert_eq!(display("Entwürfe"), "Entwürfe");
    }

    #[test]
    fn only_the_inbox_does_not_depend_on_case() {
        assert_eq!(id_from_wire(b"Inbox", false), "INBOX");
        assert_eq!(id_from_wire(b"Inbox/a", false), "Inbox/a");
        assert_eq!(id_from_wire(b"sent", false), "sent");
    }

    #[test]
    fn every_name_survives_the_way_there_and_back() {
        let chars: Vec<char> =
            "aZ &-+,/~\u{0}\u{1f}\u{7f}\u{80}äΩ語😀\u{f780}\u{f7ff}\u{f77f}\u{10ffff}"
                .chars()
                .collect();
        let mut seed = 3_usize;
        for _ in 0..5000 {
            let name: String = (0..6)
                .map(|_| {
                    seed = seed
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    chars[(seed >> 33) % chars.len()]
                })
                .collect();
            assert_eq!(decode(&encode(&name)).as_ref(), Some(&name));
            assert!(encode(&name).bytes().all(|b| (0x20..0x7f).contains(&b)));
            let id = id_from_wire(name.as_bytes(), true);
            assert_eq!(wire_from_id(&id, true), name.as_bytes());
        }
    }
}
