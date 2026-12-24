//! Searching on the server, for what is not on this device.
//!
//! A mailbox has to be opened to be searched, so for a whole account all of that goes out together.
//! Then the newest results of each mailbox are asked for their dates, and merged. With SORT the
//! server says itself which ones are the newest. Without, high UIDs are, except for messages that
//! somebody has moved or imported.
//!
//! What the server cannot express is left out of the question. The engine looks at the results
//! again.

use crate::{
    facts::{Facts, Layout},
    google::{self, Special},
    keywords,
    mailboxes::{self, role_of},
    refs::Place,
    session::{Event, LONG, Outcome, Refused, Session},
    wire::{
        command::Command,
        date,
        fetch::Fetch,
        response::{ESearch, Response, search_numbers},
        set::{from_unsorted, parts},
    },
};
use pr_types::{Error, MailboxRole, RemoteQuery, RemoteRef, Result, Timestamp, UidSet};
use std::collections::HashMap;

/// Mailboxes opened with one group of commands.
const TOGETHER: usize = 50;
/// How many results we look at for each one that is wanted, if their order is uncertain.
const SPARE: usize = 4;
/// Longer words are cut. No server has to take commands of any length.
const LONGEST_WORD: usize = 200;
/// More than this is not returned.
const MOST: usize = 10_000;
/// Results in one mailbox that are kept in mind.
const MOST_IN_ONE: usize = 200_000;
const DAY: i64 = 86_400;

/// Search criteria. Strings are kept apart, because they may have to be literals.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Question(Vec<Piece>);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Key(String),
    /// A key with a string.
    Text(&'static str, String),
    /// Either of these.
    Either(&'static str, &'static str, String),
}

impl Piece {
    fn is_ascii(&self) -> bool {
        match self {
            Self::Key(t) | Self::Text(_, t) | Self::Either(.., t) => t.is_ascii(),
        }
    }
}

impl Question {
    fn new() -> Self {
        Self(vec![Piece::Key("UNDELETED".into())])
    }

    fn key(&mut self, key: impl Into<String>) {
        self.0.push(Piece::Key(key.into()));
    }

    fn text(&mut self, key: &'static str, text: &str) {
        self.0.extend(word(text).map(|t| Piece::Text(key, t)));
    }

    /// It asks for less than everything there is.
    fn is_specific(&self) -> bool {
        self.0.len() > 1
    }

    fn is_ascii(&self) -> bool {
        self.0.iter().all(Piece::is_ascii)
    }

    /// The part of it that a server understands that only knows ASCII. `None` if nothing is left.
    fn ascii(&self) -> Option<Self> {
        let left = Self(self.0.iter().filter(|p| p.is_ascii()).cloned().collect());
        left.is_specific().then_some(left)
    }

    fn of(query: &RemoteQuery) -> Self {
        let mut q = Self::new();
        for t in &query.text {
            q.text("TEXT", t);
        }
        for t in &query.from {
            q.text("FROM", t);
        }
        // The user means everybody it was addressed to.
        q.0.extend(
            query
                .to
                .iter()
                .filter_map(|t| word(t))
                .map(|t| Piece::Either("TO", "CC", t)),
        );
        for t in &query.subject {
            q.text("SUBJECT", t);
        }
        // The server compares days, in whatever time zone it thinks right. What this brings too
        // much is taken away when the dates are known.
        if let Some(t) = query.since {
            q.key(format!("SINCE {}", date::day(t.saturating_sub(DAY))));
        }
        if let Some(t) = query.before {
            q.key(format!("BEFORE {}", date::day(t.saturating_add(2 * DAY))));
        }
        for (wanted, yes, no) in [
            (query.unread, "UNSEEN", "SEEN"),
            (query.flagged, "FLAGGED", "UNFLAGGED"),
        ] {
            q.0.extend(wanted.map(|w| Piece::Key(if w { yes } else { no }.into())));
        }
        if let Some(n) = query.larger {
            q.key(format!("LARGER {}", n.min(u64::from(u32::MAX))));
        }
        if let Some(n) = query.smaller {
            q.key(format!("SMALLER {}", n.min(u64::from(u32::MAX))));
        }
        q
    }

    /// `start` is the command with its options.
    fn command(&self, start: String) -> Command {
        let mut c = Command::new(start);
        for p in &self.0 {
            c = match p {
                Piece::Key(k) => c.text(" ").text(k),
                Piece::Text(k, t) => c.text(" ").text(k).text(" ").string(t.as_bytes()),
                Piece::Either(a, b, t) => {
                    let one = c.text(" OR ").text(a).text(" ").string(t.as_bytes());
                    one.text(" ").text(b).text(" ").string(t.as_bytes())
                }
            };
        }
        c
    }
}

