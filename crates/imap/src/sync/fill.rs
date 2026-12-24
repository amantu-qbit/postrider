//! Older messages, from the newest to the oldest, and what is missing between new ones.
//!
//! A search tells which messages there are among the next few thousand UIDs, so that no command
//! asks for something that does not exist. They are fetched in chunks. While one chunk is on its
//! way to the store, the server works on the next.

use super::{Halt, State, Step, batch::Batch, digest::digest, run::Run, state::Moment};
use crate::{
    google::labels::to_wire,
    message::{Detail, Previews, is_full},
    session::{Event, LONG, Refused, Session},
    wire::{
        date,
        fetch::Fetch,
        set::{pieces, simplify, union, write_range},
    },
};
use pr_types::{ErrorKind, Result, UidRange, UidSet};
use std::{collections::VecDeque, time::Duration};
use tokio::time::Instant;

/// How many messages one search is meant to find.
const WINDOW: u64 = 4000;
/// Messages in a chunk. The number adapts to the server.
const FEWEST: u32 = 20;
const MOST: u32 = 250;
/// How long the answer to a chunk should take. Short enough to stop in time, and long enough that
/// two of them keep a slow connection busy.
const PACE: Duration = Duration::from_millis(300);
/// Messages in a chunk of which only the flags are needed.
const BRIEF: u32 = 1000;
/// A chunk that gets larger than this is stored in parts.
const HEAVY: usize = 8 << 20;
/// Labels in one search.
const IN_ONE: usize = 10;
/// How often a message may cost us the connection before we go without it.
const PATIENCE: u32 = 7;

/// The part of a mailbox that is being worked on.
#[derive(Debug)]
pub(crate) struct Window {
    pub mailbox: String,
    /// The state it belongs to. Later ones know of changes that are not in here.
    moment: Moment,
    /// What is left of it.
    range: Option<UidRange>,
    live: UidSet,
    deleted: Option<UidSet>,
    /// Messages the store has.
    stored: UidSet,
    /// Messages it needs.
    full: UidSet,
    /// Messages of which only the flags are needed.
    brief: UidSet,
    pace: Pace,
}

#[derive(Debug, Clone, Copy)]
struct Pace {
    /// Messages in a chunk.
    chunk: u32,
    /// How much further than expected we have to look for enough messages.
    reach: u32,
}

/// Messages that are fetched together.
#[derive(Debug)]
struct Chunk {
    range: UidRange,
    full: UidSet,
    brief: UidSet,
    /// Commands that have not ended.
    asked: Vec<u32>,
    messages: Vec<Fetch>,
    flags: Vec<Fetch>,
    got: UidSet,
    weight: usize,
    refused: Option<Refused>,
    /// The flags alone are better than nothing.
    desperate: bool,
    /// The digests have them already.
    counted: bool,
}

impl Window {
    fn next_chunk(&mut self, size: u32) -> Option<Chunk> {
        let range = self.range?;
        // The chunk ends where the first of the two has enough.
        let end = |set: &UidSet, n: u32| {
            set.chunks_desc(n)
                .next()
                .filter(|c| c.len() < set.len())
                .and_then(|c| c.first())
        };
        let first = end(&self.full, size)
            .max(end(&self.brief, BRIEF))
            .unwrap_or(range.first);
        let part = UidRange {
            first,
            last: range.last,
        };
        let chunk = Chunk {
            full: self.full.clamp(part),
            brief: self.brief.clamp(part),
            ..Chunk::new(part)
        };
        self.range = first
            .checked_sub(1)
            .filter(|last| *last >= range.first)
            .map(|last| UidRange { last, ..range });
        if let Some(rest) = self.range {
            self.full = self.full.clamp(rest);
            self.brief = self.brief.clamp(rest);
        }
        Some(chunk)
    }
}

impl Chunk {
    fn new(range: UidRange) -> Self {
        Self {
            range,
            full: UidSet::new(),
            brief: UidSet::new(),
            asked: Vec::new(),
            messages: Vec::new(),
            flags: Vec::new(),
            got: UidSet::new(),
            weight: 0,
            refused: None,
            desperate: false,
            counted: false,
        }
    }

