//! `mailto:` links (RFC 6068).

use crate::headers::address;
use crate::headers::field::{clean_line, is_reordering};
use crate::html::urls::percent_decode as decode;
use pr_types::Address;

const MAX_URL: usize = 256 << 10;
const MAX_ADDRESSES: usize = 100;
const MAX_SUBJECT: usize = 1000;
const MAX_BODY: usize = 64 << 10;

/// What a `mailto:` link asks for. Everything else a link can contain is ignored: some programs
/// once attached files that a web page had named.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mailto {
    /// From the address itself and from every `to`.
    pub to: Vec<Address>,
    /// Recipients of a copy.
    pub cc: Vec<Address>,
    /// Hidden recipients. The composer has to show them: a page may have put them there.
    pub bcc: Vec<Address>,
    /// One line, without control characters.
    pub subject: String,
    /// Plain text with LF line ends.
    pub body: String,
}

/// Takes a link apart. `None` if it is no `mailto:` link.
pub fn parse_mailto(url: &str) -> Option<Mailto> {
    let url = url.trim();
    let rest = url
        .get(..7)
        .filter(|s| s.eq_ignore_ascii_case("mailto:"))
        .and_then(|_| url.get(7..))?;
    if rest.len() > MAX_URL {
        return None;
    }
    let mut out = Mailto::default();
    let rest = rest.split('#').next().unwrap_or_default();
    let (to, query) = rest.split_once('?').unwrap_or((rest, ""));
    add(&mut out.to, to);
    // A plus sign is a plus sign here. `amp;` comes from HTML that was escaped twice.
    for field in query
        .split('&')
        .map(|f| f.strip_prefix("amp;").unwrap_or(f))
        .take(1000)
    {
        let (name, value) = field.split_once('=').unwrap_or((field, ""));
        match decode(name).to_ascii_lowercase().as_str() {
            "to" => add(&mut out.to, value),
            "cc" => add(&mut out.cc, value),
            "bcc" => add(&mut out.bcc, value),
            "subject" if out.subject.is_empty() => {
                let subject = clean_line(&decode(value));
                crate::charset::truncate_str(&subject, MAX_SUBJECT).clone_into(&mut out.subject);
            }
            "body" => {
                if !out.body.is_empty() {
                    out.body.push('\n');
                }
                let text = decode(value).replace("\r\n", "\n").replace('\r', "\n");
                let fine =
                    |c: &char| (!c.is_control() || matches!(c, '\n' | '\t')) && !is_reordering(*c);
                out.body.extend(text.chars().filter(fine));
                let len = crate::charset::truncate_str(&out.body, MAX_BODY).len();
                out.body.truncate(len);
            }
            _ => {}
        }
    }
    Some(out)
}

/// Splits before decoding, so that an encoded comma stays part of an address.
fn add(list: &mut Vec<Address>, value: &str) {
    for one in value.split(',') {
        let found = address::parse(&clean_line(&decode(one)));
        let found = found.into_iter().filter(|a| a.email.contains('@'));
        for a in found.take(MAX_ADDRESSES - list.len().min(MAX_ADDRESSES)) {
            if !list.contains(&a) {
                list.push(a);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emails(list: &[Address]) -> Vec<&str> {
        list.iter().map(|a| a.email.as_str()).collect()
    }

    #[test]
    fn links() {
        let m = parse_mailto("MAILTO:ann@x.org,bob+tag%2Bz@x.org?cc=c@x.org&CC=d@x.org&amp;bcc=e@x.org&to=f@x.org&subject=Hello%20W%C3%B6rld+1&body=line%201%0D%0Aline%202&body=more").unwrap();
        assert_eq!(emails(&m.to), ["ann@x.org", "bob+tag+z@x.org", "f@x.org"]);
        assert_eq!(emails(&m.cc), ["c@x.org", "d@x.org"]);
        assert_eq!(emails(&m.bcc), ["e@x.org"]);
        assert_eq!(m.subject, "Hello W\u{f6}rld+1");
        assert_eq!(m.body, "line 1\nline 2\nmore");
        let named = parse_mailto("mailto:Doe%2C%20Ann%20%3Cann@x.org%3E").unwrap();
        assert_eq!(emails(&named.to), ["ann@x.org"]);
        assert_eq!(parse_mailto("mailto:").unwrap(), Mailto::default());
        assert_eq!(parse_mailto("https://x.org"), None);
        assert_eq!(parse_mailto("mailt\u{f6}:x"), None);
    }

    #[test]
    fn nothing_is_smuggled_in() {
        let m = parse_mailto("mailto:a@x.org%0D%0ABcc:evil@x.org?attach=/etc/passwd&attachment=x&from=boss@x.org&subject=a%0D%0ABcc:%20b%00&body=%1B[31mred%E2%80%AE").unwrap();
        assert!(m.cc.is_empty() && m.bcc.is_empty());
        assert!(m.to.iter().all(|a| !a.email.contains(['\r', '\n', ' '])));
        assert_eq!(m.subject, "a Bcc: b");
        assert_eq!(m.body, "[31mred");
        let many = format!("mailto:{}", "a@x.org,b@x.org,".repeat(10_000));
        assert_eq!(parse_mailto(&many).unwrap().to.len(), 2);
        let many: String = (0..1000).map(|i| format!("{i}@x.org,")).collect();
        assert_eq!(
            parse_mailto(&format!("mailto:{many}")).unwrap().to.len(),
            MAX_ADDRESSES
        );
    }
}
