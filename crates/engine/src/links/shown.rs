//! The addresses that a text shows to whoever reads it.
//!
//! It is read like a person would: characters that cannot be seen are not there, and those that look the
//! same are the same. What is an address in a text is less clear than what is one in a link. `README.md` and
//! `asp.net` have the form of one, and after a missing blank so does the end of a sentence: `ready.To`. When
//! in doubt, it is an address if it stands there with `https://` or `www.`, or if there is little else.

use super::names::{same_people, site};
use idna::AsciiDenyList;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;
use unicode_security::skeleton;
use url::Url;

/// More than any text that somebody clicks on.
const MAX_TEXT: usize = 16 << 10;
/// More addresses than this do not tell us more.
const MAX_SHOWN: usize = 30;
/// A name like `example.com` in a text of more words than this is what the text is about, like the title of an
/// article, and not where the link leads.
const MAX_WORDS: usize = 8;
/// The same for an email address. Often it is the person who has done something.
const MAX_MAIL_WORDS: usize = 3;
/// The same for an address with a blank in it.
const MAX_APART: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Shown {
    /// In lower case and ASCII.
    pub host: String,
    /// The text has left out what follows.
    pub cut: bool,
}

/// What helps to tell addresses from other things.
#[derive(Clone, Copy, Default)]
pub(super) struct Hints<'a> {
    /// Where the link leads.
    pub target: &'a str,
    /// The addresses of the user. Senders like to mention them, and nobody expects a page of their own there.
    pub own: &'a [String],
}

pub(super) fn addresses(text: &str, hints: Hints<'_>) -> Vec<Shown> {
    let text = text
        .get(..text.floor_char_boundary(MAX_TEXT))
        .unwrap_or(text);
    let clean = visible(text);
    let mut found = Vec::new();
    scan(&clean, hints, &mut found);
    // From here on, the text is shown backwards.
    if text.contains('\u{202e}') {
        scan(&clean.chars().rev().collect::<String>(), hints, &mut found);
    }
    found
}

/// The text as it looks.
pub(super) fn visible(text: &str) -> String {
    let same = |c| match c {
        // Full stops, slashes and hyphens of other alphabets, and those of mathematics.
        '\u{3002}' => '.',
        '\u{2044}' | '\u{2215}' | '\u{29f8}' | '\u{2571}' => '/',
        '\u{2010}' | '\u{2212}' => '-',
        c => c,
    };
    // `example.com™` and `example.com¹` would become `example.comtm` and `example.com1`.
    let small = |c| match c {
        '\u{aa}'
        | '\u{b2}'
        | '\u{b3}'
        | '\u{b9}'
        | '\u{ba}'
        | '\u{2070}'..='\u{209c}'
        | '\u{2120}'
        | '\u{2122}' => ' ',
        c => c,
    };
    let text: String = text
        .chars()
        .filter(|c| !is_invisible(*c))
        .map(small)
        .nfkc()
        .map(same)
        .collect();
    // `example .com`. In a longer text it can be meant like that: `Eleven vie for .org name`.
    if text.split_whitespace().nth(MAX_APART).is_some() {
        return text;
    }
    let mut out = String::with_capacity(text.len());
    let mut letters = text.chars().peekable();
    while let Some(c) = letters.next() {
        if c == '.' && letters.peek().is_some_and(|next| next.is_lowercase()) {
            out.truncate(out.trim_end().len());
        }
        out.push(c);
    }
    out
}

/// A host that is shown with letters which are not ASCII, the way it is found in a text. In Persian, some names
/// contain characters that cannot be seen.
pub(super) fn as_shown(host: &str) -> Option<String> {
    if !host.contains("xn--") {
        return None;
    }
    idna::domain_to_ascii(&visible(&idna::domain_to_unicode(host).0)).ok()
}

/// Characters that take no room (`Default_Ignorable_Code_Point` in Unicode), and control characters. Those
/// that end a line are not among them.
fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}' | '\u{180b}'..='\u{180f}'
        | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{3164}'
        | '\u{fe00}'..='\u{fe0f}' | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}'
        | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
        || c.is_control() && !c.is_whitespace()
}

fn scan(text: &str, hints: Hints<'_>, found: &mut Vec<Shown>) {
    let words = text.split_whitespace().count();
    for word in text
        .split_whitespace()
        .filter(|word| !is_own(word, hints.own))
    {
        let mut rest = word;
        while !rest.is_empty() && found.len() < MAX_SHOWN {
            rest = step(rest, words, hints, found);
        }
    }
}

/// `me@example.com`, and also `me+news@example.com`
fn is_own(word: &str, own: &[String]) -> bool {
    let word = word
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    let Some((user, domain)) = word.rsplit_once('@') else {
        return false;
    };
    let user = user.split('+').next().unwrap_or(user);
    own.iter()
        .any(|own| own.rsplit_once('@') == Some((user, domain)))
}

