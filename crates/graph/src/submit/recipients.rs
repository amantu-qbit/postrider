//! Who gets a message.
//!
//! The service takes the recipients from the header of the message. Ours come separately, in the
//! envelope, and only the envelope is right: To and Cc may name people who get a copy of their own,
//! and nobody may be named who is hidden from the others.
//!
//! So the two are compared, by rules that are stricter than anybody's. Everything that two programs
//! could read in different ways counts as not understood, and then the header does not name anybody:
//! To and Cc go, and all recipients are hidden ones. A header in which somebody could be named
//! without our noticing is not sent at all.

use crate::mime::encoded_words;
use crate::model::Recipient;
use pr_types::{Error, Result};

/// The header of a message, field by field.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Header<'a> {
    fields: Vec<Field<'a>>,
}

#[derive(Debug, PartialEq, Eq)]
struct Field<'a> {
    /// In lower case.
    name: String,
    /// With its line breaks.
    raw: &'a [u8],
}

/// How to change the header, so that it says the same as the envelope.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Plan {
    /// To and Cc name somebody who does not get this copy, or say something we do not understand.
    /// They are left out.
    pub strip: bool,
    /// Whom To and Cc name in this copy.
    pub to: Vec<String>,
    pub cc: Vec<String>,
    /// Recipients that To and Cc do not name.
    pub hidden: Vec<String>,
    /// There is a name that looks like an address or a list. It is right as it is, but somebody may
    /// have chosen it in the hope that a program reads it in another way.
    pub is_odd: bool,
}

impl Plan {
    /// The header says who gets the message, and no reader can take it for something else.
    pub fn is_plain(&self) -> bool {
        !self.strip && self.hidden.is_empty() && !self.is_odd
    }
}

/// Who is named in To and Cc, and whether a name is odd.
#[derive(Default)]
struct Named {
    to: Vec<String>,
    cc: Vec<String>,
    is_odd: bool,
}

/// Fields that a server might take recipients from, besides To and Cc. Nothing we send has them.
const FORBIDDEN: &[&str] = &[
    "bcc",
    "resent-to",
    "resent-cc",
    "resent-bcc",
    "apparently-to",
    "x-receiver",
    "envelope-to",
];

fn malformed() -> Error {
    Error::invalid("The message has a header that is not valid, so it was not sent")
}

impl<'a> Header<'a> {
    /// `raw` ends with a line break, without the empty line.
    pub fn parse(raw: &'a [u8]) -> Result<Self> {
        let mut fields: Vec<Field<'a>> = Vec::new();
        let mut rest = raw;
        while !rest.is_empty() {
            // A field goes on as long as the next line begins with a blank.
            let mut end = 0;
            loop {
                let line = rest.get(end..).unwrap_or_default();
                let at = line
                    .iter()
                    .position(|b| matches!(b, b'\r' | b'\n' | 0))
                    .ok_or_else(malformed)?;
                // Line breaks that some programs see and others do not hide whole fields.
                if line.get(at..at + 2) != Some(b"\r\n") {
                    return Err(malformed());
                }
                end += at + 2;
                if !matches!(rest.get(end), Some(b' ' | b'\t')) {
                    break;
                }
            }
            let (field, more) = rest.split_at(end);
            rest = more;
            let colon = field
                .iter()
                .position(|b| *b == b':')
                .ok_or_else(malformed)?;
            let name = field.get(..colon).unwrap_or_default().trim_ascii_end();
            if name.is_empty() || !name.iter().all(u8::is_ascii_graphic) {
                return Err(malformed());
            }
            let name = String::from_utf8_lossy(name).to_ascii_lowercase();
            fields.push(Field { name, raw: field });
        }
        Ok(Self { fields })
    }

    /// The addresses in To and Cc. `None` if they say something that is not perfectly plain.
    fn named(&self) -> Option<Named> {
        let mut out = Named::default();
        for (name, list) in [("to", &mut out.to), ("cc", &mut out.cc)] {
            let mut fields = self.fields.iter().filter(|f| f.name == name);
            let Some(field) = fields.next() else { continue };
            if fields.next().is_some() {
                return None;
            }
            let value = std::str::from_utf8(field.raw).ok()?.split_once(':')?.1;
            out.is_odd |= addresses(&value.replace("\r\n", ""), list)?;
        }
        Some(out)
    }

