//! Addresses, in a form in which two of them can be compared.

use pr_types::transfer::TransferDecoder;
use pr_types::{Error, Result, TransferEncoding};

/// `local@domain`: the local part without quotes and as it is, the domain in lower case and ASCII.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Mailbox {
    local: String,
    domain: String,
}

const MAX_LOCAL: usize = 128;
const MAX_DOMAIN: usize = 255;

fn is_atom(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'*+-/=?^_`{|}~".contains(c)
}

impl Mailbox {
    /// An address of the envelope.
    pub fn parse(address: &str) -> Result<Self> {
        let refused = || Error::invalid("The server does not accept one of the recipients");
        let (local, domain) = address.rsplit_once('@').ok_or_else(refused)?;
        let local = match local.strip_prefix('"').and_then(|l| l.strip_suffix('"')) {
            Some(quoted) => unquote(quoted).ok_or_else(refused)?,
            None if local.chars().all(|c| is_atom(c) || c == '.') => local.to_owned(),
            // It might be two addresses.
            None => return Err(refused()),
        };
        Self::new(local, domain).ok_or_else(refused)
    }

    fn new(local: String, domain: &str) -> Option<Self> {
        // Exchange takes no others: it has no way to pass them on.
        let sound = !local.is_empty()
            && local.len() <= MAX_LOCAL
            && local.chars().all(|c| c.is_ascii_graphic() || c == ' ');
        let domain = if domain.is_ascii() {
            domain.to_ascii_lowercase()
        } else {
            let may_be = domain
                .chars()
                .all(|c| c.is_alphanumeric() || c == '.' || c == '-' || !c.is_ascii());
            match url::Host::parse(domain).ok().filter(|_| may_be)? {
                url::Host::Domain(domain) => domain,
                _ => return None,
            }
        };
        let label = |label: &str| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        };
        let valid = domain.len() <= MAX_DOMAIN && domain.split('.').all(label);
        (sound && valid).then_some(Self { local, domain })
    }

    /// As it is written in a header.
    pub fn written(&self) -> String {
        let plain = self
            .local
            .split('.')
            .all(|atom| !atom.is_empty() && atom.chars().all(is_atom));
        if plain {
            return format!("{}@{}", self.local, self.domain);
        }
        let quoted = self.local.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{quoted}\"@{}", self.domain)
    }
}

/// The content of a quoted string. `None` if it has a quote or a backslash that means nothing.
fn unquote(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return None,
            '\\' => out.push(chars.next()?),
            _ => out.push(c),
        }
    }
    Some(out)
}

/// Somebody in `To` or `Cc`.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Named {
    pub mailbox: Mailbox,
    /// The name looks like it had an address in it. It is right as it is, but somebody may have
    /// chosen it in the hope that a program reads it in another way.
    pub is_odd: bool,
}

/// The addresses in the value of a `To` or `Cc` field.
///
/// `None` if there is anything in it that two programs might read in different ways: groups,
/// comments, routes, missing brackets, characters that are not ASCII. Whoever writes mail properly
/// does not use them, and to be sure who will get a message is worth more than to understand them.
pub(super) fn list(value: &str) -> Option<Vec<Named>> {
    let mut rest = Rest(value.trim_matches([' ', '\t']));
    let mut all = Vec::new();
    loop {
        all.push(rest.mailbox()?);
        rest.space();
        match rest.next() {
            None => return Some(all),
            Some(',') => {
                rest.space();
            }
            Some(_) => return None,
        }
    }
}

struct Rest<'a>(&'a str);

impl<'a> Rest<'a> {
    fn peek(&self) -> Option<char> {
        self.0.chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.0 = self.0.get(c.len_utf8()..)?;
        Some(c)
    }

    fn space(&mut self) -> bool {
        let before = self.0.len();
        self.0 = self.0.trim_start_matches([' ', '\t']);
        self.0.len() < before
    }

