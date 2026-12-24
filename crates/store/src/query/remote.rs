//! The part of a query that a server can answer.
//!
//! [`RemoteQuery`] has fields, all of which have to match, for most servers, and a text for Google,
//! which knows our syntax and so OR and NOT as well. Both follow one rule: a condition that cannot be
//! said there counts as fulfilled. In a list where everything has to be true it is left out, and
//! where one thing is enough the list is. Negations are first moved to the conditions themselves,
//! so that `-(a OR b)` is `-a -b` and what is left out can only add to what is found.
//!
//! If nothing is left of a query because of an OR in it, a server that does not know OR can still be
//! asked for one thing after the other.

use super::parse::join;
use super::{Expr, Query, Term};
use pr_types::{MailboxRole, RemoteQuery};

/// No server is asked for more things than this because of one query.
const MOST_AT_ONCE: usize = 8;

/// Stands for the user's own addresses.
pub(crate) fn is_me(name: &str) -> bool {
    name.eq_ignore_ascii_case("me")
}

impl Query {
    /// As much of it as a server can evaluate. What it finds may be more than what matches, never
    /// less: a part that cannot be expressed is left out. If nothing is left, this is
    /// `RemoteQuery::default()`, and there is no point in asking.
    ///
    /// * [`RemoteQuery::raw`] is not the query as typed but what is left of it, written so that Google
    ///   understands it: `|`, `in:junk` or `newer_than:3h` are not Google's, and it would read dates in
    ///   another time zone. It says more than the fields, which know neither OR nor NOT. So it can be
    ///   all there is.
    /// * [`RemoteQuery::mailbox`] is not set, because names of mailboxes mean something only in the
    ///   store.
    /// * `me` is left out of the fields, unless [`with_own`](Self::with_own) came first.
    /// * Servers compare words in their own way, many of them any part of a word. A word that the
    ///   user is still typing is sent as it is, so parse the query without `typing` for this.
    pub fn remote(&self) -> RemoteQuery {
        let mut raw = google(&self.root, true).map_or(String::new(), |r| r.text);
        // Alone it would mean everything there is.
        if !raw.is_empty() && self.is_everywhere() {
            raw.push_str(" in:anywhere");
        }
        let mut q = RemoteQuery {
            raw,
            ..RemoteQuery::default()
        };
        fields(&self.root, true, &mut q);
        q
    }

    /// For a server that knows no OR, if the fields of [`remote`](Self::remote) say nothing: whatever
    /// matches is found by at least one of these. Empty if there is a part that cannot be expressed,
    /// or if there are too many of them.
    pub fn one_by_one(&self) -> Vec<RemoteQuery> {
        let mut all = Vec::new();
        if either(&self.root, true, &mut all) {
            all
        } else {
            Vec::new()
        }
    }

    /// Whether everything in it has to be true, and `in:anywhere` is a part of it.
    pub fn is_everywhere(&self) -> bool {
        let conditions = match &self.root {
            Expr::All(list) => list.as_slice(),
            one => std::slice::from_ref(one),
        };
        conditions.contains(&Expr::Is(Term::Everywhere))
    }

    /// The same query with these addresses in place of `me`: those of one account.
    pub fn with_own(&self, own: &[String]) -> Self {
        let root = if own.is_empty() {
            self.root.clone()
        } else {
            replace_me(&self.root, own)
        };
        Self {
            root,
            ..self.clone()
        }
    }
}

fn replace_me(e: &Expr, own: &[String]) -> Expr {
    let all = |list: &[Expr]| list.iter().map(|e| replace_me(e, own)).collect();
    let any_of = |term: fn(String) -> Term| {
        let list = own.iter().map(|a| Expr::Is(term(a.clone()))).collect();
        join(list, false).unwrap_or_else(|| e.clone())
    };
    match e {
        Expr::All(list) => join(all(list), true).unwrap_or_else(|| e.clone()),
        Expr::Any(list) => join(all(list), false).unwrap_or_else(|| e.clone()),
        Expr::Not(e) => Expr::Not(Box::new(replace_me(e, own))),
        Expr::Is(Term::From(s)) if is_me(s) => any_of(Term::From),
        Expr::Is(Term::To(s)) if is_me(s) => any_of(Term::To),
        Expr::Is(Term::Cc(s)) if is_me(s) => any_of(Term::Cc),
        Expr::Is(Term::Bcc(s)) if is_me(s) => any_of(Term::Bcc),
        Expr::Is(Term::DeliveredTo(s)) if is_me(s) => any_of(Term::DeliveredTo),
        Expr::Is(_) => e.clone(),
    }
}

