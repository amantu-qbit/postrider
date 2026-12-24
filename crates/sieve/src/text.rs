//! Texts in scripts: how they are written, and how they are compared.
//!
//! The search of this program knows neither case nor accents, and it knows words. Sieve by itself
//! knows only parts of texts, and makes no difference between `a` and `A` but one between `É` and
//! `é`. Regular expressions, which most servers have, bridge that gap: every letter is written with
//! all its variants, and a word begins and ends where something else than a letter stands.
//!
//! The expressions have to work with everything that servers use for them. Dovecot had the POSIX
//! functions of the C library, which see single bytes, and later PCRE2. Stalwart has the `regex`
//! crate, and does not ignore case. So there is no class of characters beyond ASCII, no look-around
//! and no switch. What stands between words is listed, as far as it is common in mail; next to
//! anything else, such as a picture, a word is not found.
//!
//! Stalwart stops a script that has done too much, and counts every alternative for every byte of a
//! text. It knows characters, so for this server the same things are written as classes, which
//! makes them thirty times cheaper.
//!
//! What a letter is, and which accents do not count, is what the search index makes of it, the
//! tokenizer `unicode61` of SQLite: Latin letters lose their accents, all others only their case.
//! Some vowels are left out that no living language has in its alphabet, because every filter would
//! have to carry them.

use crate::Text;
use std::{
    collections::{BTreeSet, HashMap},
    fmt::Write as _,
    ops::RangeInclusive,
    sync::LazyLock,
};
use unicode_normalization::{
    UnicodeNormalization,
    char::{decompose_canonical, is_combining_mark},
};

/// What stands between words, beyond ASCII.
const SIGNS: &str = "\u{a0}\u{ad}¡§©«®°·»¿\u{2009}\u{200b}‐\u{2011}–—‘’‚“”„•…\u{202f}‹›€™\u{3000}、。「」！（），：？";

/// Takes the place of a space.
const SPACES: &str = "\u{a0}\u{2009}\u{202f}\u{3000}";

/// Longest expression. Stalwart takes 4096 bytes per string.
const MAX_PATTERN: usize = 4000;

/// Letters that count as others: the common ones, and then those that are rare except in
/// Vietnamese.
const COMMON: [RangeInclusive<char>; 2] = ['\u{c0}'..='\u{24f}', '\u{370}'..='\u{3ff}'];
const RARE: RangeInclusive<char> = '\u{1e00}'..='\u{1eff}';
/// Only linguists write these.
const UNUSED: &str = "ǞǟǠǡǬǭǺǻȀȁȂȃȄȅȆȇȈȉȊȋȌȍȎȏȔȕȖȗȦȧȨȩȪȫȬȭȮȯȰȱḀḁḔḕḖḗḘḙḚḛḜḝḬḭḮḯṌṍṎṏṐṑṒṓṲṳṴṵṶṷṸṹṺṻ";

/// All that counts as one letter.
#[derive(Default)]
struct Variants {
    /// The common ones, and then the rare ones.
    groups: [Vec<char>; 2],
    /// Accents that can also stand after the letter, as characters of their own.
    marks: BTreeSet<char>,
}

static VARIANTS: LazyLock<HashMap<char, Variants>> = LazyLock::new(|| {
    let mut variants: HashMap<char, Variants> = HashMap::new();
    let common = COMMON.into_iter().flatten().map(|c| (c, 0));
    for (c, group) in common.chain(RARE.map(|c| (c, 1))) {
        let is_used = c.is_alphabetic() && !UNUSED.contains(c);
        if let Some(base) = fold(c).filter(|base| *base != c && is_used) {
            let known = variants.entry(base).or_default();
            known.groups[group].push(c);
            if group == 0 {
                let mut buffer = [0; 4];
                let parts = c.encode_utf8(&mut buffer).nfd();
                known
                    .marks
                    .extend(parts.filter(|part| fold(*part).is_none()));
            }
        }
    }
    variants
});

