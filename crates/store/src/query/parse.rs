//! Puts the pieces of a query together.
//!
//! ```text
//! list   = { either }                 at the top and in ( ): every one of them
//!        | { joined }                 in { }: at least one of them
//! either = single { OR single }
//! joined = single { AND single }
//! single = [ - ] ( word | "phrase" | operator:value | ( list ) | { list } )
//! ```
//!
//! So `OR` binds more tightly than the space between two words, as it does in Google. `AND` says what
//! is true without it, except between braces.

use super::lex::{self, Op, Operator, Part, Piece};
use super::remote::is_me;
use super::value::{self, Trouble};
use super::{Expr, Phrase, QueryError, Term};
use crate::text::{base_subject, clip, one_line};
use crate::words::{has_word, is_part};
use jiff::ZonedDateTime;

/// In bytes. A filter with two hundred addresses fits, a novel from the clipboard does not.
const MAX_TEXT: usize = 8 * 1024;
const MAX_TERMS: usize = 200;
/// Brackets inside each other. Everything that walks through an [`Expr`] calls itself for each.
const MAX_DEPTH: usize = 20;

const TOO_LONG: &str = "The search is too long, only its beginning counts";
const NO_WORD: &str = "Only letters and digits can be searched for";

pub(super) struct Parsed {
    pub root: Expr,
    /// The last word may go on.
    pub open: bool,
    pub error: Option<QueryError>,
}

pub(super) fn parse(text: &str, typing: bool, now: &ZonedDateTime) -> Parsed {
    let read = clip(text, MAX_TEXT);
    let mut p = Parser {
        text: read,
        typing: typing && read.len() == text.len(),
        now,
        pieces: Vec::new(),
        next: 0,
        real: 0,
        terms: 0,
        wordless: None,
        open: false,
        error: None,
    };
    if read.len() < text.len() {
        p.report(read.len(), TOO_LONG);
    }
    p.balance(lex::pieces(read));
    let root = p.list(false, None, false);
    if let (None, Some(at)) = (&root, p.wordless) {
        p.report(at, NO_WORD);
    }
    Parsed {
        root: root.unwrap_or(Expr::All(Vec::new())),
        open: p.open,
        error: p.error,
    }
}

struct Parser<'a> {
    text: &'a str,
    typing: bool,
    now: &'a ZonedDateTime,
    pieces: Vec<Piece<'a>>,
    /// The piece to read next.
    next: usize,
    /// Without the brackets that were added at the end.
    real: usize,
    terms: usize,
    /// The first word that was left out because nothing in it can be found.
    wordless: Option<usize>,
    open: bool,
    error: Option<QueryError>,
}

impl<'a> Parser<'a> {
    /// Only one error is shown, so it is the first in the text.
    fn report(&mut self, at: usize, message: impl Into<String>) {
        if self.error.as_ref().is_none_or(|e| at < e.at) {
            self.error = Some(QueryError {
                message: message.into(),
                at,
            });
        }
    }

    /// Afterwards every bracket has its counterpart, and [`MAX_DEPTH`] is kept.
    fn balance(&mut self, pieces: Vec<Piece<'a>>) {
        // Where they were opened. `None`: left out, and so has to be the one that closes it.
        let mut opened: Vec<Option<usize>> = Vec::new();
        for piece in pieces {
            let keep = match piece.part {
                Part::Open { .. } => {
                    let keep = opened.len() < MAX_DEPTH;
                    if !keep {
                        self.report(piece.at, "Too many brackets are inside each other");
                    }
                    opened.push(keep.then_some(piece.at));
                    keep
                }
                Part::Close => match opened.pop() {
                    Some(at) => at.is_some(),
                    None => {
                        self.report(piece.at, "A bracket is closed that was never opened");
                        false
                    }
                },
                _ => true,
            };
            if keep {
                self.pieces.push(piece);
            }
        }
        self.real = self.pieces.len();
        for at in opened.into_iter().flatten() {
            if !self.typing {
                self.report(at, "A bracket is never closed");
            }
            let end = self.text.len();
            self.pieces.push(Piece {
                part: Part::Close,
                at: end,
                end,
            });
        }
    }

