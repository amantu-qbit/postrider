//! What is in the mailbox, and what of it is not here yet.
//!
//! A server lists everything it has, every time. Comparing that with everything that is here takes
//! megabytes for a large mailbox, so it is avoided where two numbers tell the same: if there are as
//! many messages as before and the last one is still in its place, nothing has changed; if there
//! are more, only what follows is new. The state keeps the server's ids of the last message and of
//! some before it ([`State::anchors`]), because messages disappear: they are deleted elsewhere or
//! discarded by ourselves.
//!
//! What comes after the highest anchor that still exists is new and belongs to `sync`. Everything
//! unknown below it is older mail that `backfill` has not got to yet.
//!
//! # Servers whose ids cannot be trusted
//!
//! Whenever everything is compared, the headers of a dozen messages are read as a sample, to see
//! whether the ids still belong to the messages they belonged to.
//!
//! * **No ids at all**, ids that are nothing but the current number of the message, or ids that
//!   have moved from one message to another. Messages are recognised by their [`Fingerprint`], for
//!   which their headers have to be read. If the message in the place of the last one is still the
//!   same, so are all before it, and nothing else has to be read. After a deletion all headers are
//!   read once.
//! * **Two messages with one id**, a new message with an id that is known already, or an unknown id
//!   among messages that should all be here. The fingerprint decides, for these messages only.
//! * **All ids are new**, usually because the server was moved or repaired. The last message is
//!   found by its fingerprint. The others are compared the same way, once, and those that are here
//!   keep the address they have. If it happens again, the server's ids are ignored from then on.

use crate::{
    identity::{Fingerprint, Id, clean_uidl, uidl_of},
    locate::Ids,
    session::Session,
};
use pr_types::{Error, Result, SyncContext};
use serde::{Deserialize, Serialize};
use std::hash::{BuildHasher, RandomState};

/// What the first `sync` fetches: a screenful or two.
const FIRST: usize = 50;
/// How many new messages are asked for one by one instead of having everything listed.
const FEW: u32 = 100;
/// More than any mailbox has. The server decides how many it says there are.
pub(crate) const MAX_MESSAGES: u32 = 1_000_000;
/// How often the server may change all ids before they are ignored.
const MAX_CHANGES: u8 = 2;

/// What is remembered between sessions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct State {
    /// How many messages there were when the last `sync` was complete, and their size.
    pub count: u32,
    pub octets: u64,
    /// Fingerprint of the last one. Empty if it is not known.
    pub last: String,
    /// Numbers and ids of the last message and of some before it, further and further apart.
    pub anchors: Vec<(u32, String)>,
    /// How many of the messages are here although their ids do not say so. A number that is too
    /// large would hide as many that are not.
    pub again: u32,
    /// How often all ids have changed.
    pub changes: u8,
    /// Older mail has been fetched completely.
    pub complete: bool,
    /// A `sync` has begun and not ended, so some messages after these may be here already.
    pub open: bool,
    /// Messages may be here under ids that the server does not use any more. Until all of them
    /// have been compared, an unknown id says nothing.
    pub doubt: bool,
    /// Some messages could not be read, so there may be more of them than what is here.
    pub missing: bool,
}

impl State {
    fn has_ids(&self) -> bool {
        self.changes < MAX_CHANGES && !self.anchors.is_empty()
    }

    /// What this means for messages whose id does not exist.
    pub fn ids(&self) -> Ids {
        if self.count == 0 {
            Ids::Unknown
        } else if !self.has_ids() || self.doubt || self.again > 0 {
            Ids::Misleading
        } else {
            Ids::Reliable(self.anchors.iter().map(|(_, uidl)| uidl.clone()).collect())
        }
    }

    /// Chooses the anchors among these messages, which come newest first. Each one is at most about
    /// three times as far from the end as the one before, if there are any in between. This also
    /// holds when messages arrive one by one and only the old anchors are there to choose from.
    fn choose_anchors<'a>(
        count: u32,
        ids: impl Iterator<Item = (u32, &'a str)>,
    ) -> Vec<(u32, String)> {
        let behind = |number: u32| count.saturating_sub(number);
        let after = |number: u32| behind(number).saturating_mul(3).saturating_add(1);
        let mut anchors = Vec::new();
        let mut limit = 0;
        // The farthest one so far that is not too far away.
        let mut best: Option<(u32, &str)> = None;
        for (number, uidl) in ids.filter(|(_, uidl)| !uidl.is_empty()) {
            if behind(number) > limit
                && let Some((n, best)) = best.take()
            {
                anchors.push((n, best.to_owned()));
                limit = after(n);
            }
            if behind(number) > limit {
                anchors.push((number, uidl.to_owned()));
                limit = after(number);
            } else {
                best = Some((number, uidl));
            }
        }
        anchors.extend(best.map(|(n, uidl)| (n, uidl.to_owned())));
        anchors
    }
}