    /// Atoms with dots between them, or anything like it.
    fn atoms(&mut self) -> Option<&'a str> {
        let end = self
            .0
            .find(|c| !is_atom(c) && c != '.')
            .unwrap_or(self.0.len());
        let (atoms, rest) = self.0.split_at_checked(end)?;
        self.0 = rest;
        (!atoms.is_empty()).then_some(atoms)
    }

    /// The content of a quoted string that begins here.
    fn quoted(&mut self) -> Option<String> {
        let inside = self.0.strip_prefix('"')?;
        let mut escaped = false;
        let end = inside.char_indices().find_map(|(at, c)| {
            let ends = c == '"' && !escaped;
            escaped = c == '\\' && !escaped;
            ends.then_some(at)
        })?;
        let (text, rest) = inside.split_at_checked(end)?;
        self.0 = rest.strip_prefix('"')?;
        let sound = text
            .chars()
            .all(|c| c.is_ascii_graphic() || c == ' ' || c == '\t');
        unquote(text).filter(|_| sound)
    }

    fn word(&mut self) -> Option<String> {
        if self.peek() == Some('"') {
            self.quoted()
        } else {
            self.atoms().map(str::to_owned)
        }
    }

    /// `@domain`, directly after the local part.
    fn domain(&mut self, local: String) -> Option<Mailbox> {
        self.0 = self.0.strip_prefix('@')?;
        let domain = self.atoms()?;
        Mailbox::new(local, domain)
    }

    fn mailbox(&mut self) -> Option<Named> {
        let mut name = String::new();
        loop {
            if self.peek() == Some('<') {
                self.next();
                let local = self.word()?;
                let mailbox = self.domain(local)?;
                self.0 = self.0.strip_prefix('>')?;
                let is_odd =
                    !name.eq_ignore_ascii_case(&mailbox.written()) && may_hold_address(&name);
                return Some(Named { mailbox, is_odd });
            }
            let word = self.word()?;
            if self.peek() == Some('@') {
                // A bare address. What comes before it would be a name without brackets.
                let mailbox = self.domain(word).filter(|_| name.is_empty())?;
                return Some(Named {
                    mailbox,
                    is_odd: false,
                });
            }
            name.push_str(&word);
            if self.space() {
                name.push(' ');
            }
            name.truncate(name.trim_end().len());
        }
    }
}

