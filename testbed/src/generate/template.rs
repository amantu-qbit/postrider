//! Text with alternatives and gaps.
//!
//! `{Hi|Hello} [you], see you on [day]!` picks one of the alternatives, which can be nested, and
//! fills the gaps. A gap has the same value everywhere in a conversation, so that people talk about
//! the same day. `[day2]` is another day than `[day]`. `[3-9]` is a number. A backslash takes away
//! the special meaning of the next character.

use super::rng::Rng;
use super::words;

/// What the gaps stand for in one conversation.
#[derive(Debug, Clone, Default)]
pub(super) struct Story {
    seed: u64,
    known: Vec<(&'static str, String)>,
}

impl Story {
    pub fn new(rng: &mut Rng) -> Self {
        Self {
            seed: rng.next(),
            known: Vec::new(),
        }
    }

    /// Give a gap a certain value from now on.
    pub fn set(&mut self, name: &'static str, value: impl Into<String>) {
        let value = value.into();
        match self.known.iter_mut().find(|(n, _)| *n == name) {
            Some((_, old)) => *old = value,
            None => self.known.push((name, value)),
        }
    }

    pub fn get(&self, name: &str) -> String {
        if let Some((_, value)) = self.known.iter().find(|(n, _)| *n == name) {
            return value.clone();
        }
        let base = name.trim_end_matches(|c: char| c.is_ascii_digit());
        let number: usize = name[base.len()..].parse().unwrap_or(1);
        let mut rng = Rng::for_word(self.seed, base);
        match base {
            "amount" => {
                let mut rng = Rng::for_word(self.seed, name);
                money(rng.skewed(400.0, 1.2))
            }
            "company" => words::company(&mut Rng::for_word(self.seed, name)),
            "someone" => {
                words::FIRST[Rng::for_word(self.seed, name).below(words::FIRST.len())].to_owned()
            }
            _ => {
                let list =
                    words::list(base).unwrap_or_else(|| panic!("there are no words for [{name}]"));
                // Neighbours in the list, starting anywhere, so that numbered gaps differ.
                list[(rng.below(list.len()) + number - 1) % list.len()].to_owned()
            }
        }
    }

    pub fn tell(&self, template: &str, rng: &mut Rng) -> String {
        let mut out = String::with_capacity(template.len() * 2);
        self.expand(template, rng, &mut out);
        out
    }

    fn expand(&self, template: &str, rng: &mut Rng, out: &mut String) {
        let mut rest = template;
        while let Some(at) = rest.find(['{', '[', '\\']) {
            out.push_str(&rest[..at]);
            if rest.as_bytes()[at] == b'\\' {
                out.push(char::from(rest.as_bytes()[at + 1]));
                rest = &rest[at + 2..];
            } else if rest.as_bytes()[at] == b'{' {
                let (choices, tail) = alternatives(&rest[at + 1..]);
                let choice = *rng.pick(&choices);
                self.expand(choice, rng, out);
                rest = tail;
            } else {
                let (name, tail) = rest[at + 1..]
                    .split_once(']')
                    .unwrap_or_else(|| panic!("no ] in {template:?}"));
                match name.split_once('-').map(|(a, b)| (a.parse(), b.parse())) {
                    Some((Ok(low), Ok(high))) => out.push_str(&rng.between(low, high).to_string()),
                    _ => out.push_str(&self.get(name)),
                }
                rest = tail;
            }
        }
        out.push_str(rest);
    }
}

/// Splits at the `|` of this level. Returns the alternatives and what follows the closing brace.
fn alternatives(text: &str) -> (Vec<&str>, &str) {
    let (mut depth, mut start, mut parts) = (0, 0, Vec::new());
    let mut escaped = false;
    for (i, b) in text.bytes().enumerate() {
        if escaped || b == b'\\' {
            escaped = !escaped;
            continue;
        }
        match b {
            b'{' => depth += 1,
            b'}' if depth > 0 => depth -= 1,
            b'}' => {
                parts.push(&text[start..i]);
                return (parts, &text[i + 1..]);
            }
            b'|' if depth == 0 => {
                parts.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    panic!("no closing brace in {text:?}")
}

/// `$1,234.50`, `€89` or `£310`.
pub(super) fn money(value: f64) -> String {
    let cents = (value * 100.0) as u64;
    let whole = cents / 100;
    let mut digits = String::new();
    for (i, d) in whole.to_string().chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            digits.insert(0, ',');
        }
        digits.insert(0, d);
    }
    let sign = ["$", "€", "£"][(cents % 3) as usize];
    if cents % 100 < 50 {
        format!("{sign}{digits}")
    } else {
        format!("{sign}{digits}.{:02}", cents % 100)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaps_stay_the_same_and_alternatives_vary() {
        let story = Story::new(&mut Rng::new(1, &[]));
        let mut rng = Rng::new(2, &[]);
        assert_eq!(story.get("day"), story.get("day"));
        assert_ne!(story.get("day"), story.get("day2"));
        let told: std::collections::BTreeSet<String> = (0..200)
            .map(|_| story.tell("{a|b{1|2}|}-[day]-[5-6]", &mut rng))
            .collect();
        assert_eq!(
            story.tell(r"\[x] {\{a\|b\}|\{a\|b\}}", &mut rng),
            "[x] {a|b}"
        );
        let day = story.get("day");
        let mut want = Vec::new();
        for start in ["", "a", "b1", "b2"] {
            want.extend([format!("{start}-{day}-5"), format!("{start}-{day}-6")]);
        }
        assert!(told.iter().eq(want.iter()), "{told:?}");
    }

    #[test]
    fn amounts_look_like_money() {
        for (value, text) in [
            (1_234.5, "€1,234.50"),
            (89.0, "€89"),
            (0.99, "$0.99"),
            (1_000_000.02, "£1,000,000"),
        ] {
            let got = money(value);
            assert_eq!(
                got.trim_start_matches(['$', '€', '£']),
                text.trim_start_matches(['$', '€', '£'])
            );
        }
    }
}
