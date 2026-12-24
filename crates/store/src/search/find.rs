//! Finding the messages that a query means.
//!
//! Messages are looked at in blocks of 256, in the order of their ids, with one bit per message and
//! condition. The index hands out the hits of a word in the same order, so nothing has to be
//! collected or sorted before it can be combined with everything else. A block is only read if a
//! message in it can match.
//!
//! A condition has two answers, because the text of a message may not be here: whether the message
//! can match, and whether it does. `a OR b` is certain if one of the two is, and `-a` is possible as
//! long as `a` is not certain. That is enough to know if the text would make a difference.

use super::facts::{Block, Marks, Mask, SPAN, bits, message, position};
use super::plan::{Node, Plan, Sources, Test};
use crate::fault::Res;
use crate::work::Boxes;
use crate::{Matches, Query};
use pr_types::{Error, MessageId};
use rusqlite::{CachedStatement, Connection, OptionalExtension, Rows, params};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

/// Hits of a word, by id.
pub(super) const HITS: &str =
    "SELECT rowid FROM search WHERE search MATCH ?1 AND rowid BETWEEN ?2 AND ?3 ORDER BY rowid";
pub(super) const NEXT_BLOCK: &str =
    "SELECT id, data FROM search_fact WHERE id >= ?1 ORDER BY id LIMIT 1";

/// A conversation in which something was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Hit {
    pub thread: u32,
    /// Of the newest message that was found.
    pub date: u32,
    /// The bin that message is in, 0 if in none.
    pub bin: u32,
}

/// What was found.
#[derive(Debug, Default)]
pub(super) struct Found {
    /// The newest ones, as many as were asked for.
    pub hits: Vec<Hit>,
    pub total: usize,
    /// How many have a message among those found that was not read.
    pub unread: usize,
    /// Something in the query does not exist.
    pub unknown: Option<String>,
}

/// What to look for, and where.
pub(super) struct Request<'a> {
    pub query: &'a Query,
    pub account: Option<i64>,
    /// Messages that a server has found. What it says about words counts; everything else is known
    /// better here.
    pub also: &'a [MessageId],
    /// Newer messages do not count.
    pub up_to: i64,
    /// Conversations to return.
    pub most: usize,
    /// It is to become a filter: see [`Sources::careful`].
    pub careful: bool,
}

