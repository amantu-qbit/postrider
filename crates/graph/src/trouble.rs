//! Trouble that does not pass.
//!
//! A service of this size can fail for a single message or for the feed of a single folder for days,
//! while everything else works. That must not keep new mail from coming in. But most failures are
//! over a moment later, and then nothing may have been skipped because of them. So we count: what
//! fails again and again, while something else works, is done without.

use pr_types::Timestamp;
use std::collections::HashMap;

/// So often in a row something may fail. Each time there have been several attempts already, and the
/// engine has waited in between.
const PATIENCE: u32 = 3;
/// More than this and it is not about single things any more.
const MAX_COUNTED: usize = 2000;
/// Every link that expires costs a new pass over the folder. After so many of them within a day, the
/// folder does without a feed for the rest of it.
const MAX_EXPIRED: u32 = 3;
const DAY: Timestamp = 24 * 3600;

/// What went wrong how often, for as long as the account is connected.
#[derive(Default)]
pub(crate) struct Trouble {
    /// By the id of the message or folder.
    failed: HashMap<String, u32>,
    /// How many links have expired since when, by folder.
    expired: HashMap<String, (Timestamp, u32)>,
}

impl Trouble {
    /// Whether it has failed so often now that it is better to do without.
    pub fn failed(&mut self, what: &str) -> bool {
        if self.failed.len() >= MAX_COUNTED && !self.failed.contains_key(what) {
            self.failed.clear();
        }
        let times = self.failed.entry(what.to_owned()).or_insert(0);
        *times = times.saturating_add(1);
        *times >= PATIENCE
    }

    pub fn worked(&mut self, what: &str) {
        self.failed.remove(what);
    }

    pub fn expired(&mut self, folder: &str, now: Timestamp) {
        let (since, times) = self.expired.entry(folder.to_owned()).or_insert((now, 0));
        if now - *since >= DAY {
            (*since, *times) = (now, 0);
        }
        *times = times.saturating_add(1);
    }

    /// Until when it is better not to ask for another link.
    pub fn too_often(&self, folder: &str, now: Timestamp) -> Option<Timestamp> {
        let (since, times) = self.expired.get(folder)?;
        Some(since + DAY).filter(|until| *times >= MAX_EXPIRED && *until > now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_that_do_not_last() {
        let mut t = Trouble::default();
        t.expired("F", 1000);
        t.expired("F", 2000);
        assert_eq!(t.too_often("F", 2000), None);
        t.expired("F", 3000);
        assert_eq!(
            (t.too_often("F", 3000), t.too_often("G", 3000)),
            (Some(1000 + DAY), None)
        );
        // The next day it gets another chance.
        assert_eq!(t.too_often("F", 1000 + DAY), None);
        t.expired("F", 1000 + DAY);
        assert_eq!(t.too_often("F", 1000 + DAY), None);
    }

    #[test]
    fn only_failures_in_a_row_count() {
        let mut t = Trouble::default();
        assert_eq!([t.failed("a"), t.failed("a"), t.failed("b")], [false; 3]);
        t.worked("a");
        assert_eq!(
            [t.failed("a"), t.failed("a"), t.failed("a"), t.failed("a")],
            [false, false, true, true]
        );
        for n in 0..3 * MAX_COUNTED {
            assert!(!t.failed(&n.to_string()));
        }
        assert!(t.failed.len() <= MAX_COUNTED);
    }
}
