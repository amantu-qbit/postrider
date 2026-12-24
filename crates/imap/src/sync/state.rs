//! What has to be known to find out what is new.

use super::digest::Blocks;
use crate::wire::{response::MailboxStatus, set::parse_set};
use pr_types::{Error, Result, SyncState, Timestamp, UidRange, UidSet};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

const VERSION: u32 = 1;

/// The state of one mailbox. It describes a moment, the *snapshot*: when the mailbox was opened
/// last. What has happened since does not matter until the next time.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct State {
    #[serde(rename = "v")]
    version: u32,
    #[serde(rename = "uv")]
    pub uidvalidity: u32,
    /// Everything from here on is new. This is the number after that of the last message, and not
    /// the server's UIDNEXT: see [`ends_at`](Self::ends_at).
    pub next: u32,
    /// UIDNEXT, if it is more than `next`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub announced: Option<u32>,
    /// `next` when it all began. What is above are arrivals, which `sync` brings. What is below is
    /// for `backfill`.
    pub begun: u32,
    /// The store has everything there is in these ranges, and hears of every change. Messages
    /// marked as deleted are not there for it, and which ones these are is not noted here: the
    /// store knows what it has.
    #[serde(serialize_with = "write_set", deserialize_with = "read_set")]
    pub covered: UidSet,
    /// HIGHESTMODSEQ. `None` if there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modseq: Option<u64>,
    /// How many messages the mailbox had, all of them.
    pub exists: u32,
    /// Messages received before this were left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since: Option<Timestamp>,
    /// Without mod-sequences: the flags as they were.
    #[serde(skip_serializing_if = "Blocks::is_empty")]
    pub blocks: Blocks,
    /// Without mod-sequences: the server does not list all keywords that are in use, so a search
    /// for each of them would not find every change.
    #[serde(skip_serializing_if = "is_false")]
    pub unlisted: bool,
    /// Without mod-sequences: when the flags were compared the last time.
    #[serde(skip_serializing_if = "is_zero")]
    pub checked: Timestamp,
    /// What `STATUS` said before the snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<Seen>,
    /// Google: only messages with one of these labels were taken.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
}

/// Identifies a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Moment {
    uidvalidity: u32,
    next: u32,
    modseq: Option<u64>,
    exists: u32,
    checked: Timestamp,
    since: Option<Timestamp>,
}

/// The parts of a `STATUS` that change when something happens.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Seen {
    n: Option<u32>,
    m: Option<u32>,
    u: Option<u32>,
    q: Option<u64>,
}

impl Seen {
    pub fn same_unseen(&self, now: &MailboxStatus) -> bool {
        self.u == now.unseen
    }
}