/// Adds questions that together find everything for which `e` is true, or its opposite unless `yes`.
/// Returns whether that is possible.
fn either(e: &Expr, yes: bool, all: &mut Vec<RemoteQuery>) -> bool {
    let mut q = RemoteQuery::default();
    fields(e, yes, &mut q);
    if q != RemoteQuery::default() {
        all.push(q);
        return all.len() <= MOST_AT_ONCE;
    }
    match (e, yes) {
        (Expr::Not(e), _) => either(e, !yes, all),
        (Expr::Any(list), true) | (Expr::All(list), false) => {
            !list.is_empty() && list.iter().all(|e| either(e, yes, all))
        }
        // One of them is enough, because the others can only make it less.
        (Expr::All(list), true) | (Expr::Any(list), false) => {
            let before = all.len();
            list.iter().any(|e| {
                all.truncate(before);
                either(e, yes, all)
            })
        }
        (Expr::Is(_), _) => false,
    }
}

/// Adds what `e` says, or its opposite unless `yes`, to the fields.
fn fields(e: &Expr, yes: bool, q: &mut RemoteQuery) {
    fn most<T: Ord>(field: &mut Option<T>, value: T) {
        *field = field.take().max(Some(value));
    }
    fn least<T: Ord>(field: &mut Option<T>, value: T) {
        *field = Some(match field.take() {
            Some(other) => other.min(value),
            None => value,
        });
    }
    let term = match (e, yes) {
        (Expr::Not(e), _) => return fields(e, !yes, q),
        (Expr::All(list), true) | (Expr::Any(list), false) => {
            return list.iter().for_each(|e| fields(e, yes, q));
        }
        (Expr::Any(_), true) | (Expr::All(_), false) => return,
        (Expr::Is(term), _) => term,
    };
    match (term, yes) {
        (Term::Anywhere(p), true) => q.text.push(p.text.clone()),
        (Term::Subject(p), true) => q.subject.push(p.text.clone()),
        (Term::From(s), true) if !is_me(s) => q.from.push(s.clone()),
        (Term::To(s) | Term::Cc(s) | Term::Bcc(s), true) if !is_me(s) => q.to.push(s.clone()),
        // Contradictions find nothing here, whatever the server says.
        (Term::Unread(unread), _) => _ = q.unread.get_or_insert(*unread == yes),
        (Term::Starred, _) | (Term::Role(MailboxRole::Flagged), _) => {
            _ = q.flagged.get_or_insert(yes)
        }
        (Term::HasAttachment | Term::Filename(_), true) => q.has_attachment = Some(true),
        (Term::Larger(n), true) | (Term::Smaller(n), false) => most(&mut q.larger, *n),
        (Term::Smaller(n), true) | (Term::Larger(n), false) => least(&mut q.smaller, *n),
        (Term::Since(t), true) | (Term::Before(t), false) => most(&mut q.since, *t),
        (Term::Before(t), true) | (Term::Since(t), false) => least(&mut q.before, *t),
        _ => {}
    }
}

/// Written for Google.
struct Raw {
    text: String,
    /// Several conditions, which need brackets inside something else.
    list: bool,
}

fn google(e: &Expr, yes: bool) -> Option<Raw> {
    match (e, yes) {
        (Expr::Not(e), _) => google(e, !yes),
        (Expr::All(list), true) | (Expr::Any(list), false) => {
            let mut said: Vec<Raw> = list.iter().filter_map(|e| google(e, yes)).collect();
            if said.len() < 2 {
                return said.pop();
            }
            Some(Raw {
                text: said.iter().map(Raw::inside).collect::<Vec<_>>().join(" "),
                list: true,
            })
        }
        (Expr::Any(list), true) | (Expr::All(list), false) => {
            let said: Option<Vec<Raw>> = list.iter().map(|e| google(e, yes)).collect();
            let said: Vec<String> = said?.iter().map(Raw::inside).collect();
            Some(Raw {
                text: format!("{{{}}}", said.join(" ")),
                list: false,
            })
        }
        (Expr::Is(term), _) => condition(term, yes),
    }
}