fn word(text: &str) -> Option<String> {
    let mut text: String = text.chars().filter(|c| !c.is_control()).collect();
    while text.len() > LONGEST_WORD {
        text.pop();
    }
    (!text.trim().is_empty()).then_some(text)
}

/// Results in one mailbox, the newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Found {
    place: Place,
    /// UIDs whose dates are not known yet.
    rest: Vec<u32>,
    /// The order is that of the dates.
    sorted: bool,
    /// So many have turned out to be right.
    hits: usize,
}

/// A result with what decides about its place in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Hit {
    date: Timestamp,
    uid: u32,
    /// Index of the mailbox.
    place: usize,
}

/// The newest `limit` messages that fit.
pub(crate) async fn search(
    s: &mut Session,
    facts: &Facts,
    query: &RemoteQuery,
    limit: u32,
) -> Result<Vec<RemoteRef>> {
    let limit = usize::try_from(limit).unwrap_or(MOST).min(MOST);
    if limit == 0 {
        return Ok(Vec::new());
    }
    let layout = mailboxes::layout(s, facts).await?;
    let (ids, mut question) = match &layout.google {
        Some(special) => on_google(special, query),
        None => with_folders(&layout, query)?,
    };
    if let ([one], false) = (ids.as_slice(), question.is_specific()) {
        return newest(s, one, limit).await;
    }
    let mut found = Vec::new();
    let mut problem = None;
    for some in ids.chunks(TOGETHER) {
        let mut results = ask(s, some, &question).await?;
        let unread = |r: &Finding| matches!(r, Err(r) if r.bad || r.is("BADCHARSET"));
        if !question.is_ascii() && results.iter().all(unread) {
            // The rest is for the engine to look for in the results.
            question = question.ascii().ok_or_else(|| {
                Error::unsupported(
                    "This mail server can only search for words made of unaccented Latin letters",
                )
            })?;
            results = ask(s, some, &question).await?;
        }
        for result in results {
            match result {
                Ok(one) => found.extend(one.filter(|f| !f.rest.is_empty())),
                // One folder that cannot be searched does not spoil the rest.
                Err(refused) => {
                    tracing::debug!(code = refused.code, "a mailbox could not be searched");
                    problem = Some(refused.error);
                }
            }
        }
    }
    if found.is_empty()
        && let Some(e) = problem
    {
        return Err(e);
    }
    let hits = merge(s, &mut found, query, limit).await?;
    Ok(hits
        .into_iter()
        .filter_map(|h| Some(found.get(h.place)?.place.reference(h.uid)))
        .collect())
}

/// All messages with a keyword, wherever they are.
pub(crate) async fn with_keyword(
    s: &mut Session,
    layout: &Layout,
    label: &str,
) -> Result<Vec<(Place, UidSet)>> {
    let query = RemoteQuery {
        mailbox: Some(label.to_owned()),
        ..RemoteQuery::default()
    };
    let (ids, question) = with_folders(layout, &query)?;
    let mut out = Vec::new();
    for some in ids.chunks(TOGETHER) {
        for found in ask(s, some, &question).await? {
            out.extend(
                found?
                    .filter(|f| !f.rest.is_empty())
                    .map(|f| (f.place, from_unsorted(f.rest))),
            );
        }
    }
    Ok(out)
}

/// Where to search and for what on a server with folders.
fn with_folders(layout: &Layout, query: &RemoteQuery) -> Result<(Vec<String>, Question)> {
    let mut q = Question::of(query);
    let everywhere = || {
        if let Some(g) = &layout.google {
            return [Some(&g.all), g.spam.as_ref(), g.trash.as_ref()]
                .into_iter()
                .flatten()
                .cloned()
                .collect();
        }
        let repeats = |r| {
            matches!(
                r,
                MailboxRole::All | MailboxRole::Flagged | MailboxRole::Important
            )
        };
        let is_wanted =
            |e: &&mailboxes::Entry| e.is_selectable() && !role_of(e).is_some_and(repeats);
        layout
            .entries
            .iter()
            .filter(is_wanted)
            .map(|e| e.id.clone())
            .collect()
    };
    match query.mailbox.as_deref() {
        None => Ok((everywhere(), q)),
        // A label can be anywhere.
        Some(id) if id.starts_with(keywords::KEYWORD) => {
            let keyword = keywords::of_id(id)
                .ok_or_else(|| Error::invalid("This is not a label of an IMAP server"))?;
            q.key(format!("KEYWORD {keyword}"));
            Ok((everywhere(), q))
        }
        Some(id) => Ok((vec![id.to_owned()], q)),
    }
}