impl From<&MailboxStatus> for Seen {
    fn from(s: &MailboxStatus) -> Self {
        Self {
            n: s.uidnext,
            m: s.messages,
            u: s.unseen,
            q: s.modseq,
        }
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero(n: &i64) -> bool {
    *n == 0
}

fn write_set<S: Serializer>(set: &UidSet, s: S) -> std::result::Result<S::Ok, S::Error> {
    s.serialize_str(&set.to_imap().unwrap_or_default())
}

fn read_set<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<UidSet, D::Error> {
    Ok(parse_set(String::deserialize(d)?.as_bytes()))
}

impl State {
    pub fn new(uidvalidity: u32, next: u32, since: Option<Timestamp>) -> Self {
        Self {
            version: VERSION,
            uidvalidity,
            next,
            begun: next,
            since,
            ..Self::default()
        }
    }

    /// Forgets what is covered, because messages from an earlier time are wanted now. The snapshot
    /// stays the same.
    pub fn start_over(&mut self, since: Option<Timestamp>) {
        let new = Self::new(self.uidvalidity, self.next, since);
        let old = std::mem::replace(self, new);
        (self.exists, self.modseq, self.announced) = (old.exists, old.modseq, old.announced);
        (self.status, self.labels) = (old.status, old.labels);
    }

    /// Nothing was found from `end` on, although the server has given out higher numbers. Usually
    /// that means that messages have come and gone. But Stalwart was seen to announce numbers whose
    /// messages it shows only a moment later, while somebody moves them in. So we look there again.
    pub fn ends_at(&mut self, end: u32) {
        if end < self.next {
            self.announced = self.announced.max(Some(self.next));
            self.next = end;
            self.begun = self.begun.min(end);
        }
    }

    /// Up to here no message was seen the last time.
    pub fn expects(&self) -> u32 {
        self.next.max(self.announced.unwrap_or(0))
    }

    /// From now on only messages with these labels are looked at. Returns whether everything with
    /// them has been looked at so far.
    pub fn restrict_to(&mut self, only: Option<&[String]>) -> bool {
        match (&mut self.labels, only) {
            (None, None) => true,
            (Some(_), None) => false,
            (None, Some(only)) => {
                self.labels = Some(only.to_vec());
                true
            }
            (Some(known), Some(only)) => {
                known.retain(|l| only.contains(l));
                known.len() == only.len()
            }
        }
    }

    pub fn decode(state: &SyncState) -> Result<Self> {
        let state: Self = state.decode()?;
        if state.version != VERSION || state.uidvalidity == 0 {
            return Err(Error::state_expired(
                "The sync state is from another version",
            ));
        }
        Ok(state)
    }

    pub fn moment(&self) -> Moment {
        let Self {
            uidvalidity,
            next,
            modseq,
            exists,
            checked,
            since,
            ..
        } = *self;
        Moment {
            uidvalidity,
            next,
            modseq,
            exists,
            checked,
            since,
        }
    }

    /// What is missing between two arrivals.
    pub fn gap(&self) -> Option<UidRange> {
        self.uncovered(self.begun.max(1), self.next)
    }

    /// What is not here yet and was there before we were.
    pub fn older(&self) -> Option<UidRange> {
        self.uncovered(1, self.begun)
    }

    /// From the lowest to the highest UID in `from..until` that is not covered. There may be
    /// islands in between.
    fn uncovered(&self, from: u32, until: u32) -> Option<UidRange> {
        let (mut first, mut last) = (from, until.checked_sub(1)?);
        for r in self.covered.ranges() {
            if r.first <= first && first <= r.last {
                first = r.last.checked_add(1)?;
            }
        }
        for r in self.covered.ranges().iter().rev() {
            if r.first <= last && last <= r.last {
                last = r.first.checked_sub(1)?;
            }
        }
        (first <= last).then_some(UidRange { first, last })
    }

    pub fn encode(&self) -> Result<SyncState> {
        SyncState::encode(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(s: &str) -> UidSet {
        parse_set(s.as_bytes())
    }

    fn show(r: Option<UidRange>) -> Option<(u32, u32)> {
        r.map(|r| (r.first, r.last))
    }

    #[test]
    fn gaps_of_both_kinds() {
        let mut s = State::new(1, 100, None);
        assert_eq!((show(s.gap()), show(s.older())), (None, Some((1, 99))));
        s.covered = set("60:99");
        assert_eq!((show(s.gap()), show(s.older())), (None, Some((1, 59))));
        s.next = 500;
        assert_eq!(show(s.gap()), Some((100, 499)));
        s.covered = set("60:99,450:499");
        assert_eq!(show(s.gap()), Some((100, 449)));
        s.covered = set("60:200,300:320,450:499");
        assert_eq!(show(s.gap()), Some((201, 449)));
        s.covered = set("60:499");
        assert_eq!(show(s.gap()), None);
        // The newest messages of the inbox on Google.
        s.covered = set("70,80:499");
        assert_eq!(show(s.older()), Some((1, 79)));
        s.covered = set("1:20,70,80:499");
        assert_eq!(show(s.older()), Some((21, 79)));
        s.covered = set("1:20,22:499");
        assert_eq!(show(s.older()), Some((21, 21)));
        s.covered = set("1:499");
        assert_eq!(show(s.older()), None);
        let empty = State::new(1, 1, None);
        assert_eq!((empty.gap(), empty.older()), (None, None));
    }

    #[test]
    fn the_end_is_where_the_last_message_is() {
        let mut s = State::new(1, 100, None);
        s.ends_at(100);
        assert_eq!(
            (s.next, s.begun, s.announced, s.expects()),
            (100, 100, None, 100)
        );
        s.ends_at(80);
        assert_eq!(
            (s.next, s.begun, s.announced, s.expects()),
            (80, 80, Some(100), 100)
        );
        s.ends_at(60);
        assert_eq!((s.next, s.begun, s.announced), (60, 60, Some(100)));
        assert_eq!(show(s.older()), Some((1, 59)));
        // What has come since the beginning stays an arrival.
        s.next = 90;
        s.ends_at(70);
        assert_eq!((s.next, s.begun), (70, 60));
        assert_eq!(show(s.gap()), Some((60, 69)));
        s.ends_at(1);
        assert_eq!((s.gap(), s.older()), (None, None));
    }

    #[test]
    fn it_is_small_and_comes_back() {
        let mut s = State::new(7, 100_000, Some(5));
        s.covered = set("50000:99999");
        s.modseq = Some(u64::MAX >> 1);
        let bytes = s.encode().unwrap();
        assert!(bytes.0.len() < 150, "{}", String::from_utf8_lossy(&bytes.0));
        assert_eq!(State::decode(&bytes).unwrap(), s);
        for bad in [
            &b""[..],
            b"{}",
            b"{\"v\":99,\"uv\":1}",
            b"[]",
            b"{\"v\":1,\"uv\":1,\"covered\":5}",
        ] {
            let e = State::decode(&SyncState(bad.to_vec())).unwrap_err();
            assert_eq!(e.kind, pr_types::ErrorKind::StateExpired);
        }
    }

    #[test]
    fn labels_that_are_added_have_to_be_looked_for() {
        let l = |s: &str| s.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let mut s = State::new(1, 10, None);
        assert!(s.restrict_to(None));
        // Everything is here, so all with these labels is.
        assert!(s.restrict_to(Some(&l("a b c"))));
        assert!(s.restrict_to(Some(&l("a b"))));
        assert!(!s.restrict_to(Some(&l("b c"))));
        // Messages with `a` have been ignored since.
        assert_eq!(s.labels, Some(l("b")));
        assert!(!s.restrict_to(Some(&l("a b"))));
        assert!(!s.restrict_to(None));
    }
}
