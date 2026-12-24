//! The language of what is said outside of the interface. The one the user has chosen, or that of the
//! system. English stands in for whatever is not translated.

use std::sync::atomic::{AtomicUsize, Ordering};

const WORDS: &[&str] = include!("words.rs");
// `LANGUAGES: &[(&str, &[&str])]`, the translations in the order of `WORDS`, sorted by their tags.
include!(concat!(env!("OUT_DIR"), "/languages.rs"));

const ENGLISH: usize = usize::MAX;
static CURRENT: AtomicUsize = AtomicUsize::new(ENGLISH);

/// `chosen` as in the settings: a tag, or nothing for that of the system. Whether it is another one than before.
pub fn choose(chosen: &str) -> bool {
    let tags: Vec<&str> = LANGUAGES.iter().map(|(tag, _)| *tag).collect();
    let wishes = if chosen.is_empty() {
        of_system()
    } else {
        vec![chosen.to_owned()]
    };
    let now = best(&wishes, &tags).unwrap_or(ENGLISH);
    CURRENT.swap(now, Ordering::AcqRel) != now
}

/// One of the texts in `words.rs`.
pub fn say(english: &'static str) -> &'static str {
    known(english).unwrap_or_else(|| {
        debug_assert!(WORDS.contains(&english), "missing in words.rs: {english:?}");
        english
    })
}

/// What the engine says in a notification where otherwise a name or a subject would stand.
/// Everything else there comes out of mail, and is nobody's to translate.
pub fn from_engine(text: &str) -> &str {
    const SAID: &[&str] = &[
        "A message may not have been sent",
        "A message did not reach everybody",
        "Snoozed mail",
        "Unknown sender",
        "Encrypted message",
        "(no subject)",
        "An event is about to begin",
    ];
    if SAID.contains(&text) {
        known(text).unwrap_or(text)
    } else {
        text
    }
}

fn known(english: &str) -> Option<&'static str> {
    let (_, words) = LANGUAGES.get(CURRENT.load(Ordering::Acquire))?;
    words
        .get(WORDS.iter().position(|w| *w == english)?)
        .copied()
}

/// The same with values: `{n}` is replaced by the one of that name. What is in a value stays as it is.
pub fn fill(english: &'static str, values: &[(&str, &str)]) -> String {
    let mut out = String::new();
    let mut rest = say(english);
    while let Some((before, after)) = rest.split_once('{') {
        out.push_str(before);
        let Some((name, behind)) = after.split_once('}') else {
            rest = after;
            break;
        };
        out.push_str(
            values
                .iter()
                .find(|(n, _)| *n == name)
                .map_or("", |(_, value)| value),
        );
        rest = behind;
    }
    out + rest
}

/// The place of the first language the user wishes for that there is. Nothing for English.
fn best(wishes: &[String], tags: &[&str]) -> Option<usize> {
    for wish in wishes {
        let wish = Tag::read(wish);
        if wish.language == "en" {
            return None;
        }
        let alike =
            |t: &Tag| (&t.language, t.is_traditional()) == (&wish.language, wish.is_traditional());
        let fits = || {
            tags.iter()
                .map(|t| Tag::read(t))
                .enumerate()
                .filter(|(_, t)| alike(t))
        };
        let same = fits().find(|(_, t)| t.region == wish.region);
        if let Some((at, _)) = same.or_else(|| fits().next()) {
            return Some(at);
        }
    }
    None
}

/// `pt-BR`, `zh-Hant`, `de_AT.UTF-8`, `sr_RS@latin`.
struct Tag {
    language: String,
    script: Option<String>,
    region: Option<String>,
}

impl Tag {
    fn read(tag: &str) -> Self {
        let tag = tag.split(['.', '@']).next().unwrap_or_default();
        let mut parts = tag.split(['-', '_']);
        let language = match parts.next().unwrap_or_default().to_ascii_lowercase() {
            l if l == "no" || l == "nn" => "nb".into(),
            l if l == "iw" => "he".into(),
            l if l == "in" => "id".into(),
            l if l == "tl" => "fil".into(),
            l => l,
        };
        let (mut script, mut region) = (None, None);
        for part in parts {
            match part.len() {
                4 => script = Some(part.to_ascii_lowercase()),
                2 | 3 => region = Some(part.to_ascii_uppercase()),
                _ => {}
            }
        }
        // Whoever only says "Portuguese" means the one most people speak.
        if language == "pt" && region.is_none() {
            region = Some("BR".into());
        }
        Self {
            language,
            script,
            region,
        }
    }

    /// Chinese is written in two ways, and which one is often only told by the country.
    fn is_traditional(&self) -> bool {
        self.language == "zh"
            && match &self.script {
                Some(script) => script == "hant",
                None => matches!(self.region.as_deref(), Some("TW" | "HK" | "MO")),
            }
    }
}

/// The languages the system speaks with the user, the favourite first.
#[cfg(target_os = "linux")]
fn of_system() -> Vec<String> {
    glib::language_names()
        .iter()
        .map(ToString::to_string)
        .filter(|l| l != "C" && l != "POSIX")
        .collect()
}

#[cfg(target_os = "macos")]
fn of_system() -> Vec<String> {
    objc2_foundation::NSLocale::preferredLanguages()
        .iter()
        .map(|l| l.to_string())
        .collect()
}

#[cfg(windows)]
fn of_system() -> Vec<String> {
    let user = windows_registry::CURRENT_USER;
    let ui = user
        .open(r"Control Panel\Desktop")
        .and_then(|k| k.get_multi_string("PreferredUILanguages"));
    // There only after somebody has added a language.
    ui.unwrap_or_else(|_| {
        user.open(r"Control Panel\International")
            .and_then(|k| k.get_string("LocaleName"))
            .into_iter()
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(wishes: &[&str]) -> Option<&'static str> {
        const TAGS: &[&str] = &["de", "nb", "pt-BR", "pt-PT", "zh-Hans", "zh-Hant"];
        let wishes: Vec<_> = wishes.iter().map(ToString::to_string).collect();
        best(&wishes, TAGS).map(|at| TAGS[at])
    }

    #[test]
    fn the_first_wish_that_can_be_fulfilled_counts() {
        assert_eq!(found(&["de_AT.UTF-8"]), Some("de"));
        assert_eq!(found(&["xx", "no"]), Some("nb"));
        assert_eq!(found(&["en-GB", "de"]), None, "English is no stopgap here");
        assert_eq!(found(&["pt"]), Some("pt-BR"));
        assert_eq!(found(&["pt_PT"]), Some("pt-PT"));
        assert_eq!(found(&["pt-AO"]), Some("pt-BR"));
        assert_eq!(found(&["zh-TW"]), Some("zh-Hant"));
        assert_eq!(found(&["zh_CN.UTF-8"]), Some("zh-Hans"));
        assert_eq!(found(&["zh-Hant-HK"]), Some("zh-Hant"));
        assert_eq!(found(&["", "C"]), None);
    }

    #[test]
    fn values_are_not_read_as_texts() {
        let said = fill(
            "\u{201c}{subject}\u{201d} to {address}",
            &[("subject", "{address} {"), ("address", "a@b.example")],
        );
        assert_eq!(said, "\u{201c}{address} {\u{201d} to a@b.example");
        assert_eq!(from_engine("Lunch?"), "Lunch?");
    }

    #[test]
    fn every_language_has_all_words() {
        for (tag, words) in LANGUAGES {
            assert_eq!(words.len(), WORDS.len(), "{tag}");
        }
        assert!(LANGUAGES.iter().all(|(tag, _)| !tag.is_empty()));
    }
}
