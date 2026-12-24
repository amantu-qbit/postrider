//! `$search`: the keyword query language as far as `concepts/search-query-parameter.md` describes it
//! for messages, with the rules for combining terms from the reference of that language.

use super::SearchDates;
use super::query::Expand;
use super::render::{Style, View};
use super::reply::{Refused, refuse};
use pr_types::Address;

#[derive(Debug, Clone, PartialEq)]
enum Term {
    /// In a property, or in sender, subject and text.
    Word(Option<String>, String),
    /// From and to, both included.
    Size(u64, u64),
    /// Days as `2026-12-23`, both included.
    Received(String, String),
}

/// Alternatives, each a list of what must hold, each of those again a list of alternatives: terms
/// for the same property that follow each other without an operator.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Search(Vec<Vec<(bool, Vec<Term>)>>);

const PROPERTIES: &[&str] = &[
    "attachment",
    "bcc",
    "body",
    "cc",
    "from",
    "hasattachments",
    "importance",
    "participants",
    "recipients",
    "subject",
    "to",
];
const FIRST: &str = "0000-00-00";
const LAST: &str = "9999-99-99";

fn bad<T>(why: &str) -> Result<T, Refused> {
    refuse(
        400,
        "BadRequest",
        &format!("Syntax error in $search: {why}"),
    )
}

/// Words, and what was between quotes without them. The flag says whether it began with a quote.
fn words(text: &str) -> Result<Vec<(String, bool)>, Refused> {
    let inner = text.strip_prefix('"').and_then(|t| t.strip_suffix('"'));
    let Some(inner) = inner else {
        return bad("it has to be in double quotes");
    };
    let mut words: Vec<(String, bool)> = Vec::new();
    let (mut word, mut begins, mut quoted, mut escaped) = (String::new(), false, false, false);
    for c in inner.chars() {
        match c {
            // Quotes inside of the outer ones are escaped.
            '\\' if !escaped => {
                escaped = true;
                continue;
            }
            '"' if escaped => {
                begins |= word.is_empty();
                quoted = !quoted;
            }
            '"' => return bad("a quote that is not escaped"),
            '(' | ')' if !quoted => return bad("parentheses are not supported here"),
            c if c.is_whitespace() && !quoted => {
                words.push((std::mem::take(&mut word), std::mem::take(&mut begins)))
            }
            c => word.push(c),
        }
        escaped = false;
    }
    if quoted {
        return bad("a quote is not closed");
    }
    words.push((word, begins));
    words.retain(|(w, _)| !w.is_empty());
    Ok(words)
}

fn day(text: &str) -> Result<String, Refused> {
    let parts: Vec<&str> = text.split('/').collect();
    match parts[..] {
        [m, d, y]
            if m.len() == 2
                && d.len() == 2
                && y.len() == 4
                && parts.concat().bytes().all(|b| b.is_ascii_digit()) =>
        {
            Ok(format!("{y}-{m}-{d}"))
        }
        _ => bad("a day is written as MM/DD/YYYY"),
    }
}

fn term(word: &str, dates: SearchDates) -> Result<Term, Refused> {
    let at = word.find([':', '>', '<', '=']).unwrap_or(word.len());
    let (name, rest) = word.split_at(at);
    let name = name.to_ascii_lowercase();
    match name.as_str() {
        "size" => {
            let number = |s: &str| s.parse::<u64>().or_else(|_| bad("a size is a number"));
            Ok(
                match rest.strip_prefix(':').and_then(|r| r.split_once("..")) {
                    Some((from, to)) => Term::Size(number(from)?, number(to)?),
                    None => match rest.split_at_checked(1) {
                        Some((":" | "=", n)) => Term::Size(number(n)?, number(n)?),
                        Some((">", n)) => Term::Size(number(n)? + 1, u64::MAX),
                        Some(("<", n)) => Term::Size(0, number(n)?.saturating_sub(1)),
                        _ => return bad("size"),
                    },
                },
            )
        }
        "received" if rest.starts_with(['>', '<']) => {
            match dates {
                SearchDates::Understood => {}
                SearchDates::Refused => return bad("received"),
                // Taken for a word that nobody has written.
                SearchDates::Nothing => return Ok(Term::Word(None, word.to_lowercase())),
            }
            match (rest.strip_prefix(">="), rest.strip_prefix("<=")) {
                (Some(from), _) => Ok(Term::Received(day(from)?, LAST.into())),
                (_, Some(to)) => Ok(Term::Received(FIRST.into(), day(to)?)),
                _ => bad("received"),
            }
        }
        "received" if rest.starts_with(':') => {
            let on = day(&rest[1..])?;
            Ok(Term::Received(on.clone(), on))
        }
        name if rest.starts_with(':') && PROPERTIES.contains(&name) => {
            Ok(Term::Word(Some(name.to_owned()), rest[1..].to_lowercase()))
        }
        _ => Ok(Term::Word(None, word.to_lowercase())),
    }
}

impl Term {
    fn property(&self) -> Option<&str> {
        match self {
            Self::Word(name, _) => name.as_deref(),
            Self::Size(..) => Some("size"),
            Self::Received(..) => Some("received"),
        }
    }
}

