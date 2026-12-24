//! Finding changed flags where the server does not keep track of changes.
//!
//! Asking for the flags of all messages each time would work, but costs megabytes in a large
//! mailbox. Instead we remember the flags in condensed form: the messages are divided into at most
//! 128 blocks of neighbours, and for each block there is a number made from its messages and their
//! flags. A few searches (`UNSEEN`, `FLAGGED` and so on), whose results are short, are enough to
//! calculate the numbers again. Only the flags of blocks with a different number are fetched.
//!
//! The number of a block is a sum, one hash for each flag of each message. So the order does not
//! matter, messages can be added one by one, and two blocks can be joined.

use pr_types::{Flags, UidRange, UidSet};
use serde::{Deserialize, Serialize};

const MOST_BLOCKS: usize = 128;
/// Smaller blocks are not worth it.
const SMALLEST: u32 = 50;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Blocks(Vec<Block>);

/// `(first UID, number of messages, sum)`. It ends where the next one begins, and its first UID was
/// that of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Block(u32, u32, u64);

/// A flag in the sum. `SEEN` is there as its opposite, because fewer messages have that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mark(u64);

impl Mark {
    pub const UNSEEN: Self = Self(1);
    pub const FLAGGED: Self = Self(2);
    pub const ANSWERED: Self = Self(3);
    pub const DRAFT: Self = Self(4);
    pub const DELETED: Self = Self(5);

    /// Case makes no difference.
    pub fn keyword(word: &str) -> Self {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for b in word.bytes() {
            hash = (hash ^ u64::from(b.to_ascii_lowercase())).wrapping_mul(0x0100_0000_01b3);
        }
        Self(hash | 1 << 63)
    }

    fn at(self, uid: u32) -> u64 {
        // SplitMix64, which spreads small differences over all bits.
        let mut z = (self.0 ^ u64::from(uid).rotate_left(32)).wrapping_add(0x9e37_79b9_7f4a_7c15);
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
}

/// What one message adds to the sum. `keywords` are those without a flag of their own.
pub(crate) fn digest(uid: u32, flags: Flags, keywords: &[String]) -> u64 {
    let system = [
        (Mark::UNSEEN, !flags.contains(Flags::SEEN)),
        (Mark::FLAGGED, flags.contains(Flags::FLAGGED)),
        (Mark::ANSWERED, flags.contains(Flags::ANSWERED)),
        (Mark::DRAFT, flags.contains(Flags::DRAFT)),
        (Mark::DELETED, flags.contains(Flags::DELETED)),
    ];
    let system = system.into_iter().filter_map(|(m, on)| on.then_some(m));
    // The others are keywords, and `keyword` is `None` for those above.
    let known = flags.iter().filter_map(Flags::keyword).map(Mark::keyword);
    let marks = system
        .chain(known)
        .chain(keywords.iter().map(|k| Mark::keyword(k)));
    marks.fold(0, |sum, m| sum.wrapping_add(m.at(uid)))
}

impl Blocks {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// The block a UID belongs to.
    fn index(&self, uid: u32) -> Option<usize> {
        self.0.partition_point(|b| b.0 <= uid).checked_sub(1)
    }

    /// Takes in a message that was not there.
    pub fn add(&mut self, uid: u32, digest: u64) {
        let total = self.0.iter().fold(0_u32, |n, b| n.saturating_add(b.1));
        let size = SMALLEST.max(total / 64);
        let at = self.index(uid);
        let last = self.0.len().checked_sub(1);
        let full = |b: Option<&Block>| b.is_none_or(|b| b.1 >= size);
        let new = Block(uid, 1, digest);
        match at {
            // Below all others: the first block grows downwards, or a new one begins.
            None if full(self.0.first()) => self.0.insert(0, new),
            None => {
                if let Some(first) = self.0.first_mut() {
                    *first = Block(uid, first.1.saturating_add(1), first.2.wrapping_add(digest));
                }
            }
            Some(i) if at == last && full(self.0.get(i)) => self.0.push(new),
            Some(i) => {
                if let Some(b) = self.0.get_mut(i) {
                    *b = Block(b.0, b.1.saturating_add(1), b.2.wrapping_add(digest));
                }
            }
        }
        if self.0.len() > MOST_BLOCKS {
            self.0 = self
                .0
                .chunks(2)
                .filter_map(|two| {
                    two.iter()
                        .copied()
                        .reduce(|a, b| Block(a.0, a.1.saturating_add(b.1), a.2.wrapping_add(b.2)))
                })
                .collect();
        }
    }