    fn take(&mut self, fetch: Fetch) {
        let Some(uid) = fetch.uid.filter(|uid| !self.got.contains(*uid)) else {
            return;
        };
        if self.full.contains(uid) {
            if is_full(&fetch) || self.desperate && fetch.flags.is_some() {
                self.weight = self.weight.saturating_add(fetch.weight());
                self.messages.push(fetch);
                self.got.insert(uid);
            }
        } else if self.brief.contains(uid) && fetch.flags.is_some() {
            self.flags.push(fetch);
            self.got.insert(uid);
        }
    }

    fn missing(&self) -> UidSet {
        union(
            self.full.difference(&self.got),
            &self.brief.difference(&self.got),
        )
    }
}

/// Reads until the first chunk is complete, or has become heavy.
async fn read(s: &mut Session, flying: &mut VecDeque<Chunk>) -> Result<Option<Chunk>> {
    while flying
        .front()
        .is_some_and(|c| !c.asked.is_empty() && c.weight < HEAVY)
    {
        read_one(s, flying).await?;
    }
    Ok(flying.pop_front())
}

async fn read_one(s: &mut Session, flying: &mut VecDeque<Chunk>) -> Result<()> {
    match s.event(LONG).await? {
        Event::Message(f) => {
            let of = |c: &&mut Chunk| {
                f.uid
                    .is_some_and(|uid| c.range.first <= uid && uid <= c.range.last)
            };
            if let Some(chunk) = flying.iter_mut().find(of) {
                chunk.take(*f);
            }
        }
        Event::Done(tag, outcome) => {
            if let Some(chunk) = flying.iter_mut().find(|c| c.asked.contains(&tag)) {
                chunk.asked.retain(|t| *t != tag);
                chunk.refused = outcome.err().or(chunk.refused.take());
            }
        }
        _ => {}
    }
    Ok(())
}

impl Run<'_, '_> {
    /// Works on `gap` from the top, for as long as there is time, and at least one chunk. With
    /// `limit` it is one of at most so many messages.
    pub async fn fill(
        &mut self,
        state: &mut State,
        gap: UidRange,
        previews: Previews,
        limit: Option<u32>,
    ) -> Step<()> {
        let mut window = self.window(state, gap, limit).await?;
        let (ctx, facts) = (self.job.ctx, self.job.facts);
        let mut flying = VecDeque::new();
        let mut ready: Option<(Batch, Option<State>)> = None;
        let mut any = false;
        let mut began = Instant::now();
        loop {
            self.check_cancelled()?;
            while flying.len() < 2 && (!any || limit.is_none() && !self.is_late()) {
                let (size, careful) = self.size(&window, limit);
                let Some(mut chunk) = window.next_chunk(size) else {
                    break;
                };
                if flying.is_empty() {
                    self.place = Some(chunk.range.last);
                }
                self.ask(&window, &mut chunk, previews, careful).await?;
                flying.push_back(chunk);
                any = true;
                if careful > 0 {
                    break;
                }
            }
            let folder = &self.folder;
            let store = async {
                match ready.take() {
                    Some((batch, state)) => batch.commit(folder, ctx, facts, state.as_ref()).await,
                    None => Ok(()),
                }
            };
            let (stored, chunk) = tokio::join!(store, read(self.job.s, &mut flying));
            stored?;
            let Some(mut chunk) = chunk? else { break };
            if !chunk.asked.is_empty() {
                self.hand_over(state, &mut chunk);
                chunk.weight = 0;
                flying.push_front(chunk);
                ready = Some((self.take_batch()?, None));
                continue;
            }
            self.place = flying.front().map(|c| c.range.last);
            window.pace.adapt(chunk.messages.len(), began.elapsed());
            began = Instant::now();
            if chunk.refused.is_some() || !chunk.missing().is_empty() {
                // Afterwards the connection is needed for something else.
                while flying.iter().any(|c| !c.asked.is_empty()) {
                    read_one(self.job.s, &mut flying).await?;
                }
                self.look_again(state, &mut chunk).await?;
            }
            self.take_in(state, &window, chunk);
            ready = Some((self.take_batch()?, Some(state.clone())));
        }
        self.place = None;
        self.job.facts.keep_window(window);
        Ok(())
    }