/// Look through all messages. Trash and Junk only count if the query asks for them.
pub(super) fn find(c: &Connection, req: &Request<'_>) -> Res<(Found, Boxes)> {
    let mut sources = Sources::new(c, req.account);
    sources.careful = req.careful;
    let plan = Plan::new(req.query, &sources, false)?;
    let boxes = sources.into_boxes()?;
    let mut also: Vec<i64> = req
        .also
        .iter()
        .map(|id| id.0)
        .filter(|id| *id <= req.up_to)
        .collect();
    also.sort_unstable();
    let mut also = also.into_iter().peekable();

    let wanted = &plan.wanted_bins;
    let here = Here::new(&boxes, req.account, wanted);
    let mut found = Found {
        unknown: plan.unknown.clone(),
        ..Found::default()
    };
    let (mut all, mut unread) = (Marks::default(), Marks::default());
    let mut newest = Newest::new(req.most);

    let mut statements = plan
        .words
        .iter()
        .map(|_| c.prepare_cached(HITS))
        .collect::<Result<Vec<_>, _>>()?;
    let mut streams = streams(&plan, &mut statements, 0, req.up_to)?;
    let mut read = c.prepare_cached(NEXT_BLOCK)?;
    let needs_words = plan.needs_words();
    let mut at = 0;
    loop {
        if needs_words {
            let first = message(at, 0);
            while also.next_if(|id| *id < first).is_some() {}
            let mut next = also.peek().copied();
            for (stream, words) in streams.iter_mut().zip(&plan.words) {
                if words.yes {
                    next = [next, stream.from(first)?].into_iter().flatten().min();
                }
            }
            let Some(id) = next else { break };
            at = position(id).0;
        }
        let row: Option<(i64, Vec<u8>)> = read
            .query_row([at], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((number, data)) = row else { break };
        if message(number, 0) > req.up_to {
            break;
        }
        let block = Block::decode(&data)?;
        let hits = streams
            .iter_mut()
            .map(|s| s.hits(number))
            .collect::<Res<Vec<Mask>>>()?;
        let mut told = Mask::NONE;
        while let Some(id) = also.next_if(|id| position(*id).0 <= number) {
            if position(id).0 == number {
                told.insert(position(id).1);
            }
        }
        let attached = told & no_parts(&block);
        let scene = Scene {
            number,
            block: &block,
            hits,
            doubt: [told; 3],
            attached,
        };
        let in_time = Mask::of(|slot| message(number, slot) <= req.up_to);
        let matching = scene.judge(&plan.root).possible & block.exists() & in_time;
        for slot in matching.iter() {
            if !here.has(&block, slot, told.contains(slot)) {
                continue;
            }
            let bin = if wanted.len() > 0 {
                block.places(slot).find(|p| wanted.contains(*p))
            } else {
                None
            };
            let hit = Hit {
                thread: block.threads[slot],
                date: block.dates[slot],
                bin: bin.unwrap_or(0),
            };
            all.insert(hit.thread);
            if block.bits[slot] & bits::SEEN == 0 {
                unread.insert(hit.thread);
            }
            newest.add(hit);
        }
        at = number + 1;
    }
    (found.total, found.unread) = (all.len(), unread.len());
    found.hits = newest.finish();
    Ok((found, boxes))
}

/// Which of these messages each of the queries means, wherever they are. `careful`: they are filters,
/// and one that names something that does not exist has no answer. See [`Sources::careful`].
pub(super) fn judge(
    c: &Connection,
    queries: &[Query],
    ids: &[MessageId],
    careful: bool,
) -> Res<Vec<Result<Matches, Error>>> {
    let mut blocks: BTreeMap<i64, Block> = ids
        .iter()
        .map(|id| (position(id.0).0, Block::default()))
        .collect();
    let mut read = c.prepare_cached("SELECT data FROM search_fact WHERE id = ?1")?;
    for (number, block) in &mut blocks {
        let data: Option<Vec<u8>> = read.query_row([number], |r| r.get(0)).optional()?;
        if let Some(data) = data {
            *block = Block::decode(&data)?;
        }
    }
    let threads = ids.iter().filter_map(|id| {
        let (number, slot) = position(id.0);
        blocks.get(&number)?.threads.get(slot).copied()
    });
    let mut sources = Sources::new(c, None);
    sources.among = Some(threads.collect::<BTreeSet<u32>>().into_iter().collect());
    sources.careful = careful;

    let mut scenes: Vec<(Scene<'_>, Mask)> = Vec::with_capacity(blocks.len());
    for (number, block) in &blocks {
        let (no_text, attached) = (!block.with(bits::TEXT | bits::SEALED), no_parts(block));
        let doubt = [Mask::NONE, no_text, attached];
        let scene = Scene {
            number: *number,
            block,
            hits: Vec::new(),
            doubt,
            attached,
        };
        scenes.push((scene, block.exists()));
    }
    // Nothing at all is known of a message that is not in the index yet.
    let left = super::index::left(c)?;
    let mut out = Vec::with_capacity(queries.len());
    for q in queries {
        let plan = Plan::new(q, &sources, true)?;
        out.push(match &plan.unknown {
            Some(what) if careful => Err(Error::invalid(what)),
            _ => Ok(judge_one(&plan, c, &mut scenes, ids, left)?),
        });
    }
    Ok(out)
}

/// `scenes`: ascending, with the messages that exist.
fn judge_one(
    plan: &Plan,
    c: &Connection,
    scenes: &mut [(Scene<'_>, Mask)],
    ids: &[MessageId],
    left: i64,
) -> Res<Matches> {
    let (Some((first, _)), Some((last, _))) = (scenes.first(), scenes.last()) else {
        return Ok(Matches::default());
    };
    let range = (message(first.number, 0), message(last.number, SPAN - 1));
    let mut statements = plan
        .words
        .iter()
        .map(|_| c.prepare_cached(HITS))
        .collect::<Result<Vec<_>, _>>()?;
    let mut streams = streams(plan, &mut statements, range.0, range.1)?;
    let mut verdicts = Vec::with_capacity(scenes.len());
    for (scene, exists) in scenes {
        scene.hits.clear();
        for stream in &mut streams {
            scene.hits.push(stream.hits(scene.number)?);
        }
        let Verdict { possible, certain } = scene.judge(&plan.root);
        verdicts.push((scene.number, possible & *exists, certain & *exists));
    }
    let mut out = Matches::default();
    for id in ids {
        let (number, slot) = position(id.0);
        let Ok(n) = verdicts.binary_search_by_key(&number, |(n, ..)| *n) else {
            continue;
        };
        let (_, possible, certain) = verdicts[n];
        if certain.contains(slot) {
            out.matching.push(*id);
        } else if possible.contains(slot) || id.0 <= left {
            out.text_needed.push(*id);
        }
    }
    Ok(out)
}

/// Messages of which nobody can say whether they have attachments.
fn no_parts(block: &Block) -> Mask {
    !block.with(bits::PARTS | bits::SEALED)
}

/// The hits for one question to the index.
struct Stream<'s> {
    rows: Rows<'s>,
    next: Option<i64>,
}

fn streams<'s>(
    plan: &Plan,
    statements: &'s mut [CachedStatement<'_>],
    from: i64,
    to: i64,
) -> Res<Vec<Stream<'s>>> {
    let all = statements.iter_mut().zip(&plan.words).map(|(s, words)| {
        let mut stream = Stream {
            rows: s.query(params![words.query, from, to])?,
            next: None,
        };
        stream.step()?;
        Ok(stream)
    });
    all.collect()
}