pub(super) fn parse(text: &str, dates: SearchDates) -> Result<Search, Refused> {
    let mut or: Vec<Vec<(bool, Vec<Term>)>> = vec![Vec::new()];
    // Whether an operator came last, and whether that was NOT.
    let (mut operator, mut not) = (true, false);
    for (word, is_quoted) in words(text)? {
        match word.as_str() {
            "AND" | "OR" if !is_quoted => {
                if operator {
                    return bad("an operator without a term before it");
                }
                if word == "OR" {
                    or.push(Vec::new());
                }
                operator = true;
            }
            "NOT" if !is_quoted => (operator, not) = (true, true),
            _ => {
                let term = if is_quoted {
                    Term::Word(None, word.to_lowercase())
                } else {
                    term(&word, dates)?
                };
                let Some(and) = or.last_mut() else { continue };
                match and.last_mut() {
                    // Two senders without an operator between them mean either of them.
                    Some((_, same))
                        if !operator
                            && term.property().is_some()
                            && same[0].property() == term.property() =>
                    {
                        same.push(term);
                    }
                    _ => and.push((not, vec![term])),
                }
                (operator, not) = (false, false);
            }
        }
    }
    if operator {
        bad("something is missing at the end")
    } else {
        Ok(Search(or))
    }
}

fn has(list: &[Address], what: &str) -> bool {
    let name = |a: &Address| {
        a.name
            .as_deref()
            .is_some_and(|n| n.to_lowercase().contains(what))
    };
    list.iter()
        .any(|a| a.email.to_lowercase().contains(what) || name(a))
}

impl Search {
    pub fn matches(&self, v: &View<'_>) -> bool {
        self.0.iter().any(|and| {
            and.iter()
                .all(|(not, any)| any.iter().any(|t| t.matches(v)) != *not)
        })
    }
}

impl Term {
    fn matches(&self, v: &View<'_>) -> bool {
        let headers = &v.taken().parsed.headers;
        let subject = |what: &str| headers.subject.to_lowercase().contains(what);
        let body = |what: &str| {
            let style = Style {
                text: true,
                unsafe_html: true,
            };
            let json = v.json(Some(&["body".to_owned()]), &Expand::default(), style, false);
            json["body"]["content"]
                .as_str()
                .is_some_and(|b| b.to_lowercase().contains(what))
        };
        let bcc = |what: &str| has(&v.m.bcc, what);
        match self {
            Self::Word(None, w) => has(&headers.from, w) || subject(w) || body(w),
            Self::Word(Some(p), w) => match p.as_str() {
                "from" => has(&headers.from, w),
                "to" => has(&headers.to, w),
                "cc" => has(&headers.cc, w),
                "bcc" => bcc(w),
                "recipients" => has(&headers.to, w) || has(&headers.cc, w) || bcc(w),
                "participants" => {
                    has(&headers.from, w) || has(&headers.to, w) || has(&headers.cc, w) || bcc(w)
                }
                "subject" => subject(w),
                "body" => body(w),
                "hasattachments" => v.files().iter().any(|f| !f.inline) == (w == "true"),
                "attachment" => v.files().iter().any(|f| f.name.to_lowercase().contains(w)),
                _ => false,
            },
            Self::Size(from, to) => (*from..=*to).contains(&(v.m.raw.len() as u64)),
            Self::Received(from, to) => {
                let received = super::render::time(v.m.received);
                received
                    .get(..10)
                    .is_some_and(|day| from.as_str() <= day && day <= to.as_str())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(text: &str) -> String {
        match parse(text, SearchDates::Understood) {
            Ok(s) => format!("{:?}", s.0),
            Err(_) => "refused".into(),
        }
    }

    #[test]
    fn terms_are_combined_by_the_rules() {
        let from = |a: &str| Term::Word(Some("from".into()), a.into());
        let text = |a: &str| Term::Word(None, a.into());
        assert_eq!(
            show("\"from:a from:B\""),
            format!("{:?}", [[(false, vec![from("a"), from("b")])]])
        );
        assert_eq!(
            show("\"from:a AND from:b\""),
            format!(
                "{:?}",
                [[(false, vec![from("a")]), (false, vec![from("b")])]]
            )
        );
        assert_eq!(
            show("\"a \\\"AND\\\"\""),
            format!(
                "{:?}",
                [[(false, vec![text("a")]), (false, vec![text("and")])]]
            )
        );
        assert_eq!(
            show("\"from:\\\"a b\\\"\""),
            format!("{:?}", [[(false, vec![from("a b")])]])
        );
        assert_eq!(
            show("\"size:1..5 AND received>=11/12/2018\"")
                .matches("false")
                .count(),
            2
        );
        for bad in [
            "a",
            "\"a",
            "\"\"",
            "\"a\"b\"",
            "\"a AND\"",
            "\"OR a\"",
            "\"received>=1/2/18\"",
            "\"size:x\"",
            "\"(a)\"",
        ] {
            assert_eq!(show(bad), "refused", "{bad}");
        }
    }
}
