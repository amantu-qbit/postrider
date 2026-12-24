//! Two lists of filters that have been one.
//!
//! The filters of an account are kept on its server and on each computer that uses it, and can be changed
//! in all these places. When this computer looks at the server, it knows three lists: its own, the one that is
//! there, and what both were when they were last the same ([`Base`]). A filter that differs from the base on
//! one side only was changed on that side, and that counts. If both sides have changed it, the change that
//! was made here wins, because the user sees it here.
//!
//! Two computers can write at the same moment, and then one script takes the place of the other without
//! either of them noticing. Every script says from which ones it was made, so whoever finds it can tell
//! whether his own change is missing in it because somebody took it back or because nobody has ever seen
//! it: the base is always the last script that both sides know.

use super::compose::Entry;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// A list of filters that was on the server: their names and what they were, in their order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Base {
    /// Which script it was.
    pub stamp: String,
    /// Key and digest.
    pub filters: Vec<(String, String)>,
}

/// Filters of a script that were not taken over, and what exists here under their names instead.
pub(super) type LeftOut = HashMap<String, Option<String>>;

impl Base {
    /// What is the same on both sides once this script is there. For filters that were left out it is
    /// what exists here, so that they still count as changed there the next time.
    pub fn of(stamp: &str, script: &[Entry], left_out: &LeftOut) -> Self {
        let digest = |e: &Entry| match left_out.get(&e.key) {
            Some(here) => here.clone(),
            None => Some(e.shared.digest()),
        };
        Self {
            stamp: stamp.to_owned(),
            filters: script
                .iter()
                .filter_map(|e| Some((e.key.clone(), digest(e)?)))
                .collect(),
        }
    }

    fn digests(&self) -> HashMap<&str, &str> {
        let all = self.filters.iter();
        all.map(|(k, d)| (k.as_str(), d.as_str())).collect()
    }
}

/// Give filters of this computer that are on the server as well the names they have there: somebody has
/// made the same one twice, or has deleted it and thought better of it. Returns the old and the new names.
pub(super) fn recognise(
    base: Option<&Base>,
    ours: &mut [Entry],
    theirs: &[Entry],
) -> Vec<(String, String)> {
    let known: HashSet<&str> = base
        .iter()
        .flat_map(|b| b.filters.iter().map(|(k, _)| k.as_str()))
        .collect();
    let named_there: HashSet<&str> = theirs.iter().map(|e| e.key.as_str()).collect();
    let mut taken: HashSet<String> = ours.iter().map(|e| e.key.clone()).collect();
    let mut out = Vec::new();
    for own in ours {
        if known.contains(own.key.as_str()) || named_there.contains(own.key.as_str()) {
            continue;
        }
        let same = |t: &&Entry| !taken.contains(&t.key) && t.shared.digest() == own.shared.digest();
        if let Some(same) = theirs.iter().find(same) {
            taken.insert(same.key.clone());
            let former = std::mem::replace(&mut own.key, same.key.clone());
            out.push((former, same.key.clone()));
            own.shared.homes.clone_from(&same.shared.homes);
        }
    }
    out
}

