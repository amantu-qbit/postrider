//! What the name of a web site says about who is behind it.

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::LazyLock;
use unicode_normalization::char::is_combining_mark;
use unicode_security::mixed_script::AugmentedScriptSet;
use unicode_security::skeleton;

/// The part of a host that somebody has registered: `example.co.uk` of `www.example.co.uk`. Everything
/// below it belongs to the same people. Where everybody can have a name of their own, as on `github.io`,
/// each of them stands for itself. A host without such a part is returned as it is.
pub(super) fn site(host: &str) -> &str {
    let host = host.strip_suffix('.').unwrap_or(host);
    if is_numeric(host) {
        host
    } else {
        crate::reading::registered(host)
    }
}

pub(super) fn is_numeric(host: &str) -> bool {
    host.starts_with('[') || host.parse::<Ipv4Addr>().is_ok()
}

/// Companies whose own links lead from one of these names to another. `*` stands for a country.
///
/// Only names under which nobody else can put anything: no shorteners that are open to everybody, and no
/// places where customers have their pages.
const FAMILIES: &[&[&str]] = &[
    &[
        "google.com",
        "google.*",
        "gmail.com",
        "googlemail.com",
        "withgoogle.com",
        "g.co",
    ],
    &["youtube.com", "youtu.be"],
    &[
        "amazon.com",
        "amazon.ca",
        "amazon.com.mx",
        "amazon.com.br",
        "amazon.co.uk",
        "amazon.ie",
        "amazon.de",
        "amazon.fr",
        "amazon.it",
        "amazon.es",
        "amazon.nl",
        "amazon.com.be",
        "amazon.se",
        "amazon.pl",
        "amazon.com.tr",
        "amazon.ae",
        "amazon.sa",
        "amazon.eg",
        "amazon.in",
        "amazon.co.jp",
        "amazon.com.au",
        "amazon.sg",
        "amazon.co.za",
    ],
    &[
        "ebay.com",
        "ebay.co.uk",
        "ebay.de",
        "ebay.fr",
        "ebay.it",
        "ebay.es",
        "ebay.ca",
        "ebay.com.au",
        "ebay.at",
        "ebay.ch",
        "ebay.ie",
        "ebay.nl",
        "ebay.pl",
        "ebay.be",
    ],
    &[
        "microsoft.com",
        "live.com",
        "outlook.com",
        "hotmail.com",
        "office.com",
        "office365.com",
        "microsoftonline.com",
        "msn.com",
        "aka.ms",
    ],
    &["apple.com", "icloud.com"],
    &["facebook.com", "fb.com", "fb.me", "messenger.com", "m.me"],
    &["whatsapp.com", "wa.me"],
    &["x.com", "twitter.com"],
    &["paypal.com", "paypal.me"],
    &["bsky.app", "bsky.social"],
    &["bbc.com", "bbc.co.uk"],
    &["nytimes.com", "nyti.ms"],
    &["dhl.com", "dhl.de"],
    &["wikipedia.org", "wikimedia.org"],
];

/// Whether two hosts belong to the same people, as far as we can know.
pub(super) fn same_people(a: &str, b: &str) -> bool {
    let (a, b) = (site(a), site(b));
    let is_in = |family: &&&[&str], site: &str| {
        family.iter().any(|name| match name.strip_suffix('*') {
            Some(start) => site.strip_prefix(start).is_some_and(is_country),
            None => *name == site,
        })
    };
    a == b || FAMILIES.iter().any(|f| is_in(&f, a) && is_in(&f, b))
}

/// `de`, `co.uk`, `com.au`
fn is_country(suffix: &str) -> bool {
    let code = suffix
        .strip_prefix("co.")
        .or(suffix.strip_prefix("com."))
        .unwrap_or(suffix);
    code.len() == 2 && code.bytes().all(|b| b.is_ascii_lowercase())
}

/// How a name pretends to be another one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Disguise {
    /// Read in passing, it is this name, but it is spelled differently.
    Like(&'static str),
    /// One word in letters of several alphabets.
    Mixed,
    /// Looks like Latin letters, but all of them are from another alphabet.
    Foreign,
    /// Begins with this address, which belongs to somebody else.
    Front(String),
}

/// Names that are worth imitating, because people type a password or a card number there, or open what
/// comes from them. All of at least four letters: fewer look like too many other words.
const IMITATED: &[&str] = &[
    "adobe",
    "airbnb",
    "aliexpress",
    "amazon",
    "americanexpress",
    "apple",
    "bankofamerica",
    "barclays",
    "binance",
    "bitbucket",
    "blockchain",
    "bnpparibas",
    "booking",
    "capitalone",
    "chase",
    "citibank",
    "cloudflare",
    "coinbase",
    "comdirect",
    "comcast",
    "commerzbank",
    "creditagricole",
    "deutschebank",
    "deutschepost",
    "discord",
    "docusign",
    "dropbox",
    "ebay",
    "etsy",
    "expedia",
    "facebook",
    "fastmail",
    "fedex",
    "fidelity",
    "github",
    "gitlab",
    "gmail",
    "godaddy",
    "google",
    "googlemail",
    "halifax",
    "hotmail",
    "hsbc",
    "icloud",
    "instagram",
    "klarna",
    "kraken",
    "laposte",
    "ledger",
    "linkedin",
    "lloydsbank",
    "lufthansa",
    "mastercard",
    "metamask",
    "microsoft",
    "microsoftonline",
    "monzo",
    "namecheap",
    "nationwide",
    "natwest",
    "netflix",
    "office365",
    "onedrive",
    "outlook",
    "paypal",
    "postbank",
    "postnl",
    "protonmail",
    "raiffeisen",
    "revolut",
    "roblox",
    "royalmail",
    "santander",
    "schwab",
    "sharepoint",
    "snapchat",
    "societegenerale",
    "sparkasse",
    "spotify",
    "steamcommunity",
    "steampowered",
    "stripe",
    "swisscom",
    "telegram",
    "telekom",
    "tiktok",
    "trustwallet",
    "twitter",
    "unicredit",
    "usps",
    "vanguard",
    "verizon",
    "visa",
    "vodafone",
    "volksbank",
    "wellsfargo",
    "whatsapp",
    "wordpress",
    "xfinity",
    "yahoo",
    "youtube",
];