    /// Divides these ranges, for messages that are there but have not been counted.
    pub fn cover(&mut self, covered: &UidSet) {
        let (Some(first), Some(last)) = (covered.first(), covered.last()) else {
            return;
        };
        let step = (last.saturating_sub(first) / 64).max(SMALLEST);
        let firsts = (0..=64_u32).map_while(|i| {
            first
                .checked_add(step.checked_mul(i)?)
                .filter(|uid| *uid <= last)
        });
        self.0 = firsts.map(|uid| Block(uid, 0, 0)).collect();
    }

    /// First UIDs, in ascending order.
    pub fn firsts(&self) -> impl Iterator<Item = u32> + '_ {
        self.0.iter().map(|b| b.0)
    }

    /// The UIDs of block `i`, if `next` is where all of them end.
    pub fn range(&self, i: usize, next: u32) -> Option<UidRange> {
        let first = self.0.get(i)?.0;
        let end = i
            .checked_add(1)
            .and_then(|i| self.0.get(i))
            .map_or(next, |b| b.0);
        Some(UidRange {
            first,
            last: end.checked_sub(1)?.max(first),
        })
    }

    /// How many messages block `i` has.
    pub fn count(&self, i: usize) -> Option<u32> {
        self.0.get(i).map(|b| b.1)
    }

    pub fn sum(&self, i: usize) -> Option<u64> {
        self.0.get(i).map(|b| b.2)
    }

    /// Notes what was found in block `i`. A block without messages stays until it is dropped with
    /// [`tidy`](Self::tidy), so that the others keep their places.
    pub fn set(&mut self, i: usize, count: u32, sum: u64) {
        if let Some(b) = self.0.get_mut(i) {
            *b = Block(b.0, count, sum);
        }
    }

    /// The first UID of a block should be that of a message.
    pub fn set_first(&mut self, i: usize, uid: u32) {
        if let Some(b) = self.0.get_mut(i) {
            b.0 = uid;
        }
    }

    pub fn tidy(&mut self) {
        self.0.retain(|b| b.1 > 0);
    }

