//! From a query to conditions that can be tested without knowing what they mean.
//!
//! What a condition refers to outside of messages is looked up in [`sources`]: names of mailboxes,
//! snoozed conversations, the user's addresses. Negations are moved to the single conditions. Conditions on
//! words that stand next to each other become one question to the index, which answers `a b` much
//! faster than `a` and `b`.

mod sources;

pub(in crate::search) use sources::{Sources, loose};

use super::facts::{Marks, bits};
use super::reading::{Column, DELIVERED, LIST, address, domain};
use crate::fault::{Fault, Res, damaged};
use crate::query::is_me;
use crate::schema;
use crate::words::{Sought, in_sentences, sought};
use crate::work::id_hash;
use crate::{Expr, Phrase, Query, Term};
use pr_types::{Category, MailboxRole};
use sources::Conversations;
use std::ops::RangeInclusive;
use std::rc::Rc;

/// What the index is asked about, by what has to be known of a message to answer it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    /// Its headers, which are always there.
    Headers,
    /// Everything about it, including its text.
    Text,
    /// Its attachments.
    Files,
}

/// A question to the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Words {
    pub kind: Kind,
    /// In the language of FTS5.
    pub query: String,
    /// It has to be true, rather than not.
    pub yes: bool,
}

/// Something that is true of a message or not.
#[derive(Debug, Clone)]
pub(super) enum Test {
    /// Of every message.
    Always,
    /// The answer to a question of this kind, by its number in [`Plan::words`].
    Words(Kind, usize),
    /// It has this bit.
    Bit(u8),
    /// It is in one of these mailboxes.
    In(Marks),
    /// Its size is known, and in this range.
    Size(RangeInclusive<u32>),
    Date(RangeInclusive<u32>),
    /// Its conversation is one of these.
    Conversation(Rc<Marks>),
    /// It is one of these messages.
    Message(Rc<Vec<i64>>),
}

/// Conditions and how they are combined.
#[derive(Debug, Clone)]
pub(super) enum Node {
    All(Vec<Node>),
    Any(Vec<Node>),
    Is(Test, bool),
}

/// Mailboxes. Those whose number does not fit cannot be stored with a message either, and are left
/// out.
fn places(ids: impl IntoIterator<Item = i64>) -> Marks {
    ids.into_iter()
        .filter_map(|id| u32::try_from(id).ok())
        .collect()
}

/// A query that is ready to be evaluated.
#[derive(Debug)]
pub(super) struct Plan {
    pub root: Node,
    pub words: Vec<Words>,
    /// It matters what a question is about. Otherwise they are all the same [`Kind`], so that more
    /// of them can be asked together.
    apart: bool,
    /// Trash and Junk, as far as the query asks for them.
    pub wanted_bins: Marks,
    /// Something in it does not exist.
    pub unknown: Option<String>,
}

impl Plan {
    pub fn new(query: &Query, from: &Sources<'_>, apart: bool) -> Res<Self> {
        let mut plan = Self {
            root: Node::All(Vec::new()),
            words: Vec::new(),
            apart,
            wanted_bins: Marks::default(),
            unknown: None,
        };
        let mut leaves = count(query.expr());
        plan.root = plan.node(query.expr(), true, query.is_open(), &mut leaves, from)?;
        Ok(plan)
    }

    /// Without a hit in the index, no message can match.
    pub fn needs_words(&self) -> bool {
        fn needs(node: &Node, words: &[Words]) -> bool {
            match node {
                Node::All(list) => list.iter().any(|n| needs(n, words)),
                Node::Any(list) => list.iter().all(|n| needs(n, words)),
                Node::Is(Test::Words(_, n), _) => words.get(*n).is_none_or(|w| w.yes),
                Node::Is(..) => false,
            }
        }
        needs(&self.root, &self.words)
    }

    /// `left`: terms that have not been read yet. Only the last one can be unfinished.
    fn node(
        &mut self,
        e: &Expr,
        yes: bool,
        open: bool,
        left: &mut usize,
        from: &Sources<'_>,
    ) -> Res<Node> {
        let (list, all) = match e {
            Expr::Not(e) => return self.node(e, !yes, open, left, from),
            Expr::Is(term) => {
                *left = left.saturating_sub(1);
                return self.term(term, yes, open && *left == 0, from);
            }
            Expr::All(list) => (list, yes),
            Expr::Any(list) => (list, !yes),
        };
        let mut nodes = Vec::with_capacity(list.len());
        for e in list {
            nodes.push(self.node(e, yes, open, left, from)?);
        }
        Ok(self.join(nodes, all))
    }