/// Whether the header has to be read to find out if a message is here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Check {
    /// The server's id says that it is not.
    Settled,
    /// The id does not say enough.
    Needed,
    /// It has been read, and the message is not here.
    Done,
}

/// A message that may have to be fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub number: u32,
    pub size: u32,
    /// Empty if the server has none.
    pub uidl: Box<str>,
    pub check: Check,
}

/// The messages that are here, by their addresses.
#[derive(Debug, Default)]
pub(crate) struct Known {
    list: Vec<Entry>,
    /// With a secret that changes with every start, because the ids come from the server.
    hasher: RandomState,
}

/// How a message was recognised.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum By {
    /// Its address is known.
    Id,
    /// There is one that is equal except for an id that the server has given up.
    Content,
}

#[derive(Debug, Clone, Copy)]
struct Entry {
    uidl: u64,
    fingerprint: Fingerprint,
    /// The server still lists the id.
    listed: bool,
}

impl Known {
    pub fn new(ids: &[String]) -> Self {
        let hasher = RandomState::new();
        let mut list: Vec<_> = ids
            .iter()
            .filter_map(|id| Id::parse(id))
            .map(|id| Entry {
                uidl: hasher.hash_one(id.uidl.as_str()),
                fingerprint: id.fingerprint,
                listed: false,
            })
            .collect();
        list.sort_unstable_by_key(|e| e.uidl);
        Self { list, hasher }
    }

    /// The messages with this id. Only before [`sort_by_fingerprint`](Self::sort_by_fingerprint).
    fn with_id(&self, uidl: &str) -> &[Entry] {
        let range = self.range(uidl);
        self.list.get(range).unwrap_or_default()
    }

    /// The server says that this id exists.
    fn mark(&mut self, uidl: &str) {
        let range = self.range(uidl);
        let same = self.list.get_mut(range).unwrap_or_default();
        same.iter_mut().for_each(|e| e.listed = true);
    }

    fn range(&self, uidl: &str) -> std::ops::Range<usize> {
        let uidl = self.hash(uidl);
        let start = self.list.partition_point(|e| e.uidl < uidl);
        let len = self
            .list
            .iter()
            .skip(start)
            .take_while(|e| e.uidl == uidl)
            .count();
        start..start + len
    }

    fn hash(&self, uidl: &str) -> u64 {
        self.hasher.hash_one(uidl)
    }

    /// The server knows none of our messages. Either all were deleted or all have new ids.
    fn are_all_gone(&self) -> bool {
        !self.list.is_empty() && self.list.iter().all(|e| !e.listed)
    }

    /// The server's ids do not mean anything, so what it lists does not either.
    fn forget_marks(&mut self) {
        self.list.iter_mut().for_each(|e| e.listed = false);
    }

    fn sort_by_fingerprint(&mut self) {
        self.list.sort_unstable_by_key(|e| e.fingerprint);
    }

    /// Whether a message is here, now that its header has been read, and how that is known.
    pub fn find(&self, fingerprint: Fingerprint, uidl: &str) -> Option<By> {
        let hash = self.hash(uidl);
        let start = self.list.partition_point(|e| e.fingerprint < fingerprint);
        let same = self.list.iter().skip(start);
        let mut same = same.take_while(|e| e.fingerprint == fingerprint).peekable();
        same.peek()?;
        if uidl.is_empty() {
            return Some(By::Content);
        }
        let (mut by_id, mut by_content) = (false, false);
        for entry in same {
            by_id |= entry.uidl == hash;
            by_content |= !entry.listed;
        }
        match by_id {
            true => Some(By::Id),
            false => by_content.then_some(By::Content),
        }
    }

    /// It is here from now on.
    pub fn add(&mut self, fingerprint: Fingerprint, uidl: &str) {
        let at = self.list.partition_point(|e| e.fingerprint < fingerprint);
        let uidl = self.hash(uidl);
        self.list.insert(
            at,
            Entry {
                uidl,
                fingerprint,
                listed: true,
            },
        );
    }
}

/// What there is to do in this session.
#[derive(Debug, Default)]
pub(crate) struct Plan {
    /// For `sync`. In ascending order, like all lists here, and worked off from the end.
    pub new: Vec<Candidate>,
    /// For `backfill`. `None` if nobody has looked yet.
    pub older: Option<Vec<Candidate>>,
    pub known: Known,
    /// What is true once everything new has been fetched.
    pub state: State,
    /// The same as in the state, for as long as this plan has not been carried out.
    pub doubt: bool,
    /// Everything has been compared, not just the last message.
    pub is_thorough: bool,
    /// Some messages could not be read and have to be tried again.
    pub is_incomplete: bool,
    pub round: Round,
}