/// Ends that people take for the end of an address, wherever they see them.
const USUAL_ENDS: &[&str] = &["com", "net", "org", "de", "co"];

/// Where words in letters that look like Latin ones are nothing unusual.
const AT_HOME: &[&str] = &[
    "am", "ba", "bg", "by", "cy", "gr", "kg", "kz", "md", "me", "mk", "mn", "rs", "ru", "su", "tj",
    "ua", "uz",
];

pub(super) fn disguise(host: &str) -> Option<Disguise> {
    if is_numeric(host) {
        return None;
    }
    // Labels that cannot be decoded stay as they are.
    let readable = idna::domain_to_unicode(host.strip_suffix('.').unwrap_or(host)).0;
    let end = readable.rsplit('.').next().unwrap_or_default();
    let at_home = !end.is_ascii() || AT_HOME.contains(&end);
    // `paypa1-login` is as bad as `paypa1`. But `paypal-login` says nothing that is not true of its letters,
    // and there are honest ones like it.
    let words = || readable.split(['.', '-']);
    if let Some(name) = readable.split('.').chain(words()).find_map(like) {
        return Some(Disguise::Like(name));
    }
    if words().any(is_mixed) {
        return Some(Disguise::Mixed);
    }
    if !at_home && words().any(is_foreign) {
        return Some(Disguise::Foreign);
    }
    front(host).map(Disguise::Front)
}

/// The name that somebody reads who does not look closely, if it is another than what is written there.
fn like(word: &str) -> Option<&'static str> {
    static OUTLINES: LazyLock<HashMap<String, &str>> =
        LazyLock::new(|| IMITATED.iter().map(|name| (outline(name), *name)).collect());
    // It stands for one or the other.
    let both = ["l", "i"].map(|letter| outline(&word.replace('1', letter)));
    let name = both.iter().find_map(|o| OUTLINES.get(o)).copied();
    name.filter(|name| *name != word)
}

/// What remains of a word when it is read in passing. Two words that look the same have the same outline.
fn outline(word: &str) -> String {
    // This makes `rn` of every `m`, among others.
    let letters = skeleton(word)
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase);
    let digit = |c| match c {
        '0' => 'o',
        '3' => 'e',
        '4' => 'a',
        '5' => 's',
        '9' => 'g',
        c => c,
    };
    let letters: String = letters
        .map(digit)
        .collect::<String>()
        .replace("vv", "w")
        .replace("cl", "d");
    // An `i` for an `l` is overlooked in a long word. In a short one it makes another word of it.
    if letters.len() < 6 {
        letters
    } else {
        letters.replace('i', "l")
    }
}

/// One word in letters of several alphabets, except where people really write like that: Japanese, Korean
/// and Chinese together with Latin.
fn is_mixed(word: &str) -> bool {
    let latin = AugmentedScriptSet::from('a');
    let (mut all, mut others) = (AugmentedScriptSet::default(), AugmentedScriptSet::default());
    for c in word.chars() {
        let script = AugmentedScriptSet::from(c);
        all.intersect_with(script);
        let mut both = script;
        both.intersect_with(latin);
        if both.is_empty() {
            others.intersect_with(script);
        }
    }
    all.is_empty() && !(others.jpan || others.kore || others.hanb)
}

fn is_foreign(word: &str) -> bool {
    !word.is_ascii()
        && !word.contains(|c: char| c.is_ascii_alphabetic())
        && skeleton(word).all(|c| c.is_ascii())
}

/// `paypal.com` of `www.paypal.com.example.net` and of `paypal.com-login.example`. On a narrow screen there is
/// not more to see.
fn front(host: &str) -> Option<String> {
    let host = host.strip_suffix('.').unwrap_or(host);
    let site = site(host);
    let before = host.strip_suffix(site)?.strip_suffix('.')?;
    let mut labels = before.split('.').skip_while(|l| !IMITATED.contains(l));
    let name = labels.next()?;
    let end = match labels.next() {
        Some(label) => label,
        // The end can be in the name of the site. If it is all of it, as in `amazon.com.be`, whoever has
        // registered that name is not hiding anything, but on a platform it is chosen freely.
        None => match site.split('.').next()?.split_once('-') {
            Some((end, _)) => end,
            None => site.split('.').next().filter(|_| is_platform(site))?,
        },
    };
    if !USUAL_ENDS.contains(&end) {
        return None;
    }
    let country = labels.next().filter(|l| end == "co" && l.len() == 2);
    Some(
        [Some(name), Some(end), country]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("."),
    )
}

/// Whether everybody can have a name like this one from somebody who hands them out.
fn is_platform(site: &str) -> bool {
    psl::suffix(site.as_bytes()).is_some_and(|s| s.typ() == Some(psl::Type::Private))
}
