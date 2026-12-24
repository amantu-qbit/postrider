//! Queries about messages that exist.

use super::super::model::Dice;
use super::letters::ODD;
use pr_mime::{parse_message, search_text};

/// What queries are made of.
#[derive(Default)]
pub struct Pool {
    words: Vec<String>,
    phrases: Vec<String>,
    subjects: Vec<String>,
    names: Vec<String>,
    addresses: Vec<String>,
    lists: Vec<String>,
    files: Vec<String>,
    ids: Vec<String>,
}

impl Pool {
    pub fn learn(&mut self, raw: &[u8]) {
        let parsed = parse_message(raw);
        let h = &parsed.headers;
        let text = search_text(parsed.body.text.as_deref(), parsed.body.html.as_deref());
        let split = |t: &str| -> Vec<String> {
            t.split_whitespace().take(400).map(str::to_owned).collect()
        };
        let (subject, text) = (split(&h.subject), split(&text));
        let pairs =
            |all: &[String]| -> Vec<String> { all.windows(2).map(|w| w.join(" ")).collect() };
        self.phrases.extend(
            pairs(&subject)
                .into_iter()
                .chain(pairs(&text).into_iter().step_by(7)),
        );
        self.subjects.extend(subject);
        self.words.extend(text.into_iter().step_by(5));
        for a in h.from.iter().chain(&h.to).chain(&h.cc).chain(&h.sender) {
            self.names.extend(
                a.name
                    .iter()
                    .flat_map(|n| [vec![n.clone()], split(n)].concat()),
            );
            self.addresses.push(a.email.clone());
        }
        self.lists.extend(h.list_id.clone());
        self.ids.extend(h.message_id.clone());
        self.files
            .extend(parsed.parts.iter().filter_map(|p| p.name.clone()));
    }

    fn text(&self, dice: &mut Dice) -> String {
        let from = match dice.below(8) {
            0 | 1 => &self.words,
            2 => &self.phrases,
            3 => &self.subjects,
            4 => &self.names,
            5 => {
                return (*dice.pick(&[
                    "invoice",
                    "order",
                    "meeting",
                    "please",
                    "unsubscribe",
                    "your",
                ]))
                .into();
            }
            _ => return (*dice.pick(ODD)).into(),
        };
        one(from, dice)
    }

    fn person(&self, dice: &mut Dice) -> String {
        match dice.below(6) {
            0 | 1 => one(&self.addresses, dice),
            2 => one(&self.addresses, dice)
                .rsplit_once('@')
                .map_or("x.example".into(), |(_, d)| format!("@{d}")),
            3 => one(&self.addresses, dice)
                .rsplit_once('@')
                .map_or("ann".into(), |(l, _)| format!("{l}@")),
            _ => one(&self.names, dice),
        }
    }

    fn term(&self, dice: &mut Dice) -> String {
        let quoted = |t: String| {
            let t = t.replace(['"', '\\'], " ");
            format!("\"{}\"", t.trim())
        };
        match dice.below(20) {
            0..=6 => quoted(self.text(dice)),
            7..=9 => format!(
                "subject:{}",
                quoted(if dice.one_in(2) {
                    one(&self.subjects, dice)
                } else {
                    self.text(dice)
                })
            ),
            10 | 11 => format!("from:{}", quoted(self.person(dice))),
            12 => format!("to:{}", quoted(self.person(dice))),
            13 => format!(
                "{}:{}",
                dice.pick(&["cc", "bcc", "to"]),
                quoted(self.person(dice))
            ),
            14 => {
                let list = one(&self.lists, dice);
                let part = if dice.one_in(2) {
                    list
                } else {
                    list.split('.').next().unwrap_or("x").to_owned()
                };
                format!("list:{}", quoted(part))
            }
            15 => "has:attachment".into(),
            16 => format!(
                "filename:{}",
                dice.pick(&["pdf", "doc", "docx", "xls", "xlsx", "zip", "csv", "7z"])
            ),
            17 => format!(
                "{}:{}",
                dice.pick(&["larger", "smaller"]),
                dice.pick(&["1k", "3k", "10k", "40k", "2000"])
            ),
            18 => format!("rfc822msgid:{}", one(&self.ids, dice)),
            _ => format!("deliveredto:{}", quoted(self.person(dice))),
        }
    }

    pub fn query(&self, dice: &mut Dice, depth: usize) -> String {
        if depth == 0 || dice.one_in(2) {
            return self.term(dice);
        }
        let (a, b) = (self.query(dice, depth - 1), self.query(dice, depth - 1));
        match dice.below(4) {
            0 => format!("({a} OR {b})"),
            1 => format!("({a} -{b})"),
            2 => format!("-({a} {b})"),
            _ => format!("({a} {b})"),
        }
    }
}

fn one(from: &[String], dice: &mut Dice) -> String {
    let word = if from.is_empty() {
        "x".to_owned()
    } else {
        dice.pick(from).clone()
    };
    word.chars().take(80).collect()
}
