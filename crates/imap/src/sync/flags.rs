//! Changed flags and removed messages on servers without mod-sequences.

use super::{
    Halt, State, Step,
    digest::{Mark, digest},
    run::Run,
};
use crate::{
    message::Detail,
    session::{Event, LONG},
    wire::{
        command::Command,
        fetch::Fetch,
        set::{from_unsorted, pieces, union, write_range},
    },
};
use pr_types::{Error, Flags, Result, UidRange, UidSet};
use std::collections::{BTreeMap, BTreeSet};

/// Up to this size the flags of all messages are asked for. That is shorter than the searches.
const SMALL: u32 = 300;
/// With more keywords than this, searching for each is not worth it.
const MOST_KEYWORDS: usize = 20;
/// Search results may have more numbers than there are messages, by this many: some may have come.
const SLACK: u64 = 1000;

/// What exists in a range.
#[derive(Debug, Default)]
pub(super) struct Existing {
    /// Not marked as deleted.
    pub live: UidSet,
    /// `None` if the answer would have taken another round trip.
    pub deleted: Option<UidSet>,
    /// The part of `live` that is new enough, if that was asked.
    pub recent: Option<UidSet>,
}

impl Run<'_, '_> {
    /// Finds out which messages there are in a range. `since` is a day.
    pub async fn look_at(&mut self, range: UidRange, since: Option<&str>) -> Step<Existing> {
        let uids = write_range(&range);
        let mut criteria = vec![format!("UID {uids} UNDELETED")];
        criteria.extend(since.map(|day| format!("UID {uids} UNDELETED SINCE {day}")));
        if self.job.s.searches_are_told_apart() {
            criteria.push(format!("UID {uids} DELETED"));
        }
        let exists = self
            .job
            .s
            .selected
            .as_ref()
            .map_or(0, |s| u64::from(s.exists));
        let mut found = Vec::new();
        for result in self.job.s.find(&criteria).await? {
            match result {
                Ok(set) if set.len() <= exists.saturating_add(SLACK) => {
                    found.push(set.clamp(range))
                }
                Err(refused) if refused.bad && self.job.s.caps.has("ESEARCH") => {
                    self.job.s.give_up("ESEARCH");
                    return Err(Halt::Again);
                }
                _ => {}
            }
        }
        let complete = found.len() == criteria.len();
        let mut found = found.into_iter();
        let live = found.next().unwrap_or_default();
        let recent = since.and_then(|_| found.next());
        let out = Existing {
            live,
            recent,
            deleted: found.next(),
        };
        // To find nothing at all where we know something is not to be believed at once.
        if complete && !(out.live.is_empty() && self.knows_some(range).await?) {
            return Ok(out);
        }
        self.list(range).await
    }

    async fn knows_some(&mut self, range: UidRange) -> Result<bool> {
        let stored = self
            .job
            .ctx
            .known_uids(&self.folder.id, self.folder.uidvalidity)
            .await?;
        Ok(!stored.clamp(range).is_empty())
    }

    /// The same without a search.
    async fn list(&mut self, range: UidRange) -> Step<Existing> {
        self.request(&write_range(&range), Detail::Flags).await?;
        let (mut live, mut deleted) = (Vec::new(), Vec::new());
        while self.job.s.is_busy() {
            match self.job.s.event(LONG).await? {
                Event::Message(f) => {
                    if let (Some(uid), Some(flags)) = (f.uid, &f.flags) {
                        let list = if flags.is_deleted() {
                            &mut deleted
                        } else {
                            &mut live
                        };
                        list.push(uid);
                    }
                }
                Event::Done(_, Err(refused)) => return Err(refused.into()),
                _ => {}
            }
        }
        let (live, deleted) = (
            from_unsorted(live).clamp(range),
            from_unsorted(deleted).clamp(range),
        );
        Ok(Existing {
            live,
            deleted: Some(deleted),
            recent: None,
        })
    }

    /// Finds changes in the covered part and hands them over.
    pub async fn compare_flags(&mut self, state: &mut State, old: &State) -> Step<()> {
        state.checked = super::now();
        if old.covered.is_empty() {
            // Everything here has just been fetched.
            return Ok(());
        }
        if state.blocks.is_empty() || old.blocks.is_empty() {
            // Until now the server kept track of changes.
            state.blocks.cover(&state.covered);
            let all = (0..state.blocks.len()).collect();
            return self.recheck(state, all).await;
        }
        let all: Vec<usize> = (0..state.blocks.len()).collect();
        let changed = match self.search_flags(state).await? {
            Some(changed) => changed,
            None => all,
        };
        // The numbers do not know what we have changed ourselves, see `Facts::set_own`.
        let is_own = |i: usize| {
            state
                .blocks
                .range(i, state.next)
                .is_some_and(|r| !self.own.clamp(r).is_empty())
        };
        let some = (0..state.blocks.len())
            .filter(|i| changed.contains(i) || is_own(*i))
            .collect();
        self.recheck(state, some).await
    }

