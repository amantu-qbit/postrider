//! `Content-Type` and `Content-Disposition` values.

use crate::charset;
use crate::headers::field::{clean_line, decode_words};
use mail_parser::HeaderForm;
use std::borrow::Cow;

/// Parameters beyond this number are ignored.
const MAX_PARAMS: usize = 50;

/// A `Content-Type`, or a `Content-Disposition` with only the type in `mime`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ContentType {
    /// Lower-case `type/subtype`.
    pub mime: String,
    params: Vec<(String, String)>,
}

impl ContentType {
    /// `None` if there is no usable type. `fallback` is the charset for raw 8-bit text.
    pub(crate) fn parse(value: &[u8], fallback: Option<&str>) -> Option<Self> {
        let value = charset::decode_header(value, fallback);
        let value = keep_backslashes(&value);
        let value = resolve_words(&value);
        let mut parsed = Self::parse_str(&value)?;
        // `text/plain charset=utf-8`: the semicolon is missing and everything ends up in the
        // subtype.
        if let Some(i) = parsed.mime.find(|c: char| c.is_whitespace() || c == ';') {
            let (mime, _) = parsed.mime.split_at_checked(i)?;
            let mime = mime.to_owned();
            let lower = value.to_ascii_lowercase();
            let rest = lower
                .find(&mime)
                .and_then(|at| value.get(at + mime.len()..));
            if let Some(more) = rest.and_then(|r| Self::parse_str(&format!("x/x;{r}"))) {
                parsed.params.extend(more.params);
            }
            parsed.mime = mime;
        }
        Some(parsed)
    }

    fn parse_str(value: &str) -> Option<Self> {
        let parsed = HeaderForm::ContentType.parse(value.as_bytes());
        let value = parsed.value();
        let ct = value.as_content_type()?;
        let mut mime = ct.ctype().trim().to_ascii_lowercase();
        if let Some(sub) = ct.subtype() {
            mime.push('/');
            mime.push_str(&sub.trim().to_ascii_lowercase());
        }
        let params = ct
            .attributes()
            .take(MAX_PARAMS)
            .map(|(k, v)| (k.to_ascii_lowercase(), v.to_owned()))
            .collect();
        (!mime.is_empty()).then_some(Self { mime, params })
    }

    /// The first parameter with this lower-case name.
    pub(crate) fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// A parameter that names a file.
    pub(crate) fn file_name(&self, param: &str) -> Option<String> {
        let name = clean_line(self.param(param)?);
        (!name.is_empty()).then_some(name)
    }
}

/// Windows programs write paths as they are, `"C:\Scans\1.pdf"`. Only quotes and backslashes are
/// ever escaped by those that know how to.
fn keep_backslashes(value: &str) -> Cow<'_, str> {
    if !value.contains('\\') {
        return Cow::Borrowed(value);
    }
    let mut out = String::with_capacity(value.len() + 8);
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '\\' {
            let next = chars.next();
            if !matches!(next, Some('\\' | '"')) {
                out.push('\\');
            }
            out.extend(next);
        }
    }
    Cow::Owned(out)
}

/// Decodes RFC 2047 encoded words, which do not belong here and are common nevertheless. Long names
/// are spread over several words on several lines, and only all of them together make sense: the
/// space between them does not count, and one character can begin in one and end in the next.
fn resolve_words(value: &str) -> Cow<'_, str> {
    if !value.contains("=?") {
        return Cow::Borrowed(value);
    }
    let mut out = String::with_capacity(value.len());
    let mut quoted = false;
    let mut rest = value;
    let mut may_end = true;
    while let Some(c) = rest.chars().next() {
        if may_end && rest.starts_with("=?") {
            // Without another end in the whole text there is no point in searching it again.
            may_end = rest.get(2..).is_some_and(|r| r.contains("?="));
            if let Some((words, after)) = rest.split_at_checked(words_len(rest))
                && !words.is_empty()
            {
                if !quoted {
                    out.push('"');
                }
                for c in decode_words(words).chars() {
                    if matches!(c, '"' | '\\') {
                        out.push('\\');
                    }
                    out.push(c);
                }
                if !quoted {
                    out.push('"');
                }
                rest = after;
                continue;
            }
        }
        out.push(c);
        rest = rest.get(c.len_utf8()..).unwrap_or_default();
        match c {
            '"' => quoted = !quoted,
            '\\' if quoted => {
                if let Some(c) = rest.chars().next() {
                    out.push(c);
                    rest = rest.get(c.len_utf8()..).unwrap_or_default();
                }
            }
            _ => {}
        }
    }
    Cow::Owned(out)
}

/// Length of the encoded words at the start of the text, with nothing but space between them.
fn words_len(text: &str) -> usize {
    let mut len = 0;
    let mut rest = text;
    while let Some(word) = rest.strip_prefix("=?") {
        let mut parts = word.splitn(3, '?');
        let (Some(charset), Some("b" | "B" | "q" | "Q"), Some(content)) =
            (parts.next(), parts.next(), parts.next())
        else {
            break;
        };
        let Some(end) = content.find("?=") else { break };
        if charset.is_empty() || content.get(..end).is_none_or(|c| c.contains('"')) {
            break;
        }
        let after = content.get(end + 2..).unwrap_or_default();
        len = text.len() - after.len();
        rest = after.trim_start_matches([' ', '\t', '\r', '\n']);
    }
    len
}

