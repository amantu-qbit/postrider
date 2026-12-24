//! What a query means, written down as plainly as possible.

use super::*;

/// A text as a reader compares it: words between bars.
fn normal(text: &str) -> String {
    let mut out = String::from("|");
    let mut was_dense = None;
    for c in text.chars().flat_map(char::to_lowercase) {
        let is_dense = c >= '\u{3040}';
        if !c.is_alphanumeric() {
            was_dense = None;
        } else if was_dense.is_some_and(|was| was != is_dense) {
            was_dense = Some(is_dense);
        } else {
            was_dense = Some(is_dense);
            match c {
                'ü' => out.push('u'),
                'ß' => out.push_str("ss"),
                c => out.push(c),
            }
            continue;
        }
        if !out.ends_with('|') {
            out.push('|');
        }
        if c.is_alphanumeric() {
            out.push(c);
        }
    }
    if !out.ends_with('|') {
        out.push('|');
    }
    out
}

/// Whether these words are in the text next to each other. `open`: the last one may go on.
fn has(text: &str, phrase: &str, open: bool) -> bool {
    let (text, phrase) = (normal(text), normal(phrase));
    let phrase = phrase.trim_matches('|');
    let is_dense = |c: Option<char>| c.is_some_and(|c| c >= '\u{3040}');
    let any_start = is_dense(phrase.chars().next());
    let last = phrase.rsplit('|').next().unwrap();
    let any_end = is_dense(phrase.chars().next_back()) || open && is_beginning(last);
    text.char_indices().any(|(at, _)| {
        let (before, rest) = text.split_at(at);
        let Some(after) = rest.strip_prefix(phrase) else {
            return false;
        };
        (any_start || before.ends_with('|')) && (any_end || after.starts_with('|'))
    })
}

fn is_person(p: &Address, asked: &str, open: bool, own: &[String]) -> bool {
    let (email, given) = (p.email.to_lowercase(), asked.to_lowercase());
    let begins = |whole: &str, given: &str| whole == given || open && whole.starts_with(given);
    if given == "me" {
        own.contains(&email)
    } else if let Some(domain) = given.strip_prefix('@') {
        begins(email.rsplit_once('@').unwrap().1, domain)
    } else if given.ends_with('@') {
        email.starts_with(&given)
    } else if given.contains('@') {
        begins(&email, &given)
    } else {
        has(p.name.as_deref().unwrap_or_default(), asked, open) || has(&email, asked, open)
    }
}

impl World {
    /// Whether the message fits, looking only at accounts `of`. `None`: that depends on something
    /// that is not known here. `unknown`: what to assume in this case.
    pub(super) fn fits(
        &self,
        id: i64,
        e: &Expr,
        open: bool,
        of: &[i64],
        unknown: Option<bool>,
    ) -> Option<bool> {
        let fits = |e: &Expr, open| self.fits(id, e, open, of, unknown);
        let last = |list: &[Expr], n: usize| open && n + 1 == list.len();
        match e {
            Expr::Not(e) => fits(e, open).map(|yes| !yes),
            Expr::All(list) => {
                let all: Vec<_> = list
                    .iter()
                    .enumerate()
                    .map(|(n, e)| fits(e, last(list, n)))
                    .collect();
                if all.contains(&Some(false)) {
                    Some(false)
                } else {
                    (!all.contains(&None)).then_some(true)
                }
            }
            Expr::Any(list) => {
                let all: Vec<_> = list
                    .iter()
                    .enumerate()
                    .map(|(n, e)| fits(e, last(list, n)))
                    .collect();
                if all.contains(&Some(true)) {
                    Some(true)
                } else {
                    (!all.contains(&None)).then_some(false)
                }
            }
            Expr::Is(term) => self.is(id, term, open, of, unknown),
        }
    }