    /// Calculates the digests from the results of searches. Returns the blocks that differ, or
    /// `None` if it is better to ask for all flags.
    async fn search_flags(&mut self, state: &State) -> Step<Option<Vec<usize>>> {
        let selected = self.job.s.selected.as_ref();
        let words = selected
            .map(|s| s.flags.keywords.clone())
            .unwrap_or_default();
        let exists = selected.map_or(0, |s| s.exists);
        let (Some(first), Some(last)) = (state.covered.first(), state.covered.last()) else {
            return Ok(None);
        };
        if exists <= SMALL
            || words.len() > MOST_KEYWORDS
            || state.unlisted
            || !words.iter().all(|w| is_atom(w))
        {
            return Ok(None);
        }
        let mut marks: Vec<(Mark, String)> = [
            (Mark::UNSEEN, "UNSEEN"),
            (Mark::FLAGGED, "FLAGGED"),
            (Mark::ANSWERED, "ANSWERED"),
            (Mark::DRAFT, "DRAFT"),
            (Mark::DELETED, "DELETED"),
        ]
        .map(|(m, k)| (m, k.to_owned()))
        .into();
        marks.extend(words.iter().map(|w| {
            // `Junk` and `$Junk` are the same to us.
            let known = Flags::from_keyword(w).and_then(Flags::keyword);
            (Mark::keyword(known.unwrap_or(w)), format!("KEYWORD {w}"))
        }));

        // The sequence numbers of the first message of each block tell how many it has.
        let firsts: UidSet = state.blocks.firsts().collect();
        let mut counting = 0_usize;
        for some in pieces(&firsts) {
            self.job
                .s
                .send(&Command::new(format!("UID FETCH {some} (UID)")))
                .await?;
            counting = counting.saturating_add(1);
        }
        let mut searches = BTreeMap::new();
        for (i, (_, key)) in marks.iter().enumerate() {
            let command = self.job.s.uid_search(&format!("UID {first}:{last} {key}"));
            searches.insert(self.job.s.send(&command).await?, i);
        }
        // Where results have no tag, they are taken in the order they come in. If that is wrong,
        // the sums are, too, and it costs no more than looking at all flags.
        let mut in_order = 0..marks.len();
        let mut numbers: BTreeMap<u32, u32> = BTreeMap::new();
        let mut found: Vec<UidSet> = marks.iter().map(|_| UidSet::new()).collect();
        let mut refused = false;
        while self.job.s.is_busy() {
            match self.job.s.event(LONG).await? {
                Event::Message(f) => {
                    if let Some(uid) = f.uid.filter(|uid| firsts.contains(*uid) && f.seq > 0) {
                        numbers.insert(uid, f.seq);
                    }
                }
                Event::Found(tag, uids) => {
                    let i = match tag {
                        Some(tag) => searches.get(&tag).copied(),
                        None => in_order.next(),
                    };
                    if let Some(set) = i.and_then(|i| found.get_mut(i)) {
                        *set = union(std::mem::take(set), &uids);
                    }
                }
                Event::Done(_, Err(_)) => refused = true,
                _ => {}
            }
        }
        if refused
            || found
                .iter()
                .any(|s| s.len() > u64::from(exists).saturating_add(SLACK))
        {
            return Ok(None);
        }

        // Two spellings of a keyword count once.
        let mut by_mark: Vec<(Mark, UidSet)> = Vec::new();
        for ((mark, _), uids) in marks.into_iter().zip(found) {
            match by_mark.iter_mut().find(|(m, _)| *m == mark) {
                Some((_, set)) => *set = union(std::mem::take(set), &uids),
                None => by_mark.push((mark, uids)),
            }
        }
        let covered = &state.covered;
        let marked = by_mark.iter().flat_map(|(mark, uids)| {
            uids.iter()
                .filter(|uid| covered.contains(*uid))
                .map(move |uid| (*mark, uid))
        });
        let sums = state.blocks.sums(marked);

        let exists = self.job.s.selected.as_ref().map_or(0, |s| s.exists);
        let starts: Vec<Option<u32>> = state
            .blocks
            .firsts()
            .map(|uid| numbers.get(&uid).copied())
            .collect();
        let ends = starts
            .iter()
            .skip(1)
            .copied()
            .chain([exists.checked_add(1)]);
        let counts = starts
            .iter()
            .zip(ends)
            .map(|(start, end)| end?.checked_sub((*start)?));
        let differs = |i: usize, count: Option<u32>| {
            count != state.blocks.count(i) || sums.get(i).copied() != state.blocks.sum(i)
        };
        Ok(Some(
            counts
                .enumerate()
                .filter(|(i, count)| differs(*i, *count))
                .map(|(i, _)| i)
                .collect(),
        ))
    }

