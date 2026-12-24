//! Whether a domain is dressed up as one that the user knows.

use super::lists::{BAIT, CHEAP, COMMON};
use super::{is_freemail, registered, split};
use std::collections::{BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Mutex, PoisonError};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// A domain that the user has to do with.
struct Familiar {
    /// Registered part.
    domain: String,
    /// The name in it.
    name: String,
    top: String,
    /// What is left of the name if one looks only briefly.
    glance: String,
}

/// What a comparison begins with. There can be thousands of familiar domains and hundreds of senders in a
/// conversation, and nearly all pairs differ in this already.
struct Sketch {
    /// One bit for each letter that the name contains.
    letters: u64,
    len: usize,
    /// Of what is left at a glance.
    glance: u64,
}

impl Sketch {
    fn new(name: &str, glance: &str) -> Self {
        let mut hasher = DefaultHasher::new();
        glance.hash(&mut hasher);
        Self {
            letters: letters(name),
            len: name.chars().count(),
            glance: hasher.finish(),
        }
    }

    /// Whether a name can be a copy of this one, or have a typo in it. A letter that was replaced
    /// takes one bit away and brings another.
    fn is_near(&self, other: &Self) -> bool {
        self.glance == other.glance
            || self.len.abs_diff(other.len) <= 1 && (self.letters ^ other.letters).count_ones() <= 2
    }

    /// Whether the name can be a part of a text with these letters.
    fn is_within(&self, letters: u64) -> bool {
        self.letters & !letters == 0
    }
}

fn letters(text: &str) -> u64 {
    let bit = |c: char| match c {
        'a'..='z' => c as u32 - 'a' as u32,
        '0'..='9' => 26 + (c as u32 - '0' as u32),
        '-' => 36,
        c => 37 + c as u32 % 27,
    };
    text.chars().fold(0, |all, c| all | 1 << bit(c))
}

/// The domains the user has to do with, prepared for comparison.
#[derive(Default)]
pub(in crate::reading) struct Neighbourhood {
    list: Vec<Familiar>,
    /// Of each in the list.
    sketches: Vec<Sketch>,
    known: BTreeSet<String>,
    /// Domains that were compared before, and what they resemble.
    judged: Mutex<HashMap<String, Option<usize>>>,
}

/// More would be the address book of a company. The rest is compared as far as this.
const MOST: usize = 20_000;
/// So many judgements are remembered.
const MOST_JUDGED: usize = 2000;
/// A longer name cannot exist, whichever way it is written.
const LONGEST: usize = 1000;

impl Neighbourhood {
    pub fn new<'a>(domains: impl Iterator<Item = &'a str>) -> Self {
        let mut out = Self::default();
        for domain in domains {
            let domain = registered(domain.trim_start_matches('@'));
            // Without an ending it is a machine in the house.
            if out.known.len() >= MOST
                || domain.len() > LONGEST
                || !domain.contains('.')
                || domain.starts_with('[')
            {
                continue;
            }
            let shown = readable(domain);
            if out.known.insert(shown.clone()) {
                let (name, top) = split(&shown);
                let glance = glance(name);
                out.sketches.push(Sketch::new(name, &glance));
                out.list.push(Familiar {
                    domain: shown.clone(),
                    name: name.to_owned(),
                    top: top.to_owned(),
                    glance,
                });
            }
        }
        out
    }

    /// The familiar domain for which this one could be taken by mistake. `domain` is complete.
    pub fn mistaken_for(&self, domain: &str) -> Option<&str> {
        let judged = || self.judged.lock().unwrap_or_else(PoisonError::into_inner);
        let before = judged().get(domain).copied();
        let found = before.unwrap_or_else(|| {
            let found = self.compare(domain, Sketch::is_near, Sketch::is_within);
            let mut judged = judged();
            if judged.len() >= MOST_JUDGED {
                judged.clear();
            }
            if domain.len() <= LONGEST {
                judged.insert(domain.to_owned(), found);
            }
            found
        });
        self.list.get(found?).map(|f| f.domain.as_str())
    }

    /// `is_near` and `is_within` say which of the familiar domains are worth a closer look.
    fn compare(
        &self,
        domain: &str,
        is_near: impl Fn(&Sketch, &Sketch) -> bool,
        is_within: impl Fn(&Sketch, u64) -> bool,
    ) -> Option<usize> {
        let own = registered(domain);
        if domain.len() > LONGEST || is_freemail(own) || !own.contains('.') || own.starts_with('[')
        {
            return None;
        }
        let shown = readable(own);
        if self.known.contains(&shown) {
            return None;
        }
        let (name, top) = split(&shown);
        let glance = glance(name);
        let (sketch, all) = (Sketch::new(name, &glance), letters(domain) | letters(name));
        let worth = |s: &Sketch| is_near(s, &sketch) || is_within(s, all);
        let near: Vec<(usize, &Familiar)> = self
            .sketches
            .iter()
            .zip(self.list.iter().enumerate())
            .filter(|(s, _)| worth(s))
            .map(|(_, f)| f)
            .collect();
        // Somebody who imitates `example.com` keeps its ending if he can.
        let first = |is: &dyn Fn(&Familiar) -> bool| {
            let mut found = near.iter().filter(|(_, f)| is(f));
            let first = found.next()?;
            Some(if first.1.top == top {
                first
            } else {
                found.find(|(_, f)| f.top == top).unwrap_or(first)
            })
        };
        // The closest first: an exact copy in other letters says more than a common word.
        let copy = first(&|f| looks_like(&f.name, &f.glance, name, &glance));
        let ending = || first(&|f| f.name == name && has_other_ending(f, top));
        let typo = || first(&|f| is_typo(f, name, top));
        let part = || first(&|f| is_part(f, domain, name));
        copy.or_else(ending)
            .or_else(typo)
            .or_else(part)
            .map(|(n, _)| *n)
    }
}