/// Whether this can be a MIME type: a type and a subtype made of token characters.
pub(crate) fn is_mime_type(mime: &str) -> bool {
    let token = |s: &str| {
        !s.is_empty()
            && s.len() <= 127
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$&-^_.+%'*`{|}~".contains(&b))
    };
    mime.split_once('/')
        .is_some_and(|(t, s)| token(t) && token(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(value: &str) -> ContentType {
        ContentType::parse(value.as_bytes(), None).unwrap()
    }

    #[test]
    fn parameters_in_every_encoding() {
        for value in [
            "application/pdf; name=\"café.pdf\"",
            "application/pdf; name*=utf-8''caf%C3%A9.pdf",
            "application/pdf; name*0*=utf-8''caf%C3; name*1*=%A9.pdf",
            "application/pdf; name=\"=?utf-8?Q?caf=C3=A9.pdf?=\"",
            "application/pdf; name==?iso-8859-1?Q?caf=E9.pdf?=",
            "APPLICATION/PDF;\r\n\tNAME=café.pdf",
        ] {
            let ct = parse(value);
            assert_eq!(ct.mime, "application/pdf", "{value}");
            assert_eq!(ct.file_name("name").as_deref(), Some("café.pdf"), "{value}");
        }
        let ct = ContentType::parse(b"image/png; name=\"caf\xe9.png\"", None).unwrap();
        assert_eq!(ct.file_name("name").as_deref(), Some("café.png"));
    }

    #[test]
    fn names_in_several_words() {
        let name = |value: &str| parse(value).file_name("name").unwrap();
        for value in [
            // From a real message: the gap was taken for a space in the middle of a word.
            "a/b; name=\"=?UTF-8?Q?p=C3=B3=C5=82noc?=\r\n        =?UTF-8?Q?_sygn?=\r\n =?UTF-8?Q?=2E_=C5=9B=C4=87=2Epdf?=\"",
            "a/b; name==?UTF-8?Q?p=C3=B3=C5=82noc?=\r\n =?UTF-8?Q?_sygn=2E_=C5=9B=C4=87=2Epdf?=",
            // Cut in the middle of a character.
            "a/b; name=\"=?utf-8?B?cMM=?= =?utf-8?B?s8WCbm9jIHN5Z24uIMWbxIcucGRm?=\"; name=\"\"",
            "a/b; name=\"=?UTF-8?Q?p=C3?= =?UTF-8?Q?=B3=C5?= =?UTF-8?Q?=82noc_sygn=2E_=C5=9B=C4=87=2Epdf?=\"; x=y",
        ] {
            assert_eq!(name(value), "północ sygn. ść.pdf", "{value}");
        }
        assert_eq!(name("a/b; name=\"a =?utf-8?Q?b?= c\""), "a b c");
        assert_eq!(
            name("a/b; name=\"=?utf-8?Q?only two words?=\""),
            "only two words"
        );
        // A name says nothing about anything else.
        let ct =
            parse("a/b; name=\"=?utf-8?Q?x=22=3B_charset=3Dutf-7=3B_y=3D=22=5C?=\"; charset=utf-8");
        assert_eq!(
            ct.file_name("name").as_deref(),
            Some("x\"; charset=utf-7; y=\"\\")
        );
        assert_eq!(ct.param("charset"), Some("utf-8"));
        let ct = parse("a/b; name==?utf-8?Q?x=3B_charset=3Dutf-7?=; charset=utf-8");
        assert_eq!(ct.param("charset"), Some("utf-8"));
    }

    #[test]
    fn unfinished_words_cost_linear_time() {
        for word in [
            "=?u?q?x",
            "=?u?q?x?=",
            "=?",
            "=?u?q?=",
            "\"=?u?q?\"?=",
            "=?u?q?x?= \"",
        ] {
            let value = format!("a/b; name=\"{}\"", word.repeat(200_000));
            let took = crate::busy::busy(|| drop(ContentType::parse(value.as_bytes(), None)));
            assert!(took.as_secs() < 3, "{word}: {took:?}");
        }
    }

    #[test]
    fn missing_semicolon() {
        let ct = parse("Text/HTML charset=\"UTF-8\"; format=flowed");
        assert_eq!(ct.mime, "text/html");
        assert_eq!(ct.param("charset"), Some("UTF-8"));
        assert_eq!(ct.param("format"), Some("flowed"));
    }

    #[test]
    fn first_of_duplicate_parameters_wins() {
        assert_eq!(
            parse("text/plain; charset=a; charset=b").param("charset"),
            Some("a")
        );
    }

    #[test]
    fn file_names_cannot_hide_their_type() {
        let ct = parse("application/x; name=\"invoice\u{202e}fdp.exe\"");
        assert_eq!(ct.file_name("name").as_deref(), Some("invoicefdp.exe"));
    }

    #[test]
    fn paths_and_escapes() {
        for (value, name) in [
            (r#"x/y; name="C:\Scans\a.pdf""#, r"C:\Scans\a.pdf"),
            (r#"x/y; name="C:\\Scans\\a.pdf""#, r"C:\Scans\a.pdf"),
            (r#"x/y; name="a \"b\".pdf""#, r#"a "b".pdf"#),
        ] {
            assert_eq!(
                parse(value).file_name("name").as_deref(),
                Some(name),
                "{value}"
            );
        }
    }

    #[test]
    fn unusable_values() {
        assert_eq!(ContentType::parse(b"", None), None);
        assert_eq!(ContentType::parse(b"/plain", None), None);
        assert!(is_mime_type("application/vnd.ms-excel"));
        assert!(!is_mime_type("text"));
        assert!(!is_mime_type("text/ht ml"));
    }
}
