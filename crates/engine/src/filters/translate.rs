//! What a query means to a mail server.
//!
//! The server and this computer have to agree about which messages a filter means, and they cannot
//! always. A server does not know what is important, sees attachments in another way, and knows
//! names of files only as a whole. So a query is translated twice: into a condition that is true
//! *only* for messages that match, and into one that is true for *all* of them. The server acts on the
//! first. Whatever it misses is done by this computer when it sees the message, so a difference only
//! means that something happens later. The second is for negations, which turn the two around, and for
//! filters that keep others from being applied.
//!
//! What a server is asked about is a message that has just arrived. It is in the inbox and unread, so
//! `in:inbox` and `is:unread` are true, whatever becomes of the message a moment later.
//!
//! These differences remain, because no condition can express them:
//!
//! * On a server, more counts as text of a message than our index has: texts that are attached, the
//!   description of an event in an invitation, what stands only in the plain version of a message
//!   with HTML, and everything beyond the beginning of a long one.
//! * Some servers judge the size of a message before they add lines of their own, a few hundred bytes.
//! * A phrase can begin in somebody's name and end in the address: `from:"anna smith"` also means
//!   `Anna <smith@example.org>` there.
//! * Words are compared by `pr-sieve`, which knows fewer variants of letters than our index: `ß` is
//!   not `ss` there. Such messages are missed by the server, and dealt with here.

use pr_sieve::{AddressPart, Condition, Text};
use pr_store::{Expr, Term};
use pr_types::MailboxRole;

/// Both translations of a query.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Meaning {
    /// Only true for messages that match.
    pub surely: Condition,
    /// True for all messages that match.
    pub maybe: Condition,
    /// What a server would have to know. Goes on after "The server does not know".
    pub unknown: Option<&'static str>,
}

/// Every message.
pub(super) fn always() -> Condition {
    Condition::All(Vec::new())
}

/// No message.
pub(super) fn never() -> Condition {
    Condition::Any(Vec::new())
}

pub(super) fn all(parts: impl IntoIterator<Item = Condition>) -> Condition {
    let mut out: Vec<Condition> = Vec::new();
    for part in parts {
        match part {
            Condition::All(inner) => {
                for c in inner {
                    if !out.contains(&c) {
                        out.push(c);
                    }
                }
            }
            c if c == never() => return c,
            c if out.contains(&c) => {}
            c => out.push(c),
        }
    }
    match out.len() {
        1 => out.remove(0),
        _ => Condition::All(out),
    }
}

pub(super) fn any(parts: impl IntoIterator<Item = Condition>) -> Condition {
    let mut out: Vec<Condition> = Vec::new();
    for part in parts {
        match part {
            Condition::Any(inner) => {
                for c in inner {
                    if !out.contains(&c) {
                        out.push(c);
                    }
                }
            }
            c if c == always() => return c,
            c if out.contains(&c) => {}
            c => out.push(c),
        }
    }
    match out.len() {
        1 => out.remove(0),
        _ => Condition::Any(out),
    }
}

pub(super) fn not(c: Condition) -> Condition {
    match c {
        Condition::Not(inner) => *inner,
        c if c == always() => never(),
        c if c == never() => always(),
        c => Condition::Not(Box::new(c)),
    }
}

impl Meaning {
    fn exact(c: Condition) -> Self {
        Self {
            surely: c.clone(),
            maybe: c,
            unknown: None,
        }
    }

    fn between(surely: Condition, maybe: Condition) -> Self {
        Self {
            surely,
            maybe,
            unknown: None,
        }
    }

    pub fn unknown(what: &'static str) -> Self {
        Self {
            surely: never(),
            maybe: always(),
            unknown: Some(what),
        }
    }

    /// Both translations are the same.
    pub fn is_exact(&self) -> bool {
        self.surely == self.maybe
    }

    /// Of the parts of `query`.
    pub fn of(query: &Expr) -> Self {
        match query {
            Expr::All(parts) => Self::combine(parts, all),
            Expr::Any(parts) => Self::combine(parts, any),
            Expr::Not(part) => {
                let Self {
                    surely,
                    maybe,
                    unknown,
                } = Self::of(part);
                Self {
                    surely: not(maybe),
                    maybe: not(surely),
                    unknown,
                }
            }
            Expr::Is(term) => single(term),
        }
    }