/// With the letters that a reader would see, if the domain is written in another alphabet.
fn readable(domain: &str) -> String {
    if domain.contains("xn--") {
        idna::domain_to_unicode(domain).0
    } else {
        domain.to_owned()
    }
}

/// The name as somebody sees it who does not look closely: without accents, letters of other
/// alphabets like the Latin ones they resemble, digits like letters.
fn glance(name: &str) -> String {
    let letters: String = name
        .nfd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .map(similar)
        .collect();
    letters.replace("rn", "m").replace("vv", "w")
}

fn similar(c: char) -> char {
    match c {
        '0' | 'ο' | 'о' | 'օ' | 'ø' | 'ọ' => 'o',
        '1' | 'i' | 'ı' | 'і' | 'ι' | 'ӏ' | 'ɩ' | 'ł' | '|' => 'l',
        '3' | 'е' | 'є' | 'ε' | 'ɛ' => 'e',
        '4' | 'а' | 'α' | 'ɑ' => 'a',
        '5' | 'ѕ' | 'ʂ' => 's',
        'б' => '6',
        '8' | 'в' | 'ь' | 'β' => 'b',
        '9' | 'ɡ' | 'ց' => 'g',
        'с' | 'ϲ' => 'c',
        'ԁ' | 'đ' | 'ɗ' => 'd',
        'һ' | 'н' => 'h',
        'ј' => 'j',
        'к' | 'κ' => 'k',
        'м' => 'm',
        'п' | 'η' | 'ո' => 'n',
        'р' | 'ρ' => 'p',
        'ԛ' => 'q',
        'г' => 'r',
        'т' | 'τ' => 't',
        'υ' | 'ս' | 'ц' => 'u',
        'ѵ' | 'ν' => 'v',
        'ԝ' | 'ω' => 'w',
        'х' | 'χ' => 'x',
        'у' | 'γ' => 'y',
        'ʐ' => 'z',
        other => other,
    }
}

/// `paypa1` and `paypal`, `rnicrosoft` and `microsoft`.
fn looks_like(known: &str, known_glance: &str, name: &str, glance: &str) -> bool {
    if known == name || known_glance != glance || spelled_out(known) == spelled_out(name) {
        return false;
    }
    // `mall` is a word of its own, `mai1` is not: nobody arrives at that by accident.
    let is_chosen = |c: char| !c.is_ascii_lowercase() && c != '-' && !known.contains(c);
    name.chars().count() >= 6 || name.chars().any(is_chosen)
}

/// `müller` and `mueller` are one name, and mostly one owner.
fn spelled_out(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 2);
    for c in name.chars() {
        match c {
            'ä' | 'æ' => out.push_str("ae"),
            'ö' | 'ø' | 'œ' => out.push_str("oe"),
            'ü' => out.push_str("ue"),
            'å' => out.push_str("aa"),
            'ß' => out.push_str("ss"),
            c => out.push(c),
        }
    }
    out
}

/// `example.top` and `example.com`. Endings of countries say nothing, large companies have them all.
fn has_other_ending(known: &Familiar, top: &str) -> bool {
    known.top != top
        && CHEAP.contains(&top)
        && known.name.chars().count() >= 4
        && !is_common(&known.name)
}

/// One letter was changed, added, left out, or changed places with its neighbour.
fn is_typo(known: &Familiar, name: &str, top: &str) -> bool {
    let long_enough = if is_freemail(&known.domain) { 5 } else { 6 };
    let ending = known.top == top || matches!(top, "com" | "net" | "org") || CHEAP.contains(&top);
    if !ending
        || known.name.chars().count() < long_enough
        || is_common(&known.name)
        || is_common(name)
    {
        return false;
    }
    if spelled_out(&known.name) == spelled_out(name) {
        return false;
    }
    one_step(&known.name, name)
}

/// A word that many companies have as their name, or in it.
fn is_common(name: &str) -> bool {
    COMMON.binary_search(&name).is_ok()
}

/// The text from its beginning, and from behind each `joint`.
fn from_each(text: &str, joint: char) -> impl Iterator<Item = &str> {
    let behind = text
        .match_indices(joint)
        .filter_map(|(at, joint)| text.get(at + joint.len()..));
    std::iter::once(text).chain(behind)
}

