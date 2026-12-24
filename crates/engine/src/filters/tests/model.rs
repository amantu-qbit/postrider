//! A message, what our index would find in it, and what a server makes of it that applies rules as
//! `pr-sieve` describes them.

use bytes::Bytes;
use pr_sieve::{Action, AddressPart, Capabilities, Condition, Outcome, Rule, Text, assess};
use pr_store::{Expr, Term};
use std::collections::BTreeSet;

/// Small numbers that are the same in every run.
pub struct Dice(pub u64);

impl Dice {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % n
    }
    pub fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }
    pub fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len())]
    }
}

#[derive(Debug, Clone, Default)]
pub struct Mail {
    /// Name and address.
    pub from: (String, String),
    pub to: Vec<String>,
    pub subject: String,
    pub text: String,
    /// Names of files, all marked as attachments.
    pub files: Vec<String>,
    pub size: u64,
    /// Only this computer knows it.
    pub important: bool,
    pub headers: Vec<(String, String)>,
}

impl Mail {
    /// As it comes over the wire. No two messages with different subjects are the same.
    pub fn raw(&self) -> Bytes {
        let mut out = format!(
            "From: {} <{}>\r\nTo: {}\r\nSubject: {}\r\nMessage-ID: <{}@fake.example>\r\n\
             Date: Wed, 23 Dec 2026 09:00:00 +0000\r\nMIME-Version: 1.0\r\n",
            self.from.0,
            self.from.1,
            self.to.join(", "),
            self.subject,
            self.subject.replace(' ', ".")
        );
        for (name, value) in &self.headers {
            out += &format!("{name}: {value}\r\n");
        }
        if self.files.is_empty() {
            out += &format!("Content-Type: text/plain\r\n\r\n{}\r\n", self.text);
            return out.into();
        }
        out += "Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\nContent-Type: text/plain\r\n\r\n";
        out += &self.text;
        for file in &self.files {
            out += &format!(
                "\r\n--b\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; \
                 filename=\"{file}\"\r\n\r\nx"
            );
        }
        out += "\r\n--b--\r\n";
        out.into()
    }
}

fn words(text: &str) -> Vec<String> {
    let text = text.to_lowercase();
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

fn has(text: &str, phrase: &str) -> bool {
    let (text, phrase) = (words(text), words(phrase));
    !phrase.is_empty() && text.windows(phrase.len()).any(|w| w == phrase)
}

fn compare(text: &Text, value: &str) -> bool {
    match text {
        Text::Words(wanted) => has(value, wanted),
        Text::Part(part) => value.to_lowercase().contains(&part.to_lowercase()),
        Text::Is(all) => value.eq_ignore_ascii_case(all),
    }
}

impl Mail {
    fn field(&self, name: &str) -> Vec<String> {
        match name {
            "Subject" => vec![self.subject.clone()],
            "From" => vec![format!("{} <{}>", self.from.0, self.from.1)],
            "To" => self.to.clone(),
            "Content-Type" => vec![
                if self.files.is_empty() {
                    "text/plain"
                } else {
                    "multipart/mixed"
                }
                .into(),
            ],
            other => {
                let same = self.headers.iter().filter(|(n, _)| n == other);
                same.map(|(_, v)| v.clone()).collect()
            }
        }
    }

    fn addresses(&self, name: &str) -> Vec<String> {
        match name {
            "From" => vec![self.from.1.clone()],
            "To" => self.to.clone(),
            _ => Vec::new(),
        }
    }

    /// What a server sees.
    pub fn fits(&self, c: &Condition) -> bool {
        match c {
            Condition::All(all) => all.iter().all(|c| self.fits(c)),
            Condition::Any(any) => any.iter().any(|c| self.fits(c)),
            Condition::Not(c) => !self.fits(c),
            Condition::Header { fields, text } => fields
                .iter()
                .flat_map(|f| self.field(f))
                .any(|v| compare(text, &v)),
            Condition::Address { fields, part, text } => {
                let mut all = fields.iter().flat_map(|f| self.addresses(f));
                all.any(|a| {
                    let (local, domain) = a.split_once('@').unwrap();
                    compare(
                        text,
                        match part {
                            AddressPart::All => &a,
                            AddressPart::Local => local,
                            AddressPart::Domain => domain,
                        },
                    )
                })
            }
            Condition::DeliveredTo(_) | Condition::List(_) => false,
            Condition::Body(text) => compare(text, &self.text),
            Condition::HasAttachment => !self.files.is_empty(),
            Condition::Filename(part) => {
                let part = Text::Part(part.clone());
                self.files.iter().any(|f| compare(&part, f))
            }
            Condition::Larger(n) => self.size > *n,
            Condition::Smaller(n) => self.size < *n,
            Condition::OnlyHere(_) => panic!("no server knows this"),
        }
    }

    /// What our index says.
    pub fn meets(&self, e: &Expr) -> bool {
        let person = |who: &str, all: &[&str]| match who.rsplit_once('@') {
            Some(("", domain)) => all.iter().any(|a| a.ends_with(&format!("@{domain}"))),
            Some(_) => all.contains(&who),
            None => all.iter().any(|a| has(a, who)),
        };
        match e {
            Expr::All(all) => all.iter().all(|e| self.meets(e)),
            Expr::Any(any) => any.iter().any(|e| self.meets(e)),
            Expr::Not(e) => !self.meets(e),
            Expr::Is(term) => match term {
                Term::Anywhere(p) => {
                    let mut texts = [&self.subject, &self.from.0, &self.from.1, &self.text]
                        .into_iter()
                        .chain(&self.to)
                        .chain(&self.files);
                    texts.any(|t| has(t, &p.text))
                }
                Term::Subject(p) => has(&self.subject, &p.text),
                Term::From(who) if who.contains('@') => person(who, &[&self.from.1]),
                Term::From(who) => person(who, &[&self.from.0, &self.from.1]),
                Term::To(who) => {
                    let to: Vec<&str> = self.to.iter().map(String::as_str).collect();
                    person(who, &to)
                }
                Term::HasAttachment => !self.files.is_empty(),
                Term::Filename(name) => self.files.iter().any(|f| has(f, name)),
                Term::Important => self.important,
                Term::Larger(n) => self.size >= *n,
                Term::Smaller(n) => self.size < *n,
                Term::Everywhere => true,
                other => panic!("the model does not know {other:?}"),
            },
        }
    }
}

/// What has become of a message.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fate {
    pub flags: BTreeSet<String>,
    /// `None` for the inbox.
    pub place: Option<String>,
    pub sent: BTreeSet<String>,
}

