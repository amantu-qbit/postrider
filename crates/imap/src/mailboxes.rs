//! The list of mailboxes.
//!
//! Where the server can do it, one `LIST` brings names, special uses, subscriptions and what is in
//! the mailboxes. Otherwise `LIST`, `LSUB` and `NAMESPACE` go out together, followed by a `STATUS`
//! for those mailboxes whose UIDVALIDITY is not known yet.
//!
//! A `remote_id` is the name as the server writes it. What the user sees is made from it: decoded,
//! split into levels, and without the prefix that some servers put in front of everything.

mod build;

pub(crate) use build::{add_parents, describe, parent_of, role_of, unique_ids};

use crate::{
    facts::{Facts, Layout, Namespace},
    google,
    session::{LONG, SHORT, Session},
    wire::{
        command::Command,
        cursor::{Cursor, lossy},
        names::{id_from_wire, text_from_wire, wire_from_id},
        response::{ListItem, MailboxStatus, Response},
    },
};
use pr_types::{RemoteMailbox, Result};
use std::collections::{HashMap, HashSet};

/// More mailboxes than this are not shown.
const MOST: usize = 10_000;
/// Longer names are not real.
const LONGEST_NAME: usize = 1000;
/// Commands on their way at once.
const PIPELINE: usize = 100;

/// A mailbox as listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    pub id: String,
    pub delimiter: Option<char>,
    /// In lower case, without the backslash.
    pub attributes: Vec<String>,
}

impl Entry {
    pub fn has(&self, attribute: &str) -> bool {
        self.attributes.iter().any(|a| a == attribute)
    }

    /// It can hold messages.
    pub fn is_selectable(&self) -> bool {
        self.id == "INBOX" || !self.has("noselect") && !self.has("nonexistent")
    }

    fn read(c: Cursor<'_>, utf8: bool) -> Option<Self> {
        let item = ListItem::parse(c)?;
        if item.name.is_empty() || item.name.len() > LONGEST_NAME {
            return None;
        }
        Some(Self {
            id: id_from_wire(&item.name, utf8),
            delimiter: item.delimiter,
            attributes: item.attributes,
        })
    }
}

/// Everything the server said about its mailboxes.
#[derive(Debug, Default)]
struct Answer {
    entries: Vec<Entry>,
    seen: HashSet<String>,
    /// From `LSUB`. `None` if the attributes tell.
    subscribed: Option<HashSet<String>>,
    /// In the order personal, other users', shared.
    namespaces: Vec<Namespace>,
}

impl Answer {
    fn take(&mut self, r: Response<'_>, utf8: bool, facts: &Facts) {
        match r {
            Response::List(c) => {
                if let Some(e) = Entry::read(c, utf8)
                    && self.entries.len() < MOST
                    && self.seen.insert(e.id.clone())
                {
                    self.entries.push(e);
                }
            }
            Response::Lsub(c) => {
                if let Some(e) = Entry::read(c, utf8)
                    && let Some(set) = &mut self.subscribed
                    && set.len() < MOST
                    // A parent of something the user subscribed to (RFC 3501, 6.3.9).
                    && !e.has("noselect")
                {
                    set.insert(e.id);
                }
            }
            Response::Mailbox(c) => note_status(c, utf8, facts),
            Response::Namespace(c) => self.namespaces = namespaces(c, utf8),
            _ => {}
        }
    }
}

/// Remembers an answer to `STATUS`.
pub(crate) fn note_status(c: Cursor<'_>, utf8: bool, facts: &Facts) {
    if let Some(status) = MailboxStatus::parse(c) {
        facts.set_status(&id_from_wire(&status.name, utf8), status);
    }
}

