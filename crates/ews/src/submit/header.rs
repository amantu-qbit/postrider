//! Works the envelope into the header of a message.
//!
//! The server sends to everybody in `To`, `Cc` and `Bcc`, and removes `Bcc` before that. So:
//!
//! * If `To` and `Cc` name nobody but recipients of the envelope, they stay, and the recipients
//!   that they do not name go into `Bcc`.
//! * Otherwise, and also if it is not absolutely clear whom they name, they are left out, and all
//!   recipients go into `Bcc`. That is so for the copy of an encrypted message that only a hidden
//!   recipient can read, and when a message is sent again to some of its recipients.
//!
//! Either way the message names exactly the recipients of the envelope. What names recipients in any
//! other way is refused, and so is everything that one program might take for the end of a line, or
//! of a field's name, and another might not.

use super::address::{Mailbox, Named, list};
use pr_types::{Error, Result};
use std::collections::HashSet;

/// The new header.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Rewritten {
    pub header: Vec<u8>,
    /// `To` and `Cc` are what they were.
    pub complete: bool,
    /// Somebody gets a copy without the others being told, if the server does its part.
    pub is_secret: bool,
}

/// Fields that name recipients beside `To` and `Cc`.
const FORBIDDEN: [&str; 5] = [
    "bcc",
    "resent-to",
    "resent-cc",
    "resent-bcc",
    "apparently-to",
];
/// Exchange's notes to itself, and the one that lets an attachment in Outlook's own format describe
/// the message, recipients included. A sender has no business with either.
const INTERNAL: [&str; 2] = ["x-ms-exchange-organization-", "x-ms-tnef-correlator"];

/// One field with all of its lines.
struct Field<'a> {
    name: String,
    /// Up to and including the last line end.
    whole: &'a [u8],
    value: &'a [u8],
}

/// `header` ends with a line end, `recipients` are those of the envelope.
pub(super) fn rewrite(header: &[u8], recipients: &[String]) -> Result<Rewritten> {
    let mut wanted: Vec<Mailbox> = Vec::new();
    let mut seen = HashSet::new();
    for recipient in recipients {
        let mailbox = Mailbox::parse(recipient)?;
        if seen.insert(mailbox.clone()) {
            wanted.push(mailbox);
        }
    }
    if wanted.is_empty() {
        return Err(Error::invalid("The message has no recipients"));
    }

    let fields = fields(header)?;
    let mut lists: Vec<(&str, Vec<Named>)> = Vec::new();
    let mut is_clear = true;
    for field in &fields {
        let name = field.name.as_str();
        if FORBIDDEN.contains(&name) {
            return Err(Error::invalid(
                "The message names recipients where it should not",
            ));
        }
        if name != "to" && name != "cc" {
            continue;
        }
        let value = std::str::from_utf8(field.value)
            .ok()
            .map(|value| value.replace("\r\n", ""));
        match value.as_deref().and_then(list) {
            Some(list) if lists.iter().all(|(other, _)| *other != name) => lists.push((name, list)),
            _ => is_clear = false,
        }
    }
    let named: HashSet<&Mailbox> = lists
        .iter()
        .flat_map(|(_, list)| list)
        .map(|named| &named.mailbox)
        .collect();
    let complete = is_clear && named.iter().all(|mailbox| seen.contains(*mailbox));

    let mut out = Vec::with_capacity(header.len() + 256);
    for field in &fields {
        let list = lists.iter().find(|(name, _)| *name == field.name);
        match list {
            _ if INTERNAL.iter().any(|name| field.name.starts_with(name)) => {}
            _ if matches!(field.name.as_str(), "to" | "cc") && !complete => {}
            // Without the names there is nothing to misunderstand.
            Some((name, list)) if list.iter().any(|named| named.is_odd) => {
                let all: Vec<String> = list.iter().map(|named| named.mailbox.written()).collect();
                write_list(&mut out, if *name == "to" { "To" } else { "Cc" }, &all);
            }
            _ => out.extend_from_slice(field.whole),
        }
    }
    let is_hidden = |mailbox: &&Mailbox| !complete || !named.contains(mailbox);
    let hidden: Vec<String> = wanted
        .iter()
        .filter(is_hidden)
        .map(Mailbox::written)
        .collect();
    if !hidden.is_empty() {
        write_list(&mut out, "Bcc", &hidden);
    }
    let is_secret = !hidden.is_empty() && wanted.len() > 1;
    Ok(Rewritten {
        header: out,
        complete,
        is_secret,
    })
}

/// One per line, because a line has a limit.
fn write_list(out: &mut Vec<u8>, name: &str, addresses: &[String]) {
    out.extend_from_slice(format!("{name}: {}\r\n", addresses.join(",\r\n ")).as_bytes());
}