    /// The sums that follow from the results of searches: each flag with the messages that have it,
    /// in ascending order.
    pub fn sums(&self, found: impl Iterator<Item = (Mark, u32)>) -> Vec<u64> {
        let mut sums = vec![0_u64; self.0.len()];
        for (mark, uid) in found {
            if let Some(sum) = self.index(uid).and_then(|i| sums.get_mut(i)) {
                *sum = sum.wrapping_add(mark.at(uid));
            }
        }
        sums
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    type Mailbox = BTreeMap<u32, (Flags, Vec<String>)>;

    fn build(m: &Mailbox) -> Blocks {
        let mut b = Blocks::default();
        for (uid, (flags, words)) in m.iter().rev() {
            b.add(*uid, digest(*uid, *flags, words));
        }
        b
    }

    /// What the searches of a server would find.
    fn search(m: &Mailbox) -> Vec<(Mark, u32)> {
        let mut found = Vec::new();
        let mut all = |mark, has: &dyn Fn(Flags, &[String]) -> bool| {
            found.extend(
                m.iter()
                    .filter(|(_, (flags, words))| has(*flags, words))
                    .map(|(uid, _)| (mark, *uid)),
            );
        };
        all(Mark::UNSEEN, &|f, _| !f.contains(Flags::SEEN));
        all(Mark::FLAGGED, &|f, _| f.contains(Flags::FLAGGED));
        all(Mark::ANSWERED, &|f, _| f.contains(Flags::ANSWERED));
        all(Mark::DRAFT, &|f, _| f.contains(Flags::DRAFT));
        all(Mark::DELETED, &|f, _| f.contains(Flags::DELETED));
        all(Mark::keyword("$FORWARDED"), &|f, _| {
            f.contains(Flags::FORWARDED)
        });
        all(Mark::keyword("WORK"), &|_, words| {
            words.iter().any(|w| w == "work")
        });
        found
    }

    fn mailbox(n: u32) -> Mailbox {
        (1..=n)
            .map(|i| {
                let mut flags = Flags::from_bits_truncate(if i % 7 == 0 { 0 } else { 1 });
                flags.set(Flags::FLAGGED, i % 11 == 0);
                flags.set(Flags::FORWARDED, i % 13 == 0);
                (
                    i * 3,
                    (
                        flags,
                        if i % 17 == 0 {
                            vec!["work".to_owned()]
                        } else {
                            Vec::new()
                        },
                    ),
                )
            })
            .collect()
    }

    fn differing(b: &Blocks, m: &Mailbox) -> Vec<usize> {
        let sums = b.sums(search(m).into_iter());
        (0..b.len())
            .filter(|i| b.sum(*i) != sums.get(*i).copied())
            .collect()
    }

    #[test]
    fn searches_and_flags_give_the_same_sums() {
        for n in [0, 1, 49, 51, 5000] {
            let m = mailbox(n);
            let b = build(&m);
            assert_eq!(differing(&b, &m), Vec::<usize>::new());
            assert!(b.len() <= MOST_BLOCKS);
            assert_eq!((0..b.len()).filter_map(|i| b.count(i)).sum::<u32>(), n);
        }
    }

    /// Any single change is seen, and only in the block where it happened.
    #[test]
    fn every_change_shows_in_its_block() {
        let before = mailbox(20_000);
        let b = build(&before);
        assert!(b.len() > 60, "{}", b.len());
        for uid in [3, 30_000, 60_000] {
            for change in [
                Flags::SEEN,
                Flags::FLAGGED,
                Flags::ANSWERED,
                Flags::DRAFT,
                Flags::DELETED,
                Flags::FORWARDED,
            ] {
                let mut m = before.clone();
                m.get_mut(&uid).unwrap().0.toggle(change);
                let at = differing(&b, &m);
                assert_eq!(at.len(), 1, "{uid} {change:?}");
                let range = b.range(at[0], 60_001).unwrap();
                assert!(range.first <= uid && uid <= range.last && range.last - range.first < 3000);
            }
            let mut m = before.clone();
            m.get_mut(&uid).unwrap().1.push("work".into());
            assert_eq!(differing(&b, &m).len(), 1);
        }
        // Two messages exchange their flags.
        let mut m = before.clone();
        m.get_mut(&300).unwrap().0.insert(Flags::FLAGGED);
        m.get_mut(&(33 * 3)).unwrap().0.remove(Flags::FLAGGED);
        assert!(!differing(&b, &m).is_empty());
    }

    #[test]
    fn it_grows_at_both_ends_and_in_the_middle() {
        let m = mailbox(3000);
        let mut b = Blocks::default();
        let (low, rest): (Vec<_>, Vec<_>) = m.iter().partition(|(uid, _)| **uid < 3000);
        let (middle, high): (Vec<_>, Vec<_>) = rest.into_iter().partition(|(uid, _)| **uid < 6000);
        for (uid, (f, w)) in high
            .iter()
            .chain(middle.iter().rev())
            .chain(low.iter().rev())
        {
            b.add(**uid, digest(**uid, *f, w));
        }
        assert_eq!(differing(&b, &m), Vec::<usize>::new());
        assert_eq!(b.firsts().next(), Some(3));
        assert!(b.firsts().is_sorted());
        let json = serde_json::to_string(&b).unwrap();
        assert!(json.len() < 5000, "{}", json.len());
        assert_eq!(serde_json::from_str::<Blocks>(&json).unwrap(), b);
    }
}