    fn is(
        &self,
        id: i64,
        term: &Term,
        open: bool,
        of: &[i64],
        unknown: Option<bool>,
    ) -> Option<bool> {
        use MailboxRole as R;
        let (mail, now) = (&self.mails[&id], &self.now[&id]);
        let own = |a: &i64| {
            if *a == self.home.me.0 {
                "me@example.org"
            } else {
                "boss@firm.example"
            }
            .to_owned()
        };
        let own: Vec<String> = of.iter().map(own).collect();
        let anybody = |columns: &[usize], asked: &str| {
            columns.iter().any(|c| {
                mail.people[*c]
                    .iter()
                    .any(|p| is_person(p, asked, open, &own))
            })
        };
        let in_role = |roles: &[R]| {
            now.places.iter().any(|p| {
                of.contains(&self.places[p].account)
                    && self.places[p].role.is_some_and(|r| roles.contains(&r))
            })
        };
        let maybe = |yes: bool, known: bool| if yes || known { Some(yes) } else { unknown };
        Some(match term {
            Term::Anywhere(Phrase { text, prefix }) => {
                let people = mail.people.iter().flatten();
                let mut all: Vec<&str> = vec![&mail.subject, &mail.seen];
                all.extend(people.flat_map(|p| [p.name.as_deref().unwrap_or_default(), &p.email]));
                all.extend(self.seen_files(id));
                return maybe(all.iter().any(|t| has(t, text, *prefix)), mail.text_known);
            }
            Term::Subject(Phrase { text, prefix }) => has(&mail.subject, text, *prefix),
            Term::From(s) => anybody(&[0], s),
            Term::To(s) => anybody(&[1, 2, 3], s),
            Term::Cc(s) => anybody(&[2], s),
            Term::Bcc(s) => anybody(&[3], s),
            Term::DeliveredTo(s) => mail.delivered.iter().any(|p| is_person(p, s, open, &own)),
            Term::List(s) => has(&mail.list, s, open),
            Term::MessageId(s) => mail.mid == *s && of.contains(&now.account),
            Term::Filename(s) => {
                return maybe(
                    self.seen_files(id).iter().any(|f| has(f, s, open)),
                    mail.files_known,
                );
            }
            Term::HasAttachment => return maybe(now.has_files, mail.files_known),
            Term::Mailbox(name) => now.places.iter().any(|p| {
                let place = &self.places[p];
                let is_it = |full: bool| {
                    let last = place.path.rsplit('/').next().unwrap();
                    (if full { place.path.as_str() } else { last }).eq_ignore_ascii_case(name)
                };
                let full = self
                    .places
                    .values()
                    .any(|p| of.contains(&p.account) && p.path.eq_ignore_ascii_case(name));
                of.contains(&place.account)
                    && is_it(full)
                    && (place.role != Some(R::Inbox) || !now.snoozed)
            }),
            Term::Role(R::Inbox) => in_role(&[R::Inbox]) && !now.snoozed,
            Term::Role(R::All) => !now
                .places
                .iter()
                .any(|p| matches!(self.places[p].role, Some(R::Trash | R::Junk))),
            Term::Role(R::Archive) if now.account == self.home.me.0 => {
                of.contains(&now.account)
                    && !now.places.is_empty()
                    && !in_role(&[R::Inbox, R::Sent, R::Drafts, R::Trash, R::Junk])
            }
            Term::Role(R::Flagged) | Term::Starred => now.flags.contains(Flags::FLAGGED),
            Term::Role(R::Important) | Term::Important => now.flags.contains(Flags::IMPORTANT),
            Term::Role(r) => in_role(&[*r]),
            Term::Everywhere => true,
            Term::Unread(yes) => now.flags.contains(Flags::SEEN) != *yes,
            Term::Snoozed => now.snoozed,
            Term::Muted => now.muted,
            Term::Larger(n) => now.size > 0 && now.size >= i64::try_from(*n).unwrap(),
            Term::Smaller(n) => now.size > 0 && now.size < i64::try_from(*n).unwrap(),
            Term::Since(t) => now.date >= *t,
            Term::Before(t) => now.date < *t,
            Term::Category(c) => now.category == crate::roles::category_number(*c),
        })
    }

    fn seen_files(&self, id: i64) -> Vec<&str> {
        let mail = &self.mails[&id];
        // They are known without the text if the server has described the message.
        if self.now[&id].has_files {
            mail.files.iter().map(String::as_str).collect()
        } else {
            Vec::new()
        }
    }

    /// Trash and Junk, if the query asks for them.
    pub(super) fn bins(&self, e: &Expr, yes: bool, of: &[i64], out: &mut BTreeSet<i64>) {
        use MailboxRole::{Junk, Trash};
        let here = |p: &Place| of.contains(&p.account);
        let is_bin = |p: &Place| matches!(p.role, Some(Trash | Junk));
        match e {
            Expr::All(l) | Expr::Any(l) => l.iter().for_each(|e| self.bins(e, yes, of, out)),
            Expr::Not(e) => self.bins(e, !yes, of, out),
            Expr::Is(Term::Role(r)) if yes => {
                out.extend(
                    self.places
                        .iter()
                        .filter(|(_, p)| here(p) && is_bin(p) && p.role == Some(*r))
                        .map(|p| p.0),
                );
            }
            Expr::Is(Term::Mailbox(n)) if yes => {
                let named = |p: &Place| p.path.eq_ignore_ascii_case(n);
                out.extend(
                    self.places
                        .iter()
                        .filter(|(_, p)| here(p) && is_bin(p) && named(p))
                        .map(|p| p.0),
                );
            }
            Expr::Is(Term::Everywhere) if yes => {
                out.extend(self.places.iter().filter(|(_, p)| is_bin(p)).map(|p| p.0))
            }
            Expr::Is(_) => {}
        }
    }

    /// Whether the message fits if all conditions about words are true of it that do not have to be
    /// false.
    pub(super) fn told(&self, id: i64, e: &Expr, open: bool, of: &[i64]) -> bool {
        fn go(w: &World, id: i64, e: &Expr, yes: bool, open: bool, of: &[i64]) -> bool {
            let last = |list: &[Expr], n: usize| open && n + 1 == list.len();
            match e {
                Expr::Not(e) => go(w, id, e, !yes, open, of),
                Expr::All(l) if yes => l
                    .iter()
                    .enumerate()
                    .all(|(n, e)| go(w, id, e, yes, last(l, n), of)),
                Expr::Any(l) if !yes => l
                    .iter()
                    .enumerate()
                    .all(|(n, e)| go(w, id, e, yes, last(l, n), of)),
                Expr::All(l) | Expr::Any(l) => l
                    .iter()
                    .enumerate()
                    .any(|(n, e)| go(w, id, e, yes, last(l, n), of)),
                Expr::Is(t) => {
                    use Term::*;
                    let words = matches!(
                        t,
                        Anywhere(_)
                            | Subject(_)
                            | From(_)
                            | To(_)
                            | Cc(_)
                            | Bcc(_)
                            | DeliveredTo(_)
                            | List(_)
                            | Filename(_)
                    );
                    let unknown = *t == HasAttachment && !w.mails[&id].files_known;
                    (words || unknown) && yes
                        || (w.is(id, t, open, of, Some(false)) == Some(true)) == yes
                }
            }
        }
        go(self, id, e, true, open, of)
    }
}