/// Look at what comes first in `word`. Returns what is still to be looked at.
fn step<'a>(word: &'a str, words: usize, hints: Hints<'_>, found: &mut Vec<Shown>) -> &'a str {
    let start = word.find(is_of_name).unwrap_or(word.len());
    let (before, word) = word.split_at(start);
    if let Some(address) = after_scheme(word) {
        whole(address, hints, found);
        // The rest is a path. It can contain other addresses, but they do not say where this one leads.
        return "";
    }
    let end = word.find(|c| !is_of_name(c)).unwrap_or(word.len());
    let (name, after) = word.split_at(end);
    // `@example.com` is somebody in a social network, and `?site=example.com` is a part of an address.
    let is_other = before.ends_with(['@', '=', '&', '%']);
    match after.chars().next() {
        Some('@') => {
            let domain = after.get(1..).unwrap_or_default();
            let end = domain.find(|c| !is_of_name(c)).unwrap_or(domain.len());
            let (domain, after) = domain.split_at(end);
            if words <= MAX_MAIL_WORDS && !is_other {
                bare(domain, words, hints, found);
            }
            after
        }
        // Whatever follows a slash is a path, also the one in `src/main.rs`.
        Some('/' | '\\') => {
            if !is_other {
                bare(name, words, hints, found);
            }
            ""
        }
        _ => {
            if !is_other {
                bare(name, words, hints, found);
            }
            after
        }
    }
}

/// Letters of every alphabet, and what else can be in the name of a host.
fn is_of_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '-' | '_') || is_combining_mark(c)
}

/// What follows `https://`, also if the slashes are wrong or missing, as browsers accept it.
fn after_scheme(word: &str) -> Option<&str> {
    let (scheme, rest) = word.split_once(':')?;
    let is_web = scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https");
    let is_scheme = !scheme.is_empty()
        && scheme
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b));
    (is_web || is_scheme && rest.starts_with("//")).then(|| rest.trim_start_matches(['/', '\\']))
}

/// An address that says that it is one.
fn whole(address: &str, hints: Hints<'_>, found: &mut Vec<Shown>) {
    // There can be more in the name of a host than one thinks: `smarta(s).example.com`. If it is that of the
    // link, the text shows no other one.
    let after = address
        .get(..hints.target.len())
        .filter(|name| name.eq_ignore_ascii_case(hints.target))
        .and_then(|name| address.strip_prefix(name));
    if after.is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#'])) {
        let shown = Shown {
            host: hints.target.to_owned(),
            cut: false,
        };
        return note(shown, hints, found);
    }
    // An address of the sixth version is in brackets.
    let start = if address.starts_with('[') {
        address.find(']').unwrap_or(0)
    } else {
        0
    };
    let end = address
        .get(start..)
        .and_then(|rest| rest.find(|c| "/\\?#<>\"'(){},;|".contains(c)));
    let authority = end
        .and_then(|end| address.get(..start + end))
        .unwrap_or(address);
    let (user, host) = authority.rsplit_once('@').unwrap_or(("", authority));
    // `https://paypal.com@example.net` shows two of them.
    let mut rest = user;
    while !rest.is_empty() && found.len() < MAX_SHOWN {
        rest = step(rest, 1, hints, found);
    }
    let name = host.split(|c| !is_of_name(c)).next().unwrap_or_default();
    // In the same way as the address of the link has been read, so that both are written alike.
    let read = |host: &str| {
        Some(
            Url::parse(&format!("http://{host}/"))
                .ok()?
                .host_str()?
                .to_owned(),
        )
    };
    // A quotation mark after the name would be a part of it for a browser, but is none for a person. A heart in
    // the name can be one, if the link says so, too. An address of the sixth version has no name at all.
    let whole = || read(host.trim_end_matches(['.', ':']));
    let host = whole()
        .filter(|h| h == hints.target)
        .or_else(|| read(name.trim_end_matches('.')))
        .or_else(whole);
    if let Some(host) = host {
        let cut = name.ends_with("..");
        note(Shown { host, cut }, hints, found);
    }
}

/// What the text shows once more says nothing new, and neither does a second address of those to whom the link leads.
/// So nobody gets past the limit with a long row of addresses that are all right.
fn note(shown: Shown, hints: Hints<'_>, found: &mut Vec<Shown>) {
    let is_harmless = shown.host != hints.target && same_people(&shown.host, hints.target);
    if !is_harmless && !found.contains(&shown) {
        found.push(shown);
    }
}

