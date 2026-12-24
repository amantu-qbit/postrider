//! Address lists and message ids, as written by mailers that never read the standard.
//!
//! The parser is strict about one thing: what is in quotes or encoded is never an address, only a
//! name. The mail server judged the address as it was sent, so showing a decoded one would let
//! `=?utf-8?Q?boss=40bank.com=00?=@evil.example` pass for somebody else.

use super::field::{clean_line, decode_words, is_reordering};
use crate::charset::truncate_str;
use pr_types::Address;
use std::ops::Range;

/// More than anyone writes to by hand; mailing lists use groups or Bcc.
pub(super) const MAX_ADDRESSES: usize = 10_000;
const MAX_IDS: usize = 1000;
const MAX_ID_LEN: usize = 998;
const MAX_NAME: usize = 1000;
/// Text of an encoded word. The standard allows 75 characters in all, and nobody cares.
const MAX_WORD: usize = 1000;

/// Parses an unfolded address list. Groups are flattened. Entries without an `@` are kept, because
/// local delivery really uses `To: root`; an entry that is only a name has an empty address.
pub(crate) fn parse(value: &str) -> Vec<Address> {
    let mut p = Parser {
        rest: value,
        ahead: Ahead {
            behind_angle: value.rsplit('>').next().map_or(0, str::len),
            ..Ahead::default()
        },
        ..Parser::default()
    };
    p.run();
    p.out
}

/// What is known about the rest of the value. Remembered, so that one full of opening quotes is not
/// scanned to the end once for each of them.
#[derive(Default)]
struct Ahead {
    /// Nothing closes a quote.
    no_quote: bool,
    /// Nothing closes a comment.
    no_paren: bool,
    /// Length of what follows the last `>`.
    behind_angle: usize,
}

/// What stands between two commas.
#[derive(Default)]
struct Entry {
    /// All words without their quotes, for use as a display name. Encoded ones are untouched.
    name: String,
    /// The last word as it was sent, and where it starts in `name`.
    word: String,
    start: usize,
    /// That word has an `@`, neither in quotes nor encoded. Only this makes it an address.
    at: bool,
    /// The words that are addresses, and where they are in `name`.
    emails: Vec<(String, Range<usize>)>,
    /// Something was in quotes or encoded.
    dressed: bool,
    comment: String,
    /// What stood in `<...>`.
    angle: Option<String>,
}

impl Entry {
    fn push(&mut self, c: char) {
        self.word.push(c);
        self.name.push(c);
    }

    /// Ends a word.
    fn gap(&mut self) {
        if self.at {
            let email = std::mem::take(&mut self.word);
            self.emails.push((email, self.start..self.name.len()));
        }
        self.word.clear();
        self.at = false;
        if !self.name.is_empty() && !self.name.ends_with(' ') {
            self.name.push(' ');
        }
        self.start = self.name.len();
    }

    fn has_address(&self) -> bool {
        self.at || !self.emails.is_empty()
    }
}

#[derive(Default)]
struct Parser<'a> {
    rest: &'a str,
    ahead: Ahead,
    entry: Entry,
    in_group: bool,
    /// Entries that were only words, and whether each can be a local user. An unquoted
    /// `Doe, John <john@example.org>` arrives as two entries, and the first belongs to the name of
    /// the second.
    orphans: Vec<(String, bool)>,
    out: Vec<Address>,
}