    /// Fetches the flags of whole blocks, and reports those that turn out to be different.
    async fn recheck(&mut self, state: &mut State, blocks: Vec<usize>) -> Step<()> {
        // The number of the last command for each block, with what it is about.
        let mut asked = Vec::new();
        for i in blocks {
            let Some(range) = state.blocks.range(i, state.next) else {
                continue;
            };
            let uids = state.covered.clamp(range);
            let mut tag = None;
            for some in pieces(&uids) {
                tag = Some(self.request(&some, Detail::Flags).await?);
            }
            asked.push((tag, i, range));
        }
        let mut asked = asked.into_iter().peekable();
        let mut now: BTreeMap<u32, Fetch> = BTreeMap::new();
        let mut done = BTreeSet::new();
        let mut refused = None;
        while asked.peek().is_some() {
            if self.job.s.is_busy() {
                match self.job.s.event(LONG).await? {
                    Event::Message(f) => {
                        if let Some(uid) = f
                            .uid
                            .filter(|uid| f.flags.is_some() && state.covered.contains(*uid))
                        {
                            now.insert(uid, *f);
                        }
                        continue;
                    }
                    Event::Done(tag, outcome) => {
                        refused = refused.or(outcome.err());
                        done.insert(tag);
                    }
                    _ => continue,
                }
            }
            let is_complete = |tag: &Option<u32>| tag.is_none_or(|t| done.contains(&t));
            while let Some((_, i, range)) =
                asked.next_if(|(t, ..)| is_complete(t) || !self.job.s.is_busy())
            {
                if refused.is_some() {
                    // Nothing is known about it then, and next time it is asked again.
                    continue;
                }
                let mut here = now.split_off(&range.first);
                if let Some(after) = range.last.checked_add(1) {
                    now.extend(here.split_off(&after));
                }
                self.compare_block(state, i, range, here).await?;
                if self.batch.is_full() {
                    self.commit(None).await?;
                }
            }
        }
        state.blocks.tidy();
        match refused {
            Some(refused) => Err(Error::from(refused).into()),
            None => Ok(()),
        }
    }

    async fn compare_block(
        &mut self,
        state: &mut State,
        i: usize,
        range: UidRange,
        now: BTreeMap<u32, Fetch>,
    ) -> Result<()> {
        let words = |f: &Fetch| f.flags.clone().unwrap_or_default();
        let sum = now.iter().fold(0_u64, |sum, (uid, f)| {
            let flags = words(f);
            sum.wrapping_add(digest(*uid, flags.flags, &flags.keywords))
        });
        let count = u32::try_from(now.len()).unwrap_or(u32::MAX);
        if state.blocks.count(i) == Some(count) && state.blocks.sum(i) == Some(sum) {
            for (uid, fetch) in &now {
                if self.own.contains(*uid) {
                    self.changed(*uid, fetch).await?;
                }
            }
            return Ok(());
        }
        if !state.unlisted {
            let listed = self.job.s.selected.as_ref().map(|s| &s.flags);
            let unlisted = |k: &String| listed.is_none_or(|l| l.spelling(k).is_none());
            state.unlisted = now.values().any(|f| words(f).keywords.iter().any(unlisted));
        }
        let live: UidSet = now
            .iter()
            .filter(|(_, f)| !words(f).is_deleted())
            .map(|(uid, _)| *uid)
            .collect();
        let here = state.covered.clamp(range);
        for r in here.ranges() {
            self.batch.retain(&self.folder, *r, live.clamp(*r));
        }
        let before = state.blocks.count(i).unwrap_or(0);
        self.report.removed = self
            .report
            .removed
            .saturating_add(before.saturating_sub(count));
        state.blocks.set(i, count, sum);
        if let Some((uid, _)) = now.first_key_value() {
            state.blocks.set_first(i, *uid);
        }
        for (uid, fetch) in now {
            if !words(&fetch).is_deleted() {
                self.changed(uid, &fetch).await?;
            }
        }
        Ok(())
    }
}

/// Can be written into a command as it is.
fn is_atom(word: &str) -> bool {
    !word.is_empty()
        && word
            .bytes()
            .all(|b| b.is_ascii_graphic() && !b"(){%*\"\\]".contains(&b))
}