    fn combine(parts: &[Expr], how: fn(Vec<Condition>) -> Condition) -> Self {
        let parts: Vec<Self> = parts.iter().map(Self::of).collect();
        let unknown = parts.iter().find_map(|p| p.unknown);
        let (surely, maybe) = parts.into_iter().map(|p| (p.surely, p.maybe)).unzip();
        Self {
            surely: how(surely),
            maybe: how(maybe),
            unknown,
        }
    }
}

const FROM: &[&str] = &["From"];
const TO: &[&str] = &["To", "Cc", "Bcc"];
const CC: &[&str] = &["Cc"];
const BCC: &[&str] = &["Bcc"];
const EVERYBODY: &[&str] = &["Subject", "From", "To", "Cc", "Bcc"];
/// Where servers note to which address a message came. The same as in `pr_mime::headers`.
const DELIVERED: &[&str] = &[
    "Delivered-To",
    "Envelope-To",
    "X-Original-To",
    "X-Delivered-To",
];

/// Kinds of files that people look for, which are never a part of the text like a picture is, and
/// others whose names begin in the same way.
const KINDS: &[(&str, &[&str])] = &[
    ("7z", &[]),
    ("csv", &[]),
    ("doc", &["docx", "docm"]),
    ("docm", &[]),
    ("docx", &[]),
    ("odp", &[]),
    ("ods", &[]),
    ("odt", &[]),
    ("pdf", &[]),
    ("ppt", &["pptx", "pptm"]),
    ("pptx", &[]),
    ("rar", &[]),
    ("rtf", &[]),
    ("xls", &["xlsx", "xlsm", "xlsb"]),
    ("xlsm", &[]),
    ("xlsx", &[]),
    ("zip", &["zipx"]),
];

fn single(term: &Term) -> Meaning {
    let header =
        |fields: &[&str], text: &str| Meaning::exact(Condition::header(fields, wanted(text)));
    match term {
        Term::Anywhere(phrase) => {
            let text = wanted(&phrase.text);
            let written = any([
                Condition::header(EVERYBODY, text.clone()),
                Condition::Body(text),
            ]);
            // `pr-sieve` can only look for a part of the name of a file, and would find
            // `invoices.pdf` for "invoice".
            let file = Condition::Filename(longest_word(&phrase.text).to_owned());
            Meaning::between(written.clone(), any([written, file]))
        }
        Term::Subject(phrase) => header(&["Subject"], &phrase.text),
        Term::From(who) => people(FROM, who),
        Term::To(who) => people(TO, who),
        Term::Cc(who) => people(CC, who),
        Term::Bcc(who) => people(BCC, who),
        Term::DeliveredTo(who) => delivered(who),
        Term::List(name) => {
            // The words may stand in the description, and parts of the identifier in longer words. Both
            // at once is as good as the word in the identifier.
            let words = words(name).map(|w| Condition::List(w.to_owned()));
            let there = Condition::header(&["List-Id"], wanted(name));
            Meaning::exact(all(words.chain([there])))
        }
        Term::MessageId(id) => Meaning::exact(Condition::message_id(id)),
        Term::Role(MailboxRole::Inbox | MailboxRole::All)
        | Term::Everywhere
        | Term::Unread(true) => Meaning::exact(always()),
        Term::Unread(false) => Meaning::exact(never()),
        Term::Role(_) | Term::Mailbox(_) => {
            Meaning::unknown("what other folders and labels a message will be in")
        }
        Term::Starred => Meaning::unknown("which messages have a star"),
        Term::Important => Meaning::unknown("which messages are important"),
        Term::Snoozed => Meaning::unknown("which messages are snoozed"),
        Term::Muted => Meaning::unknown("which conversations are muted"),
        Term::Category(_) => Meaning::unknown("which tab of the inbox a message belongs to"),
        Term::Since(_) | Term::Before(_) => {
            Meaning::unknown("how old a message is when a filter looks at it")
        }
        Term::HasAttachment => Meaning::between(surely_attached(), maybe_attached()),
        Term::Filename(name) => {
            let mut words = words(name);
            let kind = words.next().map(str::to_ascii_lowercase);
            let kind = kind.filter(|_| words.next().is_none());
            let known = KINDS.iter().find(|(k, _)| Some(*k) == kind.as_deref());
            let Some((kind, longer)) = known else {
                return Meaning {
                    maybe: maybe_attached(),
                    ..Meaning::unknown("the single words in the name of a file")
                };
            };
            let named = |kind: &str| Condition::Filename(format!(".{kind}"));
            let others = longer.iter().map(|k| not(named(k)));
            Meaning::between(
                all([named(kind)].into_iter().chain(others)),
                maybe_attached(),
            )
        }
        // This size or more, and every message has one.
        Term::Larger(size) => Meaning::exact(match size.saturating_sub(1) {
            0 => always(),
            size => Condition::Larger(size),
        }),
        Term::Smaller(size) => Meaning::exact(match size {
            0 | 1 => never(),
            size => Condition::Smaller(*size),
        }),
    }
}