impl Parser<'_> {
    fn run(&mut self) {
        while let Some(c) = self.rest.chars().next() {
            if self.out.len() + self.orphans.len() + self.entry.emails.len() >= MAX_ADDRESSES {
                break;
            }
            let after = self.rest.get(c.len_utf8()..).unwrap_or_default();
            let entry = &mut self.entry;
            match c {
                '"' => {
                    if let Some((text, rest)) = quoted(after, &mut self.ahead) {
                        entry.word.push('"');
                        entry.word.push_str(text);
                        entry.word.push('"');
                        entry.name.push_str(&unescape(text));
                        entry.dressed = true;
                        self.rest = rest;
                        continue;
                    }
                }
                '(' => {
                    if let Some((text, rest)) = comment(after, &mut self.ahead) {
                        if !entry.comment.is_empty() {
                            entry.comment.push(' ');
                        }
                        entry.comment.push_str(&unescape(text));
                        entry.gap();
                        self.rest = rest;
                        continue;
                    }
                }
                '<' => {
                    // A second address without a comma in between is a second address.
                    if entry.angle.is_some() {
                        self.finish_entry();
                    }
                    let (inner, rest) = angle(after, &self.ahead);
                    self.entry.angle = Some(inner.to_owned());
                    self.rest = rest;
                    continue;
                }
                ',' => self.finish_entry(),
                ';' => {
                    self.finish_entry();
                    self.flush_orphans();
                    self.in_group = false;
                }
                ':' if !self.in_group && entry.angle.is_none() && !entry.has_address() => {
                    self.entry = Entry::default();
                    self.flush_orphans();
                    self.in_group = true;
                }
                '=' if after.starts_with('?') => {
                    // Taken whole, since broken mailers leave commas and quotes in them.
                    let len = encoded_word(self.rest).unwrap_or(1);
                    let (word, rest) = self.rest.split_at_checked(len).unwrap_or((self.rest, ""));
                    entry.word.push_str(word);
                    entry.name.push_str(word);
                    entry.dressed = true;
                    self.rest = rest;
                    continue;
                }
                c if c.is_whitespace() => {
                    // `jdoe@test . example`: space around the dots is obsolete but legal.
                    if entry.at
                        && let Some(domain) = after.trim_start().strip_prefix('.')
                    {
                        entry.push('.');
                        self.rest = domain.trim_start();
                        continue;
                    }
                    entry.gap();
                }
                _ => {
                    entry.at |= c == '@';
                    entry.push(c);
                }
            }
            self.rest = after;
        }
        self.finish_entry();
        self.flush_orphans();
    }

    fn finish_entry(&mut self) {
        self.entry.gap();
        let entry = std::mem::take(&mut self.entry);

        if let Some(angle) = &entry.angle {
            // All words in front of the brackets are the name, commas or not: whoever checks the
            // sender skips them, too.
            let orphans = std::mem::take(&mut self.orphans);
            let mut names: Vec<String> = orphans.into_iter().map(|(name, _)| name).collect();
            names.extend(display_name(&entry.name).or_else(|| display_name(&entry.comment)));
            let name = names.join(", ");
            let name = truncate_str(&name, MAX_NAME);
            let email = clean_email(angle);
            if !email.is_empty() || !name.is_empty() {
                self.push(Some(name), &email);
            }
            return;
        }
        if entry.emails.is_empty() {
            if let Some(name) = display_name(&entry.name) {
                let is_user = !entry.dressed && is_dot_atom(&name);
                self.orphans.push((name, is_user));
            }
            return;
        }
        self.flush_orphans();
        // Bare addresses. White space between two of them is a missing comma.
        let name = match &entry.emails[..] {
            [(_, at)] => {
                let words = [entry.name.get(..at.start), entry.name.get(at.end..)];
                let words = words.map(Option::unwrap_or_default).concat();
                display_name(&words).or_else(|| display_name(&entry.comment))
            }
            _ => None,
        };
        for (email, _) in &entry.emails {
            self.push(name.as_deref(), &clean_email(email));
        }
    }

    /// Entries that turned out not to be part of a name.
    fn flush_orphans(&mut self) {
        for (word, is_user) in std::mem::take(&mut self.orphans) {
            if is_user {
                self.push(None, &word);
            } else {
                self.push(Some(&word), "");
            }
        }
    }

    fn push(&mut self, name: Option<&str>, email: &str) {
        if self.out.len() < MAX_ADDRESSES {
            self.out.push(Address::new(name, email));
        }
    }
}

/// The text up to the closing quote, and what follows it.
fn quoted<'a>(s: &'a str, ahead: &mut Ahead) -> Option<(&'a str, &'a str)> {
    if ahead.no_quote {
        return None;
    }
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return Some((s.get(..i)?, s.get(i + 1..)?)),
            _ => {}
        }
    }
    ahead.no_quote = true;
    None
}

/// The same for comments, which nest.
fn comment<'a>(s: &'a str, ahead: &mut Ahead) -> Option<(&'a str, &'a str)> {
    if ahead.no_paren {
        return None;
    }
    let mut depth = 1usize;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((s.get(..i)?, s.get(i + 1..)?));
                }
            }
            _ => {}
        }
    }
    ahead.no_paren = true;
    None
}

