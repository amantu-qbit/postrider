//! Differences that are known, and how to recognise them.
//!
//! Each is as narrow as it can be, so that none hides a mistake.

use super::super::super::already::Came;
use pr_mime::{parse_message, search_text};
use pr_store::{Expr, Query, StoredMessage, Term};
use pr_types::{PartRole, RemotePart};

/// Why both may think differently about a message. `None`: they may not.
pub fn reason(query: &Query, m: &StoredMessage, raw: &[u8]) -> Option<&'static str> {
    if Came::new(m.received_at, &m.headers).unusual {
        // Then nobody believes that the server has done anything.
        return Some("an unusual header");
    }
    let mut asked = Asked::default();
    asked.about(query.expr());
    // Some servers judge a message before they add lines of their own.
    let sent = u64::try_from(raw.len()).unwrap();
    if asked.sizes.iter().any(|n| sent < *n && *n <= m.size) {
        return Some("a size that the server has changed");
    }
    if asked.phrases.is_empty() {
        return None;
    }
    let parsed = parse_message(raw);
    let (text, html) = (parsed.body.text.as_deref(), parsed.body.html.as_deref());
    if let Some(html) = html {
        if asked.phrases.iter().any(|p| is_cut(p, html)) {
            return Some("a tag inside a word");
        }
        if has_stray_ampersand(html) {
            return Some("an ampersand that begins nothing");
        }
        let (plain, index) = (
            words(text.unwrap_or_default()),
            words(&search_text(text, Some(html))),
        );
        let is_missing = |p: &&str| has(&plain, p) && !has(&index, p);
        if asked.phrases.iter().any(is_missing) {
            return Some("words that only the plain version has");
        }
    }
    let is_text = |p: &RemotePart| p.mime.starts_with("text/") || p.mime == "message/rfc822";
    let is_apart = |p: &RemotePart| is_text(p) && p.role != PartRole::Body;
    let has_more = parsed.parts.iter().any(is_apart);
    has_more.then_some("text that is not the message itself")
}

/// What a query looks for.
#[derive(Default)]
struct Asked<'a> {
    phrases: Vec<&'a str>,
    sizes: Vec<u64>,
}

impl<'a> Asked<'a> {
    fn about(&mut self, e: &'a Expr) {
        match e {
            Expr::All(all) | Expr::Any(all) => all.iter().for_each(|e| self.about(e)),
            Expr::Not(e) => self.about(e),
            Expr::Is(Term::Anywhere(phrase)) => self.phrases.push(&phrase.text),
            Expr::Is(Term::Larger(n) | Term::Smaller(n)) => self.sizes.push(*n),
            Expr::Is(_) => {}
        }
    }
}

fn words(text: &str) -> Vec<String> {
    let text = text.to_lowercase();
    let all = text.split(|c: char| !c.is_alphanumeric());
    all.filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

fn has(text: &[String], phrase: &str) -> bool {
    let phrase = words(phrase);
    !phrase.is_empty() && text.windows(phrase.len()).any(|w| w == phrase)
}

/// Whether the phrase is there only if every tag separates words, or only if those do not that change nothing but
/// the letters.
fn is_cut(phrase: &str, html: &str) -> bool {
    const LETTERS: &[&str] = &["a", "b", "em", "font", "i", "span", "strong", "u"];
    let (mut cut, mut whole) = (String::new(), String::new());
    for (n, part) in html.split('<').enumerate() {
        let (tag, text) = if n == 0 {
            ("", part)
        } else {
            part.split_once('>').unwrap_or((part, ""))
        };
        let name = tag.trim_start_matches('/').split_whitespace().next();
        let is_quiet = name.is_some_and(|t| LETTERS.contains(&t.to_ascii_lowercase().as_str()));
        cut.push(' ');
        whole.extend((!is_quiet).then_some(' '));
        cut.push_str(text);
        whole.push_str(text);
    }
    has(&words(&cut), phrase) != has(&words(&whole), phrase)
}

/// `AT&T` in place of `AT&amp;T`. Nobody knows how much of it is text.
fn has_stray_ampersand(html: &str) -> bool {
    html.split('&').skip(1).any(|rest| {
        let name = rest.strip_prefix('#').unwrap_or(rest);
        let end = name.find(|c: char| !c.is_ascii_alphanumeric());
        !end.is_some_and(|n| n > 0 && name[n..].starts_with(';'))
    })
}