    /// Puts together what can be asked in one question.
    fn join(&mut self, nodes: Vec<Node>, all: bool) -> Node {
        let mut out: Vec<Node> = Vec::with_capacity(nodes.len());
        let mut asked: Vec<(usize, Vec<String>)> = Vec::new();
        for node in nodes {
            let Node::Is(Test::Words(_, n), _) = node else {
                out.push(node);
                continue;
            };
            let Some(new) = self.words.get(n).cloned() else {
                continue;
            };
            let same = asked.iter_mut().find(|(first, _)| {
                self.words
                    .get(*first)
                    .is_some_and(|w| (w.kind, w.yes) == (new.kind, new.yes))
            });
            match same {
                Some((_, queries)) => queries.push(new.query),
                None => {
                    asked.push((n, vec![new.query]));
                    out.push(node);
                }
            }
        }
        for (first, queries) in asked {
            if let Some(w) = self.words.get_mut(first).filter(|_| queries.len() > 1) {
                // Not a and not b: neither of them.
                let word = if all == w.yes { ") AND (" } else { ") OR (" };
                w.query = format!("({})", queries.join(word));
            }
        }
        match out.pop() {
            Some(only) if out.is_empty() => only,
            last => {
                out.extend(last);
                if all { Node::All(out) } else { Node::Any(out) }
            }
        }
    }

