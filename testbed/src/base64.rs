//! Base64 in the variants that mail and OAuth use.

const STANDARD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_SAFE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn append(out: &mut Vec<u8>, data: &[u8], alphabet: &[u8; 64], pad: bool) {
    for c in data.chunks(3) {
        let n = u32::from(c[0]) << 16
            | u32::from(c.get(1).copied().unwrap_or(0)) << 8
            | u32::from(c.get(2).copied().unwrap_or(0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(alphabet[(n >> (18 - 6 * i) & 63) as usize]);
            } else if pad {
                out.push(b'=');
            }
        }
    }
}

/// With padding, on one line.
pub(crate) fn encode(data: &[u8]) -> String {
    let mut out = Vec::with_capacity(data.len().div_ceil(3) * 4);
    append(&mut out, data, STANDARD, true);
    out.into_iter().map(char::from).collect()
}

/// With padding, in CRLF-terminated lines of 76 characters as MIME requires.
pub(crate) fn append_lines(out: &mut Vec<u8>, data: &[u8]) {
    out.reserve(data.len().div_ceil(57) * 78);
    for line in data.chunks(57) {
        append(out, line, STANDARD, true);
        out.extend_from_slice(b"\r\n");
    }
}

/// The URL-safe alphabet without padding.
pub(crate) fn encode_url(data: &[u8]) -> String {
    let mut out = Vec::new();
    append(&mut out, data, URL_SAFE, false);
    out.into_iter().map(char::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test vectors of RFC 4648, and lines as `base64 -w76` writes them.
    #[test]
    fn encodes_like_everybody_else() {
        for (plain, encoded) in [
            ("", ""),
            ("f", "Zg=="),
            ("fo", "Zm8="),
            ("foo", "Zm9v"),
            ("foob", "Zm9vYg=="),
            ("fooba", "Zm9vYmE="),
        ] {
            assert_eq!(encode(plain.as_bytes()), encoded);
            assert_eq!(encode_url(plain.as_bytes()), encoded.trim_end_matches('='));
        }
        assert_eq!(encode(&[0xfb, 0xff]), "+/8=");
        assert_eq!(encode_url(&[0xfb, 0xff]), "-_8");
        let mut lines = Vec::new();
        append_lines(&mut lines, &[b'a'; 58]);
        let first = "YWFh".repeat(19);
        assert_eq!(
            String::from_utf8(lines).unwrap(),
            format!("{first}\r\nYQ==\r\n")
        );
    }
}