/// The contents of `<...>`. Without a closing bracket the address ends at the next separator.
fn angle<'a>(s: &'a str, ahead: &Ahead) -> (&'a str, &'a str) {
    // `Name <<a@example.org>>`
    let s = s.trim_start_matches(['<', ' ']);
    let mut in_quotes = false;
    if s.len() > ahead.behind_angle {
        for (i, c) in s.char_indices() {
            match c {
                '"' => in_quotes = !in_quotes,
                '>' if !in_quotes => {
                    let rest = s.get(i..).unwrap_or_default().trim_start_matches('>');
                    return (s.get(..i).unwrap_or_default(), rest);
                }
                // An odd quote must not swallow the rest of the list.
                '<' => break,
                _ => {}
            }
        }
    }
    let end = s.find([',', ';', '<', '>']).unwrap_or(s.len());
    let rest = s.get(end..).unwrap_or_default();
    (
        s.get(..end).unwrap_or_default(),
        rest.strip_prefix('>').unwrap_or(rest),
    )
}

/// Length of the encoded word at the start of `s`, if there is a complete one.
fn encoded_word(s: &str) -> Option<usize> {
    let mut parts = s.get(2..)?.splitn(3, '?');
    let (charset, encoding, text) = (parts.next()?, parts.next()?, parts.next()?);
    if charset.is_empty() || charset.contains(' ') || encoding.len() != 1 {
        return None;
    }
    let end = truncate_str(text, MAX_WORD).find("?=")?;
    Some(2 + charset.len() + 1 + encoding.len() + 1 + end + 2)
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            _ => out.push(c),
        }
    }
    out
}

fn display_name(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let name = clean_line(&decode_words(raw));
    // Outlook wraps names in single quotes when they look like addresses.
    let name = match name.strip_prefix('\'').and_then(|n| n.strip_suffix('\'')) {
        Some(inner) if !inner.trim().is_empty() && !inner.contains('\'') => inner.trim(),
        _ => name.as_str(),
    };
    let name = truncate_str(name, MAX_NAME);
    (!name.is_empty()).then(|| name.to_owned())
}

/// Normalises an addr-spec: comments, white space, source routes and needless quotes go, and the
/// domain becomes Unicode. Whatever else is wrong with it stays visible.
pub(crate) fn clean_email(raw: &str) -> String {
    let mut s = String::with_capacity(raw.len());
    let mut rest = raw;
    let mut in_quotes = false;
    let mut ahead = Ahead::default();
    while let Some(c) = rest.chars().next() {
        let after = rest.get(c.len_utf8()..).unwrap_or_default();
        rest = after;
        match c {
            '"' => {
                in_quotes = !in_quotes;
                s.push(c);
            }
            '(' if !in_quotes => {
                if let Some((_, r)) = comment(after, &mut ahead) {
                    rest = r;
                }
            }
            c if c.is_control() || is_reordering(c) => {}
            c if c.is_whitespace() && !in_quotes => {}
            '<' | '>' if !in_quotes => {}
            _ => s.push(c),
        }
    }
    let mut s = s.as_str();
    if s.get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("mailto:"))
    {
        s = s.get(7..).unwrap_or_default();
    }
    if s.starts_with('@')
        && let Some((_, addr)) = s.rsplit_once(':')
    {
        s = addr;
    }
    // `<"a@example.org">`
    if let Some(inner) = s.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
        && inner.contains('@')
        && !inner.contains(['"', '\\', ' '])
    {
        s = inner;
    }
    let Some((local, domain)) = s.rsplit_once('@') else {
        return s.to_owned();
    };
    let local = match local.strip_prefix('"').and_then(|l| l.strip_suffix('"')) {
        Some(inner) if is_dot_atom(inner) => inner,
        _ => local,
    };
    let domain = domain.strip_suffix('.').unwrap_or(domain);
    format!("{local}@{}", unicode_domain(domain))
}

pub(crate) fn is_dot_atom(s: &str) -> bool {
    !s.is_empty()
        && s.split('.')
            .all(|atom| !atom.is_empty() && atom.chars().all(is_atext))
}

pub(crate) fn is_atext(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || "!#$%&'*+-/=?^_`{|}~".contains(c)
        || (!c.is_ascii() && !c.is_control() && !c.is_whitespace())
}