/// How far `sync` has got with a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Round {
    #[default]
    NotBegun,
    Begun,
    /// More mail shows up only in the next session.
    Done,
}

/// How much is in the mailbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Totals {
    count: u32,
    octets: u64,
}

impl Plan {
    /// Nothing is left for `sync` and `backfill`.
    pub fn is_done(&self) -> bool {
        self.new.is_empty() && self.older.as_ref().is_some_and(Vec::is_empty)
    }

    /// Finds out what is new since `state`. With `thorough` everything is compared, which finds
    /// older mail, and also what has turned up between messages that were there before.
    pub async fn make(
        session: &mut Session,
        ctx: &dyn SyncContext,
        state: State,
        thorough: bool,
    ) -> Result<Self> {
        if !thorough
            && !state.open
            && let Some(plan) = Self::quickly(session, &state).await?
        {
            return Ok(plan);
        }
        Self::thoroughly(session, ctx, state).await
    }

    /// Looks at the last message only. `None` if that is not enough.
    async fn quickly(session: &mut Session, state: &State) -> Result<Option<Self>> {
        let next = state.count.saturating_add(1);
        // The id of the next one comes along, because one new message is the usual case.
        let (stat, last_uidl, next_uidl) = if state.has_ids() {
            let last = format!("UIDL {}", state.count);
            let questions = ["STAT".into(), last, format!("UIDL {next}")];
            let mut answers = session.answers(&questions).await?.into_iter();
            let mut answer = || answers.next();
            (answer(), answer().map(uidl_of), answer().map(uidl_of))
        } else {
            (session.answers(&["STAT".into()]).await?.pop(), None, None)
        };
        let now = Totals::parse(stat)?;
        session.trouble.begin(now.count);
        let mut plan = Self {
            doubt: state.doubt,
            older: state.complete.then(Vec::new),
            state: State {
                count: now.count,
                octets: now.octets,
                ..state.clone()
            },
            ..Self::default()
        };
        if now.count == 0 {
            plan.state.again = 0;
            return Ok(Some(plan));
        }
        let arrived = now.count.saturating_sub(state.count);
        if state.count == 0 || arrived > FEW {
            return Ok(None);
        }
        // If there are fewer than before, there are deletions, and with luck nothing else.
        let place = now.count.min(state.count);
        let last_uidl = match last_uidl {
            Some(_) if place < state.count => {
                let question = format!("UIDL {place}");
                session.answers(&[question]).await?.pop().map(uidl_of)
            }
            uidl => uidl,
        };
        let in_place = match (last_uidl, state.anchors.first()) {
            (Some(uidl), Some((number, anchor))) => *number == state.count && uidl == *anchor,
            _ if state.last.is_empty() => false,
            _ => {
                let sample = session.fingerprints(&[place]).await?;
                sample.iter().any(|(_, f)| f.to_string() == state.last)
            }
        };
        let is_the_same = now.count != state.count || now.octets == state.octets;
        if !in_place || !is_the_same {
            return Ok(None);
        }
        plan.new = match (arrived, next_uidl) {
            (0, _) => Vec::new(),
            (1, Some(uidl)) if !uidl.is_empty() => {
                let size = now.octets.saturating_sub(state.octets);
                vec![Candidate::new(next, size, uidl)]
            }
            _ => few(session, next..=now.count).await?,
        };
        if state.has_ids() {
            // Nobody knows which ones were deleted, but numbers of anchors need not be exact.
            let shift = state.count - place;
            let moved = |n: u32| n.saturating_sub(shift).max(1);
            let new = plan.new.iter().rev().map(|c| (c.number, &*c.uidl));
            let old = state
                .anchors
                .iter()
                .map(|(n, uidl)| (moved(*n), uidl.as_str()));
            plan.state.anchors = State::choose_anchors(now.count, new.chain(old));
        }
        if arrived > 0 {
            // Whoever fetches it fills this in.
            plan.state.last = String::new();
        }
        Ok(Some(plan))
    }

    /// Compares everything the server has with everything that is here.
    async fn thoroughly(session: &mut Session, ctx: &dyn SyncContext, old: State) -> Result<Self> {
        let known = Known::new(&ctx.known_ids().await?);
        let stat = session.answers(&["STAT".into()]).await?.pop();
        let now = Totals::parse(stat)?;
        session.trouble.begin(now.count);
        let ignore_ids = old.changes >= MAX_CHANGES;
        let messages = list(session, now.count, ignore_ids).await?;
        let mut comparison = Comparison::new(old, now, messages, known);
        let sample = comparison.sample();
        let sample = session.fingerprints(&sample).await?;
        comparison.look_at(&sample);
        Ok(comparison.plan())
    }
}

impl Candidate {
    fn new(number: u32, size: u64, uidl: String) -> Self {
        Self {
            number,
            size: u32::try_from(size).unwrap_or(u32::MAX),
            uidl: uidl.into(),
            check: Check::Settled,
        }
    }
}

