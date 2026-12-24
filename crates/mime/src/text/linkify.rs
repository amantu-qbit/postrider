//! Finding links in plain text.

use super::escape_into;
use url::Url;

const MAX_LINK: usize = 4096;

/// Appends one or more lines of text as HTML, with web and mail addresses made into links. Only
/// what is unmistakably an address becomes one; `main.rs` and `and/or` do not.
pub(crate) fn linkify(out: &mut String, text: &str) {
    let mut rest = text;
    // Both kinds of link contain one of these.
    if !text.contains(['@', ':']) && !contains_www(text) {
        escape_into(out, text);
        return;
    }
    while !rest.is_empty() {
        let end = rest.find(is_boundary).unwrap_or(rest.len());
        let (word, tail) = rest.split_at_checked(end).unwrap_or((rest, ""));
        match find_link(word) {
            Some((start, end, href)) => {
                escape_into(out, word.get(..start).unwrap_or_default());
                out.push_str("<a href=\"");
                escape_into(out, &href);
                out.push_str("\">");
                escape_into(out, word.get(start..end).unwrap_or_default());
                out.push_str("</a>");
                escape_into(out, word.get(end..).unwrap_or_default());
            }
            None => escape_into(out, word),
        }
        let gap = tail.find(|c| !is_boundary(c)).unwrap_or(tail.len());
        let (space, next) = tail.split_at_checked(gap).unwrap_or((tail, ""));
        escape_into(out, space);
        rest = next;
    }
}

/// Characters that cannot be part of a link in running text. The reordering marks are among them
/// so that a link cannot display as something else.
fn is_boundary(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || matches!(c, '<' | '>' | '"' | '\u{200e}' | '\u{200f}')
        || crate::headers::field::is_reordering(c)
}

fn contains_www(text: &str) -> bool {
    text.as_bytes()
        .windows(4)
        .any(|w| w.eq_ignore_ascii_case(b"www."))
}

/// The first link in a word: where it starts and ends, and its target.
fn find_link(word: &str) -> Option<(usize, usize, String)> {
    if word.len() > MAX_LINK {
        return None;
    }
    let lower = word.to_ascii_lowercase();
    let web = ["https://", "http://", "www."]
        .iter()
        .filter_map(|p| lower.find(p).map(|i| (i, *p)))
        .filter(|(i, _)| starts_word(word, *i))
        .min();
    if let Some((start, prefix)) = web {
        let end = start + trimmed_len(word.get(start..)?);
        let shown = word.get(start..end)?;
        let target = if prefix == "www." {
            format!("https://{shown}")
        } else {
            shown.to_owned()
        };
        if let Ok(url) = Url::parse(&target)
            && has_real_host(&url)
        {
            return Some((start, end, url.into()));
        }
        return None;
    }
    find_email(word, &lower)
}

fn starts_word(word: &str, at: usize) -> bool {
    let before = word.get(..at).and_then(|w| w.chars().next_back());
    before.is_none_or(|c| !c.is_alphanumeric())
}

fn has_real_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => {
            let d = d.trim_end_matches('.');
            d == "localhost"
                || d.split_once('.')
                    .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
        }
        Some(_) => true,
        None => false,
    }
}

/// Length without the punctuation that ends the sentence rather than the link. A closing bracket
/// is kept if the link opened it, as in Wikipedia URLs.
fn trimmed_len(link: &str) -> usize {
    let count = |c: char| link.matches(c).count();
    let mut surplus = [('(', ')'), ('[', ']'), ('{', '}')]
        .map(|(open, close)| (close, count(close).saturating_sub(count(open))));
    let mut end = link.len();
    for (i, c) in link.char_indices().rev() {
        let drop = match c {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' | '_' | '~' | '|' | '…' | '’' | '”'
            | '»' | '。' | '，' | '、' => true,
            _ => surplus
                .iter_mut()
                .find(|(close, n)| *close == c && *n > 0)
                .is_some_and(|(_, n)| {
                    *n -= 1;
                    true
                }),
        };
        if !drop {
            break;
        }
        end = i;
    }
    end
}