/// `xn--mnchen-3ya.de` to `münchen.de`. A label that does not decode is left alone.
pub(crate) fn unicode_domain(domain: &str) -> String {
    let encoded = domain
        .split('.')
        .any(|l| l.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("xn--")));
    if !encoded {
        return domain.to_lowercase();
    }
    match idna::domain_to_unicode(domain) {
        (unicode, Ok(())) => unicode,
        _ => domain.to_lowercase(),
    }
}

/// Message ids of `References`, `In-Reply-To` and `Message-ID`, without angle brackets. White
/// space inside an id comes from folding in the wrong place and is removed, since threads are
/// built by comparing ids.
pub(crate) fn message_ids(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |id: &str| {
        let id: String = id
            .chars()
            .filter(|c| !c.is_whitespace() && !c.is_control() && *c != '<')
            .collect();
        if !id.is_empty() && id.len() <= MAX_ID_LEN && out.len() < MAX_IDS {
            out.push(id);
        }
    };
    if !value.contains('<') {
        for word in value
            .split([' ', '\t', ',', ';'])
            .filter(|w| w.contains('@'))
        {
            push(word.trim_matches(['>', '"']));
        }
        return out;
    }
    let mut rest = value;
    while let Some((_, after)) = rest.split_once('<') {
        match after.split_once('>') {
            Some((id, r)) => {
                push(id);
                rest = r;
            }
            None => {
                // Cut off. A partial id would never match, but one that only lost its bracket does.
                push(after.split([' ', '\t']).next().unwrap_or_default());
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(value: &str) -> Vec<String> {
        parse(value)
            .into_iter()
            .map(|a| match a.name {
                Some(n) => format!("{n} <{}>", a.email),
                None => a.email,
            })
            .collect()
    }

    #[test]
    fn ordinary_lists() {
        assert_eq!(
            show("Ann <ann@example.com>, bob@example.org, \"Doe, John\" <john@X.ORG>"),
            [
                "Ann <ann@example.com>",
                "bob@example.org",
                "Doe, John <john@x.org>"
            ]
        );
        assert_eq!(show("a@x.org (Dee)"), ["Dee <a@x.org>"]);
        assert_eq!(
            show("=?utf-8?Q?M=C3=BCller=2C_J=C3=B6rg?= <j@x.org>"),
            ["Müller, Jörg <j@x.org>"]
        );
        assert_eq!(show("\"a \\\"b\\\" c\" <a@x.org>"), ["a \"b\" c <a@x.org>"]);
        assert_eq!(show("\"a b\"@x.org"), ["\"a b\"@x.org"]);
        assert_eq!(show("a@[192.168.0.1]"), ["a@[192.168.0.1]"]);
        assert!(show("").is_empty());
        assert!(show(" , ,").is_empty());
    }

    #[test]
    fn groups_are_flattened() {
        assert!(show("undisclosed-recipients:;").is_empty());
        assert_eq!(
            show("Team: a@x.org, \"B\" <b@x.org>; , c@x.org, g2: d@x.org;"),
            ["a@x.org", "B <b@x.org>", "c@x.org", "d@x.org"]
        );
        assert_eq!(show("mailto:a@x.org"), ["a@x.org"]);
        assert_eq!(
            show("unterminated: a@x.org, b@x.org"),
            ["a@x.org", "b@x.org"]
        );
    }

    #[test]
    fn missing_quotes_and_commas() {
        assert_eq!(
            show("Doe, John <john@x.org>, z@x.org"),
            ["Doe, John <john@x.org>", "z@x.org"]
        );
        assert_eq!(
            show("Doe, John, Dr. <john@x.org>"),
            ["Doe, John, Dr. <john@x.org>"]
        );
        assert_eq!(show("a@x.org b@x.org"), ["a@x.org", "b@x.org"]);
        assert_eq!(show("a@x.org; b@x.org"), ["a@x.org", "b@x.org"]);
        assert_eq!(
            show("Foo <a@x.org> <b@x.org>"),
            ["Foo <a@x.org>", "b@x.org"]
        );
        assert_eq!(show("John Doe a@x.org"), ["John Doe <a@x.org>"]);
        assert_eq!(
            show("=?utf-8?Q?Doe,_J?= <j@x.org>, k@x.org"),
            ["Doe, J <j@x.org>", "k@x.org"]
        );
    }

    #[test]
    fn damaged_brackets_quotes_and_routes() {
        assert_eq!(
            show("Name <<a@x.org>>, b@x.org"),
            ["Name <a@x.org>", "b@x.org"]
        );
        assert_eq!(
            show("Name <a@x.org, b@x.org"),
            ["Name <a@x.org>", "b@x.org"]
        );
        assert_eq!(show("Name <a @ x . org>"), ["Name <a@x.org>"]);
        assert_eq!(show("Name <@route,@r2:a@x.org>"), ["Name <a@x.org>"]);
        assert_eq!(show("\"unterminated <a@x.org>"), ["unterminated <a@x.org>"]);
        assert_eq!(show("<a@x.org> trailing"), ["trailing <a@x.org>"]);
        assert_eq!(show("Name <\"a\"@x.org>"), ["Name <a@x.org>"]);
        assert_eq!(show("Name <\"a@x.org\">"), ["Name <a@x.org>"]);
        assert_eq!(show("Name <mailto:a@x.org>"), ["Name <a@x.org>"]);
        assert_eq!(show("a@x.org."), ["a@x.org"]);
        assert_eq!(
            show("'Ann' <a@x.org>, 'b@x.org' <b@x.org>"),
            ["Ann <a@x.org>", "b@x.org"]
        );
    }

    #[test]
    fn local_users_and_bare_names_survive() {
        assert_eq!(show("root"), ["root"]);
        assert_eq!(show("root, a@x.org"), ["root", "a@x.org"]);
        assert_eq!(show("Some Person"), ["Some Person <>"]);
        assert!(show("<>").is_empty());
    }

    #[test]
    fn encoded_words_never_become_part_of_an_address() {
        let spoof = "=?utf-8?b?cG90dXNAd2hpdGVob3VzZS5nb3Y=?==?utf-8?Q?=00?=@evil.example";
        let got = parse(spoof);
        assert_eq!(got.len(), 1);
        assert!(got[0].email.ends_with("@evil.example"), "{got:?}");
        assert!(!got[0].email.contains("whitehouse"));
        // Special characters that only appear after decoding stay part of the name.
        let got =
            parse("=?utf-8?Q?=22a=40bank=2Ecom=22_=3Ca=40bank=2Ecom=3E=2C?= <e@evil.example>");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].email, "e@evil.example");
        assert_eq!(got[0].name.as_deref(), Some("\"a@bank.com\" <a@bank.com>,"));
    }

    #[test]
    fn quoted_and_encoded_words_are_never_an_address() {
        let e = "<x@evil.example>";
        for (value, want) in [
            // Without brackets, there is nobody to write to.
            ("\"boss@x.org\"", vec!["boss@x.org <>"]),
            ("=?utf-8?Q?boss=40x.org?=", vec!["boss@x.org <>"]),
            ("=?utf-8?Q?boss@x.org?=", vec!["boss@x.org <>"]),
            ("=?utf-8?Q?root?=, \"root\"", vec!["root <>", "root <>"]),
            // White space inside of an encoded word does not make several words of it.
            (
                "=?utf-8?Q?the boss@x.org himself?= x@evil.example",
                vec!["the boss@x.org himself <x@evil.example>"],
            ),
            (
                "\"boss@x.org\" x@evil.example",
                vec!["boss@x.org <x@evil.example>"],
            ),
            // A quoted or encoded part of an address is as it was sent.
            ("\"a b\"@x.org", vec!["\"a b\"@x.org"]),
            ("=?u?q?a?=@x.org", vec!["=?u?q?a?=@x.org"]),
        ] {
            assert_eq!(show(value), want, "{value}");
        }
        for name in [
            "\"boss@x.org\"",
            "=?utf-8?Q?boss=40x.org?=",
            "=?utf-8?Q?boss@x.org?=",
            "=?utf-8?B?Ym9zc0B4Lm9yZw==?=",
        ] {
            for comma in ["", ",", ", ,"] {
                let got = show(&format!("{name}{comma} {e}"));
                assert_eq!(got, ["boss@x.org <x@evil.example>"], "{name}{comma}");
            }
        }
    }

    #[test]
    fn words_in_front_of_brackets_are_a_name() {
        for (value, want) in [
            ("PayPal, <x@y.org>", vec!["PayPal <x@y.org>"]),
            ("Doe, John, <x@y.org>", vec!["Doe, John <x@y.org>"]),
            ("A, B (c), <x@y.org> (d)", vec!["A, B, d <x@y.org>"]),
            // After a semicolon or a group name something new begins.
            ("Doe; <x@y.org>", vec!["Doe", "x@y.org"]),
            ("Doe, Team: <x@y.org>;", vec!["Doe", "x@y.org"]),
            ("Team: Doe; <x@y.org>", vec!["Doe", "x@y.org"]),
            // An address is no name.
            ("a@x.org, <x@y.org>", vec!["a@x.org", "x@y.org"]),
            ("Doe, a@x.org, <x@y.org>", vec!["Doe", "a@x.org", "x@y.org"]),
            ("\"John Doe\" a@x.org", vec!["John Doe <a@x.org>"]),
            ("John a@x.org Doe", vec!["John Doe <a@x.org>"]),
        ] {
            assert_eq!(show(value), want, "{value}");
        }
        let long = parse(&format!("{}<x@y.org>", "\u{fc}ber, ".repeat(5000)));
        assert_eq!(long.len(), 1);
        assert!(long[0].name.as_ref().unwrap().len() <= MAX_NAME);
    }

    #[test]
    fn space_around_dots_is_legal() {
        assert_eq!(
            show("jdoe@test . example, a@b .c . d"),
            ["jdoe@test.example", "a@b.c.d"]
        );
        assert_eq!(show("Dr . No <a@x.org>"), ["Dr . No <a@x.org>"]);
    }

    #[test]
    fn domains_are_lower_case_unicode() {
        assert_eq!(show("a@XN--MNCHEN-3YA.de"), ["a@münchen.de"]);
        assert_eq!(show("a@MÜNCHEN.de"), ["a@münchen.de"]);
        assert_eq!(show("a@xn--\u{0}bad.de"), ["a@xn--bad.de"]);
    }

    #[test]
    fn control_characters_disappear() {
        assert_eq!(show("A\u{0}B\u{202e} <a\u{0}@x.org>"), ["AB <a@x.org>"]);
    }

    #[test]
    fn hostile_input_is_linear() {
        for s in [
            "\"", "(", "<", "=?", "\"(<", ",", "a@b ", "a, ", "=?u?q?", "<\"", "(\\",
        ] {
            let value = s.repeat(200_000);
            let took = crate::busy::busy(|| {
                assert!(parse(&value).len() <= MAX_ADDRESSES);
                message_ids(&value);
            });
            assert!(took.as_secs() < 3, "{s:?} took {took:?}");
        }
        for value in [
            "=?u?q?x".repeat(60_000),
            format!("{}?=", "=?u?q?x".repeat(60_000)),
            format!("{}@{}", "a".repeat(200_000), ":".repeat(200_000)),
            format!("a@b{}", " .".repeat(200_000)),
            format!("a@b{}", " ".repeat(400_000)),
            format!("{}>", "<,".repeat(200_000)),
            format!("{}>", "<\"".repeat(200_000)),
            format!("<{}", ",\"".repeat(200_000)),
            format!("{}<x@y>", "a,".repeat(200_000)),
            format!("{}\"", "\"\\".repeat(200_000)),
            format!("{})", "(".repeat(400_000)),
            "a@b ".repeat(100_000),
            "\"a@b\"@c ".repeat(50_000),
        ] {
            let took = crate::busy::busy(|| {
                parse(&value);
                clean_email(&value);
                message_ids(&value);
            });
            let start = value.get(..12).unwrap_or_default();
            assert!(took.as_secs() < 3, "{start:?} took {took:?}");
        }
    }

    #[test]
    fn ids() {
        let ids = |s: &str| message_ids(s).join(" ");
        assert_eq!(ids("<a@b> <c@d><e@f>, <g@h>"), "a@b c@d e@f g@h");
        assert_eq!(ids("a@b"), "a@b");
        assert_eq!(ids("Your message of Tuesday <a@b> \"x\""), "a@b");
        assert_eq!(ids("<very-long- id@host>"), "very-long-id@host");
        assert_eq!(ids("<a@b> <c@d"), "a@b c@d");
        assert_eq!(ids("<> <\"x y\"@b>"), "\"xy\"@b");
        assert_eq!(ids("no id here"), "");
        assert_eq!(message_ids(&"<a@b> ".repeat(5000)).len(), MAX_IDS);
    }
}
