//! Names of folders. IMAP writes them in modified UTF-7 (RFC 3501, 5.1.3), scripts in UTF-8.

use base64::{
    Engine as _, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};

const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::IMAP_MUTF7,
    GeneralPurposeConfig::new()
        .with_encode_padding(false)
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// The name for a script. `None` if there is no way to write it: names in no known encoding, and
/// what would not stay on a line.
pub(crate) fn name(remote_id: &str) -> Option<String> {
    let mut out = String::with_capacity(remote_id.len());
    let mut rest = remote_id;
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
    // `pr-imap` keeps bytes that are no text in the private part of Unicode.
    let is_strange = |c: char| c.is_control() || matches!(c, '\u{f780}'..='\u{f7ff}');
    (!out.is_empty() && !out.contains(is_strange)).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::name;

    #[test]
    fn known_names() {
        for (id, expected) in [
            ("INBOX", Some("INBOX")),
            ("Entw&APw-rfe", Some("Entwürfe")),
            (
                "~peter/mail/&U,BTFw-/&ZeVnLIqe-",
                Some("~peter/mail/台北/日本語"),
            ),
            ("Q&-A", Some("Q&A")),
            ("&2D3cBQ-", Some("🐅")),
            ("a \"b\" \\c", Some("a \"b\" \\c")),
            ("Q&A", None),
            ("&AAo-", None),
            ("caf\u{f7e9}", None),
            ("", None),
        ] {
            assert_eq!(name(id).as_deref(), expected, "{id:?}");
        }
    }
}