/// What both sides should have.
pub(super) fn merge(base: Option<&Base>, ours: &[Entry], theirs: &[Entry]) -> Vec<Entry> {
    let before = base.map(Base::digests).unwrap_or_default();
    let (here, there) = (by_key(ours), by_key(theirs));
    let mut kept: HashMap<&str, &Entry> = HashMap::new();
    for key in here.keys().chain(there.keys()) {
        let (own, other) = (here.get(key).copied(), there.get(key).copied());
        let was = before.get(key).copied();
        let is_as_before = |e: Option<&Entry>| e.map(|e| e.shared.digest()).as_deref() == was;
        // Without a base, whatever exists somewhere is kept.
        let wins = match (own, other) {
            (Some(own), Some(other)) if is_as_before(Some(own)) => {
                debug_assert_eq!(own.key, other.key);
                Some(other)
            }
            (Some(own), None) if was.is_some() && is_as_before(Some(own)) => None,
            (Some(own), _) => Some(own),
            (None, Some(other)) if was.is_none() => Some(other),
            // Deleted here, whatever somebody else has made of it.
            (None, _) => None,
        };
        if let Some(e) = wins {
            kept.insert(key, e);
        }
    }

    let keys = |all: &[Entry]| all.iter().map(|e| e.key.clone()).collect::<Vec<_>>();
    let old: Vec<String> = base
        .iter()
        .flat_map(|b| b.filters.iter().map(|(k, _)| k.clone()))
        .collect();
    let order = order(&old, &keys(ours), &keys(theirs), base.is_some());
    order
        .iter()
        .filter_map(|key| kept.get(key.as_str()).copied().cloned())
        .collect()
}

fn by_key(all: &[Entry]) -> HashMap<&str, &Entry> {
    all.iter().map(|e| (e.key.as_str(), e)).collect()
}

