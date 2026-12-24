//! Turning bytes into text when the declared charset is missing, wrong or a lie.

use mail_parser::Charset;
use memchr::memmem;
use std::borrow::Cow;

/// How far into an HTML document a charset declaration is looked for. The HTML standard says 1024
/// bytes; mail generators put more in front of it.
const META_SCAN: usize = 4096;

/// Decodes `bytes`. The order is: byte order mark, declared charset, `<meta>` for HTML, UTF-8 if
/// it is valid, windows-1252. A declaration that is evidently wrong is overruled. Line endings
/// become `\n`.
pub(crate) fn decode(bytes: &[u8], declared: Option<&str>, html: bool) -> String {
    normalize_newlines(decode_raw(bytes, declared, html))
}

fn decode_raw<'a>(bytes: &'a [u8], declared: Option<&str>, html: bool) -> Cow<'a, str> {
    if let Some(rest) = bytes.strip_prefix(b"\xef\xbb\xbf") {
        return Charset::Utf8.decode(rest);
    }
    if bytes.starts_with(b"\xff\xfe") || bytes.starts_with(b"\xfe\xff") {
        return Charset::Utf16.decode(bytes);
    }
    if let Some(text) = declared.and_then(|label| decode_shifted(bytes, label)) {
        return Cow::Owned(text);
    }
    if bytes.is_ascii() && !may_be_stateful(bytes, declared) {
        // Nothing to interpret, whatever the label says.
        return Charset::Utf8.decode(bytes);
    }

    let declared = declared.and_then(lookup);
    let meta = || meta_charset(bytes).filter(|_| html).and_then(lookup);
    let Some(charset) = declared.or_else(meta) else {
        return undeclared(bytes);
    };
    match charset {
        // "utf-8" on a message from a mailer that never converted the text.
        Charset::Utf8 if !is_utf8(bytes) => {
            let other = meta().filter(|c| *c != Charset::Utf8);
            other.unwrap_or(Charset::Windows1252).decode(bytes)
        }
        // Text in a Western single-byte charset is practically never valid UTF-8 by accident,
        // because every accented letter would have to be followed by a symbol from 0x80 to 0xBF.
        Charset::Windows1252 | Charset::Iso8859_15 if is_utf8(bytes) => Charset::Utf8.decode(bytes),
        Charset::Gbk
        | Charset::Gb18030
        | Charset::Big5
        | Charset::EucKr
        | Charset::EucJp
        | Charset::ShiftJis
        | Charset::Iso2022Jp
            if is_east_asian_utf8(bytes) =>
        {
            Charset::Utf8.decode(bytes)
        }
        // Does not know 8-bit characters at all.
        Charset::Utf7 if !bytes.is_ascii() => undeclared(bytes),
        _ => charset.decode(bytes),
    }
}

/// Decodes a header value with raw 8-bit bytes in it. `fallback` is the charset of the message
/// body, which is what mailers that do this usually wrote the header in, too.
pub(crate) fn decode_header<'a>(bytes: &'a [u8], fallback: Option<&str>) -> Cow<'a, str> {
    if is_utf8(bytes) {
        return Charset::Utf8.decode(bytes);
    }
    let charset = match fallback.and_then(lookup) {
        Some(c) if c != Charset::Utf8 => c,
        _ => Charset::Windows1252,
    };
    match escape_in_words(bytes) {
        Cow::Borrowed(b) => charset.decode(b),
        Cow::Owned(b) => Cow::Owned(charset.decode(&b).into_owned()),
    }
}

/// Raw bytes in an encoded word such as `=?iso-8859-1?Q?Gr\xfc\xdfe?=` are in its charset, whatever
/// that of the text around it is.
fn escape_in_words(bytes: &[u8]) -> Cow<'_, [u8]> {
    let mut rest = bytes;
    let mut out = Vec::new();
    while let Some((before, word)) =
        memmem::find(rest, b"=?").and_then(|i| rest.split_at_checked(i + 2))
    {
        out.extend_from_slice(before);
        rest = word;
        let mut parts = word.splitn(3, |b| *b == b'?');
        let (Some(_), Some(b"q" | b"Q"), Some(text)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let Some(end) = memmem::find(text, b"?=") else {
            break;
        };
        let start = word.len() - text.len();
        let (head, tail) = word.split_at_checked(start).unwrap_or_default();
        let (text, tail) = tail.split_at_checked(end).unwrap_or_default();
        out.extend_from_slice(head);
        for b in text {
            if b.is_ascii() {
                out.push(*b);
            } else {
                out.extend_from_slice(format!("={b:02X}").as_bytes());
            }
        }
        rest = tail;
    }
    if out.is_empty() {
        return Cow::Borrowed(bytes);
    }
    out.extend_from_slice(rest);
    Cow::Owned(out)
}