impl Totals {
    fn parse(stat: Option<crate::reply::Answer>) -> Result<Self> {
        let answer = stat.ok_or_else(|| Error::internal("STAT was not asked"))?;
        let answer = answer.map_err(|refusal| refusal.command())?;
        let mut numbers = answer.split_ascii_whitespace();
        let count = numbers.next().and_then(|n| n.parse().ok());
        let octets = numbers.next().and_then(|n| n.parse().ok()).unwrap_or(0);
        match count {
            Some(count) if count <= MAX_MESSAGES => Ok(Self { count, octets }),
            _ => Err(Error::protocol(
                "The server does not say how many messages there are",
            )),
        }
    }
}

/// Asks for these messages one by one.
async fn few(
    session: &mut Session,
    numbers: std::ops::RangeInclusive<u32>,
) -> Result<Vec<Candidate>> {
    let questions: Vec<String> = numbers
        .clone()
        .flat_map(|n| [format!("UIDL {n}"), format!("LIST {n}")])
        .collect();
    let mut answers = session.answers(&questions).await?.into_iter();
    let mut candidates = Vec::new();
    for number in numbers {
        let uidl = answers.next().map(uidl_of).unwrap_or_default();
        let size = answers.next().and_then(Result::ok).unwrap_or_default();
        let size = size.split_ascii_whitespace().nth(1);
        let size = size.and_then(|s| s.parse().ok()).unwrap_or(0);
        candidates.push(Candidate::new(number, size, uidl));
    }
    Ok(candidates)
}

/// What the server's lists say about a message. Empty and 0 if they leave it out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Listed {
    uidl: Box<str>,
    size: u32,
}

/// All messages, the first one first.
async fn list(session: &mut Session, count: u32, ignore_ids: bool) -> Result<Vec<Listed>> {
    let mut messages = vec![Listed::default(); count as usize];
    let commands: &[&str] = if ignore_ids {
        &["LIST"]
    } else {
        &["UIDL", "LIST"]
    };
    if session.caps.pipelining {
        let all = commands.iter();
        all.for_each(|c| session.queue(format_args!("{c}")));
    }
    for command in commands {
        if !session.caps.pipelining {
            session.queue(format_args!("{command}"));
        }
        session.conn.flush().await?;
        match session.answer().await? {
            Ok(_) => {}
            // The one command of the two that is optional.
            Err(_) if *command == "UIDL" => continue,
            Err(refusal) => return Err(refusal.command()),
        }
        let read = |line: &[u8]| {
            let end = memchr::memchr(b' ', line).unwrap_or(line.len());
            let (number, value) = line.split_at_checked(end).unwrap_or_default();
            // Messages that arrive while the list is made have no place in this session.
            let index = parse::<usize>(number).and_then(|n| n.checked_sub(1));
            let Some(message) = index.and_then(|at| messages.get_mut(at)) else {
                return Ok(());
            };
            if *command == "UIDL" {
                message.uidl = clean_uidl(value).into();
            } else {
                let size = parse::<u64>(value.trim_ascii()).unwrap_or(0);
                message.size = u32::try_from(size).unwrap_or(u32::MAX);
            }
            Ok(())
        };
        session.list(read).await?;
    }
    Ok(messages)
}

fn parse<T: std::str::FromStr>(digits: &[u8]) -> Option<T> {
    str::from_utf8(digits).ok()?.parse().ok()
}

/// Everything that is needed to tell what is here, without the server.
struct Comparison {
    /// The default if nothing has ever been fetched.
    old: State,
    now: Totals,
    messages: Vec<Listed>,
    /// Hashes of the ids, sorted, to find those that several messages have.
    hashes: Vec<u64>,
    known: Known,
    /// The server's ids mean something.
    ids_help: bool,
    /// The last message is where it was, and none of the ids are what they were.
    ids_changed: bool,
    /// Fingerprint of the last message.
    last: Option<Fingerprint>,
    /// The number of the last message that is certainly not new.
    border: Option<u32>,
    /// Everything after the border is new. Otherwise the last messages have been deleted, and what
    /// follows the border is new or was before them.
    is_exact: bool,
}

impl Comparison {
    fn new(old: State, now: Totals, messages: Vec<Listed>, mut known: Known) -> Self {
        let mut hashes: Vec<u64> = messages.iter().map(|m| known.hash(&m.uidl)).collect();
        hashes.sort_unstable();
        messages.iter().for_each(|m| known.mark(&m.uidl));
        let mut uidls = (1u32..).zip(messages.iter().map(|m| &*m.uidl));
        let are_numbers = uidls.clone().all(|(n, uidl)| uidl == n.to_string());
        let has_ids = uidls.any(|(_, uidl)| !uidl.is_empty());
        Self {
            ids_help: old.changes < MAX_CHANGES && has_ids && !are_numbers,
            old,
            now,
            messages,
            hashes,
            known,
            ids_changed: false,
            last: None,
            border: None,
            is_exact: false,
        }
    }