/// Apply rules as the scripts of `pr-sieve` do.
pub fn deliver(rules: &[Rule], outcomes: &[Outcome], mail: &Mail) -> Fate {
    let mut fate = Fate::default();
    for (rule, outcome) in rules.iter().zip(outcomes) {
        if !outcome.on_server || !mail.fits(&rule.condition) {
            continue;
        }
        for action in &rule.actions {
            match action {
                Action::File(name) | Action::Trash(name) => fate.place = Some(name.clone()),
                Action::Keep => fate.place = None,
                Action::Copy(_) | Action::OnlyHere(_) => panic!("{action:?} is not used"),
                Action::Flag(flag) => drop(fate.flags.insert(flag.clone())),
                Action::Redirect(to) => drop(fate.sent.insert(to.clone())),
            }
        }
        if rule.stop {
            break;
        }
    }
    fate
}

/// What a server with these extensions says to the rules.
pub fn outcomes(rules: &[Rule], caps: &Capabilities) -> Vec<Outcome> {
    assess(rules, caps)
}

pub const EVERYTHING: &str = "fileinto copy imap4flags variables regex mailbox include vacation date \
                              relational body mime envelope";

pub fn caps(extensions: &str) -> Capabilities {
    let mut caps = Capabilities::default();
    caps.implementation = "Model".into();
    caps.extensions = extensions.split_whitespace().map(str::to_owned).collect();
    caps
}

const WORDS: &[&str] = &["alpha", "beta", "gamma", "delta"];
const PEOPLE: &[(&str, &str)] = &[
    ("Ann Alpha", "ann@x.test"),
    ("Bob", "bob@x.test"),
    ("Beta News", "news@y.test"),
    ("", "carol@z.test"),
];

impl Mail {
    pub fn random(dice: &mut Dice) -> Self {
        let text = |dice: &mut Dice| {
            let n = dice.below(3) + 1;
            let all: Vec<&str> = (0..n).map(|_| *dice.pick(WORDS)).collect();
            all.join(" ")
        };
        let (name, address) = *dice.pick(PEOPLE);
        Self {
            from: (name.into(), address.into()),
            to: vec!["me@example.com".into()],
            subject: text(dice),
            text: text(dice),
            files: match dice.below(6) {
                0 => vec![format!("{}.pdf", dice.pick(WORDS))],
                1 => vec![format!("{}s.zip", dice.pick(WORDS))],
                _ => Vec::new(),
            },
            size: 500 + dice.below(4) as u64 * 500,
            important: dice.one_in(3),
            headers: match dice.below(12) {
                0 => vec![("Auto-Submitted".into(), "auto-replied".into())],
                _ => Vec::new(),
            },
        }
    }
}

/// A search that some of these messages meet. `known`: without anything that no server knows.
pub fn query(dice: &mut Dice, depth: usize, known: bool) -> String {
    if depth > 0 && dice.one_in(3) {
        let (a, b) = (query(dice, depth - 1, known), query(dice, depth - 1, known));
        return match dice.below(3) {
            0 => format!("({a} {b})"),
            1 => format!("({a} OR {b})"),
            _ => format!("({a} -({b}))"),
        };
    }
    let word = *dice.pick(WORDS);
    match dice.below(if known { 11 } else { 13 }) {
        0..=2 => format!("subject:{word}"),
        3 | 4 => format!(
            "from:{}",
            dice.pick(&["ann", "bob", "news", "@x.test", "bob@x.test"])
        ),
        5 | 6 => word.to_owned(),
        7 => "has:attachment".into(),
        8 => "filename:pdf".into(),
        9 => format!("larger:{}", 1000 + dice.below(2) * 500),
        10 => "in:anywhere".into(),
        11 => "is:important".into(),
        _ => format!("filename:{word}"),
    }
}