fn undeclared(bytes: &[u8]) -> Cow<'_, str> {
    if is_utf8(bytes) {
        Charset::Utf8.decode(bytes)
    } else {
        Charset::Windows1252.decode(bytes)
    }
}

/// ISO-2022-KR and HZ, which browsers refuse to decode. Both are an 8-bit charset with the high
/// bit removed and marks around the affected text. Old Korean and Chinese mail uses them.
fn decode_shifted(bytes: &[u8], label: &str) -> Option<String> {
    let label = label.trim().trim_matches(['"', '\'']);
    let hz = label.eq_ignore_ascii_case("hz-gb-2312");
    if !hz && !label.eq_ignore_ascii_case("iso-2022-kr") {
        return None;
    }
    let mut eight_bit = Vec::with_capacity(bytes.len());
    let mut shifted = false;
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        let rest = bytes.get(i..).unwrap_or_default();
        i += 1;
        match b {
            b'~' if hz && rest.starts_with(b"~{") => (shifted, i) = (true, i + 1),
            b'~' if hz && rest.starts_with(b"~}") => (shifted, i) = (false, i + 1),
            b'~' if hz && !shifted && rest.starts_with(b"~~") => {
                eight_bit.push(b'~');
                i += 1;
            }
            0x0e if !hz => shifted = true,
            0x0f if !hz => shifted = false,
            0x1b if !hz && rest.starts_with(b"\x1b$)C") => i += 3,
            // Both charsets fall back to ASCII at the end of a line.
            b'\n' => {
                shifted = false;
                eight_bit.push(b);
            }
            0x21..=0x7e if shifted => eight_bit.push(b | 0x80),
            _ => eight_bit.push(b),
        }
    }
    let charset = if hz { Charset::Gbk } else { Charset::EucKr };
    Some(charset.decode(&eight_bit).into_owned())
}

/// Charsets that write other scripts with ASCII bytes and escape sequences.
fn may_be_stateful(bytes: &[u8], declared: Option<&str>) -> bool {
    if bytes.contains(&0x1b) {
        return true;
    }
    let charset = declared.and_then(lookup);
    matches!(
        charset,
        Some(Charset::Utf7 | Charset::Utf16 | Charset::Utf16Le | Charset::Utf16Be)
    )
}

/// The charset for a label as found in the wild. `None` if unknown, and for `us-ascii`: whoever
/// writes that on 8-bit text did not know the charset.
fn lookup(label: &str) -> Option<Charset> {
    let label = label.trim().trim_matches(['"', '\'', ' ']);
    let ascii = [
        "us-ascii",
        "ascii",
        "ansi_x3.4-1968",
        "unknown-8bit",
        "x-unknown",
        "8bit",
    ];
    if label.is_empty() || ascii.iter().any(|a| label.eq_ignore_ascii_case(a)) {
        return None;
    }
    // Shift_JIS as labelled by Windows, and Korean by old Outlook versions.
    let label = match label.to_ascii_lowercase().as_str() {
        "cp932" | "ms932" | "windows-932" | "x-ms-cp932" => "shift_jis",
        "cp936" | "ms936" | "windows-936" => "gbk",
        "cp949" | "ms949" | "windows-949" => "euc-kr",
        "cp950" | "windows-950" => "big5",
        "utf8" | "unicode" | "utf-8-sig" => "utf-8",
        _ => label,
    };
    // `Replacement` decodes to nothing but a question mark.
    Charset::from_label(label.as_bytes()).filter(|c| *c != Charset::Replacement)
}

/// Whether this is UTF-8: valid, or damaged only in a few places such as a cut-off last character.
fn is_utf8(bytes: &[u8]) -> bool {
    if std::str::from_utf8(bytes).is_ok() {
        return true;
    }
    let mut good = 0usize;
    let mut bad = 0usize;
    for chunk in bytes.utf8_chunks() {
        // Counting continuation bytes is enough: they are proportional to non-ASCII characters.
        good += chunk.valid().bytes().filter(|b| b & 0xC0 == 0x80).count();
        let invalid = chunk.invalid();
        if !invalid.is_empty() {
            bad += 1;
        }
    }
    match good {
        // One broken character at the very end is a cut, not a different charset.
        0 => bad == 1 && cut_at_end(bytes),
        _ => bad <= good / 8 + 1,
    }
}