    /// How many messages to ask for, and how careful to be.
    fn size(&self, window: &Window, limit: Option<u32>) -> (u32, u32) {
        let usual = limit.unwrap_or(window.pace.chunk).max(1);
        let times = self
            .job
            .facts
            .trouble(self.job.mailbox, window.range.map(|r| r.last));
        let size = match times {
            0 => usual,
            1 => usual.min(50),
            2 => 7,
            _ => 1,
        };
        (size, times)
    }

    /// Finds out what there is to do in the upper part of `gap`.
    async fn window(&mut self, state: &State, gap: UidRange, limit: Option<u32>) -> Step<Window> {
        let mailbox = self.job.mailbox.to_owned();
        let moment = state.moment();
        let kept = self.job.facts.take_window(&mailbox);
        let pace = kept.as_ref().map_or(
            Pace {
                chunk: 100,
                reach: 1,
            },
            |w| w.pace,
        );
        if let Some(w) =
            kept.filter(|w| w.moment == moment && w.range.is_some_and(|r| r.last == gap.last))
        {
            return Ok(w);
        }
        // As far as it takes if the messages were spread evenly.
        let messages = limit.map_or(WINDOW, |l| u64::from(l).saturating_mul(2));
        let span = u64::from(gap.last)
            .saturating_mul(messages)
            .checked_div(state.exists.into())
            .unwrap_or(messages);
        let span = span
            .saturating_mul(if limit.is_none() {
                u64::from(pace.reach)
            } else {
                1
            })
            .max(messages);
        let first = u64::from(gap.last)
            .saturating_sub(span)
            .max(u64::from(gap.first));
        let range = UidRange {
            first: u32::try_from(first).unwrap_or(gap.first),
            last: gap.last,
        };

        // The server compares days, in whatever time zone it thinks right.
        let day = state.since.map(|t| date::day(t.saturating_sub(86_400)));
        let found = self.look_at(range, day.as_deref()).await?;
        let stored = self
            .job
            .ctx
            .known_uids(&self.folder.id, self.folder.uidvalidity)
            .await?
            .clamp(range);
        let new = |set: &UidSet| set.difference(&stored).difference(&state.covered);
        let mut full = found.recent.as_ref().map_or_else(|| new(&found.live), new);
        if !full.is_empty()
            && let Some(labelled) = self.with_labels(range).await?
        {
            // What the search does not find in time is noticed when its labels change the next
            // time.
            full = full.difference(&full.difference(&labelled));
        }
        let brief = if state.modseq.is_some() {
            found.live.difference(&found.live.difference(&stored))
        } else {
            // The digests are about all of them.
            let deleted = found.deleted.clone().unwrap_or_default();
            union(found.live.difference(&full), &deleted)
        };
        let reach = match (found.live.len(), full.len()) {
            (live, full) if live < 20_000 && full < 500 => pace.reach.saturating_mul(4),
            (live, _) if live > 40_000 => (pace.reach / 2).max(1),
            _ => pace.reach,
        };
        Ok(Window {
            mailbox,
            moment,
            range: Some(range),
            live: found.live,
            deleted: found.deleted,
            stored,
            full,
            brief: brief.difference(&state.covered),
            pace: Pace { reach, ..pace },
        })
    }

    /// Google: which messages in this range have one of the labels that are kept on this device.
    /// `None` if all are kept, or if it is not known.
    async fn with_labels(&mut self, range: UidRange) -> Result<Option<UidSet>> {
        let Some(only) = &self.only else {
            return Ok(None);
        };
        let keys: Vec<String> = only
            .iter()
            .filter_map(|id| to_wire(id, self.job.s.utf8))
            .filter_map(|l| String::from_utf8(l).ok())
            .map(|l| {
                format!(
                    "X-GM-LABELS \"{}\"",
                    l.replace('\\', "\\\\").replace('"', "\\\"")
                )
            })
            .collect();
        let uids = write_range(&range);
        let criteria: Vec<String> = keys
            .chunks(IN_ONE)
            .map(|some| {
                let ors = "OR ".repeat(some.len().saturating_sub(1));
                format!("UID {uids} {ors}{}", some.join(" "))
            })
            .collect();
        let mut out = UidSet::new();
        for found in self.job.s.find(&criteria).await? {
            let Ok(found) = found else { return Ok(None) };
            out = union(out, &found);
        }
        Ok(Some(out))
    }