impl Stream<'_> {
    fn step(&mut self) -> Res<()> {
        self.next = self.rows.next()?.map(|r| r.get(0)).transpose()?;
        Ok(())
    }

    /// The first hit that is not before this message.
    fn from(&mut self, id: i64) -> Res<Option<i64>> {
        while self.next.is_some_and(|n| n < id) {
            self.step()?;
        }
        Ok(self.next)
    }

    /// The hits in this block. Those before it are left out.
    fn hits(&mut self, block: i64) -> Res<Mask> {
        self.from(message(block, 0))?;
        let mut out = Mask::NONE;
        while let Some(id) = self.next.filter(|id| position(*id).0 == block) {
            out.insert(position(id).1);
            self.step()?;
        }
        Ok(out)
    }
}

/// A block and what the index says about it.
struct Scene<'a> {
    number: i64,
    block: &'a Block,
    /// By number of the question.
    hits: Vec<Mask>,
    /// Messages that a question could fit without being a hit, by [`Kind`](super::plan::Kind).
    doubt: [Mask; 3],
    /// Messages that could have an attachment although none is known.
    attached: Mask,
}

/// The answer to a condition for each message.
#[derive(Clone, Copy)]
struct Verdict {
    possible: Mask,
    certain: Mask,
}

impl Verdict {
    /// `hit`: it is true. `doubt`: it may be, although that cannot be seen here.
    fn new(hit: Mask, doubt: Mask, yes: bool) -> Self {
        let (possible, certain) = (hit | doubt, hit);
        if yes {
            Self { possible, certain }
        } else {
            Self {
                possible: !certain,
                certain: !possible,
            }
        }
    }
}

impl Scene<'_> {
    fn judge(&self, node: &Node) -> Verdict {
        match node {
            Node::All(list) => {
                let start = Verdict {
                    possible: Mask::ALL,
                    certain: Mask::ALL,
                };
                list.iter()
                    .map(|n| self.judge(n))
                    .fold(start, |a, b| Verdict {
                        possible: a.possible & b.possible,
                        certain: a.certain & b.certain,
                    })
            }
            Node::Any(list) => {
                let start = Verdict {
                    possible: Mask::NONE,
                    certain: Mask::NONE,
                };
                list.iter()
                    .map(|n| self.judge(n))
                    .fold(start, |a, b| Verdict {
                        possible: a.possible | b.possible,
                        certain: a.certain | b.certain,
                    })
            }
            Node::Is(test, yes) => {
                let (hit, doubt) = self.test(test);
                Verdict::new(hit, doubt, *yes)
            }
        }
    }

    fn test(&self, test: &Test) -> (Mask, Mask) {
        let block = self.block;
        let sure = |hit| (hit, Mask::NONE);
        match test {
            Test::Always => sure(Mask::ALL),
            Test::Words(kind, n) => {
                let hit = self.hits.get(*n).copied().unwrap_or(Mask::NONE);
                (hit, self.doubt[*kind as usize])
            }
            Test::Bit(bit) => {
                let doubt = if *bit == bits::ATTACHED {
                    self.attached
                } else {
                    Mask::NONE
                };
                (block.with(*bit), doubt)
            }
            Test::In(places) => {
                let outbox = block.with(bits::OUTBOX);
                sure(Mask::of(|slot| block.places(slot).any(|p| places.contains(p))) & !outbox)
            }
            Test::Size(range) => sure(Mask::of(|slot| range.contains(&block.sizes[slot]))),
            Test::Date(range) => sure(Mask::of(|slot| range.contains(&block.dates[slot]))),
            Test::Conversation(marks) => sure(Mask::of(|slot| marks.contains(block.threads[slot]))),
            Test::Message(ids) => {
                let mut hit = Mask::NONE;
                let first = ids.partition_point(|id| *id < message(self.number, 0));
                let rest = ids.get(first..).unwrap_or_default().iter();
                rest.take_while(|id| position(**id).0 == self.number)
                    .for_each(|id| hit.insert(position(*id).1));
                sure(hit)
            }
        }
    }
}