/// All mailboxes of the account.
pub(crate) async fn list(s: &mut Session, facts: &Facts) -> Result<Vec<RemoteMailbox>> {
    let answer = ask(s, facts).await?;
    let special = if s.caps.is_google() {
        google::Special::find(&answer.entries)
    } else {
        None
    };
    let layout = facts.set_layout(Layout {
        namespaces: known_namespaces(&answer),
        entries: answer.entries.clone(),
        google: special,
    });
    if layout.google.is_some() {
        return Ok(google::mailboxes(&answer.entries, &layout, |id| {
            facts.status(id)
        }));
    }
    let unknown: Vec<&str> = answer
        .entries
        .iter()
        .filter(|e| {
            e.is_selectable() && facts.status(&e.id).is_none_or(|s| s.uidvalidity.is_none())
        })
        .map(|e| e.id.as_str())
        .collect();
    // A server that has answered for the others has its reasons for leaving some out.
    if unknown.len() == answer.entries.iter().filter(|e| e.is_selectable()).count()
        || !with_status(s)
    {
        status(s, facts, &unknown).await?;
    }
    facts.retain(&answer.entries.iter().map(|e| e.id.as_str()).collect());
    Ok(build::mailboxes(
        &answer.entries,
        answer.subscribed.as_ref(),
        &layout,
        |id| facts.status(id),
    ))
}

fn with_status(s: &Session) -> bool {
    s.caps.has_or_rev2("LIST-STATUS")
}

/// What we ask about the contents of mailboxes.
pub(crate) fn status_items(s: &Session) -> String {
    let mut items = String::from("MESSAGES UNSEEN UIDNEXT UIDVALIDITY");
    if s.caps.condstore() {
        items.push_str(" HIGHESTMODSEQ");
    }
    if s.caps.has("OBJECTID") {
        items.push_str(" MAILBOXID");
    } else if s.caps.has("OBJECTID+") {
        items.push_str(" OBJECTID");
    }
    items
}

/// `STATUS` for each of these mailboxes. What the server does not answer stays unknown.
pub(crate) async fn status(s: &mut Session, facts: &Facts, ids: &[&str]) -> Result<()> {
    let utf8 = s.utf8;
    for some in ids.chunks(PIPELINE) {
        let items = status_items(s);
        let commands: Vec<Command> = some
            .iter()
            .map(|id| {
                Command::new("STATUS ")
                    .string(&wire_from_id(id, utf8))
                    .text(&format!(" ({items})"))
            })
            .collect();
        s.run(&commands, LONG, &mut |_, r| {
            if let Response::Mailbox(c) = r {
                note_status(c, utf8, facts);
            }
        })
        .await?;
    }
    Ok(())
}

/// The commands for the list itself: `LIST`, and `LSUB` if the subscriptions come separately.
fn list_commands(s: &Session, pattern: &[u8]) -> Vec<Command> {
    let list = Command::new("LIST \"\" ").string(pattern);
    // Exchange Online announces IMAP4rev2, but does not know this form, so that is not enough.
    if !s.caps.has_or_rev2("LIST-EXTENDED") {
        return vec![list, Command::new("LSUB \"\" ").string(pattern)];
    }
    let mut options = String::from("SUBSCRIBED CHILDREN");
    if s.caps.has_or_rev2("SPECIAL-USE") {
        options.push_str(" SPECIAL-USE");
    }
    if with_status(s) {
        options.push_str(&format!(" STATUS ({})", status_items(s)));
    }
    vec![list.text(&format!(" RETURN ({options})"))]
}

