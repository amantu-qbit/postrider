//! Text for documents we write.

use super::is_allowed;
use std::fmt;

/// Displays text so that it can stand between tags or in an attribute.
///
/// What XML 1.0 cannot contain is left out. .NET, and with it Exchange, refuses a request with
/// such a character even when it is written as a reference.
pub(crate) struct Escaped<'a>(pub &'a str);

impl fmt::Display for Escaped<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut plain = 0;
        for (at, c) in self.0.char_indices() {
            let replacement = match c {
                '&' => "&amp;",
                '<' => "&lt;",
                '>' => "&gt;",
                '"' => "&quot;",
                '\'' => "&apos;",
                // A bare one arrives as a line feed.
                '\r' => "&#xD;",
                c if !is_allowed(c) => "",
                _ => continue,
            };
            f.write_str(self.0.get(plain..at).unwrap_or_default())?;
            f.write_str(replacement)?;
            plain = at + c.len_utf8();
        }
        f.write_str(self.0.get(plain..).unwrap_or_default())
    }
}

/// [`Escaped`], for the common case of a format string.
pub(crate) fn escape(text: &str) -> Escaped<'_> {
    Escaped(text)
}

#[cfg(test)]
mod tests {
    use super::super::{Scanner, Token};
    use super::*;

    #[test]
    fn everything_allowed_comes_back() {
        let text = "a<b>&amp; \"q\" 'r'\r\n\t]]>\u{1f600}\u{0}\u{b}\u{ffff}é";
        let mut scanner = Scanner::new();
        scanner.feed(format!("<a b=\"{0}\">{0}</a>", escape(text)).as_bytes());
        let expected = "a<b>&amp; \"q\" 'r'\r\n\t]]>\u{1f600}é";
        let Ok(Some(Token::Start(tag))) = scanner.next() else {
            panic!()
        };
        assert_eq!(tag.attribute("b").unwrap().as_deref(), Some(expected));
        let Ok(Some(Token::Text(found))) = scanner.next() else {
            panic!()
        };
        assert_eq!(found, expected);
    }
}