/// The letter without case and accents. `None` for an accent that stands alone.
fn fold(c: char) -> Option<char> {
    match c {
        '\u{300}'..='\u{304}'
        | '\u{306}'..='\u{30c}'
        | '\u{30f}'
        | '\u{311}'
        | '\u{31b}'
        | '\u{323}'..='\u{328}'
        | '\u{32d}'
        | '\u{32e}'
        | '\u{330}'
        | '\u{331}' => return None,
        'ς' => return Some('σ'),
        'ſ' => return Some('s'),
        _ => {}
    }
    let c = c.to_lowercase().next().unwrap_or(c);
    let mut base = None;
    decompose_canonical(c, |part| {
        base.get_or_insert(part);
    });
    Some(base.filter(char::is_ascii_alphabetic).unwrap_or(c))
}

/// Belongs to a word. In many scripts vowels are marks, which must not be lost. The youngest
/// currency signs are letters for the index, because its table is older.
fn is_letter(c: char) -> bool {
    c.is_alphanumeric() || is_combining_mark(c) || ('\u{20ba}'..='\u{20cf}').contains(&c)
}

/// The words of a text. `None` if there is something between them that the index and a server might
/// not see in the same way.
pub(crate) fn words(text: &str) -> Option<Vec<String>> {
    let mut words = vec![String::new()];
    for c in text.nfc() {
        match fold(c) {
            Some(base) if is_letter(base) => words.last_mut()?.push(c),
            Some(_) if c.is_ascii() || c.is_whitespace() || SIGNS.contains(c) => {
                words.push(String::new());
            }
            Some(_) => return None,
            None => {}
        }
    }
    words.retain(|w| !w.is_empty());
    Some(words)
}

/// The text as it is compared: without line breaks and double spaces.
pub(crate) fn clean(text: &str) -> String {
    let is_space = |c: char| c.is_whitespace() || c.is_control();
    let parts = text.split(is_space).filter(|w| !w.is_empty());
    parts.collect::<Vec<_>>().join(" ")
}

/// The same without accents that belong to no letter. If nothing is left, there is nothing to look
/// for: an empty expression would be found everywhere.
pub(crate) fn compared(text: &str) -> String {
    clean(
        &text
            .nfc()
            .filter(|c| fold(*c).is_some())
            .collect::<String>(),
    )
}

/// How an expression is written.
#[derive(Debug, Clone, Copy)]
struct Style {
    /// The server knows characters, so that all of them can stand in a class.
    classes: bool,
    /// Groups of [`Variants`]. What the user has typed is always there.
    groups: usize,
    /// Accents that stand after a letter.
    marks: bool,
    /// Letters of other scripts than ours in their parts, which is how a Mac writes them in the
    /// names of files.
    parts: bool,
}

impl Style {
    /// All variants.
    fn full(classes: bool) -> Self {
        Self {
            classes,
            groups: 2,
            marks: true,
            parts: false,
        }
    }

    /// What can stand between words.
    fn gap(self) -> String {
        self.one_of("[:space:][:punct:][:cntrl:]", SIGNS.chars())
    }

    fn space(self) -> String {
        self.one_of("[:space:]", SPACES.chars())
    }

    /// Any of these. `class` is the part that every server can have in a class.
    fn one_of<T: ToString>(self, class: &str, others: impl IntoIterator<Item = T>) -> String {
        let mut class = class.to_owned();
        let mut parts = Vec::new();
        for other in others {
            let other = other.to_string();
            if self.classes && other.chars().count() == 1 {
                class.push_str(&other);
            } else {
                parts.push(other);
            }
        }
        match class.chars().count() {
            0 => {}
            1 => parts.insert(0, class),
            _ => parts.insert(0, format!("[{class}]")),
        }
        if parts.len() == 1 {
            parts.remove(0)
        } else {
            format!("({})", parts.join("|"))
        }
    }
}

/// What expressions consist of, with a name for each. None contains anything that has to be escaped
/// in a string.
pub(crate) fn parts(classes: bool) -> Vec<(String, String)> {
    let style = Style::full(classes);
    let mut parts = vec![("gap".into(), style.gap())];
    for letter in 'a'..='z' {
        let part = letters(letter.encode_utf8(&mut [0; 4]), style);
        if part.len() > 10 {
            parts.push((letter.into(), part));
        }
    }
    parts
}