    /// Whether several messages have this id.
    fn is_shared(&self, uidl: &str) -> bool {
        let hash = self.known.hash(uidl);
        let first = self.hashes.partition_point(|h| *h < hash);
        self.hashes.get(first + 1) == Some(&hash)
    }

    /// Numbers and ids, the last message first, without those that several messages have.
    fn unique_ids(&self) -> impl Iterator<Item = (u32, &str)> {
        let numbers = (1..=self.now.count).rev();
        let ids = numbers.zip(self.messages.iter().rev());
        ids.map(|(number, m)| (number, &*m.uidl))
            .filter(|(_, uidl)| self.ids_help && !uidl.is_empty() && !self.is_shared(uidl))
    }

    /// The messages whose headers are worth a look: a few that should be here, and the ones in
    /// the last place now and before.
    fn sample(&self) -> Vec<u32> {
        if self.known.list.is_empty() {
            return Vec::new();
        }
        let anchors = State::choose_anchors(self.now.count, self.unique_ids());
        let mut sample: Vec<u32> = anchors
            .iter()
            .filter(|(_, uidl)| !self.known.with_id(uidl).is_empty())
            .map(|(number, _)| *number)
            .chain([self.now.count, self.old.count])
            .filter(|number| (1..=self.now.count).contains(number))
            .collect();
        sample.sort_unstable();
        sample.dedup();
        sample
    }

    /// Takes the fingerprints of the sample, without those that could not be read.
    fn look_at(&mut self, sample: &[(u32, Fingerprint)]) {
        let is_another = |(number, fingerprint): &(u32, Fingerprint)| {
            let message = (*number as usize).checked_sub(1);
            let message = message.and_then(|at| self.messages.get(at));
            let uidl = message.map_or("", |m| &m.uidl);
            let known = self.known.with_id(uidl);
            let is_unique = !uidl.is_empty() && !self.is_shared(uidl);
            is_unique && !known.is_empty() && known.iter().all(|e| e.fingerprint != *fingerprint)
        };
        if sample.iter().any(is_another) {
            self.ids_help = false;
        }
        if !self.ids_help {
            self.known.forget_marks();
        }
        let at = |number: u32| sample.iter().find(|(n, _)| *n == number).map(|(_, f)| *f);
        self.last = at(self.now.count);
        // The newest of the anchors that are left. An older one that comes after it is an id that
        // was given to a new message.
        let by_id = self.old.anchors.iter().find_map(|(before, anchor)| {
            let mut ids = self.unique_ids();
            let (number, _) = ids.find(|(_, uidl)| uidl == anchor)?;
            Some((number, *before == self.old.count))
        });
        let is_in_place = at(self.old.count).is_some_and(|f| f.to_string() == self.old.last);
        let by_place = is_in_place.then_some((self.old.count, true));
        let border = by_id.max(by_place);
        self.border = border.map(|(number, _)| number);
        self.is_exact = border.is_some_and(|(_, is_exact)| is_exact);
        self.ids_changed =
            self.ids_help && by_id.is_none() && by_place.is_some() && !self.old.anchors.is_empty();
    }

    fn plan(mut self) -> Plan {
        let doubt =
            self.old.doubt || self.ids_changed || self.ids_help && self.known.are_all_gone();
        let changes = self.old.changes.saturating_add(u8::from(self.ids_changed));
        let mut state = State {
            count: self.now.count,
            octets: self.now.octets,
            last: self.last.map_or_else(String::new, |f| f.to_string()),
            anchors: State::choose_anchors(self.now.count, self.unique_ids()),
            changes,
            ..State::default()
        };
        let mut older = self.candidates(doubt);
        let below = older.partition_point(|c| Some(c.number) <= self.border);
        let is_complete = self.old.complete;
        let mut new = match self.border {
            Some(_) => older.split_off(below),
            None if is_complete => std::mem::take(&mut older),
            // These are the first messages, or as good as that.
            None => older.split_off(older.len().saturating_sub(FIRST)),
        };
        let is_as_before = !self.ids_help || below == self.old.again as usize;
        if is_complete && is_as_before && !self.old.missing {
            // These are here although their ids do not say so.
            state.again = u32::try_from(below).unwrap_or(u32::MAX);
            older.clear();
        } else if is_complete {
            older.append(&mut new);
            new = std::mem::take(&mut older);
        }
        state.complete = older.is_empty();
        state.doubt = doubt && !state.complete;
        if new.iter().chain(&older).all(|c| c.check == Check::Settled) {
            self.known = Known::default();
        }
        self.known.sort_by_fingerprint();
        Plan {
            new,
            older: Some(older),
            known: self.known,
            state,
            doubt,
            is_thorough: true,
            is_incomplete: false,
            round: Round::NotBegun,
        }
    }