/// `example-com-login` begins with `example.com`, and `example-common` does not.
fn begins_joined(text: &str, domain: &str) -> bool {
    let (text, domain) = (text.as_bytes(), domain.as_bytes());
    let same = |(a, b): (&u8, &u8)| a == b || (*a, *b) == (b'-', b'.');
    text.len() >= domain.len()
        && text.iter().zip(domain).all(same)
        && matches!(text.get(domain.len()), None | Some(b'-'))
}

fn one_step(a: &str, b: &str) -> bool {
    if a.len().abs_diff(b.len()) > 4 {
        return false;
    }
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let same = |x: &[char], y: &[char]| x.iter().zip(y).take_while(|(p, q)| p == q).count();
    let front = same(&a, &b);
    let (rest_a, rest_b) = (
        a.get(front..).unwrap_or_default(),
        b.get(front..).unwrap_or_default(),
    );
    match (rest_a, rest_b) {
        // `studio1` and `studio2` are neighbours, not copies.
        ([x, tail_a @ ..], [y, tail_b @ ..]) if tail_a == tail_b => {
            !(x.is_ascii_digit() && y.is_ascii_digit())
        }
        ([x, y, tail_a @ ..], [p, q, tail_b @ ..]) if x == q && y == p && tail_a == tail_b => true,
        ([x, tail @ ..], other) if tail == other => !x.is_ascii_digit(),
        (other, [y, tail @ ..]) if tail == other => !y.is_ascii_digit(),
        _ => false,
    }
}

/// `example.com.login.top`, `example-support.com`, `examplelogin.com`.
fn is_part(known: &Familiar, domain: &str, name: &str) -> bool {
    if from_each(domain, '.').any(|rest| {
        rest.strip_prefix(&known.domain)
            .is_some_and(|rest| rest.starts_with('.'))
    }) {
        return true;
    }
    if known.name.chars().count() < 3 || is_common(&known.name) {
        return false;
    }
    let is_bait =
        |rest: &str| !rest.is_empty() && rest.split('-').all(|w| w.is_empty() || BAIT.contains(&w));
    if from_each(name, '-').any(|rest| begins_joined(rest, &known.domain)) {
        return true;
    }
    if name.split('-').any(|w| w == known.name) {
        let mut others = name.split('-').filter(|w| *w != known.name).peekable();
        return others.peek().is_some() && others.all(|w| BAIT.contains(&w));
    }
    // Without anything in between, short names turn up in too many words.
    known.name.chars().count() >= 6
        && (name.strip_prefix(&known.name).is_some_and(is_bait)
            || name.strip_suffix(&known.name).is_some_and(is_bait))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first look is there to save time, and must not change a single answer.
    #[test]
    fn the_first_look_misses_nothing() {
        let familiar = [
            "paypal.com",
            "hartmann-bau.de",
            "n26.com",
            "dhl.de",
            "gmail.com",
            "xn--mller-kva.de",
            "яндекс.рф",
            "studio1.de",
            "acme-industries.co.uk",
        ];
        let known = Neighbourhood::new(familiar.into_iter());
        let mut all: Vec<String> = Vec::new();
        for domain in familiar {
            let (name, top) = split(domain);
            let letters: Vec<char> = name.chars().collect();
            for at in 0..=letters.len() {
                let (front, back) = letters.split_at(at);
                let with = |middle: &str, skip: usize| -> String {
                    let back = back.iter().skip(skip);
                    front
                        .iter()
                        .copied()
                        .chain(middle.chars())
                        .chain(back.copied())
                        .collect()
                };
                let mut names = vec![with("", 1)];
                for c in ["a", "l", "1", "0", "-", "а", "ü", "rn"] {
                    names.extend([with(c, 0), with(c, 1)]);
                }
                if let [x, y, ..] = back {
                    names.push(with(&format!("{y}{x}"), 2));
                }
                all.extend(names.iter().map(|n| format!("{n}.{top}")));
            }
            for other in ["com", "top", "de", "info", "co.uk"] {
                all.push(format!("{name}.{other}"));
                all.push(format!("{domain}.login.{other}"));
                all.push(format!("{}.{other}", domain.replace('.', "-")));
                for word in ["login", "support", "bau", "x"] {
                    for joint in ["", "-"] {
                        all.push(format!("{name}{joint}{word}.{other}"));
                        all.push(format!("{word}{joint}{name}.{other}"));
                    }
                }
            }
        }
        let mut found = 0;
        for domain in &all {
            let slowly = known.compare(domain, |_, _| true, |_, _| true);
            let quickly = known.compare(domain, Sketch::is_near, Sketch::is_within);
            assert_eq!(quickly, slowly, "{domain}");
            // Also when it is asked again.
            for _ in 0..2 {
                let expected = slowly.map(|n| known.list[n].domain.as_str());
                assert_eq!(known.mistaken_for(domain), expected, "{domain}");
            }
            found += usize::from(slowly.is_some());
        }
        assert!(
            found > 300 && all.len() - found > 300,
            "{found} of {}",
            all.len()
        );
    }
}