/// A name that stands alone.
fn bare(name: &str, words: usize, hints: Hints<'_>, found: &mut Vec<Shown>) {
    let cut = name.ends_with("..");
    let name = name.trim_matches(['.', '-', '_']);
    if !name.contains('.') || name.contains("..") {
        return;
    }
    let read = |name: &str| {
        let host = idna::domain_to_ascii_cow(name.as_bytes(), AsciiDenyList::URL).ok()?;
        let is_address =
            host.starts_with("www.") || words <= MAX_WORDS && is_site(name, &host, words, hints);
        is_address.then(|| host.into_owned())
    };
    // `paypal.com` with an end in other letters is no address, but looks like one.
    if let Some(host) = read(name).or_else(|| read(&latin(name)?)) {
        note(Shown { host, cut }, hints, found);
    }
}

/// The same in Latin letters, if all others look like them.
pub(super) fn latin(name: &str) -> Option<String> {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii() {
            out.push(c)
        } else {
            out.extend(skeleton(c.encode_utf8(&mut [0; 4])))
        }
    }
    (out.is_ascii() && !name.is_ascii()).then_some(out)
}

/// Whether this can be a web site and is not more likely something else. `host` is `name` in ASCII.
fn is_site(name: &str, host: &str, words: usize, hints: Hints<'_>) -> bool {
    let Some(suffix) = psl::suffix_str(host)
        .filter(|_| psl::suffix(host.as_bytes()).is_some_and(|s| s.is_known()))
    else {
        return false;
    };
    let Some(registered) = host
        .strip_suffix(suffix)
        .and_then(|rest| rest.strip_suffix('.'))
    else {
        // `github.io`, but not `co.uk`
        return psl::suffix(host.as_bytes()).is_some_and(|s| s.typ() == Some(psl::Type::Private));
    };
    let own = registered.rsplit('.').next().unwrap_or(registered);
    let is_whole = own == registered;
    !(NOT_SITES.contains(&host)
        // `M.Sc`
        || own.len() == 1 && !SHORT_SITES.contains(&host)
        // `10.am`, but `163.com`
        || own.bytes().all(|b| b.is_ascii_digit()) && !["com", "cn", "net", "org"].contains(&suffix)
        || is_whole && is_file(own, suffix, hints)
        || words > 1 && is_end_of_sentence(name))
}

/// Names of things that have the form of an address.
const NOT_SITES: &[&str] = &["asp.net", "vb.net", "ado.net", "ml.net", "socket.io"];
const SHORT_SITES: &[&str] = &["x.com", "t.co", "g.co", "t.me", "m.me"];

/// Ends of file names that are countries, too, or something else that one can register.
const FILE_ENDS: &[&str] = &[
    "ac",
    "ai",
    "am",
    "app",
    "as",
    "bz",
    "cab",
    "cc",
    "cl",
    "cr",
    "cu",
    "gd",
    "in",
    "la",
    "mk",
    "ml",
    "mm",
    "mo",
    "nf",
    "pl",
    "pm",
    "properties",
    "ps",
    "pub",
    "py",
    "re",
    "rs",
    "run",
    "sc",
    "sh",
    "so",
    "st",
    "tf",
    "tk",
    "vi",
];
/// The same, but nobody has a web site there that anybody would imitate.
const ONLY_FILES: &[&str] = &["md", "mov", "zip"];

/// Where files are what everybody talks about.
const CODE: &[&str] = &[
    "github.com",
    "gitlab.com",
    "bitbucket.org",
    "codeberg.org",
    "sr.ht",
    "gitea.com",
    "azure.com",
    "visualstudio.com",
    "launchpad.net",
    "sourceforge.net",
    "pypi.org",
    "crates.io",
    "npmjs.com",
    "stackoverflow.com",
];
const USUAL_FILES: &[&str] = &[
    "app",
    "build",
    "changelog",
    "changes",
    "cli",
    "client",
    "config",
    "configure",
    "conftest",
    "contributing",
    "deploy",
    "example",
    "helpers",
    "index",
    "init",
    "install",
    "lib",
    "license",
    "main",
    "makefile",
    "manage",
    "mod",
    "models",
    "readme",
    "run",
    "script",
    "security",
    "server",
    "settings",
    "setup",
    "start",
    "test",
    "tests",
    "todo",
    "update",
    "utils",
];

fn is_file(own: &str, suffix: &str, hints: Hints<'_>) -> bool {
    ONLY_FILES.contains(&suffix)
        || FILE_ENDS.contains(&suffix)
            && (USUAL_FILES.contains(&own) || CODE.contains(&site(hints.target)))
}

/// Words that sentences begin with. All of them are ends of addresses.
const BEGINNINGS: &[&str] = &[
    "As", "At", "Be", "Buy", "By", "Call", "Click", "Do", "Here", "In", "Is", "It", "Join", "Live",
    "My", "No", "Now", "Open", "Read", "Save", "Shop", "So", "To", "Us", "Watch",
];

/// `Your order is ready.It will ...`
fn is_end_of_sentence(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(before, last)| {
        BEGINNINGS.contains(&last)
            && before
                .chars()
                .all(|c| c.is_lowercase() || !c.is_alphabetic())
    })
}