/// The regular expression for a text, and whether it has all variants of all letters.
///
/// `files`: this is about names of files. `classes`: the server knows characters.
pub(crate) fn pattern(
    text: &Text,
    files: bool,
    classes: bool,
) -> Result<(String, bool), &'static str> {
    let words = match text {
        Text::Words(text) => {
            words(text).ok_or("The server cannot look for pictures and rare signs")?
        }
        _ => Vec::new(),
    };
    let write = |style: Style| match text {
        Text::Words(_) => {
            let gap = style.gap();
            let words: Vec<String> = words.iter().map(|w| letters(w, style)).collect();
            format!("(^|{gap}){}({gap}|$)", words.join(&format!("{gap}+")))
        }
        Text::Part(text) => letters(&compared(text), style),
        Text::Is(text) => {
            let (text, space) = (letters(&compared(text), style), style.space());
            format!("^{space}*{text}{space}*$")
        }
    };
    for (groups, marks) in [(2, true), (2, false), (1, false), (0, false)] {
        let pattern = write(Style {
            classes,
            groups,
            marks,
            parts: files,
        });
        if pattern.len() <= MAX_PATTERN {
            return Ok((pattern, marks));
        }
    }
    Err("One of the texts is too long for the server")
}

/// Every letter with its variants, everything else as it is.
fn letters(text: &str, style: Style) -> String {
    let mut out = String::new();
    for c in text.nfc() {
        match c {
            ' ' => {
                let _ = write!(out, "{}+", style.space());
            }
            '\\' | '^' | '$' | '.' | '[' | ']' | '|' | '(' | ')' | '*' | '+' | '?' | '{' | '}' => {
                out.extend(['\\', c]);
            }
            _ => push_letter(&mut out, c, style),
        }
    }
    out
}

fn push_letter(out: &mut String, typed: char, style: Style) {
    let Some(base) = fold(typed) else { return };
    let is_latin = base.is_ascii_alphabetic();
    let variants = VARIANTS.get(&base);
    let groups = variants
        .into_iter()
        .flat_map(|v| v.groups.iter().take(style.groups));
    let mut others: Vec<String> = groups.flatten().map(char::to_string).collect();
    let mut add = |other: String| {
        let is_there = other.len() == 1 || *other == *base.to_string() || others.contains(&other);
        if !is_there {
            others.push(other);
        }
    };
    // The other case, unless it is more than one letter.
    let twin = |c: char| {
        let upper = c.to_uppercase();
        let is_one = upper.len() == 1;
        upper
            .last()
            .filter(|u| is_one && fold(*u) == Some(base))
            .unwrap_or(c)
    };
    for c in [
        typed.to_lowercase().last().unwrap_or(typed),
        twin(typed),
        twin(base),
    ] {
        if fold(c) == Some(base) {
            add(c.to_string());
        }
    }
    if style.parts && !is_latin {
        add(base.nfd().collect());
        add(twin(base).nfd().collect());
    }
    let mut class = base.to_string();
    if is_latin {
        class.push(base.to_ascii_uppercase());
    }
    out.push_str(&style.one_of(&class, others));
    let marks = variants.filter(|v| style.marks && !v.marks.is_empty());
    if let Some(Variants { marks, .. }) = marks {
        let mark = style.one_of("", marks);
        // For a server that sees bytes, the star would only belong to the last one.
        let _ = match marks.len() {
            1 if !style.classes => write!(out, "({mark})*"),
            _ => write!(out, "{mark}*"),
        };
    }
}

/// Whether Sieve compares this as the search does.
///
/// `people`: it is part of a name or an address. If it can only be an address, there are no accents
/// to think of.
pub(crate) fn is_plain(text: &str, people: bool) -> bool {
    let is_address = text.contains('@') || text.trim_matches('.').contains('.');
    let has_letters = text.contains(|c: char| c.is_alphabetic());
    text.is_ascii() && !text.contains(' ') && (!has_letters || people && is_address)
}