async fn ask(s: &mut Session, facts: &Facts) -> Result<Answer> {
    loop {
        let utf8 = s.utf8;
        let mut commands = list_commands(s, b"*");
        let separately = commands.len() > 1;
        if s.caps.has_or_rev2("NAMESPACE") {
            commands.push(Command::new("NAMESPACE"));
        }
        let mut answer = Answer {
            subscribed: separately.then(HashSet::new),
            ..Answer::default()
        };
        let outcomes = s
            .run(&commands, LONG, &mut |_, r| answer.take(r, utf8, facts))
            .await?;
        let mut outcomes = outcomes.into_iter();
        if let Some(Err(refused)) = outcomes.next() {
            if !refused.bad || separately {
                return Err(refused.error);
            }
            // Announced, but not understood.
            s.give_up(if with_status(s) {
                "LIST-STATUS"
            } else {
                "LIST-EXTENDED"
            });
            continue;
        }
        if separately && let Some(Err(refused)) = outcomes.next() {
            if refused.error.is_transient() {
                // Taking this for a no would subscribe the user to everything there is.
                return Err(refused.error);
            }
            // Exchange Online has no subscriptions any more.
            answer.subscribed = None;
            for e in &mut answer.entries {
                e.attributes.push("subscribed".into());
            }
        }
        others(s, facts, &mut answer).await?;
        return Ok(answer);
    }
}

/// Mailboxes of others, if the server does not list them together with ours.
async fn others(s: &mut Session, facts: &Facts, answer: &mut Answer) -> Result<()> {
    let utf8 = s.utf8;
    let hidden: Vec<Command> = answer
        .namespaces
        .iter()
        .filter(|n| !n.prefix.is_empty() && !answer.entries.iter().any(|e| is_inside(&e.id, n)))
        // News groups, and views of the file system that UW IMAP offers.
        .filter(|n| {
            !["#news", "#ftp", "#mh", "#mx", "#driver"]
                .iter()
                .any(|p| n.prefix.starts_with(p))
        })
        .take(20)
        .flat_map(|n| {
            let mut pattern = wire_from_id(&n.prefix, utf8);
            pattern.push(b'*');
            list_commands(s, &pattern)
        })
        .collect();
    if !hidden.is_empty() {
        s.run(&hidden, LONG, &mut |_, r| answer.take(r, utf8, facts))
            .await?;
    }
    Ok(())
}

fn is_inside(id: &str, n: &Namespace) -> bool {
    let prefix = n
        .delimiter
        .map_or(n.prefix.as_str(), |d| n.prefix.trim_end_matches(d));
    id.starts_with(prefix)
}

/// `(("" "/")) (("Other Users/" "/")) NIL`
fn namespaces(mut c: Cursor<'_>, utf8: bool) -> Vec<Namespace> {
    let mut out = Vec::new();
    for personal in [true, false, false] {
        if !c.eat(b'(') {
            c.skip();
            continue;
        }
        while c.more() {
            if !c.eat(b'(') {
                c.skip();
                continue;
            }
            let prefix = c.nstring().unwrap_or_default();
            let delimiter = c.nstring().and_then(|d| lossy(&d).chars().next());
            c.skip_to_close();
            if out.len() < 100 && prefix.len() <= LONGEST_NAME {
                out.push(Namespace {
                    prefix: text_from_wire(&prefix, utf8),
                    delimiter,
                    personal,
                });
            }
        }
    }
    out
}

/// What the server says about its namespaces, or what its names show.
fn known_namespaces(answer: &Answer) -> Vec<Namespace> {
    if answer.namespaces.iter().any(|n| n.personal) {
        return answer.namespaces.clone();
    }
    let delimiter = answer.entries.iter().find_map(|e| e.delimiter);
    let mut others = answer.entries.iter().filter(|e| e.id != "INBOX").peekable();
    let below = delimiter.map(|d| format!("INBOX{d}"));
    let prefix = below.filter(|p| {
        others.peek().is_some() && others.all(|e| crate::facts::strip_prefix(&e.id, p).is_some())
    });
    let mut out = vec![Namespace {
        prefix: prefix.unwrap_or_default(),
        delimiter,
        personal: true,
    }];
    out.extend(answer.namespaces.iter().cloned());
    out
}

/// How names are put together here. Asks only if nobody has yet.
pub(crate) async fn layout(s: &mut Session, facts: &Facts) -> Result<std::sync::Arc<Layout>> {
    if let Some(l) = facts.layout() {
        return Ok(l);
    }
    // The store does not get this list, but new names of labels are known from now on.
    google::names::look_up(s, facts, &[]).await?;
    facts
        .layout()
        .ok_or_else(|| pr_types::Error::internal("There is no list of mailboxes"))
}