    fn peek(&self) -> Option<Piece<'a>> {
        self.pieces.get(self.next).copied()
    }

    /// Whether everything has been read and the user is still typing.
    fn may_go_on(&self) -> bool {
        self.typing && self.next >= self.real
    }

    /// Whether the user is still typing this piece.
    fn is_growing(&self, piece: Piece<'a>) -> bool {
        self.typing
            && piece.end == self.text.len()
            && !matches!(piece.part, Part::Quoted { closed: true, .. })
    }

    /// Up to the bracket that closes it. `any`: between braces. A word in it belongs to `of`, if
    /// there is one.
    fn list(&mut self, any: bool, of: Option<Operator<'a>>, negated: bool) -> Option<Expr> {
        let (tight, loose) = if any {
            (Part::And, Part::Or)
        } else {
            (Part::Or, Part::And)
        };
        let mut items = Vec::new();
        let mut joined = Vec::new();
        let mut empty = true;
        // Where the last `tight` stands that has nothing on its right yet.
        let mut waiting = None;
        while let Some(piece) = self.peek().filter(|p| p.part != Part::Close) {
            if piece.part == loose {
                self.next += 1;
            } else if piece.part == tight {
                self.next += 1;
                if empty && !self.may_go_on() {
                    self.report(piece.at, missing(tight));
                }
                waiting = (!empty).then_some(piece.at);
            } else {
                if waiting.take().is_none() {
                    items.extend(join(std::mem::take(&mut joined), any));
                }
                joined.extend(self.single(of, negated));
                empty = false;
            }
        }
        if let Some(at) = waiting
            && !self.may_go_on()
        {
            self.report(at, missing(tight));
        }
        items.extend(join(joined, any));
        join(items, !any)
    }

    fn single(&mut self, of: Option<Operator<'a>>, negated: bool) -> Option<Expr> {
        let mut turned = false;
        // More than one only where a bracket in between was left out.
        while self.peek().is_some_and(|p| p.part == Part::Not) {
            self.next += 1;
            turned = !turned;
        }
        let piece = self
            .peek()
            .filter(|p| !matches!(p.part, Part::Close | Part::Or | Part::And))?;
        self.next += 1;
        let negated = negated || turned;
        let found = match (piece.part, of) {
            (Part::Open { any }, _) => self.group(any, of, negated),
            (Part::Operator(operator), _) => self.operator(operator, piece, negated),
            (_, Some(operator)) => self.value(operator, piece, negated),
            (_, None) => self.word(piece, negated),
        }?;
        Some(if turned { not(found) } else { found })
    }

    /// The bracket that opens it has been read.
    fn group(&mut self, any: bool, of: Option<Operator<'a>>, negated: bool) -> Option<Expr> {
        let list = self.list(any, of, negated);
        self.next += 1;
        list
    }

    /// `piece` is the operator.
    fn operator(
        &mut self,
        operator: Operator<'a>,
        piece: Piece<'a>,
        negated: bool,
    ) -> Option<Expr> {
        let Some(next) = self.peek().filter(|_| self.next < self.real) else {
            return if self.typing {
                None
            } else {
                self.nothing_after(operator, piece)
            };
        };
        // `from: anna` is a question, but "what is: that" is not.
        let takes = next.at == piece.end
            || matches!(
                operator.op,
                Op::From
                    | Op::To
                    | Op::Cc
                    | Op::Bcc
                    | Op::DeliveredTo
                    | Op::Subject
                    | Op::Filename
                    | Op::MessageId
                    | Op::Label
            );
        match next.part {
            Part::Open { any } if takes => {
                self.next += 1;
                let group = self.group(any, Some(operator), negated);
                if group.is_none() && !self.may_go_on() {
                    return self.nothing_after(operator, piece);
                }
                group
            }
            Part::Word { .. } | Part::Quoted { .. } if takes => {
                self.next += 1;
                self.value(operator, next, negated)
            }
            Part::Word { text, .. } if operator.op != Op::List => {
                match self.read(operator.op, text, false) {
                    Ok(Some(term)) if !matches!(term, Term::Mailbox(_)) => {
                        self.next += 1;
                        self.term(term, next)
                    }
                    _ => self.words(operator.name, false, piece),
                }
            }
            _ if takes => self.nothing_after(operator, piece),
            _ => self.words(operator.name, false, piece),
        }
    }

    fn nothing_after(&mut self, operator: Operator<'a>, piece: Piece<'a>) -> Option<Expr> {
        self.report(
            piece.at,
            format!("Nothing after {}:", operator.name.to_lowercase()),
        );
        self.words(operator.name, false, piece)
    }

    /// A word or phrase that belongs to an operator.
    fn value(&mut self, operator: Operator<'a>, piece: Piece<'a>, negated: bool) -> Option<Expr> {
        let (typed, quoted) = match piece.part {
            Part::Word { text, .. } => (text, false),
            Part::Quoted { text, .. } => (text, true),
            _ => return None,
        };
        self.check_quote(piece);
        let growing = self.is_growing(piece);
        let text = typed.trim();
        let found = match operator.op {
            // A mailbox can have the name of something else. In quotes it is only a name.
            Op::Label | Op::In if quoted => Ok(mailbox(text)),
            op => self.read(op, text, growing),
        };
        let mut term = match found {
            Ok(Some(term)) => term,
            Ok(None) | Err(Trouble::Unfinished) if growing => return None,
            Ok(None) => {
                self.report(piece.at, NO_WORD);
                return None;
            }
            Err(trouble) => {
                let name = operator.name.to_lowercase();
                let message = match trouble {
                    Trouble::Unsupported => {
                        format!("{name}:{} is not supported", text.to_lowercase())
                    }
                    _ => format!("Unknown {} in {name}:", kind(operator.op)),
                };
                self.report(piece.at, message);
                return self.words(&format!("{name}:{text}"), false, piece);
            }
        };
        let mut open = growing && !negated;
        match &mut term {
            Term::Mailbox(_) => {}
            Term::Subject(phrase) => phrase.prefix = open && typed.ends_with(is_part),
            Term::From(s) | Term::To(s) | Term::Cc(s) | Term::Bcc(s) | Term::DeliveredTo(s)
                if is_me(s) =>
            {
                open = false
            }
            Term::From(_)
            | Term::To(_)
            | Term::Cc(_)
            | Term::Bcc(_)
            | Term::DeliveredTo(_)
            | Term::List(_)
            | Term::Filename(_) => open &= typed.ends_with(is_part),
            _ => open = false,
        }
        let term = self.term(term, piece)?;
        self.open |= open;
        Some(term)
    }

    /// `Ok(None)`: there is nothing in it to compare with.
    fn read(&self, op: Op, text: &str, growing: bool) -> Result<Option<Term>, Trouble> {
        let name = |term: fn(String) -> Term| {
            let name = value::bare_name(text);
            has_word(name).then(|| term(one_line(name, usize::MAX)))
        };
        Ok(match op {
            Op::From => name(Term::From),
            Op::To => name(Term::To),
            Op::Cc => name(Term::Cc),
            Op::Bcc => name(Term::Bcc),
            Op::DeliveredTo => name(Term::DeliveredTo),
            Op::List => name(Term::List),
            Op::Filename => name(Term::Filename),
            Op::Subject => phrase(text, false).map(Term::Subject),
            Op::MessageId => {
                let id = text.trim_matches(|c: char| matches!(c, '<' | '>') || c.is_whitespace());
                (!id.is_empty()).then(|| Term::MessageId(id.to_owned()))
            }
            Op::Label => value::label(text).or_else(|| mailbox(text)),
            Op::In => value::place(text).or_else(|| mailbox(text)),
            Op::Is => Some(value::state(text, growing)?),
            Op::Has => Some(value::possession(text, growing)?),
            Op::Category => Some(value::category(text, growing)?),
            Op::Larger => Some(Term::Larger(value::size(text)?)),
            Op::Smaller => Some(Term::Smaller(value::size(text)?)),
            Op::After => Some(Term::Since(value::day(text, self.now.time_zone())?)),
            Op::Before => Some(Term::Before(value::day(text, self.now.time_zone())?)),
            Op::NewerThan => Some(Term::Since(value::ago(text, self.now)?)),
            Op::OlderThan => Some(Term::Before(value::ago(text, self.now)?)),
        })
    }

    /// A word or phrase without an operator.
    fn word(&mut self, piece: Piece<'a>, negated: bool) -> Option<Expr> {
        self.check_quote(piece);
        let growing = self.is_growing(piece);
        match piece.part {
            Part::Quoted { text, .. } => {
                if !has_word(text) {
                    if !growing {
                        self.report(piece.at, NO_WORD);
                    }
                    return None;
                }
                self.words(text, growing && !negated, piece)
            }
            Part::Word {
                text: "AROUND",
                exact: false,
            } if self.is_distance() => {
                self.report(piece.at, "AROUND is not supported");
                self.next += 1;
                None
            }
            Part::Word { text, exact } => {
                let goes_on = self.peek().is_some_and(|next| {
                    next.at == piece.end
                        && matches!(next.part, Part::Open { .. } | Part::Quoted { .. })
                });
                if let Some(name) = unknown_operator(text, goes_on) {
                    self.report(
                        piece.at,
                        format!(
                            "“{}:” is no operator. In quotation marks it is looked for as text",
                            name.to_lowercase()
                        ),
                    );
                }
                self.words(text, growing && !negated && !exact, piece)
            }
            _ => None,
        }
    }

    /// `holiday AROUND 10 vacation`, with `AROUND` read just now.
    fn is_distance(&self) -> bool {
        let is_number = |p: Piece<'_>| matches!(p.part, Part::Word { text, .. } if text.bytes().all(|b| b.is_ascii_digit()));
        self.next > 1 && self.next + 1 < self.real && self.peek().is_some_and(is_number)
    }

    fn check_quote(&mut self, piece: Piece<'a>) {
        if !self.typing && matches!(piece.part, Part::Quoted { closed: false, .. }) {
            self.report(piece.at, "A quotation mark is never closed");
        }
    }

    /// `growing`: the user is typing it, and it may be the beginning of something.
    fn words(&mut self, text: &str, growing: bool, piece: Piece<'a>) -> Option<Expr> {
        let Some(phrase) = phrase(text, growing && text.ends_with(is_part)) else {
            self.wordless.get_or_insert(piece.at);
            return None;
        };
        self.term(Term::Anywhere(phrase), piece)
    }

    fn term(&mut self, term: Term, piece: Piece<'a>) -> Option<Expr> {
        if self.terms == MAX_TERMS {
            self.report(piece.at, TOO_LONG);
            return None;
        }
        self.terms += 1;
        Some(Expr::Is(term))
    }
}