    /// The people in Bcc. Only drafts have that field, and they can be unfinished, so whatever is no
    /// address yet is left out.
    pub fn hidden(&self) -> Vec<Recipient> {
        let mut out = Vec::new();
        for field in self.fields.iter().filter(|f| f.name == "bcc") {
            let value = String::from_utf8_lossy(field.raw).replace("\r\n", "");
            let mut rest = value.split_once(':').map(|(_, list)| list);
            while let Some(list) = rest {
                rest = match one(list) {
                    Some(One {
                        name,
                        address,
                        more,
                    }) => {
                        out.push(Recipient::named(&readable(name), address));
                        more
                    }
                    None => after_comma(list),
                };
            }
        }
        out
    }

    /// Compares the header with the envelope.
    pub fn plan(&self, envelope: &[String]) -> Result<Plan> {
        if self
            .fields
            .iter()
            .any(|f| FORBIDDEN.contains(&f.name.as_str()))
        {
            return Err(Error::invalid(
                "The message names hidden recipients in its header, so it was not sent",
            ));
        }
        let mut recipients: Vec<String> = Vec::new();
        for r in envelope {
            if !is_possible(r) {
                return Err(Error::invalid(
                    "One of the addresses is not valid, so the message was not sent",
                ));
            }
            if !recipients.iter().any(|known| same(known, r)) {
                recipients.push(r.clone());
            }
        }
        if recipients.is_empty() {
            return Err(Error::invalid("The message has no recipients"));
        }
        let gets_it = |a: &String| recipients.iter().any(|r| same(a, r));
        Ok(
            match self
                .named()
                .filter(|n| n.to.iter().chain(&n.cc).all(gets_it))
            {
                Some(Named { to, cc, is_odd }) => {
                    recipients.retain(|r| !to.iter().chain(&cc).any(|n| same(n, r)));
                    Plan {
                        strip: false,
                        to,
                        cc,
                        hidden: recipients,
                        is_odd,
                    }
                }
                None => Plan {
                    strip: true,
                    hidden: recipients,
                    ..Plan::default()
                },
            },
        )
    }

    /// The header as the plan wants it. Hidden recipients are only written if all of them can be.
    pub fn rewritten(&self, plan: &Plan) -> Vec<u8> {
        let mut out = self.without(if plan.strip { &["to", "cc"] } else { &[] });
        if !plan.hidden.is_empty() && plan.hidden.iter().all(|r| is_plain(r)) {
            out.extend_from_slice(b"Bcc: ");
            out.extend_from_slice(plan.hidden.join(",\r\n ").as_bytes());
            out.extend_from_slice(b"\r\n");
        }
        out
    }

    /// The header without the fields of these names.
    pub fn without(&self, names: &[&str]) -> Vec<u8> {
        self.fields
            .iter()
            .filter(|f| !names.contains(&f.name.as_str()))
            .flat_map(|f| f.raw)
            .copied()
            .collect()
    }

    /// The value of a field in one line.
    pub fn value(&self, name: &str) -> Option<String> {
        let field = self.fields.iter().find(|f| f.name == name)?;
        let value = String::from_utf8_lossy(field.raw)
            .split_once(':')?
            .1
            .replace("\r\n", "");
        Some(value.trim().to_owned()).filter(|v| !v.is_empty())
    }

    /// The Message-ID with its brackets.
    pub fn message_id(&self) -> Option<String> {
        self.value("message-id")
            .filter(|v| v.starts_with('<') && v.ends_with('>'))
    }
}

/// Domains do not care about case. Whether the part before the @ does is for its server to know, so
/// two that differ there are two.
pub(crate) fn same(a: &str, b: &str) -> bool {
    match (a.rsplit_once('@'), b.rsplit_once('@')) {
        (Some((a, a_domain)), Some((b, b_domain))) => {
            a == b && a_domain.eq_ignore_ascii_case(b_domain)
        }
        _ => a == b,
    }
}

/// Atoms of RFC 5322.
fn is_atom(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~".contains(&b)
}

fn is_dot_atom(s: &str) -> bool {
    !s.is_empty()
        && s.split('.')
            .all(|atom| !atom.is_empty() && atom.bytes().all(is_atom))
}

/// An address that needs no quotes in a header.
fn is_plain(address: &str) -> bool {
    let domain = |d: &str| {
        is_dot_atom(d)
            && d.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    };
    address
        .rsplit_once('@')
        .is_some_and(|(local, d)| is_dot_atom(local) && domain(d))
}