/// How a phrase is looked for.
fn wanted(text: &str) -> Text {
    // In these scripts there is nothing between words, and our index finds every part of a text.
    if !text.is_empty() && text.chars().all(is_dense) {
        Text::Part(text.into())
    } else {
        Text::Words(text.into())
    }
}

/// The same as in the index, `pr_store::words`.
fn is_dense(c: char) -> bool {
    matches!(
        c,
        // Thai and Lao, Burmese, Khmer
        '\u{e00}'..='\u{eff}' | '\u{1000}'..='\u{109f}' | '\u{1780}'..='\u{17ff}'
            // Korean
            | '\u{ac00}'..='\u{d7ff}'
            // Kana and Chinese characters
            | '\u{3040}'..='\u{31ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
            | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{3ffff}'
    )
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
}

fn longest_word(text: &str) -> &str {
    words(text).max_by_key(|w| w.len()).unwrap_or(text)
}

/// Somebody, by the whole address or domain if it is one, otherwise by words of name or address. The
/// search decides in the same way.
fn people(fields: &[&str], who: &str) -> Meaning {
    if is_me(who) {
        return Meaning::unknown("which addresses are yours");
    }
    let of = |part: AddressPart, text: &str| Condition::Address {
        fields: fields.iter().map(|f| (*f).to_owned()).collect(),
        part,
        text: Text::Is(text.to_owned()),
    };
    Meaning::exact(match address(who) {
        Some(("", domain)) => of(AddressPart::Domain, domain),
        Some((local, "")) => of(AddressPart::Local, local),
        Some((local, domain)) => of(AddressPart::All, &format!("{local}@{domain}")),
        None => Condition::header(fields, wanted(who)),
    })
}

fn is_me(who: &str) -> bool {
    who.trim().eq_ignore_ascii_case("me")
}

/// What stands before and after the `@`, one of which can be missing. `None` if this is no address but
/// a name.
fn address(who: &str) -> Option<(&str, &str)> {
    let given = who.rsplit_once('<').map_or(who, |(_, a)| a);
    let given = given.trim().trim_end_matches('>');
    given
        .rsplit_once('@')
        .filter(|(local, domain)| !(local.is_empty() && domain.is_empty()))
        .filter(|_| !given.contains(char::is_whitespace))
}

fn delivered(who: &str) -> Meaning {
    if is_me(who) {
        return Meaning::unknown("which addresses are yours");
    }
    // Some servers write the header only after the filters. Then only the envelope says it, of which a
    // part can be compared, and that part can be the end of another address.
    let with_envelope = |header: Condition, part: &str| {
        let maybe = any([header.clone(), Condition::DeliveredTo(part.to_owned())]);
        Meaning::between(header, maybe)
    };
    match address(who) {
        Some((local, domain)) if !local.is_empty() && !domain.is_empty() => {
            let whole = format!("{local}@{domain}");
            let is = |text: String| Condition::header(DELIVERED, Text::Is(text));
            with_envelope(any([is(whole.clone()), is(format!("<{whole}>"))]), &whole)
        }
        Some(_) => Meaning::unknown("which of your addresses are meant"),
        None => with_envelope(Condition::header(DELIVERED, wanted(who)), longest_word(who)),
    }
}