/// Whether this is UTF-8 with Chinese, Japanese or Korean characters, apart from a cut at the end.
/// One Chinese word in 100 000 looks like that by accident in GBK or Big5, and longer texts never.
fn is_east_asian_utf8(bytes: &[u8]) -> bool {
    std::str::from_utf8(bytes).map_or_else(|e| e.error_len().is_none(), |_| true)
        && bytes.iter().any(|b| matches!(b, 0xe3..=0xed))
        && !bytes.iter().any(|b| *b > 0xf0)
}

fn cut_at_end(bytes: &[u8]) -> bool {
    match std::str::from_utf8(bytes) {
        Ok(_) => true,
        // `error_len` is `None` exactly when more input could have completed the character. A
        // lone lead byte is not evidence: "caf\xE9" in windows-1252 looks the same.
        Err(e) => e.error_len().is_none() && bytes.len().saturating_sub(e.valid_up_to()) > 1,
    }
}

/// The charset named in `<meta charset>` or `<meta http-equiv="Content-Type">`.
fn meta_charset(bytes: &[u8]) -> Option<&str> {
    let head = bytes.get(..META_SCAN).unwrap_or(bytes);
    let mut rest = head;
    while let Some(at) = find_ignore_case(rest, b"<meta") {
        rest = rest.get(at + 5..)?;
        let end = memchr::memchr(b'>', rest).unwrap_or(rest.len());
        let tag = rest.get(..end)?;
        if let Some(at) = find_ignore_case(tag, b"charset") {
            let value = tag.get(at + 7..)?.trim_ascii_start();
            if let Some(value) = value.strip_prefix(b"=") {
                let value = value.trim_ascii_start();
                let value = value
                    .strip_prefix(b"\"")
                    .or(value.strip_prefix(b"'"))
                    .unwrap_or(value);
                let len = value
                    .iter()
                    .position(|b| !(b.is_ascii_alphanumeric() || b"-_:.".contains(b)))
                    .unwrap_or(value.len());
                let label = std::str::from_utf8(value.get(..len)?).ok()?;
                // It was readable as ASCII, so it cannot really be UTF-16.
                let utf16 = label
                    .get(..6)
                    .is_some_and(|p| p.eq_ignore_ascii_case("utf-16"));
                return Some(if utf16 { "utf-8" } else { label });
            }
        }
    }
    None
}

pub(crate) fn find_ignore_case(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
}