    /// Everything of which the id does not say that it is here.
    fn candidates(&mut self, doubt: bool) -> Vec<Candidate> {
        let doubt = doubt || self.old.again > 0 && !self.is_exact;
        let should_be_here = |number: u32| self.old.complete && Some(number) <= self.border;
        let is_new = |number: u32| self.border.is_some_and(|border| number > border);
        let check = |number: u32, uidl: &str| {
            if self.known.list.is_empty() {
                return Some(Check::Settled);
            }
            if !self.ids_help || uidl.is_empty() || self.is_shared(uidl) {
                return Some(Check::Needed);
            }
            match self.known.with_id(uidl).len() {
                0 if doubt || should_be_here(number) => Some(Check::Needed),
                0 => Some(Check::Settled),
                1 if !is_new(number) => None,
                _ => Some(Check::Needed),
            }
        };
        let checks: Vec<_> = (1u32..)
            .zip(&self.messages)
            .map(|(number, m)| check(number, &m.uidl))
            .collect();
        let messages = std::mem::take(&mut self.messages);
        let messages = (1u32..).zip(messages).zip(checks);
        messages
            .filter_map(|((number, Listed { uidl, size }), check)| {
                let check = check?;
                Some(Candidate {
                    number,
                    size,
                    uidl,
                    check,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(known: &Known, message: char, uidl: &str) -> bool {
        known.find(fingerprint(message), uidl).is_some()
    }

    /// A message for these tests is a letter, which is what makes its fingerprint.
    fn fingerprint(message: char) -> Fingerprint {
        Fingerprint::of(format!("Message-ID: {message}\r\n\r\n").as_bytes())
    }

    /// `a:x` is message `a` with the id `x`.
    fn pairs(text: &str) -> Vec<(char, String)> {
        let words = text.split_whitespace();
        words
            .map(|w| (w.chars().next().unwrap(), w[2..].to_owned()))
            .collect()
    }

    fn state(server: &str, complete: bool, again: u32) -> State {
        let server = pairs(server);
        let count = server.len() as u32;
        let ids = (1..=count).rev().zip(server.iter().rev());
        let ids = ids.map(|(n, (_, uidl))| (n, uidl.as_str()));
        State {
            count,
            last: server
                .last()
                .map_or_else(String::new, |(m, _)| fingerprint(*m).to_string()),
            anchors: State::choose_anchors(count, ids),
            complete,
            again,
            ..State::default()
        }
    }

    /// Compares what is here with what the server has, like `Plan::thoroughly`.
    fn compare(here: &str, server: &str, old: Option<State>) -> Plan {
        let known: Vec<String> = pairs(here)
            .into_iter()
            .map(|(m, uidl)| {
                let fingerprint = fingerprint(m);
                Id { fingerprint, uidl }.to_string()
            })
            .collect();
        let server = pairs(server);
        let messages: Vec<Listed> = server
            .iter()
            .map(|(_, uidl)| Listed {
                uidl: uidl.as_str().into(),
                size: 1,
            })
            .collect();
        let count = server.len() as u32;
        let now = Totals {
            count,
            octets: count.into(),
        };
        let old = old.unwrap_or_default();
        let mut comparison = Comparison::new(old, now, messages, Known::new(&known));
        let sample: Vec<_> = comparison
            .sample()
            .into_iter()
            .map(|n| (n, fingerprint(server[n as usize - 1].0)))
            .collect();
        comparison.look_at(&sample);
        comparison.plan()
    }

    /// Numbers of the messages, those with a question mark whose header has to be read.
    fn show(candidates: &[Candidate]) -> String {
        let show = |c: &Candidate| match c.check {
            Check::Needed => format!("{}?", c.number),
            _ => c.number.to_string(),
        };
        candidates.iter().map(show).collect::<Vec<_>>().join(" ")
    }

    fn parts(plan: &Plan) -> (String, String) {
        (show(&plan.new), show(plan.older.as_ref().unwrap()))
    }

    #[test]
    fn the_first_time() {
        let server: Vec<String> = (0..120).map(|n| format!("a:id{n}")).collect();
        let plan = compare("", &server.join(" "), None);
        assert_eq!(
            (plan.new.len(), plan.older.as_ref().unwrap().len()),
            (50, 70)
        );
        assert_eq!(plan.new[0].number, 71);
        assert!(!plan.state.complete);
        // The store may know some of them, from before it lost the state.
        let plan = compare("a:x b:y", "a:x b:y c:z", None);
        assert_eq!(parts(&plan), ("3".into(), String::new()));
        assert!(plan.state.complete);
        let plan = compare("", "", None);
        assert_eq!(
            plan.state,
            State {
                complete: true,
                ..State::default()
            }
        );
    }

    #[test]
    fn new_and_older() {
        let old = state("a:1a b:2b c:3c d:4d", false, 0);
        let plan = compare("c:3c d:4d", "a:1a b:2b c:3c d:4d e:5e", Some(old.clone()));
        assert_eq!(parts(&plan), ("5".into(), "1 2".into()));
        // The last ones have been deleted, but one of the anchors is left.
        let plan = compare("c:3c", "a:1a b:2b c:3c e:5e f:6f", Some(old));
        assert_eq!(parts(&plan), ("4 5".into(), "1 2".into()));
        // With everything old here, nothing unknown should be among it.
        let old = state("a:1a b:2b c:3c", true, 0);
        let plan = compare("a:1a c:3c", "a:1a b:2b c:3c d:4d", Some(old.clone()));
        assert_eq!(parts(&plan), ("2? 4".into(), String::new()));
        // All were discarded, and new ones have come.
        let plan = compare("", "d:4d e:5e", Some(old));
        assert_eq!(parts(&plan), ("1 2".into(), String::new()));
    }

    #[test]
    fn two_messages_with_one_id() {
        let old = state("a:x b:x c:z", true, 2);
        let here = "a:x b:x c:z";
        assert_eq!(
            parts(&compare(here, "a:x b:x c:z", Some(old.clone()))).0,
            ""
        );
        // A third one. Its id is known, but not its header.
        let plan = compare(here, "a:x b:x c:z d:x", Some(old.clone()));
        assert_eq!(parts(&plan).0, "4?");
        assert!(!has(&plan.known, 'd', "x"));
        // One of the two is gone and a new one has taken its place.
        let plan = compare(here, "b:x c:z d:x", Some(old));
        assert_eq!(parts(&plan).0, "1? 3?");
        assert!(has(&plan.known, 'b', "x") && !has(&plan.known, 'd', "x"));
        // The first two are looked at once, then the number of them is remembered.
        let plan = compare("c:z", "a:x b:x c:z", Some(state("a:x b:x c:z", true, 0)));
        assert_eq!(parts(&plan).0, "1? 2?");
    }

    #[test]
    fn an_id_that_is_used_again() {
        let old = state("a:x b:y", true, 0);
        let plan = compare("a:x b:y", "b:y c:x", Some(old));
        // If one id is not what it was, the others may not be either.
        assert_eq!(parts(&plan).0, "1? 2?");
        assert!(!has(&plan.known, 'c', "x"));
        assert!(has(&plan.known, 'b', "y"));
    }

    #[test]
    fn ids_that_are_numbers() {
        let old = state("a:1 b:2 c:3", true, 0);
        // The first was deleted and another one has arrived, so that the ids look the same.
        let plan = compare("a:1 b:2 c:3", "b:1 c:2 d:3", Some(old.clone()));
        assert_eq!(parts(&plan).0, "1? 2? 3?");
        for (message, is_here) in [('b', true), ('c', true), ('d', false)] {
            assert_eq!(has(&plan.known, message, "1"), is_here);
        }
        // The last one is where it was.
        let plan = compare("a:1 b:2 c:3", "a:1 b:2 c:3 d:4", Some(old));
        assert_eq!(parts(&plan).0, "4?");
        assert!(plan.state.anchors.is_empty());
        // Nothing is here, so nothing has to be compared.
        assert_eq!(parts(&compare("", "a:1 b:2", None)).0, "1 2");
    }

    #[test]
    fn servers_without_ids() {
        let old = State {
            anchors: Vec::new(),
            ..state("a: b: c:", true, 3)
        };
        let plan = compare("a: b: c:", "a: b: c: d:", Some(old.clone()));
        assert_eq!(parts(&plan).0, "4?");
        let plan = compare("a: b: c:", "b: c: d:", Some(old));
        assert_eq!(parts(&plan).0, "1? 2? 3?");
        assert!(has(&plan.known, 'b', "") && !has(&plan.known, 'd', ""));
    }

    #[test]
    fn all_ids_are_new() {
        let here = "a:1a b:2b c:3c";
        let moved = "a:1x b:2x c:3x d:4x";
        let plan = compare(here, moved, Some(state(here, true, 0)));
        assert!(plan.doubt && !plan.state.doubt && plan.state.changes == 1);
        assert_eq!(parts(&plan).0, "1? 2? 3? 4?");
        for (message, is_here) in [('a', true), ('b', true), ('c', true), ('d', false)] {
            assert_eq!(has(&plan.known, message, "1x"), is_here);
        }
        // This was interrupted when the new one was here, and somebody has deleted another one.
        let old = State {
            open: true,
            doubt: true,
            ..state(here, true, 0)
        };
        let plan = compare("a:1a b:2b c:3c d:4x", "b:2x c:3x d:4x", Some(old));
        assert_eq!(parts(&plan).0, "1? 2?");
        // The next time all that is known.
        let old = State {
            changes: 1,
            ..state(moved, true, 3)
        };
        let here = "a:1a b:2b c:3c d:4x";
        let plan = compare(here, "a:1x b:2x c:3x d:4x e:5x", Some(old.clone()));
        assert_eq!(parts(&plan).0, "5");
        assert!(!plan.doubt && plan.state.again == 3 && plan.state.changes == 1);
        assert_eq!(plan.state.ids(), Ids::Misleading);
        // One of them is gone, so they have to be compared again. If it is the last one, nobody can
        // tell where the new ones begin, but the number of the others is right.
        let plan = compare(here, "a:1x b:2x d:4x e:5x", Some(old.clone()));
        assert_eq!(parts(&plan).0, "1? 2? 4");
        let plan = compare(here, "a:1x b:2x c:3x e:5x", Some(old.clone()));
        assert_eq!(parts(&plan).0, "4?");
        // It happens again, so the ids are not looked at any more.
        let plan = compare(here, "a:1y b:2y c:3y d:4y e:5y", Some(old));
        assert_eq!(plan.state.changes, 2);
        let old = State {
            changes: 2,
            anchors: Vec::new(),
            ..state("a:1y b:2y c:3y", true, 0)
        };
        let plan = compare("a:1a b:2b c:3c", "a:1z b:2z c:3z d:4z", Some(old));
        assert_eq!(parts(&plan).0, "4?");
    }

    #[test]
    fn new_ids_while_older_mail_is_fetched() {
        let old = state("a:1a b:2b c:3c", false, 0);
        let plan = compare("b:2b c:3c", "a:1x b:2x c:3x d:4x", Some(old.clone()));
        assert_eq!(parts(&plan), ("4?".into(), "1? 2? 3?".into()));
        assert!(plan.state.doubt);
        // `sync` is done, and `backfill` begins in another session.
        let plan = compare("b:2b c:3c d:4x", "a:1x b:2x c:3x d:4x", Some(plan.state));
        assert_eq!(parts(&plan), (String::new(), "1? 2? 3?".into()));
        assert!(has(&plan.known, 'b', "2x") && !has(&plan.known, 'a', "1x"));
        // Even the last message is gone, so nothing shows that these are the same.
        let plan = compare("b:2b c:3c", "a:1x b:2x", Some(old));
        assert_eq!(parts(&plan), ("1? 2?".into(), String::new()));
    }

    #[test]
    fn some_ids_are_new() {
        let here = "a:1a b:2b c:3c d:4d";
        let old = state(here, true, 0);
        let plan = compare(here, "a:1a b:2x c:3c d:4x e:5e", Some(old));
        assert_eq!(parts(&plan).0, "2? 4? 5");
    }

    #[test]
    fn a_copy_is_a_message_of_its_own() {
        let mut known = Known::new(&[format!("{} x", fingerprint('a'))]);
        known.mark("x");
        known.sort_by_fingerprint();
        // The server has both, so this is another one with the same header.
        assert!(!has(&known, 'a', "y"));
        known.add(fingerprint('a'), "y");
        assert!(has(&known, 'a', "y"));
    }

    #[test]
    fn anchors_are_few_and_reach_far() {
        let ids: Vec<(u32, String)> = (1..=100_000).rev().map(|n| (n, format!("id{n}"))).collect();
        let ids = ids.iter().map(|(n, id)| (*n, id.as_str()));
        let anchors = State::choose_anchors(100_000, ids);
        let numbers: Vec<u32> = anchors.iter().map(|(n, _)| 100_000 - n).collect();
        let expected = [
            0, 1, 4, 13, 40, 121, 364, 1093, 3280, 9841, 29524, 88573, 99_999,
        ];
        assert_eq!(numbers, expected);
        // When they come one by one, too.
        let mut anchors = Vec::new();
        for n in 1..=5000 {
            let new = format!("id{n}");
            let old: Vec<(u32, String)> = anchors;
            let old = old.iter().map(|(n, id)| (*n, id.as_str()));
            anchors = State::choose_anchors(n, std::iter::once((n, new.as_str())).chain(old));
            let behind: Vec<u32> = anchors.iter().map(|(number, _)| n - number).collect();
            assert!(behind.is_sorted() && behind.len() < 17, "{behind:?}");
            assert_eq!(behind.last(), Some(&(n - 1)));
            assert!(
                behind.windows(2).all(|w| w[1] <= 3 * w[0] + 1),
                "{behind:?}"
            );
        }
        assert_eq!(
            State::choose_anchors(5, [(4, ""), (3, "a"), (1, "b")].into_iter()).len(),
            2
        );
        assert!(State::choose_anchors(5, std::iter::empty()).is_empty());
    }
}