    fn term(&mut self, term: &Term, yes: bool, open: bool, from: &Sources<'_>) -> Res<Node> {
        use Column::{Bcc, Cc, File, Other, Recipient, Sender, Subject};
        use MailboxRole as R;
        let bit = |bit| Ok(Node::Is(Test::Bit(bit), yes));
        let size = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
        let date = |t: i64| u32::try_from(t.max(0)).unwrap_or(u32::MAX);
        let conversations = |which| {
            Ok(Node::Is(
                Test::Conversation(from.conversations(which)?),
                yes,
            ))
        };
        let not_snoozed = || {
            Ok::<_, Fault>(Node::Is(
                Test::Conversation(from.conversations(Conversations::Snoozed)?),
                !yes,
            ))
        };
        match term {
            Term::Anywhere(p) => Ok(self.ask(Kind::Text, quote(&p.sought()), yes)),
            Term::Subject(p) => {
                Ok(self.ask(Kind::Headers, within(&[Subject], &quote(&p.sought())), yes))
            }
            Term::From(s) => self.person(&[Sender], None, s, open, yes, from),
            Term::To(s) => self.person(&[Recipient, Cc, Bcc], None, s, open, yes, from),
            Term::Cc(s) => self.person(&[Cc], None, s, open, yes, from),
            Term::Bcc(s) => self.person(&[Bcc], None, s, open, yes, from),
            Term::DeliveredTo(s) => self.person(&[Other], Some(DELIVERED), s, open, yes, from),
            Term::List(s) => {
                let words = marked(LIST, sought(s, open));
                Ok(self.ask(Kind::Headers, within(&[Other], &quote(&words)), yes))
            }
            Term::Filename(s) => {
                Ok(self.ask(Kind::Files, within(&[File], &quote(&sought(s, open))), yes))
            }
            Term::MessageId(id) => {
                let key: Option<Vec<u8>> = schema::meta(from.conn, "hash_key")?;
                let key = key.and_then(|k| k.try_into().ok()).ok_or_else(damaged)?;
                let mut ids = Vec::new();
                for account in from.accounts()? {
                    let mut s = from
                        .conn
                        .prepare_cached("SELECT id FROM message WHERE mid = ?1")?;
                    let found = s.query_map([id_hash(&key, account, id)], |r| r.get(0))?;
                    ids.extend(found.collect::<rusqlite::Result<Vec<i64>>>()?);
                }
                ids.sort_unstable();
                Ok(Node::Is(Test::Message(Rc::new(ids)), yes))
            }
            Term::Mailbox(name) => {
                let ids = from.named(name, open)?;
                if ids.is_empty() {
                    self.unknown
                        .get_or_insert_with(|| format!("There is no label or folder “{name}”"));
                }
                // Where nothing is called like that, nobody can say what is not in it.
                let known = if from.careful && !yes {
                    let all = from.next_to(&ids)?;
                    Some(Node::Is(Test::In(places(all)), true))
                } else {
                    None
                };
                let (mut nodes, mut others) = (Vec::new(), Vec::new());
                for id in ids {
                    match from.boxes()?.role(id) {
                        // The rest of what a role means, whatever the mailbox is called.
                        Some(R::Inbox) => {
                            let here = Node::Is(Test::In(places([id])), yes);
                            nodes.push(combine(vec![here, not_snoozed()?], yes));
                        }
                        _ => others.push(id),
                    }
                }
                self.want(&others, yes, from)?;
                nodes.push(Node::Is(Test::In(places(others)), yes));
                let mut all = vec![combine(nodes, !yes)];
                all.extend(known);
                Ok(combine(all, true))
            }
            Term::Role(R::Flagged) | Term::Starred => bit(bits::STARRED),
            Term::Role(R::Important) | Term::Important => bit(bits::IMPORTANT),
            Term::Role(R::Inbox) => {
                let here = Node::Is(Test::In(places(from.with_role(R::Inbox)?)), yes);
                Ok(combine(vec![here, not_snoozed()?], yes))
            }
            // Everything that was not thrown away.
            Term::Role(R::All) => {
                let bins = from.boxes()?.all().filter(|b| b.is_bin()).map(|b| b.id);
                Ok(Node::Is(Test::In(places(bins)), !yes))
            }
            Term::Role(R::Archive) => self.archive(yes, from),
            Term::Role(role) => {
                let ids = from.with_role(*role)?;
                self.want(&ids, yes, from)?;
                Ok(Node::Is(Test::In(places(ids)), yes))
            }
            Term::Everywhere => {
                let bins: Vec<i64> = from
                    .boxes()?
                    .all()
                    .filter(|b| b.is_bin())
                    .map(|b| b.id)
                    .collect();
                self.want(&bins, yes, from)?;
                Ok(Node::Is(Test::Always, yes))
            }
            Term::Unread(unread) => Ok(Node::Is(Test::Bit(bits::SEEN), yes != *unread)),
            Term::Snoozed => conversations(Conversations::Snoozed),
            Term::Muted => conversations(Conversations::Muted),
            Term::HasAttachment => bit(bits::ATTACHED),
            Term::Larger(n) => Ok(Node::Is(Test::Size(size(*n).max(1)..=u32::MAX), yes)),
            Term::Smaller(n) => Ok(Node::Is(Test::Size(1..=size(*n).saturating_sub(1)), yes)),
            Term::Since(t) => Ok(Node::Is(Test::Date(date(*t)..=u32::MAX), yes)),
            // Nothing was received before 1970.
            Term::Before(t) if *t <= 0 => Ok(Node::Is(Test::Always, !yes)),
            Term::Before(t) => Ok(Node::Is(Test::Date(0..=date(*t).saturating_sub(1)), yes)),
            Term::Category(Category::Primary) => Ok(Node::Is(
                Test::Conversation(from.conversations(Conversations::InAnyTab)?),
                !yes,
            )),
            Term::Category(c) => conversations(Conversations::InTab(*c)),
        }
    }

    /// Bins that the query asks for are searched as well.
    fn want(&mut self, ids: &[i64], yes: bool, from: &Sources<'_>) -> Res<()> {
        if yes {
            let boxes = from.boxes()?;
            let bins = ids
                .iter()
                .filter(|id| boxes.is_bin(**id))
                .filter_map(|id| u32::try_from(*id).ok());
            bins.for_each(|id| _ = self.wanted_bins.insert(id));
        }
        Ok(())
    }

    /// Where labels are used, mail is archived by taking it out of the inbox.
    fn archive(&mut self, yes: bool, from: &Sources<'_>) -> Res<Node> {
        use MailboxRole::{Archive, Drafts, Inbox, Junk, Sent, Trash};
        let boxes = from.boxes()?;
        let (mut archives, mut all, mut elsewhere) = (Vec::new(), Vec::new(), Vec::new());
        for account in from.accounts()? {
            match boxes.account(account).and_then(|a| a.role(Archive)) {
                Some(id) => archives.push(id),
                None if boxes.is_multi(account) => {
                    for b in boxes.all().filter(|b| b.account == account) {
                        all.push(b.id);
                        if matches!(b.role, Some(Inbox | Sent | Drafts | Trash | Junk)) {
                            elsewhere.push(b.id);
                        }
                    }
                }
                None => {}
            }
        }
        let without = vec![
            Node::Is(Test::In(places(all)), yes),
            Node::Is(Test::In(places(elsewhere)), !yes),
        ];
        Ok(combine(
            vec![
                Node::Is(Test::In(places(archives)), yes),
                combine(without, yes),
            ],
            !yes,
        ))
    }