pub(crate) fn normalize_newlines(text: Cow<'_, str>) -> String {
    if !text.contains('\r') {
        return text.into_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = &*text;
    while let Some((before, after)) = rest.split_once('\r') {
        out.push_str(before);
        out.push('\n');
        rest = after.strip_prefix('\n').unwrap_or(after);
    }
    out.push_str(rest);
    out
}

/// Cuts at most `max` bytes off the front of `text`, on a character boundary.
pub(crate) fn truncate_str(text: &str, max: usize) -> &str {
    text.get(..text.floor_char_boundary(max)).unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declared_charset_is_used() {
        assert_eq!(
            decode(b"\xcf\xf0\xe8\xe2\xe5\xf2", Some("windows-1251"), false),
            "Привет"
        );
        assert_eq!(
            decode(b"\x1b$BF|K\\\x1b(B", Some("ISO-2022-JP"), false),
            "日本"
        );
        assert_eq!(
            decode(b"\xc4\xe3\xba\xc3", Some("\"GB2312\""), false),
            "你好"
        );
        assert_eq!(decode(b"+AOk-", Some("utf-7"), false), "é");
        assert_eq!(decode(b"\x93\xfa\x96\x7b", Some("cp932"), false), "日本");
    }

    #[test]
    fn wrong_declarations_are_overruled() {
        // Latin-1 text labelled UTF-8.
        assert_eq!(decode(b"d\xe9j\xe0 vu", Some("utf-8"), false), "déjà vu");
        assert_eq!(decode(b"caf\xe9", Some("utf-8"), false), "café");
        // UTF-8 text labelled Latin-1 or ASCII.
        assert_eq!(
            decode("déjà vu".as_bytes(), Some("iso-8859-1"), false),
            "déjà vu"
        );
        assert_eq!(
            decode("déjà vu".as_bytes(), Some("us-ascii"), false),
            "déjà vu"
        );
        // A Cyrillic single-byte charset is believed, even if the bytes happen to be valid UTF-8.
        assert_eq!(decode(b"\xd0\x9f", Some("windows-1251"), false), "Рџ");
    }

    #[test]
    fn without_declaration_utf8_is_preferred_to_windows_1252() {
        assert_eq!(decode("naïve €".as_bytes(), None, false), "naïve €");
        assert_eq!(
            decode(b"\x93quoted\x94 \x80 5", None, false),
            "“quoted” € 5"
        );
        assert_eq!(decode(b"x\xe9y", Some("x-made-up"), false), "xéy");
    }

    #[test]
    fn a_cut_character_at_the_end_does_not_change_the_charset() {
        let text = "Grüße, 日本語".as_bytes();
        let cut = &text[..text.len() - 1];
        assert_eq!(decode(cut, Some("utf-8"), false), "Grüße, 日本\u{fffd}");
        assert_eq!(
            decode(&"abc 日".as_bytes()[..6], None, false),
            "abc \u{fffd}"
        );
    }

    #[test]
    fn html_declares_its_own_charset() {
        let html = b"<html><head><META http-equiv=Content-Type content='text/html; charset=koi8-r'></head>\xf0\xd2";
        assert!(decode(html, None, true).ends_with("Пр"));
        assert!(decode(html, Some("us-ascii"), true).ends_with("Пр"));
        let html = b"<meta charset = \"iso-8859-2\"><p>\xb1";
        assert!(decode(html, None, true).ends_with('ą'));
        // Plain text that talks about HTML is not HTML.
        assert!(decode(html, None, false).ends_with('±'));
        // The header wins over the document.
        assert!(decode(html, Some("windows-1251"), true).ends_with('±'));
    }

    #[test]
    fn seven_bit_charsets_that_browsers_refuse() {
        assert_eq!(
            decode(b"\x1b$)C\x0eGQ1[\x0f ok", Some("ISO-2022-KR"), false),
            "한글 ok"
        );
        assert_eq!(
            decode(b"~{<:Ky2;S{~} ~~ ok", Some("hz-gb-2312"), false),
            "己所不欲 ~ ok"
        );
        assert_eq!(decode(b"~{<", Some("hz-gb-2312"), false).chars().count(), 1);
    }

    #[test]
    fn byte_order_marks_win_and_disappear() {
        assert_eq!(decode(b"\xef\xbb\xbfhi", Some("iso-8859-1"), false), "hi");
        assert_eq!(decode(b"\xff\xfeh\0i\0", Some("utf-8"), false), "hi");
        assert_eq!(decode(b"h\0i\0", Some("utf-16le"), false), "hi");
    }

    #[test]
    fn line_endings_become_newlines() {
        assert_eq!(decode(b"a\r\nb\rc\n\r\nd", None, false), "a\nb\nc\n\nd");
    }

    #[test]
    fn east_asian_labels_on_utf8() {
        let chinese = "你好！我公司可开各类增值税发票。";
        for label in ["GB2312", "gbk", "gb18030", "big5"] {
            assert_eq!(decode(chinese.as_bytes(), Some(label), false), chinese);
        }
        let japanese = "人権の無視";
        for label in ["shift_jis", "euc-jp", "iso-2022-jp"] {
            assert_eq!(decode(japanese.as_bytes(), Some(label), false), japanese);
        }
        assert_eq!(
            decode("안녕하세요".as_bytes(), Some("euc-kr"), false),
            "안녕하세요"
        );
        // Fetched in part.
        let cut = &chinese.as_bytes()[..chinese.len() - 1];
        assert!(decode(cut, Some("gbk"), false).starts_with("你好！"));
        // "你好" in GBK, and words that are also valid UTF-8, though not of this kind.
        assert_eq!(decode(b"\xc4\xe3\xba\xc3", Some("gb2312"), false), "你好");
        assert_eq!(decode(b"\xd6\xb8\xca\xbe", Some("gb2312"), false), "指示");
    }

    #[test]
    fn utf7_has_no_8_bit_characters() {
        assert_eq!(decode(b"Hi +AOQ-", Some("utf-7"), false), "Hi ä");
        assert_eq!(decode(b"Fr\xf6sche", Some("utf-7"), false), "Frösche");
        assert_eq!(
            decode("Frösche".as_bytes(), Some("utf-7"), false),
            "Frösche"
        );
    }

    #[test]
    fn headers_fall_back_to_the_charset_of_the_body() {
        assert_eq!(
            decode_header(b"\xf0\xd2\xc9\xd7\xc5\xd4", Some("koi8-r")),
            "Привет"
        );
        assert_eq!(decode_header(b"J\xf6rg", Some("utf-8")), "Jörg");
        assert_eq!(decode_header(b"J\xf6rg", None), "Jörg");
        assert_eq!(decode_header("Jörg".as_bytes(), Some("koi8-r")), "Jörg");
    }
}