fn content_type(part: &str) -> Condition {
    Condition::header(&["Content-Type"], Text::Part(part.into()))
}

/// Signatures and encrypted contents are marked as attachments by many programs, and shown as such by
/// none.
fn surely_attached() -> Condition {
    let wrapped = ["multipart/signed", "multipart/encrypted", "pkcs7-mime"];
    let not_wrapped = wrapped.into_iter().map(|t| not(content_type(t)));
    all([Condition::HasAttachment].into_iter().chain(not_wrapped))
}

/// Everything but a plain message. Pictures and forwarded messages often come without being marked.
fn maybe_attached() -> Condition {
    let plain = ["text/plain", "text/html", "multipart/alternative"];
    any([
        Condition::HasAttachment,
        not(any(plain.into_iter().map(content_type))),
    ])
}

/// Whether this text has signs that the server may take for a part of a word, or letters that it may
/// not recognise in all their forms. A message with them can be missed by the server, although it
/// matches here.
pub(super) fn is_unusual(text: &str) -> bool {
    /// As in `pr_sieve::text`.
    const SIGNS: &str = "\u{a0}\u{ad}¡§©«®°·»¿\u{2009}\u{200b}‐\u{2011}–—‘’‚“”„•…\u{202f}‹›€™\u{3000}、。「」！（），：？";
    let is_known = |c: char| {
        c.is_ascii()
            || SIGNS.contains(c)
            // Latin letters with accents, and Greek and Cyrillic ones without.
            || matches!(c, '\u{c0}'..='\u{17e}' if !"ÆæØøÐðÞþßĐđĦħıĸŁłŊŋŒœŦŧ".contains(c))
            || matches!(c, 'α'..='ω' | 'Α'..='Ω' | 'а'..='я' | 'А'..='Я')
    };
    !text.chars().all(is_known)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_store::Query;

    fn meaning(query: &str) -> Meaning {
        let (query, error) = Query::parse(query, false);
        assert_eq!(error, None);
        Meaning::of(query.expr())
    }

    fn header(field: &str, words: &str) -> Condition {
        Condition::header(&[field], Text::Words(words.into()))
    }

    fn address_is(field: &str, part: AddressPart, text: &str) -> Condition {
        Condition::Address {
            fields: vec![field.into()],
            part,
            text: Text::Is(text.into()),
        }
    }

    #[test]
    fn people_are_found_by_what_was_written() {
        use AddressPart::{All, Domain, Local};
        for (query, expected) in [
            ("from:anna", header("From", "anna")),
            ("from:\"anna smith\"", header("From", "anna smith")),
            ("from:shop.example", header("From", "shop.example")),
            (
                "from:anna@example.org",
                address_is("From", All, "anna@example.org"),
            ),
            (
                "from:\"Anna <anna@example.org>\"",
                address_is("From", All, "anna@example.org"),
            ),
            (
                "from:@example.org",
                address_is("From", Domain, "example.org"),
            ),
            ("cc:anna@", address_is("Cc", Local, "anna")),
        ] {
            let m = meaning(query);
            assert_eq!(m.surely, expected, "{query}");
            assert!(m.is_exact() && m.unknown.is_none(), "{query}");
        }
    }

    #[test]
    fn what_only_this_computer_knows_is_said_and_can_be_anything() {
        for query in [
            "is:starred",
            "is:important",
            "is:snoozed",
            "is:muted",
            "from:me",
            "to:ME",
            "deliveredto:me",
            "category:promotions",
            "newer_than:2d",
            "before:2020/01/01",
            "in:trash",
            "label:work",
        ] {
            for query in [query.to_owned(), format!("-{query}")] {
                let m = meaning(&query);
                assert!(m.unknown.is_some(), "{query}");
                assert_eq!(m.surely, never(), "{query}");
                let m = meaning(&format!("subject:a {query}"));
                assert!(m.unknown.is_some(), "{query}");
                assert_eq!(m.surely, never(), "{query}");
                // But only messages with that subject.
                assert_ne!(m.maybe, always(), "{query}");
            }
        }
        // Either is enough.
        let m = meaning("subject:a OR is:starred");
        assert_eq!(m.surely, header("Subject", "a"));
        assert_eq!(m.maybe, always());
    }

    #[test]
    fn what_has_just_arrived_is_unread_and_in_the_inbox() {
        for (query, expected) in [
            ("in:inbox", always()),
            ("in:anywhere", always()),
            ("is:unread", always()),
            ("is:read", never()),
            ("in:inbox subject:a", header("Subject", "a")),
            ("subject:a -is:unread", never()),
            ("subject:a OR is:unread", always()),
        ] {
            let m = meaning(query);
            assert_eq!((m.surely, m.unknown), (expected, None), "{query}");
        }
    }

    #[test]
    fn sizes_begin_and_end_where_the_search_says() {
        assert_eq!(meaning("larger:1000").surely, Condition::Larger(999));
        assert_eq!(meaning("smaller:1000").surely, Condition::Smaller(1000));
        assert_eq!(meaning("larger:0").surely, always());
        assert_eq!(meaning("larger:1").surely, always());
        assert_eq!(meaning("smaller:1").surely, never());
    }

    #[test]
    fn a_negation_turns_doubt_around() {
        let plain = meaning("invoice");
        assert!(!plain.is_exact());
        let negated = meaning("-invoice");
        assert_eq!(negated.surely, not(plain.maybe.clone()));
        assert_eq!(negated.maybe, not(plain.surely.clone()));
        // Where there is no doubt, there is none afterwards.
        assert!(meaning("-(subject:a OR from:b)").is_exact());
        let twice = meaning("-(-invoice)");
        assert_eq!(twice, plain);
    }

    #[test]
    fn names_of_files_are_only_sent_where_a_part_is_enough() {
        let of = |s: &str| Condition::Filename(s.into());
        assert_eq!(meaning("filename:pdf").surely, of(".pdf"));
        assert_eq!(meaning("filename:.PDF").surely, of(".pdf"));
        let expected = Condition::All(vec![of(".doc"), not(of(".docx")), not(of(".docm"))]);
        assert_eq!(meaning("filename:doc").surely, expected);
        for query in ["filename:report.pdf", "filename:invoice", "filename:png"] {
            assert!(meaning(query).unknown.is_some(), "{query}");
        }
        // Without a file there is no name.
        assert_eq!(
            meaning("filename:png").maybe,
            meaning("has:attachment").maybe
        );
    }

    #[test]
    fn texts_without_spaces_are_searched_for_parts() {
        let text = |s: &str| Condition::header(&["Subject"], Text::Part(s.into()));
        assert_eq!(meaning("subject:会议").surely, text("会议"));
        assert_eq!(meaning("subject:회의").surely, text("회의"));
        // As soon as there is anything else in it, there are words.
        assert_eq!(meaning("subject:会议2").surely, header("Subject", "会议2"));
    }

    #[test]
    fn combinations_are_simplified() {
        let c = |n: u64| Condition::Larger(n);
        assert_eq!(
            all([c(1), all([c(2), c(3)]), c(1)]),
            Condition::All(vec![c(1), c(2), c(3)])
        );
        assert_eq!(any([never(), c(1)]), c(1));
        assert_eq!(all([always(), always()]), always());
        assert_eq!(all([c(1), never()]), never());
        assert_eq!(any([c(1), always()]), always());
        assert_eq!(any([]), never());
        assert_eq!(not(not(c(1))), c(1));
        assert_eq!(not(always()), never());
    }

    #[test]
    fn signs_that_servers_may_not_know() {
        for text in ["Rechnung für März – 3,50 €", "„Größe“ é", "Привет", ""] {
            assert_eq!(is_unusual(text), text.contains('ß'), "{text}");
        }
        for text in ["🎉Sale", "Łódź", "Ёлка", "会议", "½"] {
            assert!(is_unusual(text), "{text}");
        }
    }
}