    async fn ask(
        &mut self,
        window: &Window,
        chunk: &mut Chunk,
        previews: Previews,
        careful: u32,
    ) -> Result<()> {
        if careful >= PATIENCE && chunk.full.len() == 1 {
            tracing::warn!("a message makes the server drop the connection, leaving it out");
            return Ok(());
        }
        let detail = match careful {
            0..=2 => Detail::Full(previews),
            3 => Detail::Full(Previews::None),
            4 => Detail::Simple,
            _ => {
                chunk.desperate = true;
                Detail::Flags
            }
        };
        let marked = window
            .deleted
            .as_ref()
            .map(|d| d.clamp(chunk.range))
            .unwrap_or_default();
        let all = union(window.live.clamp(chunk.range), &marked);
        for (uids, detail) in [(&chunk.full, detail), (&chunk.brief, Detail::Flags)] {
            for some in pieces(&simplify(uids, &all.difference(uids))) {
                chunk.asked.push(self.request(&some, detail).await?);
            }
        }
        Ok(())
    }

    /// Some messages did not come. Either they are gone, or the server has trouble with them.
    async fn look_again(&mut self, state: &mut State, chunk: &mut Chunk) -> Step<()> {
        let refused = chunk.refused.take();
        if let Some(refused) = &refused {
            if matches!(
                refused.error.kind,
                ErrorKind::RateLimited | ErrorKind::Auth | ErrorKind::Quota
            ) {
                return Err(Halt::Error(refused.error.clone()));
            }
            self.simpler(refused)?;
        }
        let missing = chunk.missing();
        let criteria: Vec<String> = pieces(&missing).map(|some| format!("UID {some}")).collect();
        let mut there = UidSet::new();
        for found in self.job.s.find(&criteria).await? {
            there = found.map_or_else(
                |_| missing.clone(),
                |found| union(std::mem::take(&mut there), &found),
            );
        }
        let nothing_worked = chunk.got.is_empty();
        let mut left = missing.difference(&missing.difference(&there));
        for detail in [Detail::Full(Previews::None), Detail::Simple, Detail::Flags] {
            chunk.desperate = detail == Detail::Flags;
            for some in left.chunks_desc(50) {
                // A command for each, so that one message does not spoil it for the others.
                for uid in some.iter() {
                    let detail = if chunk.brief.contains(uid) {
                        Detail::Flags
                    } else {
                        detail
                    };
                    chunk
                        .asked
                        .push(self.request(&uid.to_string(), detail).await?);
                }
                let empty = Chunk::new(chunk.range);
                let mut alone = VecDeque::from([std::mem::replace(chunk, empty)]);
                while alone.iter().any(|c| !c.asked.is_empty()) {
                    read_one(self.job.s, &mut alone).await?;
                }
                if let Some(c) = alone.pop_front() {
                    *chunk = c;
                }
                self.hand_over(state, chunk);
            }
            left = left.difference(&chunk.got);
            if left.is_empty() {
                return Ok(());
            }
        }
        match refused.or(chunk.refused.take()) {
            // Then it is not about single messages.
            Some(refused) if nothing_worked && chunk.got.is_empty() => Err(refused.into()),
            _ => {
                tracing::warn!(
                    count = left.len(),
                    "the server cannot read some messages, leaving them out"
                );
                Ok(())
            }
        }
    }

    /// What has come of the chunk goes to the store.
    fn hand_over(&mut self, state: &mut State, chunk: &mut Chunk) {
        for fetch in std::mem::take(&mut chunk.messages) {
            if chunk.counted {
                self.keep(state, fetch);
            } else {
                self.arrive(state, fetch);
            }
        }
    }