/// A string. Nothing in it can end it, and nothing in it means anything.
///
/// `variables`: the server has this extension, which gives `${name}` a meaning. There is no way to
/// escape that, except for a variable that holds the dollar.
pub(crate) fn string(text: &str, variables: bool) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '$' if variables && chars.peek() == Some(&'{') => out.push_str(DOLLAR),
            // No script can contain it.
            '\0' => {}
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The variable that stands for a dollar.
const DOLLAR: &str = "${dollar}";

/// A list of strings, or the only one.
pub(crate) fn strings<S: AsRef<str>>(texts: &[S], variables: bool) -> String {
    let mut out = String::new();
    for (n, text) in texts.iter().enumerate() {
        let comma = if n == 0 { "" } else { ", " };
        let _ = write!(out, "{comma}{}", string(text.as_ref(), variables));
    }
    if texts.len() == 1 {
        out
    } else {
        format!("[{out}]")
    }
}

/// The text for `:matches`, where `*` and `?` stand for something.
pub(crate) fn glob(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '*' | '?' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Style = Style {
        classes: false,
        groups: 0,
        marks: false,
        parts: false,
    };
    const COMMON: Style = Style { groups: 1, ..NONE };
    const ALL: Style = Style { groups: 2, ..NONE };

    /// As the index sees them.
    fn folded(text: &str) -> Option<String> {
        let words = words(text)?;
        let fold = |w: String| w.chars().filter_map(fold).collect::<String>();
        Some(words.into_iter().map(fold).collect::<Vec<_>>().join(" "))
    }

    #[test]
    fn letters_lose_case_and_accents() {
        for (text, expected) in [
            ("Müller-Lüdenscheidt", "muller ludenscheidt"),
            ("RÉSUMÉ e\u{301}te\u{301}", "resume ete"),
            ("İstanbul", "istanbul"),
            // Only Latin letters do.
            ("Ёлка й ΆΣΣ άς", "ёлка й άσσ άσ"),
            ("hóa đơn ĐƠN", "hoa đon đon"),
            ("가격 100€ 100₽", "가격 100 100₽"),
            ("snake_case a.b", "snake case a b"),
            ("ß æ", "ß æ"),
            // Vowels are no accents.
            ("हिन्दी ไทยที่", "हिन्दी ไทยที่"),
            (" !? \u{2003}", ""),
        ] {
            assert_eq!(folded(text).as_deref(), Some(expected), "{text}");
        }
        assert_eq!(words("Sale 🎉"), None);
    }

    #[test]
    fn letters_are_written_with_their_variants() {
        assert_eq!(letters("b1", NONE), "[bB]1");
        let e = letters("é", ALL);
        assert!(e.starts_with("([eE]|È|É|") && e.contains("|ế|"), "{e}");
        assert_eq!(e, letters("E", ALL));
        assert!(!letters("e", COMMON).contains('ế'));
        // What the user has typed is not lost.
        assert_eq!(letters("ế", NONE), "([eE]|ế|Ế)");
        assert!(letters("ế", COMMON).ends_with("|ế|Ế)"));
        assert_eq!(letters("ß", ALL), "(ß|ẞ)");
        assert_eq!(letters("дa", NONE), "(д|Д)[aA]");
        assert_eq!(letters("ς", ALL), letters("Σ", ALL));
        assert_eq!(letters("Σ", ALL), "(σ|Σ|ς)");
        assert_eq!(
            letters("a.b (c)", NONE),
            format!("[aA]\\.[bB]{}+\\([cC]\\)", NONE.space())
        );
        assert_eq!(
            letters("日本 दी", ALL),
            "日本([[:space:]]|\u{a0}|\u{2009}|\u{202f}|\u{3000})+दी"
        );
    }

    #[test]
    fn accents_can_follow_the_letter() {
        let marks = Style {
            marks: true,
            ..NONE
        };
        let u = letters("ü", marks);
        assert!(
            u.starts_with("([uU]|ü|Ü)(\u{300}|") && u.contains("|\u{308}|") && u.ends_with(")*")
        );
        assert_eq!(letters("q1ß日й", marks), "[qQ]1ß日(й|Й)");
        assert_eq!(letters("w", marks), "[wW](\u{302})*");
        let mac = Style {
            parts: true,
            ..NONE
        };
        assert_eq!(letters("й", mac), "(й|Й|и\u{306}|И\u{306})");
        assert_eq!(letters("가", mac), "(가|\u{1100}\u{1161})");
        assert_eq!(letters("1日ü", mac), "1日([uU]|ü|Ü)");
    }

    #[test]
    fn long_texts_do_with_fewer_variants() {
        let look = |n: usize| {
            let (p, is_exact) = pattern(&Text::Words("e".repeat(n)), false, false)?;
            Ok((is_exact, ['\u{301}', 'ế', 'é'].map(|c| p.contains(c))))
        };
        let mut steps: Vec<_> = (1..80).chain([500, 1100]).map(look).collect();
        steps.dedup();
        let too_long = Err("One of the texts is too long for the server");
        let expected = [
            Ok((true, [true; 3])),
            Ok((false, [false, true, true])),
            Ok((false, [false, false, true])),
            Ok((false, [false; 3])),
            too_long,
        ];
        assert_eq!(steps, expected);
        assert!(pattern(&Text::Words("x 🎉".into()), false, false).is_err());
        assert_eq!(
            pattern(&Text::Part("🎉".into()), false, false),
            Ok(("🎉".into(), true))
        );
        // Usual words are short enough.
        for text in [
            "Your order has shipped",
            "Ihre Bestellung wurde versandt",
            "Hóa đơn điện tử",
        ] {
            let (pattern, is_exact) = pattern(&Text::Words(text.into()), false, false).unwrap();
            assert!(is_exact, "{text}: {}", pattern.len());
        }
    }

    #[test]
    fn classes_are_the_same_in_fewer_steps() {
        let classes = Style {
            classes: true,
            ..ALL
        };
        let e = letters("é", classes);
        assert!(e.starts_with("[eEÈÉ") && e.ends_with(']') && e.contains('ế') && !e.contains('|'));
        for (text, expected) in [
            ("b1-", "[bBḂḃḄḅḆḇ]1-"),
            ("日 ", "日[[:space:]\u{a0}\u{2009}\u{202f}\u{3000}]+"),
            ("д.", "[дД]\\."),
        ] {
            assert_eq!(letters(text, classes), expected);
        }
        let mac = Style {
            parts: true,
            ..classes
        };
        assert_eq!(letters("й", mac), "([йЙ]|и\u{306}|И\u{306})");
        let marks = Style {
            marks: true,
            groups: 0,
            ..classes
        };
        assert_eq!(letters("w", marks), "[wW]\u{302}*");
        // Nothing gets lost on the way from one notation to the other.
        let characters = |classes: bool| {
            let style = Style::full(classes);
            let all: String = ('a'..='z').chain(['ß', 'д', 'σ']).collect();
            let used = letters(&all, style) + &style.gap() + &style.space();
            let is_letter = |c: &char| !"[]()|*".contains(*c);
            used.chars().filter(is_letter).collect::<BTreeSet<char>>()
        };
        assert_eq!(characters(true), characters(false));
    }

    #[test]
    fn strings_stay_strings() {
        assert_eq!(string("a\"; discard; \\", false), r#""a\"; discard; \\""#);
        assert_eq!(string("${x} $ {", true), "\"${dollar}{x} $ {\"");
        assert_eq!(string("${x}", false), "\"${x}\"");
        assert_eq!(strings(&["a", "b"], false), r#"["a", "b"]"#);
        assert_eq!(strings(&["a"], false), r#""a""#);
        assert_eq!(string(&glob("*a?\\"), false), r#""\\*a\\?\\\\""#);
    }

    #[test]
    fn addresses_are_compared_without_an_expression() {
        for (text, people, other) in [
            ("a@b.org", true, false),
            ("@b", true, false),
            ("b.org", true, false),
            ("2026", true, true),
            ("20 26", false, false),
            ("jose", false, false),
            ("Dr. Jose", false, false),
            ("müller@b.org", false, false),
            ("end.", false, false),
        ] {
            assert_eq!(
                (is_plain(text, true), is_plain(text, false)),
                (people, other),
                "{text}"
            );
        }
    }
}
