//! What a display name says, and what the address next to it says about that.

use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Names of roles rather than of people. Every shop has a "Customer Service".
const ROLES: &[&str] = &[
    "account",
    "accounting",
    "accounts",
    "admin",
    "administration",
    "administrator",
    "and",
    "assistance",
    "billing",
    "bookings",
    "buchhaltung",
    "care",
    "center",
    "client",
    "clients",
    "contact",
    "customer",
    "customers",
    "department",
    "der",
    "desk",
    "dienst",
    "do",
    "events",
    "finance",
    "for",
    "hello",
    "help",
    "helpdesk",
    "hotline",
    "hr",
    "human",
    "info",
    "information",
    "invoice",
    "invoices",
    "it",
    "kontakt",
    "kunden",
    "kundendienst",
    "kundenservice",
    "mail",
    "mailer",
    "manager",
    "marketing",
    "news",
    "newsletter",
    "no",
    "not",
    "notification",
    "notifications",
    "office",
    "online",
    "order",
    "orders",
    "our",
    "personal",
    "personalabteilung",
    "please",
    "postmaster",
    "press",
    "rechnung",
    "reception",
    "reply",
    "resources",
    "sales",
    "secretary",
    "security",
    "sekretariat",
    "service",
    "services",
    "shipping",
    "shop",
    "social",
    "store",
    "support",
    "system",
    "team",
    "tech",
    "technical",
    "the",
    "updates",
    "verkauf",
    "vertrieb",
    "web",
    "webmaster",
    "your",
];

/// Longer ones are not names, in bytes.
const MAX_NAME: usize = 300;

/// Whether it says something if two people have this name.
pub(super) fn is_of_a_person(name: &[String]) -> bool {
    let is_role = |w: &String| ROLES.contains(&w.as_str()) || w.chars().all(|c| c.is_ascii_digit());
    !name.is_empty() && !name.iter().all(is_role)
}

/// The words of a name in a form that can be compared: without accents, case and order.
pub(super) fn words(name: &str) -> Vec<String> {
    let mut all: Vec<String> = name
        .get(..name.floor_char_boundary(MAX_NAME))
        .unwrap_or_default()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(20)
        .map(plain)
        .collect();
    all.sort_unstable();
    all.dedup();
    all
}

fn plain(word: &str) -> String {
    word.nfkd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect()
}

/// An address in the middle of a name. The first one, as that is what one reads.
pub(super) fn address_in(name: &str) -> Option<String> {
    let ends =
        |c: char| c.is_whitespace() || c.is_control() || "<>()[]{}\"'`,;:|“”„‘’«»".contains(c);
    name.split(ends)
        .filter(|w| w.contains('@'))
        .take(20)
        .find_map(|w| {
            let word = w.trim_matches(|c: char| ".-_/\\!?*=".contains(c));
            let (local, domain) = word.rsplit_once('@')?;
            let (host, top) = domain.rsplit_once('.')?;
            let fine = !local.is_empty()
                && !host.is_empty()
                && !domain.contains("..")
                && top.chars().count() >= 2
                && top.chars().all(char::is_alphabetic)
                && domain
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '-' || c == '.');
            fine.then(|| format!("{local}@{}", domain.to_lowercase()))
        })
}

/// `anna=example.org@forwarder.example` is honest about whose mail it is.
pub(super) fn is_rewritten(claimed: &str, from: &str) -> bool {
    let local = from.split('@').next().unwrap_or_default().to_lowercase();
    let Some((name, domain)) = claimed.split_once('@') else {
        return false;
    };
    let name = name.to_lowercase();
    local.contains(&name) && local.contains(domain)
}

/// The address contains the last name, or whichever word is longest.
pub(super) fn is_named_after(email: &str, words: &[String]) -> bool {
    let local = email.split('@').next().unwrap_or_default().to_lowercase();
    let (local, spelled) = (plain(&local), local);
    let Some(longest) = words
        .iter()
        .max_by_key(|w| w.chars().count())
        .filter(|w| w.chars().count() >= 3)
    else {
        return false;
    };
    // Without its accents `müller` is `muller`, but in an address it is mostly `mueller`.
    let vague = |s: &str| s.replace("ae", "a").replace("oe", "o").replace("ue", "u");
    local.contains(longest.as_str()) || vague(&spelled).contains(&vague(longest))
}