    /// Somebody in one of these columns. `mark`: the column has only words with this in front.
    fn person(
        &mut self,
        columns: &[Column],
        mark: Option<char>,
        name: &str,
        open: bool,
        yes: bool,
        from: &Sources<'_>,
    ) -> Res<Node> {
        let mut ways = Vec::new();
        if is_me(name) {
            let boxes = from.boxes()?;
            for account in from.accounts()? {
                let own = boxes
                    .account(account)
                    .map(|a| a.own.as_slice())
                    .unwrap_or_default();
                ways.extend(own.iter().map(|a| Sought {
                    words: vec![address(a)],
                    open: false,
                }));
            }
        } else {
            ways.push(somebody(name, open));
        }
        let ways = ways.into_iter().map(|w| match mark {
            Some(mark) => quote(&marked(mark, w)),
            None => quote(&w),
        });
        let ways: Vec<String> = ways.collect();
        if ways.is_empty() {
            // Without an account, nobody is "me".
            return Ok(Node::Is(Test::Always, !yes));
        }
        Ok(self.ask(Kind::Headers, within(columns, &ways.join(" OR ")), yes))
    }

    fn ask(&mut self, kind: Kind, query: String, yes: bool) -> Node {
        let kind = if self.apart { kind } else { Kind::Text };
        self.words.push(Words { kind, query, yes });
        Node::Is(Test::Words(kind, self.words.len() - 1), yes)
    }
}

/// How somebody is looked for: by the whole address or domain if it is one, otherwise by words of
/// name or address.
fn somebody(name: &str, open: bool) -> Sought {
    let given = name
        .rsplit_once('<')
        .map_or(name, |(_, a)| a)
        .trim()
        .trim_end_matches('>');
    let whole = |word: String, open: bool| Sought {
        words: vec![word],
        open,
    };
    match given.rsplit_once('@') {
        Some((local, host)) if !given.contains(char::is_whitespace) => match (local, host) {
            ("", host) => whole(domain(host), open),
            // `anna@` is Anna anywhere.
            (_, "") => whole(address(given), true),
            _ => whole(address(given), open),
        },
        _ => sought(name, open),
    }
}

impl Phrase {
    fn sought(&self) -> Sought {
        sought(&self.text, self.prefix)
    }
}

fn marked(mark: char, mut s: Sought) -> Sought {
    s.words.iter_mut().for_each(|w| w.insert(0, mark));
    s
}

/// Words next to each other, for FTS5. There are no quotation marks in words.
fn quote(s: &Sought) -> String {
    let phrase = |text: &str| format!("\"{text}\"{}", if s.open { " *" } else { "" });
    let whole = phrase(&s.words.join(" "));
    let others = match &s.words[..] {
        [only] => in_sentences(only),
        _ => Vec::new(),
    };
    if others.is_empty() {
        return whole;
    }
    let all: Vec<String> = [whole]
        .into_iter()
        .chain(others.iter().map(|w| phrase(w)))
        .collect();
    format!("({})", all.join(" OR "))
}

fn within(columns: &[Column], query: &str) -> String {
    let names = columns
        .iter()
        .map(|c| c.name())
        .collect::<Vec<_>>()
        .join(" ");
    format!("{{{names}}} : ({query})")
}

/// `all`: every one of them has to be true.
fn combine(mut nodes: Vec<Node>, all: bool) -> Node {
    match nodes.pop() {
        Some(only) if nodes.is_empty() => only,
        last => {
            nodes.extend(last);
            if all {
                Node::All(nodes)
            } else {
                Node::Any(nodes)
            }
        }
    }
}

fn count(e: &Expr) -> usize {
    match e {
        Expr::All(list) | Expr::Any(list) => list.iter().map(count).sum(),
        Expr::Not(e) => count(e),
        Expr::Is(_) => 1,
    }
}