/// An address that can be written into a JSON property without meaning something else there.
fn is_possible(address: &str) -> bool {
    let odd = |c: char| c.is_control() || c.is_whitespace() || "<>,;:()[]\\\"".contains(c);
    address
        .rsplit_once('@')
        .is_some_and(|(local, domain)| !local.is_empty() && !domain.is_empty())
        && !address.contains(odd)
}

/// A list of addresses with or without names. Comments, groups, routes, quoted addresses and
/// anything else that is rare enough to be handled differently somewhere give `None`. Returns
/// whether one of the names is odd.
fn addresses(value: &str, out: &mut Vec<String>) -> Option<bool> {
    let mut rest = value;
    let mut odd = false;
    loop {
        let first = one(rest)?;
        odd |= is_odd(first.name);
        out.push(first.address.to_owned());
        match first.more {
            Some(more) => rest = more,
            None => return Some(odd),
        }
    }
}

/// Whether a name looks like an address or like several.
fn is_odd(name: &str) -> bool {
    let (quoted, encoded) = (name.contains('"'), name.contains("=?"));
    let name = if encoded {
        encoded_words(name)
    } else {
        name.to_owned()
    };
    // Everybody knows about commas between quotes. Fewer know that encoded words are looked into last.
    name.contains('@') || encoded && (quoted || name.contains([',', ';', '<', '>', ':', '"']))
}

/// A name as people read it.
fn readable(name: &str) -> String {
    let mut out = String::new();
    let mut escaped = false;
    for c in name.trim().chars() {
        match c {
            '\\' if !escaped => escaped = true,
            '"' if !escaped => {}
            c => {
                out.push(c);
                escaped = false;
            }
        }
    }
    encoded_words(&out)
}

/// The first of a list of addresses.
struct One<'a> {
    /// As it is written, with quotes and everything.
    name: &'a str,
    address: &'a str,
    /// What follows the comma after it.
    more: Option<&'a str>,
}

fn one(text: &str) -> Option<One<'_>> {
    let text = text.trim_start_matches([' ', '\t']);
    let mut rest = text;
    // The name, or the address if there are no angle brackets.
    let mut words = 0;
    let (name, address, after) = loop {
        rest = rest.trim_start_matches([' ', '\t']);
        match rest.bytes().next() {
            Some(b'"') => {
                rest = quoted(rest)?;
                words += 1;
            }
            Some(b'<') => {
                let name = text.get(..text.len().checked_sub(rest.len())?)?;
                let inside = rest.strip_prefix('<')?;
                let (address, after) = inside.split_at(inside.find(['>', ',', '<'])?);
                break (name, address, after.strip_prefix('>')?);
            }
            Some(b) if is_atom(b) || b == b'.' => {
                let n = rest
                    .bytes()
                    .position(|b| !is_atom(b) && b != b'.')
                    .unwrap_or(rest.len());
                let after = rest.get(n..)?;
                if words == 0 && after.starts_with('@') {
                    // No name, and no angle brackets.
                    let n = text
                        .bytes()
                        .position(|b| matches!(b, b' ' | b'\t' | b','))
                        .unwrap_or(text.len());
                    let (address, after) = text.split_at(n);
                    break ("", address, after);
                }
                rest = after;
                words += 1;
            }
            _ => return None,
        }
    };
    let after = after.trim_start_matches([' ', '\t']);
    let more = match after.strip_prefix(',') {
        Some(more) => Some(more),
        None if after.is_empty() => None,
        None => return None,
    };
    is_plain(address).then_some(One {
        name,
        address,
        more,
    })
}

/// What follows the next comma that is not between quotes. `None` if there are comments or groups
/// before it, in which an address may mean nobody.
fn after_comma(text: &str) -> Option<&str> {
    let mut rest = text;
    loop {
        let found = rest.get(rest.find([',', '"', '(', ':', ';'])?..)?;
        rest = match found.bytes().next() {
            Some(b',') => return found.get(1..),
            Some(b'"') => quoted(found)?,
            _ => return None,
        };
    }
}