/// A mailbox that has just been made or renamed.
pub(crate) async fn one(
    s: &mut Session,
    facts: &Facts,
    layout: &Layout,
    id: &str,
) -> Result<RemoteMailbox> {
    let utf8 = s.utf8;
    let name = wire_from_id(id, utf8);
    let mut commands = list_commands(s, &name);
    let mut answer = Answer {
        subscribed: (commands.len() > 1).then(HashSet::new),
        ..Answer::default()
    };
    if !with_status(s) {
        commands.push(
            Command::new("STATUS ")
                .string(&name)
                .text(&format!(" ({})", status_items(s))),
        );
    }
    s.run(&commands, LONG, &mut |_, r| answer.take(r, utf8, facts))
        .await?;
    let entry = answer.entries.into_iter().find(|e| e.id == id);
    // It exists, whatever the list says.
    let new = || Entry {
        id: id.to_owned(),
        delimiter: layout.delimiter(id),
        attributes: Vec::new(),
    };
    let mut m = describe(
        &entry.unwrap_or_else(new),
        layout,
        facts.status(id).as_ref(),
    );
    m.subscribed |= answer.subscribed.is_some_and(|set| set.contains(id));
    Ok(m)
}

/// Which of the mailboxes in this family the user has subscribed to. Nothing if the server does not
/// know subscriptions.
pub(crate) async fn subscribed(
    s: &mut Session,
    id: &str,
    delimiter: Option<char>,
) -> Result<Vec<String>> {
    let utf8 = s.utf8;
    let commands = by_family("LSUB", id, delimiter, utf8);
    let mut found = Vec::new();
    s.run(&commands, SHORT, &mut |_, r| {
        if let Response::Lsub(c) = r
            && let Some(e) = Entry::read(c, utf8)
            && !e.has("noselect")
            && is_in_family(&e.id, id, delimiter)
            && found.len() < MOST
        {
            found.push(e.id);
        }
    })
    .await?;
    found.sort();
    found.dedup();
    Ok(found)
}

/// Lists a mailbox and those below it. `*` and `%` in the name itself match too much.
fn by_family(verb: &str, id: &str, delimiter: Option<char>, utf8: bool) -> Vec<Command> {
    let name = wire_from_id(id, utf8);
    let mut commands = vec![Command::new(format!("{verb} \"\" ")).string(&name)];
    if let Some(d) = delimiter {
        let mut below = name;
        below.extend_from_slice(d.encode_utf8(&mut [0; 4]).as_bytes());
        below.push(b'*');
        commands.push(Command::new(format!("{verb} \"\" ")).string(&below));
    }
    commands
}

fn is_in_family(one: &str, id: &str, delimiter: Option<char>) -> bool {
    one == id
        || delimiter.is_some_and(|d| one.strip_prefix(id).is_some_and(|rest| rest.starts_with(d)))
}

/// The mailboxes whose names begin with that of `id` and a delimiter, `id` included if it exists.
pub(crate) async fn family(
    s: &mut Session,
    id: &str,
    delimiter: Option<char>,
) -> Result<Vec<Entry>> {
    let utf8 = s.utf8;
    let mut found: HashMap<String, Entry> = HashMap::new();
    let outcomes = s
        .run(
            &by_family("LIST", id, delimiter, utf8),
            SHORT,
            &mut |_, r| {
                if let Response::List(c) = r
                    && let Some(e) = Entry::read(c, utf8)
                    && is_in_family(&e.id, id, delimiter)
                    && found.len() < MOST
                {
                    found.insert(e.id.clone(), e);
                }
            },
        )
        .await?;
    for o in outcomes {
        o?;
    }
    let mut found: Vec<Entry> = found.into_values().collect();
    found.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(found)
}

#[cfg(test)]
mod tests;