fn find_email(word: &str, lower: &str) -> Option<(usize, usize, String)> {
    let at = word.find('@')?;
    let local_char = |c: char| c.is_alphanumeric() || "!#$%&'*+-/=?^_`{|}~.".contains(c);
    let before = word.get(..at)?;
    let mut start = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| local_char(*c))
        .last()
        .map_or(at, |(i, _)| i);
    // Punctuation in front of an address is legal in one, but never meant to be.
    start += before.get(start..)?.find(char::is_alphanumeric)?;
    let local = before.get(start..)?;
    if local.is_empty() || local.len() > 64 || local.ends_with('.') || local.contains("..") {
        return None;
    }
    let after = word.get(at + 1..)?;
    let len = after
        .find(|c: char| !(c.is_alphanumeric() || c == '-' || c == '.'))
        .unwrap_or(after.len());
    let domain = after.get(..len)?.trim_end_matches(['.', '-']);
    let labels: Vec<&str> = domain.split('.').collect();
    let tld = labels.last()?;
    let valid = labels.len() >= 2
        && domain.len() <= 253
        && labels
            .iter()
            .all(|l| !l.is_empty() && !l.starts_with('-') && !l.ends_with('-'))
        && tld.chars().count() >= 2
        && !tld.chars().all(|c| c.is_ascii_digit());
    if !valid {
        return None;
    }
    let mut end = at + 1 + domain.len();
    // `mailto:a@example.org?subject=...` written out.
    if let Some(scheme) = lower.get(..start).and_then(|b| b.strip_suffix("mailto:")) {
        start = scheme.len();
        if word.get(end..)?.starts_with('?') {
            end = start + trimmed_len(word.get(start..)?);
        }
        let url = Url::parse(word.get(start..end)?).ok()?;
        return Some((start, end, url.into()));
    }
    let url = Url::parse(&format!(
        "mailto:{}",
        word.get(start..end)?.replace('%', "%25")
    ))
    .ok()?;
    // Characters with a meaning in a mailto URL would cut the address short.
    if url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    Some((start, end, url.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links(text: &str) -> String {
        let mut out = String::new();
        linkify(&mut out, text);
        out
    }

    /// Checks which part of the text is linked and where to.
    fn check(text: &str, shown: &str, href: &str) {
        let html = links(text);
        let want = format!(
            "<a href=\"{}\">{}</a>",
            super::super::escape(href),
            super::super::escape(shown)
        );
        assert!(html.contains(&want), "{text:?}: {html}");
    }

    #[test]
    fn web_addresses() {
        check(
            "see https://example.com/a?b=1&c=2.",
            "https://example.com/a?b=1&c=2",
            "https://example.com/a?b=1&c=2",
        );
        check(
            "(https://example.com/x)",
            "https://example.com/x",
            "https://example.com/x",
        );
        check(
            "https://en.wikipedia.org/wiki/Rust_(language).",
            "https://en.wikipedia.org/wiki/Rust_(language)",
            "https://en.wikipedia.org/wiki/Rust_(language)",
        );
        check(
            "<http://example.com>",
            "http://example.com",
            "http://example.com/",
        );
        check(
            "Visit WWW.Example.com!",
            "WWW.Example.com",
            "https://www.example.com/",
        );
        check(
            "https://münchen.de/ä",
            "https://münchen.de/ä",
            "https://xn--mnchen-3ya.de/%C3%A4",
        );
        check(
            "http://192.168.0.1/x",
            "http://192.168.0.1/x",
            "http://192.168.0.1/x",
        );
        check("link:https://a.org/", "https://a.org/", "https://a.org/");
        check(
            "https://a.org/@user,",
            "https://a.org/@user",
            "https://a.org/@user",
        );
    }

    #[test]
    fn mail_addresses() {
        check(
            "ask me@example.com.",
            "me@example.com",
            "mailto:me@example.com",
        );
        check(
            "\"me+tag@sub.example.co.uk\",",
            "me+tag@sub.example.co.uk",
            "mailto:me+tag@sub.example.co.uk",
        );
        check(
            "mailto:a@b.org?subject=hi",
            "mailto:a@b.org?subject=hi",
            "mailto:a@b.org?subject=hi",
        );
        check("(a@b.org)", "a@b.org", "mailto:a@b.org");
        check("100%@b.org", "100%@b.org", "mailto:100%25@b.org");
    }

    #[test]
    fn things_that_are_not_links() {
        for text in [
            "main.rs",
            "and/or",
            "a@b",
            "@user",
            "user@",
            "foo@bar..com",
            "10:30",
            "C:\\x",
            "https://",
            "http://nohost",
            "javascript:alert(1)",
            "xhttp://example.com",
            "a@1.2",
            "file:///etc/passwd",
            "www.",
            "awww.example.com",
            "std::fmt",
        ] {
            assert!(!links(text).contains("<a "), "{text}: {}", links(text));
        }
    }

    #[test]
    fn everything_else_is_escaped_and_kept() {
        let text = "a <b> & \"c\"  d\n\thttps://x.org/\"onclick=x <i>";
        let html = links(text);
        assert_eq!(
            html,
            "a &lt;b&gt; &amp; &quot;c&quot;  d\n\t<a href=\"https://x.org/\">https://x.org/</a>&quot;onclick=x &lt;i&gt;"
        );
        let words: String = html
            .replace("<a href=\"https://x.org/\">", "")
            .replace("</a>", "");
        assert_eq!(words, super::super::escape(text));
    }

    #[test]
    fn reordering_marks_end_a_link() {
        let html = links("https://good.example/\u{202e}moc.live");
        assert!(html.contains("\">https://good.example/</a>"), "{html}");
    }

    #[test]
    fn long_input_is_linear() {
        for word in ["a@", "((((", "https://", "www.", "@", "a@b.", "://"] {
            let took = crate::busy::busy(|| {
                links(&word.repeat(200_000));
                links(&format!("{word} ").repeat(200_000));
            });
            assert!(took.as_secs() < 5, "{word}: {took:?}");
        }
    }
}