fn missing(connector: Part<'_>) -> &'static str {
    if connector == Part::Or {
        "Something is missing next to OR"
    } else {
        "Something is missing next to AND"
    }
}

fn phrase(text: &str, prefix: bool) -> Option<Phrase> {
    let text = value::bare(text);
    has_word(text).then(|| Phrase {
        text: one_line(text, usize::MAX),
        prefix,
    })
}

fn mailbox(name: &str) -> Option<Term> {
    let name = one_line(name, usize::MAX);
    (!name.is_empty()).then_some(Term::Mailbox(name))
}

/// What an operator is followed by.
fn kind(op: Op) -> &'static str {
    match op {
        Op::After | Op::Before => "date",
        Op::NewerThan | Op::OlderThan => "time span",
        Op::Larger | Op::Smaller => "size",
        Op::Category => "category",
        _ => "value",
    }
}

/// `all`: every one of them has to be true, otherwise one is enough. Nothing is made of nothing, and
/// no list of a single thing.
pub(super) fn join(list: Vec<Expr>, all: bool) -> Option<Expr> {
    let mut flat = Vec::with_capacity(list.len());
    for e in list {
        match e {
            Expr::All(inner) if all => flat.extend(inner),
            Expr::Any(inner) if !all => flat.extend(inner),
            e => flat.push(e),
        }
    }
    if flat.len() < 2 {
        return flat.pop();
    }
    Some(if all {
        Expr::All(flat)
    } else {
        Expr::Any(flat)
    })
}

fn not(e: Expr) -> Expr {
    match e {
        Expr::Not(e) => *e,
        e => Expr::Not(Box::new(e)),
    }
}

/// The name in front of a colon that looks like an operator and is none. `goes_on`: something in
/// quotes or brackets follows.
fn unknown_operator(word: &str, goes_on: bool) -> Option<&str> {
    const SCHEMES: &[&str] = &[
        "http",
        "https",
        "ftp",
        "ftps",
        "sftp",
        "ssh",
        "git",
        "file",
        "data",
        "mailto",
        "tel",
        "sms",
        "sip",
        "geo",
        "urn",
        "cid",
        "mid",
        "magnet",
        "localhost",
    ];
    let (name, value) = word.split_once(':')?;
    let is_name = (2..=20).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'));
    // Times, paths, addresses of network cards, names in programs.
    let is_value = if value.is_empty() {
        goes_on
    } else {
        !value.starts_with(['/', '\\']) && !value.contains(':')
    };
    let is_known = SCHEMES.iter().any(|s| s.eq_ignore_ascii_case(name));
    // `Re:lunch` as mail programs of East Asia write it.
    let is_answer = || base_subject(word).0.len() < word.len();
    (is_name && is_value && !is_known && !is_answer()).then_some(name)
}