/// Which messages can be seen where a search looks.
struct Here {
    /// Where they can be.
    shown: Marks,
    /// Bins nobody asked for. A message in one of these is not shown, wherever else it is.
    bins: Marks,
    /// For those that are being sent.
    accounts: Marks,
    /// What is in one of these, and in none of the `ignored` ones, is kept on this device. Anything else is
    /// here only because somebody has looked at it, so it is found if the server says so. See
    /// [`Boxes::keeps_message`].
    kept: Marks,
    ignored: Marks,
}

impl Here {
    /// `wanted`: bins that the query asks for.
    fn new(boxes: &Boxes, account: Option<i64>, wanted: &Marks) -> Self {
        let is_here = |of: i64| boxes.covers(account, of);
        let id = |id: i64| u32::try_from(id).ok();
        let those = |f: &dyn Fn(i64) -> bool| {
            let ids = boxes.all().map(|b| b.id).filter(|id| f(*id));
            ids.filter_map(id).collect()
        };
        let shown = boxes
            .all()
            .filter(|b| is_here(b.account))
            .filter_map(|b| id(b.id));
        let unwanted = boxes
            .all()
            .filter(|b| b.is_bin())
            .filter_map(|b| id(b.id))
            .filter(|b| !wanted.contains(*b));
        Self {
            shown: shown.collect(),
            bins: unwanted.collect(),
            accounts: boxes
                .account_ids()
                .filter(|a| is_here(*a))
                .filter_map(id)
                .collect(),
            kept: those(&|id| boxes.keeps(id)),
            ignored: those(&|id| boxes.ignores(id)),
        }
    }

    /// `told`: a server has found it.
    fn has(&self, block: &Block, slot: usize, told: bool) -> bool {
        if block.bits[slot] & bits::OUTBOX != 0 {
            return block
                .places(slot)
                .any(|account| self.accounts.contains(account));
        }
        let (mut is_shown, mut is_kept, mut is_ignored) = (false, false, false);
        for place in block.places(slot) {
            if self.bins.contains(place) {
                return false;
            }
            is_shown |= self.shown.contains(place);
            is_kept |= self.kept.contains(place);
            is_ignored |= self.ignored.contains(place);
        }
        is_shown && (told || is_kept && !is_ignored)
    }
}

/// Collects the newest conversations without keeping all of them.
struct Newest {
    most: usize,
    /// More than this are sorted out.
    room: usize,
    hits: Vec<Hit>,
    /// The last one that is among the newest so far. Nothing before it can get there, except by
    /// another message.
    last: Option<(u32, u32)>,
}

impl Newest {
    fn new(most: usize) -> Self {
        Self {
            most,
            room: most.saturating_mul(2).max(4096),
            hits: Vec::new(),
            last: None,
        }
    }

    fn add(&mut self, hit: Hit) {
        if self.most == 0 || self.last.is_some_and(|last| (hit.date, hit.thread) <= last) {
            return;
        }
        self.hits.push(hit);
        if self.hits.len() >= self.room {
            self.sort_out();
        }
    }

    fn sort_out(&mut self) {
        // Of two messages with the same date, the one that was not thrown away counts.
        self.hits
            .sort_unstable_by_key(|h| (h.thread, Reverse(h.date), h.bin));
        self.hits.dedup_by_key(|h| h.thread);
        self.hits
            .sort_unstable_by_key(|h| Reverse((h.date, h.thread)));
        self.hits.truncate(self.most);
        if self.hits.len() == self.most {
            self.last = self.hits.last().map(|h| (h.date, h.thread));
        }
    }

    fn finish(mut self) -> Vec<Hit> {
        self.sort_out();
        self.hits
    }
}