/// Whether there is an `@` in a name, also where it can only be seen by those who decode encoded
/// words (RFC 2047).
fn may_hold_address(name: &str) -> bool {
    if name.contains('@') || name.contains("=40") {
        return true;
    }
    let mut rest = name;
    while let Some((_, word)) = rest.split_once("=?") {
        let mut fields = word.splitn(3, '?');
        let (Some(charset), Some(kind), Some(after)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return false;
        };
        let (text, after) = after.split_once("?=").unwrap_or((after, ""));
        // In these an `@` is the byte that it is in ASCII.
        let charset = charset.to_ascii_lowercase();
        let known = ["utf-8", "us-ascii", "iso-8859-", "windows-12", "koi8-"];
        let is_base64 = !kind.eq_ignore_ascii_case("q");
        if !known.iter().any(|known| charset.starts_with(known))
            || is_base64
                && TransferDecoder::decode(TransferEncoding::Base64, text.as_bytes())
                    .contains(&b'@')
        {
            return true;
        }
        rest = after;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(value: &str) -> Option<Vec<String>> {
        list(value).map(|all| all.iter().map(|named| named.mailbox.written()).collect())
    }

    #[test]
    fn reads_what_is_written_properly() {
        for (value, expected) in [
            ("a@x.org", vec!["a@x.org"]),
            ("<a@x.org>", vec!["a@x.org"]),
            (
                "Anna B. <Anna@X.org>, b@x.org",
                vec!["Anna@x.org", "b@x.org"],
            ),
            (
                "\"Doe, John \\\"J\\\" <j@evil.org>\" <john@x.org>,\t c@y.org ",
                vec!["john@x.org", "c@y.org"],
            ),
            (
                "=?utf-8?Q?M=C3=BCller=2C_Hans_=3Ce=40evil=2Eorg=3E?= <hans@x.org>",
                vec!["hans@x.org"],
            ),
            ("\"a b\"@x.org", vec!["\"a b\"@x.org"]),
            ("\"a..b\"@x.org", vec!["\"a..b\"@x.org"]),
            ("a..b@x.org", vec!["\"a..b\"@x.org"]),
            ("\"plain\"@x.org", vec!["plain@x.org"]),
        ] {
            assert_eq!(
                read(value).as_deref(),
                Some(
                    expected
                        .iter()
                        .map(|e| e.to_string())
                        .collect::<Vec<_>>()
                        .as_slice()
                ),
                "{value}"
            );
        }
    }

    #[test]
    fn does_not_guess() {
        for value in [
            "",
            ",",
            "a@x.org,",
            "a@x.org,,b@x.org",
            "a@x.org b@x.org",
            "a@x.org <b@x.org>",
            "Name a@x.org",
            "<a@x.org",
            "<a@x.org> b",
            "a@x.org (comment)",
            "undisclosed-recipients:;",
            "Group: a@x.org, b@x.org;",
            "a@x.org; b@x.org",
            "<@route.org:a@x.org>",
            "a @x.org",
            "a@ x.org",
            "a@b@x.org",
            "a@[127.0.0.1]",
            "a@x..org",
            "a@-x.org",
            "a@x.org.",
            "\"open <a@x.org>",
            "\"a\"b@x.org",
            "Jürgen <j@x.org>",
            "jürgen@x.org",
            "a\0@x.org",
            "\"a\0\"@x.org",
            "a@x.org\r\nBcc: b@x.org",
        ] {
            assert_eq!(read(value), None, "{value:?}");
        }
    }

    #[test]
    fn sees_addresses_in_names() {
        let is_odd = |name: &str| {
            let all = list(&format!("{name} <a@x.org>")).unwrap();
            all.first().unwrap().is_odd
        };
        for good in [
            "",
            "Anna",
            "\"Doe, John\"",
            "\"A@x.org\"",
            "=?utf-8?Q?M=C3=BCller=2C_Hans?=",
            "=?utf-8?B?w5xiZXI=?= =?ISO-8859-1?q?=FCber?=",
        ] {
            assert!(!is_odd(good), "{good}");
        }
        for odd in [
            "\"b@x.org\"",
            "\"b@evil.org,\"",
            "\"a@x.org b@x.org\"",
            "=?utf-8?Q?b=40evil.org=2C?=",
            "=?utf-8?B?YkBldmlsLm9yZyw=?=",
            "John =?utf-8?b?YkBldmlsLm9yZyw=?=",
            "=?utf-7?Q?b+AEA-evil.org?=",
            "=?utf-16be?B?AGIAQAB4?=",
        ] {
            assert!(is_odd(odd), "{odd}");
        }
    }

    #[test]
    fn compares_what_is_the_same() {
        let same = |a: &str, b: &str| Mailbox::parse(a).unwrap() == Mailbox::parse(b).unwrap();
        assert!(same("a@EXAMPLE.org", "a@example.ORG"));
        assert!(same("a@bücher.example", "a@xn--bcher-kva.example"));
        assert!(same("\"a.b\"@x.org", "a.b@x.org"));
        // Another server may tell these apart.
        assert!(!same("A@x.org", "a@x.org"));
        for bad in [
            "",
            "a",
            "@x.org",
            "a@",
            "jürgen@x.org",
            "a@x.org>",
            "a\r\nb@x.org",
            "a@x y.org",
            "a@%41.org",
            "a@1.2.3.4:25",
            "a b@x.org",
            "a@x.org, b@x.org",
        ] {
            assert!(Mailbox::parse(bad).is_err(), "{bad:?}");
        }
    }
}