/// Google understands what was typed. It looks into the trash and into spam only when told to, and
/// so do we.
fn on_google(special: &Special, query: &RemoteQuery) -> (Vec<String>, Question) {
    let mut q = if query.raw.trim().is_empty() {
        Question::of(query)
    } else {
        Question::new()
    };
    q.text("X-GM-RAW", &query.raw);
    let raw = query.raw.to_ascii_lowercase();
    let says = |what: &str| {
        let words = raw
            .split_whitespace()
            .map(|w| w.trim_matches(['(', ')', '{', '}']));
        words
            .filter_map(|w| w.split_once(':'))
            .any(|(k, v)| matches!(k, "in" | "is" | "label") && v == what)
    };
    let all = || vec![special.all.clone()];
    let mailboxes = match query.mailbox.as_deref() {
        Some(google::INBOX) => {
            q.text("X-GM-RAW", "in:inbox");
            all()
        }
        Some(google::SENT) => {
            q.text("X-GM-RAW", "in:sent");
            all()
        }
        Some(google::DRAFTS) => {
            q.text("X-GM-RAW", "in:drafts");
            all()
        }
        Some(id) => match google::labels::to_wire(id, false) {
            Some(label) => {
                q.text("X-GM-LABELS", &String::from_utf8_lossy(&label));
                all()
            }
            None => vec![id.to_owned()],
        },
        None if says("anywhere") => [
            Some(&special.all),
            special.trash.as_ref(),
            special.spam.as_ref(),
        ]
        .into_iter()
        .flatten()
        .cloned()
        .collect(),
        None if says("trash") => special.trash.iter().cloned().collect(),
        None if says("spam") => special.spam.iter().cloned().collect(),
        None => all(),
    };
    (mailboxes, q)
}

type Finding = std::result::Result<Option<Found>, Refused>;

/// Opens and searches these mailboxes, in one round trip if possible.
async fn ask(s: &mut Session, ids: &[String], question: &Question) -> Result<Vec<Finding>> {
    loop {
        let sorted = s.caps.has("SORT");
        let command = question.command(if sorted {
            "UID SORT (REVERSE ARRIVAL) UTF-8".into()
        } else {
            let options = if s.searches_are_told_apart() {
                " RETURN (ALL)"
            } else {
                ""
            };
            let charset = if question.is_ascii() || s.utf8 {
                ""
            } else {
                " CHARSET UTF-8"
            };
            format!("UID SEARCH{options}{charset}")
        });
        let commands: Vec<Command> = ids
            .iter()
            .flat_map(|id| [Command::open(id, true, s.utf8, ""), command.clone()])
            .collect();
        let mut numbers: HashMap<usize, Vec<u32>> = HashMap::new();
        let mut validity: HashMap<usize, u32> = HashMap::new();
        let outcomes = s
            .run(&commands, LONG, &mut |i, r| match r {
                Response::Search(c) => {
                    let list = numbers.entry(i / 2).or_default();
                    search_numbers(c, list);
                    if !sorted {
                        list.sort_unstable_by(|a, b| b.cmp(a));
                    }
                    list.truncate(MOST_IN_ONE);
                }
                Response::ESearch(c) => {
                    let all = ESearch::parse(c).all.unwrap_or_default();
                    numbers.insert(i / 2, all.iter().rev().take(MOST_IN_ONE).collect());
                }
                Response::Status(a) if a.code.is("UIDVALIDITY") => {
                    validity.extend(a.code.u32().map(|v| (i / 2, v)));
                }
                _ => {}
            })
            .await?;
        // Where the mailbox could not be opened that says nothing.
        let not_understood = |o: &[Outcome]| matches!(o, [Ok(_), Err(r)] if r.bad);
        if sorted && outcomes.chunks(2).any(not_understood) {
            s.give_up("SORT");
            continue;
        }
        let mut outcomes = outcomes.into_iter();
        let results = ids.iter().enumerate().map(|(i, id)| {
            let (opened, searched) = (outcomes.next(), outcomes.next());
            if let Some(refused) = opened
                .and_then(std::result::Result::err)
                .or(searched.and_then(std::result::Result::err))
            {
                return Err(refused);
            }
            let place = |uidvalidity| Place {
                mailbox: id.clone(),
                uidvalidity,
            };
            let rest = numbers.remove(&i).unwrap_or_default();
            Ok(validity.remove(&i).map(|v| Found {
                place: place(v),
                rest,
                sorted,
                hits: 0,
            }))
        });
        return Ok(results.collect());
    }
}

