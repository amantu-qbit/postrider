//! What a search has to know about messages besides their words.
//!
//! Most queries ask for more than words: which conversation a hit belongs to and how new it is, where
//! the message is, whether it was read. A row of `message` for each hit would cost a page of the
//! database for every few of them, and a common word has tens of thousands. So all of this is kept a
//! second time in 15 bytes per message. 256 messages with neighbouring ids are one row of
//! `search_fact`, which fits into one page, or two where messages have many labels. All of 100 000
//! messages are 1.6 MB, and are read in a few milliseconds.
//!
//! Only what belongs to a message is in here. What follows from its mailbox or conversation, such as
//! being in the trash or snoozed, is looked up when a query is evaluated, because one click can
//! change it for many messages.

use super::index::damaged_index;
use crate::fault::Res;
use std::ops::{BitAnd, BitOr, Not};

/// Messages per block.
pub(super) const SPAN: usize = 256;
/// Bytes of a block without the places that did not fit.
const FIXED: usize = SPAN * 15;

/// What is true of a message.
pub(super) mod bits {
    pub const SEEN: u8 = 1;
    pub const STARRED: u8 = 2;
    pub const IMPORTANT: u8 = 4;
    pub const ATTACHED: u8 = 8;
    /// In the outbox and in no mailbox. Its place is the number of its account.
    pub const OUTBOX: u8 = 16;
    /// Its text is in the index, or none that is in clear exists.
    pub const TEXT: u8 = 32;
    /// Its attachments are known.
    pub const PARTS: u8 = 64;
    /// The server cannot deliver it, so nothing more will be known about it.
    pub const SEALED: u8 = 128;
}

/// What is known of one message. The default stands for one that does not exist.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Fact {
    pub thread: u32,
    pub date: u32,
    /// 0 if unknown. What does not fit is as large as can be.
    pub size: u32,
    pub bits: u8,
    /// Mailboxes the user sees it in, ascending.
    pub places: Vec<u32>,
}

/// The messages `id * SPAN .. (id + 1) * SPAN`, by what is known of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Block {
    /// 0: there is no such message.
    pub threads: [u32; SPAN],
    pub dates: [u32; SPAN],
    pub sizes: [u32; SPAN],
    /// The first place, 0 if there is none or if it does not fit.
    pub first: [u16; SPAN],
    pub bits: [u8; SPAN],
    /// All other places: slot and mailbox, ascending.
    pub more: Vec<(u8, u32)>,
}

impl Default for Block {
    fn default() -> Self {
        Self {
            threads: [0; SPAN],
            dates: [0; SPAN],
            sizes: [0; SPAN],
            first: [0; SPAN],
            bits: [0; SPAN],
            more: Vec::new(),
        }
    }
}

/// Block and slot of a message.
pub(super) fn position(message: i64) -> (i64, usize) {
    let span = SPAN as i64;
    // The remainder is below SPAN.
    (message.div_euclid(span), message.rem_euclid(span) as usize)
}

/// The message in this slot of a block.
pub(super) fn message(block: i64, slot: usize) -> i64 {
    block
        .saturating_mul(SPAN as i64)
        .saturating_add(slot as i64)
}

impl Block {
    pub fn decode(data: &[u8]) -> Res<Self> {
        let (fixed, more) = data.split_at_checked(FIXED).ok_or_else(damaged_index)?;
        if more.len() % 5 != 0 {
            return Err(damaged_index().into());
        }
        let mut out = Self::default();
        let mut rest = fixed;
        for column in [&mut out.threads, &mut out.dates, &mut out.sizes] {
            for (value, bytes) in column.iter_mut().zip(rest.as_chunks().0) {
                *value = u32::from_le_bytes(*bytes);
            }
            rest = rest.get(SPAN * 4..).unwrap_or_default();
        }
        for (value, bytes) in out.first.iter_mut().zip(rest.as_chunks().0) {
            *value = u16::from_le_bytes(*bytes);
        }
        let bits = rest.get(SPAN * 2..).unwrap_or_default();
        for (value, byte) in out.bits.iter_mut().zip(bits) {
            *value = *byte;
        }
        let more = more.as_chunks().0.iter();
        out.more = more
            .map(|[slot, a, b, c, d]| (*slot, u32::from_le_bytes([*a, *b, *c, *d])))
            .collect();
        Ok(out)
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(FIXED + self.more.len() * 5);
        for column in [&self.threads, &self.dates, &self.sizes] {
            column.iter().for_each(|v| out.extend(v.to_le_bytes()));
        }
        self.first.iter().for_each(|v| out.extend(v.to_le_bytes()));
        out.extend(self.bits);
        for (slot, place) in &self.more {
            out.push(*slot);
            out.extend(place.to_le_bytes());
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.threads.iter().all(|t| *t == 0)
    }

    pub fn get(&self, slot: usize) -> Fact {
        let slot = slot % SPAN;
        Fact {
            thread: self.threads[slot],
            date: self.dates[slot],
            size: self.sizes[slot],
            bits: self.bits[slot],
            places: self.places(slot).collect(),
        }
    }

    pub fn set(&mut self, slot: usize, fact: &Fact) {
        let slot = slot % SPAN;
        self.threads[slot] = fact.thread;
        self.dates[slot] = fact.date;
        self.sizes[slot] = fact.size;
        self.bits[slot] = fact.bits;
        let first = fact.places.first().and_then(|p| u16::try_from(*p).ok());
        self.first[slot] = first.unwrap_or(0);
        let rest = fact.places.iter().skip(usize::from(first.is_some()));
        // Slots are below SPAN, which is all that a byte can hold.
        let key = slot as u8;
        let from = self.more.partition_point(|(s, _)| *s < key);
        let to = self.more.partition_point(|(s, _)| *s <= key);
        self.more.splice(from..to, rest.map(|p| (key, *p)));
    }

    /// Where a message is. For one in the outbox, this is its account.
    pub fn places(&self, slot: usize) -> impl Iterator<Item = u32> {
        let slot = slot % SPAN;
        let first = Some(u32::from(self.first[slot])).filter(|p| *p != 0);
        let from = self.more.partition_point(|(s, _)| usize::from(*s) < slot);
        let more = self.more.get(from..).unwrap_or_default().iter();
        first.into_iter().chain(
            more.take_while(move |(s, _)| usize::from(*s) == slot)
                .map(|(_, p)| *p),
        )
    }

    /// Those that exist.
    pub fn exists(&self) -> Mask {
        Mask::of(|slot| self.threads[slot] != 0)
    }

    /// Those with this bit.
    pub fn with(&self, bit: u8) -> Mask {
        Mask::of(|slot| self.bits[slot] & bit != 0)
    }
}

/// A set of messages of one block.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Mask([u64; SPAN / 64]);

impl Mask {
    pub const NONE: Self = Self([0; SPAN / 64]);
    pub const ALL: Self = Self([u64::MAX; SPAN / 64]);

