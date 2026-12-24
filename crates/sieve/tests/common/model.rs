//! Mail, and what the search of the program would find in it. This is written from the description
//! of the search and not from the crate, so that both can be compared.

use super::Dice;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use pr_sieve::{AddressPart, Condition, Text};
use std::fmt::Write as _;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

#[derive(Debug, Clone, Default)]
pub struct Mail {
    pub id: String,
    /// Where it is delivered.
    pub me: String,
    pub subject: String,
    /// Name and address.
    pub from: (String, String),
    pub to: Vec<(String, String)>,
    pub cc: Vec<(String, String)>,
    /// Description and identifier.
    pub list: Option<(String, String)>,
    pub body: String,
    pub is_html: bool,
    /// Name and type.
    pub files: Vec<(String, String)>,
}

const WORDS: &[&str] = &[
    "invoice",
    "Invoices",
    "voice",
    "Rechnung",
    "Rechnungen",
    "Müller",
    "MÜLLER",
    "muller",
    "résumé",
    "Resume",
    "Übergabe",
    "über",
    "straße",
    "Straßenfest",
    "hóa",
    "đơn",
    "Ёлка",
    "елка",
    "счёт",
    "Λογαριασμός",
    "日本語",
    "100",
    "2026",
    "A1",
    "a",
    "I",
    "the",
    "Boss",
    "boss's",
    "re",
    "Re",
    "C++",
    "Q&A",
    "50%",
    "x_y",
    "e-mail",
    "email",
    "naïve",
    "façade",
    "Zürich",
    "zurich",
    "São",
    "Paulo",
    "İstanbul",
    "istanbul",
    "Ærø",
    "ærø",
    "smörgåsbord",
    "piñata",
    "pinata",
    "Ça",
    "va",
    "fin.",
    "$100",
    "€",
    "#42",
    "*star*",
    "[tag]",
    "(note)",
    "{x}",
    "${x}",
    "a|b",
    "^top",
    "back\\slash",
    "\"quoted\"",
    "what?",
    "1.5",
    "~",
    "user@example.org",
    "https://example.org/?q=1&r=2",
    "ΛΟΓΑΡΙΑΣΜΟΣ",
    "έτος",
    "हिन्दी",
    "नमस्ते",
    "ภาษาไทย",
    "가격",
    "1000₽",
    "5 µm",
    "re\u{301}sume\u{301}",
    "Đà",
    "Nẵng",
    "Kraków",
    "łódź",
];
const GLUE: &[&str] = &[
    " ", " ", " ", " ", " ", " ", "  ", ", ", ": ", " – ", "-", "/", "... ", "\u{a0}", "“", "” ",
    " «", "» ", "…", ". ", "\t", "'", "’",
];
const NAMES: &[&str] = &[
    "Jürgen Müller",
    "Jose García",
    "José Garcia",
    "ANNA SCHMIDT",
    "Newsletter",
    "Zoë",
    "О. Ёлкин",
    "Bank of Springfield",
    "no name",
    "",
];
const LOCALS: &[&str] = &[
    "jm",
    "jose.garcia",
    "anna+shop",
    "news",
    "noreply",
    "Boss",
    "o_yolkin",
    "a",
];
const DOMAINS: &[&str] = &[
    "example.org",
    "mail.example.org",
    "example.com",
    "bank.example",
    "xn--mller-kva.example",
];
const FILES: &[(&str, &str)] = &[
    ("report.pdf", "application/pdf"),
    ("Rechnung 2026.PDF", "application/pdf"),
    ("photo.jpg", "image/jpeg"),
    (
        "table.xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ),
    ("archive.zip", "application/zip"),
    ("Übersicht.docx", "application/octet-stream"),
    (
        "Pra\u{308}sentation \u{41a}\u{440}\u{430}\u{438}\u{306}.pdf",
        "application/pdf",
    ),
];

pub fn phrase(dice: &mut Dice, most: usize) -> String {
    let mut out = String::new();
    for _ in 0..=dice.below(most) {
        if !out.is_empty() {
            out.push_str(dice.pick(GLUE));
        }
        out.push_str(dice.pick(WORDS));
    }
    out
}

impl Mail {
    pub fn random(dice: &mut Dice, id: &str, me: &str) -> Self {
        let person = |dice: &mut Dice| {
            let address = format!("{}@{}", dice.pick(LOCALS), dice.pick(DOMAINS));
            ((*dice.pick(NAMES)).to_owned(), address)
        };
        let from = person(dice);
        let mut to: Vec<_> = (0..dice.below(3)).map(|_| person(dice)).collect();
        if !dice.one_in(4) {
            to.push((String::new(), me.to_owned()));
        }
        Self {
            id: id.to_owned(),
            me: me.to_owned(),
            subject: phrase(dice, 6),
            from,
            to,
            cc: (0..dice.below(2)).map(|_| person(dice)).collect(),
            list: dice.one_in(3).then(|| {
                let id = format!("{}.lists.example.org", dice.pick(LOCALS));
                ((*dice.pick(NAMES)).to_owned(), id)
            }),
            body: (0..=dice.below(4))
                .map(|_| phrase(dice, 12) + "\n")
                .collect(),
            is_html: dice.one_in(3),
            files: match dice.below(4) {
                0 => vec![*dice.pick(FILES)],
                1 => vec![*dice.pick(FILES), *dice.pick(FILES)],
                _ => Vec::new(),
            }
            .into_iter()
            .map(|(name, mime)| (name.to_owned(), mime.to_owned()))
            .collect(),
        }
    }

    pub fn raw(&self) -> Vec<u8> {
        let people = |people: &[(String, String)]| {
            let people = people.iter().map(|(name, address)| match name.is_ascii() {
                true => written(&(name.clone(), address.clone())),
                false => format!("{} <{address}>", encoded(name)),
            });
            people.collect::<Vec<_>>().join(",\r\n ")
        };
        let mut out = String::new();
        let _ = write!(
            out,
            "Message-ID: <{}>\r\nDate: Wed, 23 Dec 2026 10:00:00 +0000\r\n",
            self.id
        );
        let _ = write!(
            out,
            "From: {}\r\n",
            people(std::slice::from_ref(&self.from))
        );
        for (field, list) in [("To", &self.to), ("Cc", &self.cc)] {
            if !list.is_empty() {
                let _ = write!(out, "{field}: {}\r\n", people(list));
            }
        }
        if let Some((name, id)) = &self.list {
            let _ = write!(out, "List-Id: {} <{id}>\r\n", encoded(name));
        }
        let _ = write!(
            out,
            "Subject: {}\r\nMIME-Version: 1.0\r\n",
            encoded(&self.subject)
        );
        let text = if self.is_html {
            let escape = |t: &str| {
                t.replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('ü', "&uuml;")
            };
            let lines: String = self
                .body
                .lines()
                .map(|l| format!("<p>{}</p>\n", escape(l)))
                .collect();
            format!("<html><head><style>hidden {{}}</style></head><body>{lines}</body></html>")
        } else {
            self.body.clone()
        };
        let kind = if self.is_html { "html" } else { "plain" };
        let part = format!(
            "Content-Type: text/{kind}; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n",
            lines(&STANDARD.encode(text.replace('\n', "\r\n")))
        );
        if self.files.is_empty() {
            return (out + &part).into_bytes();
        }
        out += "Content-Type: multipart/mixed; boundary=\"=_b\"\r\n\r\n";
        out += &format!("--=_b\r\n{part}");
        for (name, mime) in &self.files {
            // Outlook writes names like this, others as RFC 2231 wants it.
            let (parameter, name) = match name.is_ascii() {
                true => ("filename", format!("\"{name}\"")),
                false => {
                    let hex = name
                        .bytes()
                        .map(|b| match b.is_ascii_alphanumeric() || b == b'.' {
                            true => char::from(b).to_string(),
                            false => format!("%{b:02X}"),
                        });
                    ("filename*", format!("utf-8''{}", hex.collect::<String>()))
                }
            };
            let _ = write!(
                out,
                "--=_b\r\nContent-Type: {mime}\r\nContent-Disposition: attachment; {parameter}={name}\r\n\
                 Content-Transfer-Encoding: base64\r\n\r\nAAECAw==\r\n"
            );
        }
        out += "--=_b--\r\n";
        out.into_bytes()
    }

    /// What the search would say. `size` is what the server says the size is.
    pub fn matches(&self, condition: &Condition, size: u64) -> bool {
        let is = |c: &Condition| self.matches(c, size);
        match condition {
            Condition::All(parts) => parts.iter().all(is),
            Condition::Any(parts) => parts.iter().any(is),
            Condition::Not(part) => !is(part),
            Condition::Header { fields, text } => fields.iter().any(|field| match &**field {
                "Subject" => compare(text, &self.subject),
                "Message-ID" => compare(text, &format!("<{}>", self.id)),
                field if matches!(text, Text::Is(_)) => {
                    let people: Vec<_> = self.people(field).map(written).collect();
                    compare(text, &people.join(", "))
                }
                field => self.people(field).any(|(name, address)| {
                    compare(text, name)
                        || compare(text, address)
                        || matches!(text, Text::Words(_))
                            && compare(text, &format!("{name} {address}"))
                }),
            }),
            Condition::Address { fields, part, text } => fields.iter().any(|field| {
                self.people(field).any(|(_, address)| {
                    let (local, domain) = address.split_once('@').unwrap();
                    compare(
                        text,
                        match part {
                            AddressPart::All => address,
                            AddressPart::Local => local,
                            AddressPart::Domain => domain,
                        },
                    )
                })
            }),
            Condition::DeliveredTo(text) => compare(&Text::Part(text.clone()), &self.me),
            Condition::List(text) => {
                let id = self.list.as_ref().map(|(_, id)| id.as_str());
                id.is_some_and(|id| compare(&Text::Part(text.clone()), id))
            }
            Condition::Body(text) => match text {
                // Lines are paragraphs, which may stand apart in a web page.
                Text::Part(_) => self.body.lines().any(|l| compare(text, l)),
                _ => compare(text, &self.body),
            },
            Condition::HasAttachment => !self.files.is_empty(),
            Condition::Filename(text) => self
                .files
                .iter()
                .any(|(name, _)| compare(&Text::Part(text.clone()), name)),
            Condition::Larger(n) => size > *n,
            Condition::Smaller(n) => size < *n,
            Condition::OnlyHere(_) => panic!("no server knows this"),
        }
    }

    fn people(&self, field: &str) -> impl Iterator<Item = &(String, String)> {
        let people = match field {
            "From" => std::slice::from_ref(&self.from),
            "To" => &self.to,
            "Cc" => &self.cc,
            _ => &[],
        };
        people.iter()
    }
}

/// As it stands in a header field, but decoded.
fn written((name, address): &(String, String)) -> String {
    match name.is_empty() {
        true => address.clone(),
        false if name.is_ascii() => format!("\"{name}\" <{address}>"),
        false => format!("{name} <{address}>"),
    }
}

/// Without case, and Latin letters without accents. This is what the index of the program does.
fn fold(text: &str) -> String {
    let lower = text
        .nfc()
        .flat_map(char::to_lowercase)
        .filter(|c| !('\u{300}'..'\u{370}').contains(c));
    lower
        .map(|c| match c.nfd().next().unwrap() {
            latin if latin.is_ascii_alphabetic() => latin,
            _ if c == 'ς' => 'σ',
            _ => c,
        })
        .collect()
}

fn words(text: &str) -> Vec<String> {
    let folded = fold(text);
    let is_letter = |c: char| c.is_alphanumeric() || is_combining_mark(c) || c == '₽';
    let words = folded.split(|c| !is_letter(c)).filter(|w| !w.is_empty());
    words.map(str::to_owned).collect()
}

pub fn compare(text: &Text, value: &str) -> bool {
    let spaces = |t: &str| fold(t).split_whitespace().collect::<Vec<_>>().join(" ");
    match text {
        Text::Words(text) => {
            let (wanted, there) = (words(text), words(value));
            !wanted.is_empty() && there.windows(wanted.len()).any(|w| w == wanted)
        }
        Text::Part(text) => spaces(value).contains(&spaces(text)),
        Text::Is(text) => spaces(value) == spaces(text),
    }
}

/// Encoded words of at most 75 characters.
pub fn encoded(text: &str) -> String {
    if text.is_ascii() && text.len() < 60 && !text.contains(['\t', '=']) && !text.contains("  ") {
        return text.to_owned();
    }
    let mut out = Vec::new();
    let mut part = String::new();
    for c in text.chars() {
        if part.len() + c.len_utf8() > 42 {
            out.push(std::mem::take(&mut part));
        }
        part.push(c);
    }
    out.push(part);
    let words = out
        .iter()
        .map(|p| format!("=?utf-8?B?{}?=", STANDARD.encode(p)));
    words.collect::<Vec<_>>().join("\r\n ")
}

fn lines(text: &str) -> String {
    let lines = text
        .as_bytes()
        .chunks(76)
        .map(|l| str::from_utf8(l).unwrap());
    lines.collect::<Vec<_>>().join("\r\n")
}

/// A condition that has a good chance to be true for one of these messages.
pub fn condition(dice: &mut Dice, mails: &[Mail], depth: usize) -> Condition {
    let mail = dice.pick(mails).clone();
    if depth > 0 && dice.one_in(3) {
        let parts = (0..=dice.below(3))
            .map(|_| condition(dice, mails, depth - 1))
            .collect();
        return match dice.below(3) {
            0 => Condition::All(parts),
            1 => Condition::Any(parts),
            _ => Condition::Not(Box::new(Condition::Any(parts))),
        };
    }
    let person = dice
        .pick(&[&mail.to[..], &mail.cc, std::slice::from_ref(&mail.from)].concat())
        .clone();
    let field = *dice.pick(&["From", "To", "Cc"]);
    match dice.below(17) {
        0..4 => {
            let text = disguise(dice, &mail.subject);
            Condition::header(&["Subject"], text)
        }
        4..7 => {
            let value = if dice.one_in(2) { person.0 } else { person.1 };
            Condition::header(
                &["From", "To", "Cc"][dice.below(3)..],
                disguise(dice, &value),
            )
        }
        7 => {
            let (local, domain) = person.1.split_once('@').unwrap();
            let (part, value) = match dice.below(3) {
                0 => (AddressPart::All, &*person.1),
                1 => (AddressPart::Local, local),
                _ => (AddressPart::Domain, domain),
            };
            Condition::Address {
                fields: vec![field.into()],
                part,
                text: disguise(dice, value),
            }
        }
        8 => match mail.list {
            Some((_, id)) => Condition::List(piece(dice, &id)),
            None => Condition::message_id(&mail.id),
        },
        9..11 => {
            let line = mail.body.lines().next().unwrap().to_owned();
            Condition::Body(disguise(dice, &line))
        }
        11 => match mail.files.first() {
            Some((name, _)) => Condition::Filename(piece(dice, name)),
            None => Condition::HasAttachment,
        },
        12 => Condition::Larger(dice.below(4000) as u64),
        13 => Condition::Smaller(dice.below(4000) as u64),
        14 => Condition::DeliveredTo(piece(dice, &mail.me)),
        _ => {
            let line = mail.body.lines().next().unwrap();
            let file = mail.files.first().map_or("", |(name, _)| name);
            let value = *dice.pick(&[&*mail.subject, &person.0, line, file]);
            let (Text::Words(text) | Text::Part(text) | Text::Is(text)) = disguise(dice, value);
            Condition::anywhere(&text)
        }
    }
}

/// Some of the text, as somebody would type it.
fn disguise(dice: &mut Dice, value: &str) -> Text {
    let text = match dice.below(3) {
        0 => {
            let words: Vec<&str> = value.split_whitespace().collect();
            let start = dice.below(words.len().max(1));
            let end = (start + 1 + dice.below(3)).min(words.len());
            words
                .get(start..end)
                .map_or_else(String::new, |w| w.join(" "))
        }
        1 => piece(dice, value),
        _ => value.to_owned(),
    };
    let text = match dice.below(4) {
        0 => text.to_uppercase(),
        1 => fold(&text),
        _ => text,
    };
    match dice.below(5) {
        0 => Text::Is(text),
        1 | 2 => Text::Part(text),
        _ => Text::Words(text),
    }
}

fn piece(dice: &mut Dice, value: &str) -> String {
    // Nobody types half a letter.
    let chars: Vec<char> = value.nfc().collect();
    let start = dice.below(chars.len().max(1));
    let end = (start + 1 + dice.below(8)).min(chars.len());
    chars
        .get(start..end)
        .map_or_else(String::new, |c| c.iter().collect())
}