impl Raw {
    fn inside(&self) -> String {
        if self.list {
            format!("({})", self.text)
        } else {
            self.text.clone()
        }
    }
}

/// `None`: Google does not know it, or means something else by it.
fn condition(term: &Term, yes: bool) -> Option<Raw> {
    let sign = if yes { "" } else { "-" };
    let one = |text: String| {
        Some(Raw {
            text: format!("{sign}{text}"),
            list: false,
        })
    };
    let named = |name: &str, s: &str| one(format!("{name}:{}", quoted(s, yes)));
    match term {
        Term::Anywhere(p) => one(quoted(&p.text, yes)),
        Term::Subject(p) => named("subject", &p.text),
        Term::From(s) => named("from", s),
        Term::To(s) => {
            let s = quoted(s, yes);
            let all = ["to", "cc", "bcc"]
                .map(|name| format!("{sign}{name}:{s}"))
                .join(" ");
            Some(if yes {
                Raw {
                    text: format!("{{{all}}}"),
                    list: false,
                }
            } else {
                Raw {
                    text: all,
                    list: true,
                }
            })
        }
        Term::Cc(s) => named("cc", s),
        Term::Bcc(s) => named("bcc", s),
        Term::DeliveredTo(s) => named("deliveredto", s),
        Term::List(s) => named("list", s),
        Term::MessageId(id)
            if yes
                && id
                    .bytes()
                    .all(|b| b.is_ascii_graphic() && !b"\"(){}|".contains(&b)) =>
        {
            one(format!("rfc822msgid:{id}"))
        }
        Term::Role(MailboxRole::Inbox) => one("in:inbox".into()),
        Term::Role(MailboxRole::Sent) => one("in:sent".into()),
        Term::Role(MailboxRole::Drafts) => one("in:drafts".into()),
        Term::Unread(unread) => {
            let is = if *unread == yes {
                "is:unread"
            } else {
                "is:read"
            };
            Some(Raw {
                text: is.into(),
                list: false,
            })
        }
        Term::Starred | Term::Role(MailboxRole::Flagged) => one("is:starred".into()),
        Term::Important | Term::Role(MailboxRole::Important) => one("is:important".into()),
        // What an attachment is, the two of us may see differently.
        Term::HasAttachment if yes => one("has:attachment".into()),
        Term::Filename(s) if yes => named("filename", s),
        // One more or less, since Google does not say what it does at the border.
        Term::Larger(n) | Term::Smaller(n) => {
            let larger = matches!(term, Term::Larger(_)) == yes;
            let text = if larger {
                format!("larger:{}", n.saturating_sub(1))
            } else {
                format!("smaller:{}", n.saturating_add(1))
            };
            Some(Raw { text, list: false })
        }
        Term::Since(t) | Term::Before(t) => {
            let since = matches!(term, Term::Since(_)) == yes;
            let text = match since {
                true if *t <= 1 => return None,
                true => format!("after:{}", t - 1),
                false => format!("before:{}", t.saturating_add(1).max(1)),
            };
            Some(Raw { text, list: false })
        }
        // Mailboxes, and what only exists here.
        _ => None,
    }
}

/// `wide`: without quotation marks where it can be, because Google then finds other forms of the word
/// as well. That is welcome, except in a negation.
fn quoted(s: &str, wide: bool) -> String {
    let is_plain = |c: char| c.is_alphanumeric() || matches!(c, '@' | '.' | '_' | '-');
    if wide
        && s.chars().all(is_plain)
        && !s.starts_with('-')
        && !matches!(s, "OR" | "AND" | "AROUND")
    {
        s.to_owned()
    } else {
        format!(
            "\"{}\"",
            s.replace(['"', '“', '”', '„', '‟', '«', '»', '＂'], " ")
        )
    }
}
