//! Address books as vCard files, versions 2.1, 3.0 and 4.0.

use crate::charset;
use crate::headers::address::clean_email;
use crate::headers::field::clean_line;
use crate::lines::{Line, escape, lines, split, unescape, unfold};
use std::fmt::Write;

/// The lines of a card that are of interest here.
const FIELDS: &[&str] = &["FN", "N", "NICKNAME", "ORG", "EMAIL"];
/// How many of them are kept of each card. There is no limit for a file: whoever has a large address
/// book wants all of it.
const MAX_FIELDS: usize = 500;
/// Addresses of one person.
const MAX_EMAILS: usize = 100;

/// A person, as far as a mail program is concerned.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VCard {
    /// As it is shown. Empty if the card has only an address.
    pub name: String,
    /// The preferred one first.
    pub emails: Vec<String>,
}

/// Reads all cards of a file. Those without an address are included, so that the caller can say
/// how many were skipped.
pub fn parse_vcards(data: &[u8]) -> Vec<VCard> {
    let text = charset::decode(&unfold(data), None, false);
    let mut out = Vec::new();
    let mut card: Vec<Line> = Vec::new();
    let mut depth = 0usize;
    for line in lines(&text) {
        let is_card = line.value.trim().eq_ignore_ascii_case("VCARD");
        match line.name.as_str() {
            "BEGIN" if is_card => {
                // A card inside of another one describes an assistant or a company.
                depth += 1;
                if depth == 1 {
                    card.clear();
                }
            }
            "END" if is_card => {
                if depth == 1 {
                    out.push(read(&card));
                }
                depth = depth.saturating_sub(1);
            }
            name if depth == 1 && card.len() < MAX_FIELDS && FIELDS.contains(&name) => {
                card.push(line);
            }
            _ => {}
        }
    }
    out
}

fn read(card: &[Line]) -> VCard {
    let text = |name: &str| {
        card.iter()
            .filter(|l| l.name == name)
            .map(|l| clean_line(&unescape(&value(l))))
            .find(|t| !t.is_empty())
    };
    let mut emails: Vec<(u32, String)> = Vec::new();
    for line in card.iter().filter(|l| l.name == "EMAIL").take(MAX_EMAILS) {
        let email = clean_email(&unescape(&value(line)));
        if email.contains('@') && !emails.iter().any(|(_, e)| e.eq_ignore_ascii_case(&email)) {
            emails.push((rank(line), email));
        }
    }
    emails.sort_by_key(|(rank, _)| *rank);
    let name = text("FN")
        .or_else(|| structured_name(card))
        .or_else(|| text("NICKNAME"))
        .or_else(|| {
            let org = card.iter().find(|l| l.name == "ORG").map(value)?;
            let org = clean_line(&unescape(split(&org, ';').first()?));
            (!org.is_empty()).then_some(org)
        });
    VCard {
        name: name.unwrap_or_default(),
        emails: emails.into_iter().map(|(_, e)| e).collect(),
    }
}

/// `N:Family;Given;Middle;Prefix;Suffix` in the order in which people say it.
fn structured_name(card: &[Line]) -> Option<String> {
    let value = card.iter().find(|l| l.name == "N").map(value)?;
    let parts: Vec<String> = split(&value, ';')
        .into_iter()
        .map(|p| clean_line(&unescape(p)))
        .collect();
    let part = |i: usize| parts.get(i).map(String::as_str).unwrap_or_default();
    let name = [part(3), part(1), part(2), part(0), part(4)].join(" ");
    let name = clean_line(&name);
    (!name.is_empty()).then_some(name)
}

/// Position among the addresses of a person: `PREF=1` in version 4, `TYPE=pref` before.
fn rank(line: &Line) -> u32 {
    if let Some(n) = line.param("PREF").and_then(|p| p.parse().ok()) {
        return n;
    }
    let types = line
        .params
        .iter()
        .filter(|(n, _)| n == "TYPE")
        .flat_map(|(_, v)| v.split(','));
    if types
        .into_iter()
        .any(|t| t.trim().eq_ignore_ascii_case("pref"))
    {
        0
    } else {
        1000
    }
}

/// The value with the encodings of version 2.1 removed.
fn value(line: &Line) -> String {
    let has = |name: &str, value: &str| {
        line.params
            .iter()
            .any(|(n, v)| (n == name || n == "TYPE") && v.eq_ignore_ascii_case(value))
    };
    if !has("ENCODING", "QUOTED-PRINTABLE") {
        return line.value.clone();
    }
    let mut bytes = Vec::new();
    let mut rest = line.value.as_bytes();
    while let Some((&b, tail)) = rest.split_first() {
        let hex = tail
            .get(..2)
            .filter(|h| b == b'=' && h.iter().all(u8::is_ascii_hexdigit));
        match hex
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            Some(v) => {
                bytes.push(v);
                rest = tail.get(2..).unwrap_or_default();
            }
            None => {
                bytes.push(b);
                rest = tail;
            }
        }
    }
    charset::decode(&bytes, line.param("CHARSET"), false)
}