/// All names of both sides, in the order that somebody has given them since the last time.
fn order(base: &[String], ours: &[String], theirs: &[String], has_base: bool) -> Vec<String> {
    let sets = [ours, theirs, base].map(|all| all.iter().collect::<HashSet<_>>());
    let in_all = |k: &&String| sets.iter().all(|s| s.contains(k));
    let is_as_before = |all: &[String]| all.iter().filter(in_all).eq(base.iter().filter(in_all));
    let (leads, follows) = if is_as_before(ours) || !has_base {
        (theirs, ours)
    } else {
        (ours, theirs)
    };
    if !has_base {
        // Two lists that have nothing to do with each other.
        let known: HashSet<&String> = leads.iter().collect();
        let more = follows.iter().filter(|k| !known.contains(k));
        return leads.iter().chain(more).cloned().collect();
    }
    // What only the other side has goes behind what it is behind there.
    let known: HashSet<&String> = leads.iter().collect();
    let mut behind: HashMap<Option<&String>, Vec<&String>> = HashMap::new();
    let mut last = None;
    for key in follows {
        if known.contains(key) {
            last = Some(key);
        } else {
            behind.entry(last).or_default().push(key);
        }
    }
    let mut out = Vec::with_capacity(leads.len() + follows.len());
    out.extend(behind.remove(&None).into_iter().flatten().cloned());
    for key in leads {
        out.push(key.clone());
        out.extend(behind.remove(&Some(key)).into_iter().flatten().cloned());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::shared::{Deed, Home, Shared};
    use super::*;

    fn entry(key: &str, query: &str) -> Entry {
        Entry {
            key: key.into(),
            shared: Shared {
                name: String::new(),
                on: true,
                query: query.into(),
                deeds: vec![Deed::Star],
                stop: false,
                homes: vec![Home {
                    device: "a".into(),
                    since: 0,
                }],
            },
        }
    }

    /// `a1 b2`: the filter `a` looks for `1`, and `b` for `2`.
    fn list(text: &str) -> Vec<Entry> {
        let one = |t: &str| entry(&t[..1], &t[1..]);
        text.split_whitespace().map(one).collect()
    }

    fn base_of(text: &str) -> Base {
        Base::of("s", &list(text), &LeftOut::new())
    }

    fn text(all: &[Entry]) -> String {
        let one = |e: &Entry| format!("{}{}", e.key, e.shared.query);
        all.iter().map(one).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn what_was_changed_on_one_side_counts() {
        for (base, ours, theirs, expected) in [
            // Nothing, or the same on both sides.
            ("a1 b1", "a1 b1", "a1 b1", "a1 b1"),
            ("a1 b1", "a2 b1", "a2 b1", "a2 b1"),
            ("a1 b1", "b1", "b1", "b1"),
            // Changed, deleted, new.
            ("a1 b1", "a2 b1", "a1 b1", "a2 b1"),
            ("a1 b1", "a1 b1", "a2 b1", "a2 b1"),
            ("a1 b1", "b1", "a1 b1", "b1"),
            ("a1 b1", "a1 b1", "b1", "b1"),
            ("a1 b1", "a1 b1 c1", "a1 b1", "a1 b1 c1"),
            ("a1 b1", "a1 b1", "a1 c1 b1", "a1 c1 b1"),
            // Both, but not the same filter.
            ("a1 b1", "a2 b1", "a1 b2", "a2 b2"),
            ("a1 b1", "a2 b1", "a1", "a2"),
            ("a1 b1", "a1 b1 c1", "a1 b1 d1", "a1 b1 c1 d1"),
            // Both the same one: here wins.
            ("a1 b1", "a2 b1", "a3 b1", "a2 b1"),
            ("a1 b1", "a2 b1", "b1", "a2 b1"),
            ("a1 b1", "b1", "a2 b1", "b1"),
            // Everything.
            ("a1 b1", "", "a1 b1", ""),
            ("a1 b1", "a1 b1", "", ""),
            ("a1 b1", "a2", "", "a2"),
            ("a1", "a1 b1", "", "b1"),
        ] {
            let base = base_of(base);
            let merged = merge(Some(&base), &list(ours), &list(theirs));
            assert_eq!(text(&merged), expected, "{base:?}, {ours}, {theirs}");
        }
    }

    #[test]
    fn an_order_is_kept_wherever_it_was_made() {
        for (base, ours, theirs, expected) in [
            ("a b c", "c a b", "a b c", "c a b"),
            ("a b c", "a b c", "c a b", "c a b"),
            // Here wins.
            ("a b c", "b a c", "c b a", "b a c"),
            // New ones go along with those they were put behind.
            ("a b c", "c a b", "a x b c y", "c y a x b"),
            ("a b c", "a x b c", "c b a", "c b a x"),
            ("a b", "x a b", "b a", "x b a"),
            // One of them is gone, which is no other order.
            ("a b c", "a c", "c a b", "c a"),
            ("a b c", "b c a", "a c", "c a"),
        ] {
            let base = base_of(base);
            let merged = merge(Some(&base), &list(ours), &list(theirs));
            assert_eq!(text(&merged), expected, "{base:?}, {ours}, {theirs}");
        }
    }

    #[test]
    fn without_a_common_past_nothing_is_lost() {
        assert_eq!(text(&merge(None, &[], &list("a1 b1"))), "a1 b1");
        assert_eq!(text(&merge(None, &list("a1 b1"), &[])), "a1 b1");
        assert_eq!(
            text(&merge(None, &list("c1 d1"), &list("a1 b1"))),
            "a1 b1 c1 d1"
        );
        assert_eq!(
            text(&merge(None, &list("a1 c1"), &list("a2 b1"))),
            "a1 b1 c1"
        );
    }

    #[test]
    fn the_same_filter_is_recognised_under_another_name() {
        // Made on two computers before they have heard of each other.
        let mut ours = list("x1 y2 z3");
        let theirs = list("a2 b1 c4");
        let names = recognise(None, &mut ours, &theirs);
        let expected = [("x", "b"), ("y", "a")].map(|(a, b)| (a.to_owned(), b.to_owned()));
        assert_eq!(names, expected);
        assert_eq!(text(&merge(None, &ours, &theirs)), "a2 b1 c4 z3");

        // Deleted, and then the deletion was undone.
        let base = base_of("a1 b2");
        let mut ours = list("b2 n1");
        recognise(Some(&base), &mut ours, &list("a1 b2"));
        assert_eq!(text(&merge(Some(&base), &ours, &list("a1 b2"))), "b2 a1");

        // Two that are the same are two.
        let mut ours = list("x1 y1");
        assert_eq!(recognise(None, &mut ours, &list("a1")).len(), 1);
        assert_eq!(text(&merge(None, &ours, &list("a1"))), "a1 y1");

        // One that is there already keeps its name.
        let mut ours = list("a1 b2");
        assert_eq!(recognise(None, &mut ours, &list("c1 a1")), []);
    }

    #[test]
    fn what_was_left_out_is_taken_over_the_next_time() {
        // `a` was changed there and `c` is new there, but both name a folder that is not known here yet.
        let script = list("a2 b1 c1");
        let here = list("a1 b1");
        let old = Some(here[0].shared.digest());
        let left_out = LeftOut::from([("a".into(), old), ("c".into(), None)]);
        let base = Base::of("t", &script, &left_out);
        assert_eq!(text(&merge(Some(&base), &here, &script)), "a2 b1 c1");
        // Unless they are changed or deleted here in the meantime.
        assert_eq!(
            text(&merge(Some(&base), &list("a3 b1"), &script)),
            "a3 b1 c1"
        );
        assert_eq!(text(&merge(Some(&base), &list("b1"), &script)), "b1 c1");
    }

    #[test]
    fn whoever_forwards_is_not_what_makes_a_filter_another_one() {
        let mut theirs = list("a1");
        theirs[0].shared.homes[0].device = "somebody else".into();
        let mut ours = list("x1");
        assert_eq!(recognise(None, &mut ours, &theirs).len(), 1);
        assert_eq!(ours, theirs);
    }

    /// Random changes on two sides, in the worst order: whatever only one side has changed survives.
    #[test]
    fn no_change_of_one_side_is_ever_lost() {
        let mut n: u64 = 7;
        let mut dice = |sides: u64| {
            n = n
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (n >> 33) % sides
        };
        for round in 0..3000 {
            let old: Vec<Entry> = (0..dice(6)).map(|k| entry(&format!("k{k}"), "0")).collect();
            let base = Base::of("s", &old, &LeftOut::new());
            let mut change = |side: u64| {
                let (mut all, mut touched) = (old.clone(), HashMap::new());
                for step in 0..dice(4) {
                    match dice(3) {
                        0 => {
                            let e = entry(&format!("n{side}{step}"), &format!("{round}{step}"));
                            touched.insert(e.key.clone(), Some(e.shared.query.clone()));
                            let at = dice(all.len() as u64 + 1);
                            all.insert(at as usize, e);
                        }
                        1 if !all.is_empty() => {
                            let at = dice(all.len() as u64) as usize;
                            all[at].shared.query = format!("{side}{round}{step}");
                            touched.insert(all[at].key.clone(), Some(all[at].shared.query.clone()));
                        }
                        2 if !all.is_empty() => {
                            let gone = all.remove(dice(all.len() as u64) as usize);
                            touched.insert(gone.key, None);
                        }
                        _ => {}
                    }
                }
                (all, touched)
            };
            let ((ours, here), (theirs, there)) = (change(1), change(2));
            let merged = merge(Some(&base), &ours, &theirs);
            let found = by_key(&merged);
            assert_eq!(found.len(), merged.len());
            for (key, wanted) in there.iter().chain(&here) {
                let is_conflict = here.contains_key(key) && there.contains_key(key);
                let wanted = if is_conflict { &here[key] } else { wanted };
                let is = found.get(key.as_str()).map(|e| e.shared.query.clone());
                assert_eq!(is, *wanted, "{key}: {base:?}, {ours:?}, {theirs:?}");
            }
            for e in &old {
                if !here.contains_key(&e.key) && !there.contains_key(&e.key) {
                    assert!(found.contains_key(e.key.as_str()));
                }
            }
            // The other side comes to the same result once ours is there.
            assert_eq!(
                merge(
                    Some(&Base::of("t", &theirs, &LeftOut::new())),
                    &theirs,
                    &merged
                ),
                merged
            );
        }
    }
}