/// Gets the dates of the results, the newest first, until there are enough.
async fn merge(
    s: &mut Session,
    found: &mut [Found],
    query: &RemoteQuery,
    limit: usize,
) -> Result<Vec<Hit>> {
    let fits = |date: Timestamp| {
        query.since.is_none_or(|t| date >= t) && query.before.is_none_or(|t| date < t)
    };
    let mut hits = Vec::new();
    // Messages that are only just too new may come first, but not more than these.
    for round in 0..6_u32 {
        let mut commands = Vec::new();
        let mut about = Vec::new();
        let mut asked: HashMap<usize, u32> = HashMap::new();
        for (i, f) in found
            .iter_mut()
            .enumerate()
            .filter(|(_, f)| f.hits < limit && !f.rest.is_empty())
        {
            let spare = if f.sorted { 1 } else { SPARE };
            let most = limit
                .saturating_mul(spare)
                .max(100)
                .saturating_mul(4_usize.saturating_pow(round));
            let some: Vec<u32> = f.rest.drain(..f.rest.len().min(most)).collect();
            commands.push(Command::open(&f.place.mailbox, true, s.utf8, ""));
            about.push(i);
            for (_, uids) in parts(&from_unsorted(some), 1000) {
                commands.push(Command::new(format!("UID FETCH {uids} (UID INTERNALDATE)")));
                about.push(i);
            }
            asked.insert(i, f.place.uidvalidity);
        }
        if commands.is_empty() {
            break;
        }
        s.run(&commands, LONG, &mut |c, r| {
            let Some(place) = about.get(c).copied() else {
                return;
            };
            match r {
                Response::Status(a)
                    if a.code.is("UIDVALIDITY") && a.code.u32() != asked.get(&place).copied() =>
                {
                    // The numbers mean something else now.
                    asked.remove(&place);
                }
                Response::Fetch(seq, c) if asked.contains_key(&place) => {
                    let f = Fetch::parse(seq, c);
                    if let (Some(uid), Some(date)) = (f.uid, f.date.filter(|d| fits(*d))) {
                        hits.push(Hit { date, uid, place });
                    }
                }
                _ => {}
            }
        })
        .await?;
        for (i, f) in found.iter_mut().enumerate() {
            f.hits = hits.iter().filter(|h| h.place == i).count();
        }
    }
    hits.sort_unstable_by(|a, b| b.cmp(a));
    hits.dedup();
    hits.truncate(limit);
    Ok(hits)
}

/// The newest messages of a mailbox, whatever they are.
async fn newest(s: &mut Session, id: &str, limit: usize) -> Result<Vec<RemoteRef>> {
    s.ask(Command::open(id, true, s.utf8, ""), LONG).await??;
    let selected = s
        .selected
        .as_ref()
        .ok_or_else(|| Error::internal("No mailbox is open"))?;
    let Some(uidvalidity) = selected.uidvalidity else {
        return Err(Error::unsupported(
            "The server does not give messages numbers that last",
        ));
    };
    if selected.exists == 0 {
        return Ok(Vec::new());
    }
    let from = selected
        .exists
        .saturating_sub(u32::try_from(limit).unwrap_or(u32::MAX))
        .saturating_add(1);
    s.send(&Command::new(format!(
        "FETCH {from}:* (UID FLAGS INTERNALDATE)"
    )))
    .await?;
    let mut hits = Vec::new();
    while s.is_busy() {
        if let Event::Message(f) = s.event(LONG).await?
            && let (Some(uid), Some(date)) = (f.uid, f.date)
            && !f.flags.is_some_and(|f| f.is_deleted())
        {
            hits.push(Hit {
                date,
                uid,
                place: 0,
            });
        }
    }
    hits.sort_unstable_by(|a, b| b.cmp(a));
    let place = Place {
        mailbox: id.to_owned(),
        uidvalidity,
    };
    Ok(hits
        .into_iter()
        .take(limit)
        .map(|h| place.reference(h.uid))
        .collect())
}

#[cfg(test)]
mod tests;