/// Writes an address book in version 3.0, which every program can read.
pub fn write_vcards<'a>(cards: impl IntoIterator<Item = &'a VCard>) -> String {
    let mut out = String::new();
    for card in cards {
        let name = if card.name.is_empty() {
            card.emails.first().map_or("", String::as_str)
        } else {
            &card.name
        };
        // Required, but there is no telling which part of the name is which.
        let structured = format!("{};;;;", escape(name));
        let _ = write!(out, "BEGIN:VCARD\r\nVERSION:3.0\r\n");
        Line::new("N", structured).write(&mut out);
        Line::new("FN", escape(name)).write(&mut out);
        for email in &card.emails {
            Line::new("EMAIL", escape(email))
                .with("TYPE", "INTERNET")
                .write(&mut out);
        }
        out.push_str("END:VCARD\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(name: &str, emails: &[&str]) -> VCard {
        VCard {
            name: name.into(),
            emails: emails.iter().map(|e| (*e).to_owned()).collect(),
        }
    }

    #[test]
    fn versions_and_programs() {
        let old = "BEGIN:VCARD\r\nVERSION:2.1\r\nN;CHARSET=ISO-8859-1;ENCODING=QUOTED-PRINTABLE:M=FCller;J=FCr=\r\ngen;;Dr.\r\nEMAIL;INTERNET:j@x.org\r\nEMAIL;PREF;INTERNET:pref@x.org\r\nPHOTO;JPEG;ENCODING=BASE64:/9j/4AAQ\r\n AAAA\r\n\r\nEND:VCARD\r\n";
        assert_eq!(
            parse_vcards(old.as_bytes()),
            [card(
                "Dr. J\u{fc}rgen M\u{fc}ller",
                &["pref@x.org", "j@x.org"]
            )]
        );
        let apple = "BEGIN:VCARD\nVERSION:3.0\nN:Doe;Ann\\, Dr.;;;\nFN:Ann\\, Dr. Doe\nORG:X;Y\nitem1.EMAIL;type=INTERNET;type=pref:ann@x.org\nitem1.X-ABLabel:_$!<Other>!$_\nEMAIL;type=INTERNET;type=HOME:ANN@x.org\nEND:VCARD\nBEGIN:VCARD\nVERSION:3.0\nORG:ACME\\; Inc.;Sales\nEND:VCARD";
        assert_eq!(
            parse_vcards(apple.as_bytes()),
            [
                card("Ann, Dr. Doe", &["ann@x.org"]),
                card("ACME; Inc.", &[])
            ]
        );
        let new = "BEGIN:VCARD\r\nVERSION:4.0\r\nFN;LANGUAGE=de:\u{674e}\u{96f7}\r\nEMAIL;PREF=2:b@x.org\r\nEMAIL;PREF=1:a@x.org\r\nRELATED;VALUE=text:x\r\nEND:VCARD\r\n";
        assert_eq!(
            parse_vcards(new.as_bytes()),
            [card("\u{674e}\u{96f7}", &["a@x.org", "b@x.org"])]
        );
        let nested = "BEGIN:VCARD\nFN:Boss\nAGENT:\nBEGIN:VCARD\nFN:Helper\nEMAIL:h@x.org\nEND:VCARD\nEMAIL:b@x.org\nEND:VCARD\n";
        assert_eq!(
            parse_vcards(nested.as_bytes()),
            [card("Boss", &["b@x.org"])]
        );
        let utf16: Vec<u8> = format!("\u{feff}{new}")
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(parse_vcards(&utf16).len(), 1);
    }

    #[test]
    fn what_we_write_can_be_read() {
        let cards = [
            card(
                "Ann \"Q\" Doe, Jr.; x \\ y",
                &[
                    "ann@x.org",
                    "a.very.long.address.that.does.not.fit.into.one.line.of.the.file@example.org",
                ],
            ),
            card(
                "\u{674e}\u{96f7} ".repeat(40).trim_end(),
                &["j\u{fc}rgen@m\u{fc}nchen.de"],
            ),
            card("only@x.org", &["only@x.org"]),
        ];
        let text = write_vcards(&cards);
        assert!(text.lines().all(|l| l.len() <= 75), "{text}");
        assert_eq!(parse_vcards(text.as_bytes()), cards);
        assert_eq!(
            parse_vcards(write_vcards(&[card("", &["b@x.org"])]).as_bytes()),
            [card("b@x.org", &["b@x.org"])]
        );
    }

    #[test]
    fn a_large_address_book_is_complete() {
        let one = |i: usize| {
            let notes = "NOTE:x\r\n".repeat(9);
            format!("BEGIN:VCARD\r\nFN:P{i}\r\nEMAIL:p{i}@x.org\r\n{notes}END:VCARD\r\n")
        };
        let all: String = (0..120_000).map(one).collect();
        let cards = parse_vcards(all.as_bytes());
        assert_eq!(cards.len(), 120_000);
        assert_eq!(cards[119_999], card("P119999", &["p119999@x.org"]));
        // One person cannot fill the memory.
        let long = format!(
            "BEGIN:VCARD\nFN:x\n{}END:VCARD",
            "EMAIL:a@x.org\nTEL:1\n".repeat(100_000)
        );
        assert_eq!(parse_vcards(long.as_bytes()), [card("x", &["a@x.org"])]);
    }

    #[test]
    fn damaged_files() {
        for text in [
            "",
            "BEGIN:VCARD",
            "END:VCARD",
            "BEGIN:VCARD\nEMAIL:none\nEND:VCARD",
            "EMAIL:a@b.c",
            "BEGIN:VCARD\nN;ENCODING=QUOTED-PRINTABLE:=\nEND:VCARD\nEND:VCARD",
        ] {
            assert!(
                parse_vcards(text.as_bytes())
                    .iter()
                    .all(|c| c.emails.is_empty()),
                "{text}"
            );
        }
        parse_vcards("BEGIN:VCARD\n".repeat(100_000).as_bytes());
    }
}