/// Takes a header apart, if there is only one way to do that.
fn fields(header: &[u8]) -> Result<Vec<Field<'_>>> {
    let broken = || Error::invalid("The header of the message is damaged");
    let mut fields: Vec<Field<'_>> = Vec::new();
    // Where the field in hand began, and its value.
    let (mut start, mut value_at) = (0, 0);
    let mut name: Option<String> = None;
    let mut at = 0;
    while at < header.len() {
        let rest = header.get(at..).ok_or_else(broken)?;
        let length = memchr::memmem::find(rest, b"\r\n").ok_or_else(broken)?;
        let line = rest.get(..length).ok_or_else(broken)?;
        if line.iter().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
            return Err(broken());
        }
        if line.first().is_some_and(|b| matches!(b, b' ' | b'\t')) {
            // Nothing but space looks like the end of the header to some.
            if name.is_none() || line.iter().all(|b| b.is_ascii_whitespace()) {
                return Err(broken());
            }
        } else {
            let colon = memchr::memchr(b':', line).ok_or_else(broken)?;
            let new = line
                .get(..colon)
                .filter(|n| !n.is_empty() && n.iter().all(u8::is_ascii_graphic));
            let new = new
                .and_then(|n| std::str::from_utf8(n).ok())
                .ok_or_else(broken)?;
            if let Some(name) = name.replace(new.to_ascii_lowercase()) {
                let whole = header.get(start..at).ok_or_else(broken)?;
                fields.push(Field {
                    name,
                    whole,
                    value: header.get(value_at..at).ok_or_else(broken)?,
                });
            }
            (start, value_at) = (at, at + colon + 1);
        }
        at += length + 2;
    }
    if let Some(name) = name {
        let whole = header.get(start..).ok_or_else(broken)?;
        fields.push(Field {
            name,
            whole,
            value: header.get(value_at..).ok_or_else(broken)?,
        });
    }
    Ok(fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::seq::IndexedRandom;
    use rand::{RngExt, SeedableRng};

    fn rewritten(header: &str, recipients: &[&str]) -> Result<(String, bool)> {
        let recipients: Vec<String> = recipients.iter().map(|r| r.to_string()).collect();
        let r = rewrite(header.as_bytes(), &recipients)?;
        Ok((String::from_utf8(r.header).unwrap(), r.complete))
    }

    #[test]
    fn hidden_recipients_are_added() {
        let header =
            "From: me@x.org\r\nTo: A <a@x.org>,\r\n\tb@X.org\r\nSubject: hi\r\nCc: c@x.org\r\n";
        // Nobody is hidden: byte for byte the same.
        let (same, complete) = rewritten(header, &["a@x.org", "b@x.org", "c@x.org"]).unwrap();
        assert_eq!((same.as_str(), complete), (header, true));
        let (more, complete) = rewritten(
            header,
            &[
                "d@x.org", "a@x.org", "c@x.org", "b@x.org", "e@x.org", "d@x.org",
            ],
        )
        .unwrap();
        assert_eq!(
            (more, complete),
            (format!("{header}Bcc: d@x.org,\r\n e@x.org\r\n"), true)
        );
    }

    #[test]
    fn nobody_else_stays_in_the_header() {
        let header = "From: me@x.org\r\nTO: A <a@x.org>,\r\n b@x.org\r\nSubject: hi\r\ncc: c@x.org\r\nX: y\r\n";
        let bare = "From: me@x.org\r\nSubject: hi\r\nX: y\r\n";
        for recipients in [
            &["b@x.org"][..],
            &["a@x.org", "b@x.org"],
            &["d@x.org"],
            &["A@x.org", "b@x.org", "c@x.org"],
        ] {
            let (copy, complete) = rewritten(header, recipients).unwrap();
            assert_eq!(
                (copy, complete),
                (
                    format!("{bare}Bcc: {}\r\n", recipients.join(",\r\n ")),
                    false
                )
            );
        }
    }

    #[test]
    fn what_is_not_clear_is_left_out() {
        for to in [
            "undisclosed-recipients:;",
            "a@x.org (A)",
            "",
            "a@x.org\r\nTo: b@x.org",
            "J\u{fc} <a@x.org>",
        ] {
            let header = format!("From: me@x.org\r\nTo: {to}\r\n");
            let (copy, complete) = rewritten(&header, &["a@x.org", "b@x.org"]).unwrap();
            assert_eq!(
                (copy.as_str(), complete),
                ("From: me@x.org\r\nBcc: a@x.org,\r\n b@x.org\r\n", false),
                "{to:?}"
            );
        }
    }

    #[test]
    fn names_with_addresses_go() {
        let header =
            "From: me@x.org\r\nTo: \"b@evil.org,\" <a@x.org>, B <b@x.org>\r\nCc: C <c@x.org>\r\n";
        let (copy, complete) =
            rewritten(header, &["a@x.org", "b@x.org", "c@x.org", "d@x.org"]).unwrap();
        let expected =
            "From: me@x.org\r\nTo: a@x.org,\r\n b@x.org\r\nCc: C <c@x.org>\r\nBcc: d@x.org\r\n";
        assert_eq!((copy.as_str(), complete), (expected, true));
    }

    #[test]
    fn tricks_are_refused() {
        for header in [
            "From: me@x.org\r\nBcc: b@x.org\r\n",
            "From: me@x.org\r\nbCC: a@x.org\r\n",
            "From: me@x.org\r\nResent-To: b@x.org\r\n",
            "From: me@x.org\r\nApparently-To: b@x.org\r\n",
            "From: me@x.org\r\nBcc : b@x.org\r\n",
            "From: me@x.org\r\n\tBcc: b@x.org\r\n \r\n",
            "From: me@x.org\nBcc: b@x.org\r\n",
            "From: me@x.org\rBcc: b@x.org\r\n",
            "From: me@x.org\r\nX: y\0\r\n",
            " From: me@x.org\r\n",
            "From me@x.org\r\n",
            ": x\r\n",
            "From: me@x.org",
        ] {
            assert_eq!(
                rewritten(header, &["a@x.org"]).unwrap_err().kind,
                pr_types::ErrorKind::Invalid,
                "{header:?}"
            );
        }
        assert!(rewritten("From: me@x.org\r\nTo: a@x.org\r\n", &[]).is_err());
        assert!(
            rewritten(
                "From: me@x.org\r\nTo: a@x.org\r\n",
                &["a@x.org\r\nBcc: b@x.org"]
            )
            .is_err()
        );
    }

    #[test]
    fn notes_of_exchange_to_itself_do_not_come_from_a_sender() {
        let header = "X-MS-Exchange-Organization-BCC: b@x.org\r\nTo: a@x.org\r\n\
                      X-MS-TNEF-Correlator: <1@x>\r\nX-MS-Has-Attach: yes\r\n";
        let (copy, _) = rewritten(header, &["a@x.org"]).unwrap();
        assert_eq!(copy, "To: a@x.org\r\nX-MS-Has-Attach: yes\r\n");
    }

    /// Whatever the header and the envelope: the recipients of the result, read by another parser,
    /// are those of the envelope.
    #[test]
    fn exactly_the_envelope() {
        let mut rng = rand::rngs::SmallRng::seed_from_u64(7);
        let people = [
            "a@x.org",
            "\"b c\"@x.org",
            "d.e@y.org",
            "f@y.org",
            "g+h@z.example",
        ];
        let names = [
            "",
            "Anna ",
            "\"Doe, John\" ",
            "=?utf-8?B?w5xiZXI=?= ",
            "\"x@evil.org\" ",
            "John Q. Public ",
        ];
        let gaps = [",", ", ", ",\r\n ", " ,\t"];
        for _ in 0..3000 {
            let mut field = |name: &str| {
                let n = rng.random_range(0..4);
                let mut value = String::new();
                for i in 0..n {
                    let (who, called) = (
                        people.choose(&mut rng).unwrap(),
                        names.choose(&mut rng).unwrap(),
                    );
                    let gap = if i == 0 {
                        ""
                    } else {
                        gaps.choose(&mut rng).unwrap()
                    };
                    value += &if called.is_empty() {
                        format!("{gap}{who}")
                    } else {
                        format!("{gap}{called}<{who}>")
                    };
                }
                if n == 0 && rng.random_bool(0.8) {
                    String::new()
                } else {
                    format!("{name}: {value}\r\n")
                }
            };
            let header = format!(
                "From: me@x.org\r\n{}Subject: s\r\n{}",
                field("To"),
                field("Cc")
            );
            let n = rng.random_range(1..=people.len());
            let envelope: Vec<String> = people.sample(&mut rng, n).map(|p| p.to_string()).collect();
            let result = rewrite(header.as_bytes(), &envelope).unwrap();
            let read = pr_mime::parse_headers(&result.header);
            let mut got: Vec<String> = [read.to, read.cc, read.bcc]
                .concat()
                .into_iter()
                .map(|a| a.email)
                .collect();
            got.sort();
            got.dedup();
            let mut expected: Vec<String> = envelope.clone();
            expected.sort();
            let plain =
                |list: Vec<String>| list.iter().map(|e| e.replace('"', "")).collect::<Vec<_>>();
            assert_eq!(
                plain(got),
                plain(expected),
                "{header}{envelope:?}{}",
                String::from_utf8_lossy(&result.header)
            );
        }
    }
}