    /// Gets messages of the covered part that turned out to be new to the store.
    pub async fn fetch_again(&mut self, state: &mut State) -> Step<()> {
        let uids = std::mem::take(&mut self.refetch);
        let Some(last) = uids.last() else {
            return Ok(());
        };
        if self.job.facts.trouble(self.job.mailbox, Some(last)) >= PATIENCE {
            tracing::warn!(
                count = uids.len(),
                "changed messages make the server drop the connection, leaving them out"
            );
            return Ok(());
        }
        self.place = Some(last);
        for some in uids.chunks_desc(MOST) {
            let (Some(first), Some(last)) = (some.first(), some.last()) else {
                continue;
            };
            let mut chunk = Chunk {
                counted: true,
                ..Chunk::new(UidRange { first, last })
            };
            for piece in pieces(&some) {
                chunk
                    .asked
                    .push(self.request(&piece, Detail::Full(Previews::All)).await?);
            }
            chunk.full = some;
            let mut flying = VecDeque::from([chunk]);
            while let Some(mut chunk) = read(self.job.s, &mut flying).await? {
                self.hand_over(state, &mut chunk);
                if !chunk.asked.is_empty() {
                    chunk.weight = 0;
                    flying.push_front(chunk);
                } else if chunk.refused.is_some() || !chunk.missing().is_empty() {
                    self.look_again(state, &mut chunk).await?;
                    self.hand_over(state, &mut chunk);
                }
                if self.batch.is_full() {
                    self.commit(None).await?;
                }
            }
        }
        self.place = None;
        Ok(())
    }

    /// The chunk is complete.
    fn take_in(&mut self, state: &mut State, window: &Window, chunk: Chunk) {
        let missing = chunk.missing();
        let is_deleted = |f: &&Fetch| f.flags.as_ref().is_some_and(|f| f.is_deleted());
        let marked: UidSet = chunk
            .messages
            .iter()
            .chain(&chunk.flags)
            .filter(is_deleted)
            .filter_map(|f| f.uid)
            .collect();
        let present = window
            .live
            .clamp(chunk.range)
            .difference(&missing)
            .difference(&marked);
        self.batch.retain(&self.folder, chunk.range, present);
        let lowest = chunk
            .messages
            .iter()
            .chain(&chunk.flags)
            .map(|f| f.seq)
            .filter(|s| *s > 0)
            .min();
        for fetch in chunk.messages {
            self.arrive(state, fetch);
        }
        for fetch in chunk.flags {
            let Some(uid) = fetch.uid else { continue };
            let flags = fetch.flags.clone().unwrap_or_default();
            if state.modseq.is_none() {
                state
                    .blocks
                    .add(uid, digest(uid, flags.flags, &flags.keywords));
            }
            if !flags.is_deleted() && window.stored.contains(uid) {
                if self.only.is_none() || self.is_wanted(&self.folder.mailboxes(&fetch)) {
                    self.batch.update(&self.folder, self.job.facts, uid, &fetch);
                } else {
                    self.batch.remove(&self.folder, uid);
                }
            }
        }
        state
            .covered
            .insert_range(chunk.range.first, chunk.range.last);
        if let Some(seq) = lowest {
            let total = state.exists.max(seq);
            self.job.ctx.progress(
                u64::from(total.saturating_sub(seq).saturating_add(1)),
                Some(u64::from(total)),
            );
        }
    }
}

impl Pace {
    /// So many messages took so long.
    fn adapt(&mut self, messages: usize, took: Duration) {
        let n = u32::try_from(messages).unwrap_or(u32::MAX);
        if n < FEWEST {
            return;
        }
        let fit = f64::from(n) * PACE.as_secs_f64() / took.as_secs_f64().max(0.001);
        // Not more than twice as many at a time.
        let fit = fit
            .clamp(f64::from(FEWEST), f64::from(MOST))
            .min(f64::from(self.chunk) * 2.0);
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "between FEWEST and MOST"
        )]
        {
            self.chunk = (fit as u32).clamp(FEWEST, MOST);
        }
    }
}