/// What follows a quoted string.
fn quoted(text: &str) -> Option<&str> {
    let mut escaped = false;
    for (i, c) in text.char_indices().skip(1) {
        match c {
            _ if !c.is_ascii() || c.is_ascii_control() && c != '\t' => return None,
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return text.get(i + 1..),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope(all: &str) -> Vec<String> {
        all.split_whitespace().map(str::to_owned).collect()
    }
    fn plan(header: &str, to: &str) -> Option<(bool, String)> {
        let plan = Header::parse(header.as_bytes())
            .and_then(|h| h.plan(&envelope(to)))
            .ok()?;
        Some((plan.strip, plan.hidden.join(" ")))
    }

    #[test]
    fn the_envelope_decides() {
        let some = |strip, hidden: &str| Some((strip, hidden.to_owned()));
        for (header, to, expected) in [
            // The header says it all.
            ("To: a@x.org\r\n", "a@x.org", some(false, "")),
            (
                "To: A <a@x.org>,\r\n \"B, C\" <b@X.ORG>\r\nCc: c@x.org\r\n",
                "c@x.org b@x.org a@x.org",
                some(false, ""),
            ),
            (
                "To: =?utf-8?q?M=C3=BCller=2C_H?= <a@x.org>\r\n",
                "a@x.org a@x.org",
                some(false, ""),
            ),
            // Somebody is hidden.
            (
                "To: a@x.org\r\n",
                "a@x.org b@x.org c@x.org",
                some(false, "b@x.org c@x.org"),
            ),
            ("Subject: x\r\n", "a@x.org", some(false, "a@x.org")),
            // Somebody does not get this copy.
            ("To: a@x.org, b@x.org\r\n", "a@x.org", some(true, "a@x.org")),
            (
                "To: a@x.org\r\nCc: b@x.org\r\n",
                "c@x.org",
                some(true, "c@x.org"),
            ),
            // Not the same to everybody.
            ("To: A@x.org\r\n", "a@x.org", some(true, "a@x.org")),
        ] {
            assert_eq!(plan(header, to), expected, "{header}");
        }
        for bad in [
            "",
            "a",
            "@x.org",
            "a@",
            "a@x.org,b@x.org",
            "a@x.org> <b@x.org",
            "a@x.org\u{0}",
            "a b@x.org",
            "\"a\"@x.org",
        ] {
            assert!(
                Header::parse(b"").unwrap().plan(&[bad.to_owned()]).is_err(),
                "{bad}"
            );
        }
        assert!(Header::parse(b"").unwrap().plan(&[]).is_err());
    }

    #[test]
    fn what_can_be_read_in_two_ways_names_nobody() {
        for to in [
            "a@x.org (b@x.org)",
            "(c) a@x.org",
            "g: a@x.org;",
            "undisclosed-recipients:;",
            "<@y.org:a@x.org>",
            "a@x.org b@x.org",
            "a@x.org,",
            ", a@x.org",
            "a@x.org,,b@x.org",
            "",
            "\"a\"@x.org",
            "a@[1.2.3.4]",
            "a@x.org; b@x.org",
            "<a@x.org> b",
            "\"a <a@x.org>",
            "a\\@x.org",
            "A ä <a@x.org>",
            "\"ä\" <a@x.org>",
            "a@x@y.org",
            "a.@x.org",
            "<a@x.org",
            "a@x.org>",
            "< a@x.org>",
            "a @x.org",
            "a@ x.org",
            "A <a@x.org> <b@x.org>",
            "a@x.org\u{b}",
            "\"a\u{7f}\" <a@x.org>",
        ] {
            assert_eq!(
                plan(&format!("To: {to}\r\n"), "a@x.org"),
                Some((true, "a@x.org".into())),
                "{to}"
            );
        }
        assert_eq!(
            plan("To: a@x.org\r\nTo: a@x.org\r\n", "a@x.org"),
            Some((true, "a@x.org".into()))
        );
    }

    #[test]
    fn names_that_look_like_addresses_are_noticed() {
        for (name, odd) in [
            ("A", false),
            ("\"B, C\"", false),
            ("=?utf-8?q?M=C3=BCller?=", false),
            ("=?utf-8?q?M=C3=BCller=2C_H?=", true),
            ("=?utf-8?b?ZUB4Lm9yZw==?=", true),
            ("\"e@x.org\"", true),
            ("\"=?utf-8?q?M=C3=BCller?=\"", true),
            ("\"<a@x.org> e@x.org\"", true),
        ] {
            let header = format!("To: b@x.org, {name} <a@x.org>, C <c@x.org>\r\n");
            let plan = Header::parse(header.as_bytes())
                .unwrap()
                .plan(&envelope("a@x.org b@x.org c@x.org"))
                .unwrap();
            assert_eq!(
                (plan.strip, plan.is_odd, plan.is_plain()),
                (false, odd, !odd),
                "{name}"
            );
            assert_eq!(plan.to, ["b@x.org", "a@x.org", "c@x.org"]);
        }
    }

    #[test]
    fn headers_that_could_name_somebody_are_refused() {
        for bad in [
            "Bcc: b@x.org\r\n",
            "bCC : b@x.org\r\n",
            "Subject: x\r\nBcc:\r\n",
            "Resent-To: b@x.org\r\n",
            "Subject: x\nBcc: b@x.org\r\n",
            "Subject: x\rBcc: b@x.org\r\n",
            "Subject: x\u{0}y\r\n",
            " Bcc: b@x.org\r\n",
            "Subject x\r\n",
            "Subject: x",
            ": x\r\n",
            "S\u{fc}bject: x\r\n",
            "Sub ject: x\r\n",
            "\r\nBcc: b@x.org\r\n",
        ] {
            assert_eq!(plan(bad, "a@x.org"), None, "{bad:?}");
        }
        // In the text of a field it means nothing.
        assert!(plan("Subject: x\r\n Bcc: b@x.org\r\n", "a@x.org").is_some());
    }

    #[test]
    fn only_the_recipients_are_rewritten() {
        let raw = b"To: a@x.org,\r\n b@x.org\r\nSubject:  x\r\n\ty\r\nCC:c@x.org\r\nX-Odd:\xe4\r\n";
        let header = Header::parse(raw).unwrap();
        assert_eq!(header.rewritten(&Plan::default()), raw);
        let plan = Plan {
            strip: true,
            hidden: envelope("a@x.org d@x.org"),
            ..Plan::default()
        };
        let expected = b"Subject:  x\r\n\ty\r\nX-Odd:\xe4\r\nBcc: a@x.org,\r\n d@x.org\r\n";
        assert_eq!(header.rewritten(&plan), expected);
        // Such an address goes another way.
        let plan = Plan {
            hidden: vec!["\u{e4}@x.org".into()],
            ..Plan::default()
        };
        assert_eq!(header.rewritten(&plan), raw);
    }

    #[test]
    fn single_fields() {
        let id = |raw: &[u8]| Header::parse(raw).unwrap().message_id();
        assert_eq!(id(b"Message-ID:\r\n <a@b>\r\n").as_deref(), Some("<a@b>"));
        assert_eq!(id(b"Message-ID: a@b\r\n"), None);
    }

    #[test]
    fn hidden_recipients_of_drafts() {
        for (list, expected) in [
            ("B <b@x.org>,\r\n c@x.org", "B <b@x.org>|c@x.org"),
            (
                "\"Smith, \\\"Ann\\\"\" <a@x.org>, =?utf-8?q?M=C3=BCller?= <m@x.org>",
                "Smith, \"Ann\" <a@x.org>|M\u{fc}ller <m@x.org>",
            ),
            // Somebody was still writing.
            (
                "an, B <b@x.org>, c@, \"D, e@x.org\" <d, f@x.org,",
                "B <b@x.org>|f@x.org",
            ),
            // Who knows whom that means?
            ("g: b@x.org, c@x.org;", ""),
            ("(x, b@x.org, y) c@x.org", ""),
            ("\"x, b@x.org", ""),
            ("", ""),
        ] {
            let raw = format!("To: t@x.org\r\nBcc: {list}\r\n");
            let all = Header::parse(raw.as_bytes()).unwrap().hidden();
            let shown = all.into_iter().map(|r| {
                let address = r.email_address.address.unwrap();
                match r.email_address.name {
                    Some(name) => format!("{name} <{address}>"),
                    None => address,
                }
            });
            assert_eq!(shown.collect::<Vec<_>>().join("|"), expected, "{list}");
        }
    }

    #[test]
    fn nothing_panics() {
        let alphabet = b"To:Cc,<>@.\"\\ \t\r\n;()ab\xc3\xa4\0";
        let mut x = 3u32;
        let mut next = |n: usize| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 16) as usize % n
        };
        for _ in 0..50_000 {
            let mut raw = b"To: ".to_vec();
            raw.extend((0..next(30)).map(|_| alphabet[next(alphabet.len())]));
            raw.extend_from_slice(b"\r\n");
            if let Ok(header) = Header::parse(&raw) {
                let _ = header.plan(&envelope("a@b.org"));
            }
            raw.splice(..2, *b"Bcc");
            let _ = Header::parse(&raw).map(|h| h.hidden());
        }
    }
}