    /// Those slots for which `f` says yes.
    pub fn of(mut f: impl FnMut(usize) -> bool) -> Self {
        let mut out = Self::NONE;
        for (part, bits) in out.0.iter_mut().enumerate() {
            for bit in 0..64 {
                *bits |= u64::from(f(part * 64 + bit)) << bit;
            }
        }
        out
    }

    pub fn insert(&mut self, slot: usize) {
        if let Some(bits) = self.0.get_mut(slot / 64) {
            *bits |= 1 << (slot % 64);
        }
    }

    pub fn contains(&self, slot: usize) -> bool {
        self.0
            .get(slot / 64)
            .is_some_and(|bits| bits >> (slot % 64) & 1 != 0)
    }

    /// The slots in it, ascending.
    pub fn iter(self) -> impl Iterator<Item = usize> {
        self.0.into_iter().enumerate().flat_map(|(part, mut bits)| {
            std::iter::from_fn(move || {
                let next = bits.trailing_zeros() as usize;
                bits &= bits.wrapping_sub(1);
                (next < 64).then_some(part * 64 + next)
            })
        })
    }

    fn zip(self, other: Self, f: impl Fn(u64, u64) -> u64) -> Self {
        let mut out = self;
        for (a, b) in out.0.iter_mut().zip(other.0) {
            *a = f(*a, b);
        }
        out
    }
}

impl BitAnd for Mask {
    type Output = Self;
    fn bitand(self, other: Self) -> Self {
        self.zip(other, |a, b| a & b)
    }
}

impl BitOr for Mask {
    type Output = Self;
    fn bitor(self, other: Self) -> Self {
        self.zip(other, |a, b| a | b)
    }
}

impl Not for Mask {
    type Output = Self;
    fn not(self) -> Self {
        Self(self.0.map(|bits| !bits))
    }
}

/// Ids per part of [`Marks`].
const PART: u32 = 4096;

/// A set of ids. Takes a bit for each, in parts where there are any. Ids are numbered one after the
/// other, so that is little even for all conversations of a large mailbox.
#[derive(Debug, Clone, Default)]
pub(super) struct Marks(Vec<Option<Box<[u64; PART as usize / 64]>>>);

impl Marks {
    /// Whether it was not in there before.
    pub fn insert(&mut self, id: u32) -> bool {
        let (part, within) = ((id / PART) as usize, id % PART);
        if self.0.len() <= part {
            self.0.resize(part + 1, None);
        }
        let Some(part) = self.0.get_mut(part) else {
            return false;
        };
        let part = part.get_or_insert_with(|| Box::new([0; PART as usize / 64]));
        let Some(bits) = part.get_mut(within as usize / 64) else {
            return false;
        };
        let bit = 1 << (within % 64);
        let new = *bits & bit == 0;
        *bits |= bit;
        new
    }

    pub fn contains(&self, id: u32) -> bool {
        let part = self.0.get((id / PART) as usize).and_then(Option::as_ref);
        let bits = part.and_then(|p| p.get((id % PART) as usize / 64));
        bits.is_some_and(|bits| bits >> (id % 64) & 1 != 0)
    }

    pub fn len(&self) -> usize {
        let parts = self.0.iter().flatten();
        parts
            .flat_map(|p| p.iter())
            .map(|bits| bits.count_ones() as usize)
            .sum()
    }
}

impl FromIterator<u32> for Marks {
    fn from_iter<T: IntoIterator<Item = u32>>(ids: T) -> Self {
        let mut out = Self::default();
        ids.into_iter().for_each(|id| _ = out.insert(id));
        out
    }
}
