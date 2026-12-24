//! What is remembered between two calls of `sync` and `backfill`.
//!
//! The changes that `Email/changes` reports concern all mail of the account, so there is one state
//! for it. What has been read of the mail that was there before is described by *passes*: each one
//! goes from the newest message to the oldest and remembers where it is. Usually there is one, for
//! everything. A mailbox that is switched on later gets one of its own for the time that the first
//! one has already been through.

use crate::{dates, keywords};
use pr_types::{Error, Result, SyncScope, SyncState, Timestamp};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};

const VERSION: u8 = 1;
/// How long a mailbox we have announced counts as wanted although the engine does not name it. It
/// has to learn of it first.
const INTRODUCTION: i64 = 600;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct State {
    v: u8,
    pub account: String,
    /// Of `Email`: everything that happened before it has been reported.
    pub email: String,
    /// When the server was asked for it.
    #[serde(default)]
    pub asked_at: Timestamp,
    /// Of `Mailbox`. Never older than `email`, so whatever is in a mailbox that is not known at
    /// this point has got there since, and will be reported.
    pub mailbox: String,
    /// Mailboxes whose mail is kept.
    pub wanted: Vec<String>,
    /// The others.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub off: Vec<String>,
    /// Of the wanted ones, those the engine has not named yet, and when we announced them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub announced: Vec<(String, Timestamp)>,
    /// There are messages we did not report although they are in a wanted mailbox: some are about to be
    /// expunged, on others the server has failed. So what an update is about may be unknown to the
    /// store.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    /// The same for mail that was in mailboxes which have been switched on or deleted: nobody had
    /// read them, or the store has forgotten their mail along with them. It may have moved
    /// somewhere else before that, so this holds until a sync has begun afterwards and finished.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unsettled: bool,
    /// What was received before this has not been read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floor: Option<Timestamp>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub passes: Vec<Pass>,
}

/// What a pass does with the messages it comes across.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Task {
    /// Read all mail, and report what is not there any more.
    All,
    /// Read the mail in these mailboxes.
    Fill(Vec<String>),
    /// Report what is not there any more, and nothing else.
    Check,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Pass {
    pub task: Task,
    /// Where it is. `None` at the beginning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Place>,
    /// Where it ends, if that is before the oldest message wanted. Inclusive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub down_to: Option<Timestamp>,
    /// For the progress bar.
    #[serde(default)]
    pub done: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    /// Messages it has come across that exist, although the server does not say when they were
    /// received. What it says later about what is not there must not be about them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub undated: Vec<String>,
}

/// The last message that was looked at. Those that are left are the older ones, and those that
/// were received in the same second and come after it in the order of the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Place {
    pub received_at: Timestamp,
    /// `None` if all messages of this second are left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

impl Pass {
    pub fn new(task: Task, from: Option<Timestamp>, down_to: Option<Timestamp>) -> Self {
        // `from` is exclusive.
        let at = from.map(|t| Place {
            received_at: t.saturating_sub(1),
            id: None,
        });
        Self {
            task,
            at,
            down_to,
            done: 0,
            total: None,
            undated: Vec::new(),
        }
    }

    /// Everything received at or after this has been looked at. `None` if nothing has.
    pub fn covered_from(&self) -> Option<Timestamp> {
        self.at.as_ref().map(|p| p.received_at.saturating_add(1))
    }
}

impl State {
    pub fn new(
        account: String,
        email: String,
        mailbox: String,
        wanted: Vec<String>,
        off: Vec<String>,
    ) -> Self {
        Self {
            v: VERSION,
            account,
            email,
            asked_at: 0,
            mailbox,
            wanted,
            off,
            announced: Vec::new(),
            hidden: false,
            unsettled: false,
            floor: None,
            passes: vec![Pass::new(Task::All, None, None)],
        }
    }

    /// Reads a stored state. One that belongs to another account, or to another version of this
    /// program, is of no use.
    pub fn read(stored: &SyncState, account: &str) -> Result<Self> {
        let state: Self = stored.decode()?;
        if state.v != VERSION || state.account != account || state.email.is_empty() {
            return Err(Error::state_expired(
                "The sync state belongs to another account",
            ));
        }
        Ok(state)
    }

    pub fn write(&self) -> Result<SyncState> {
        SyncState::encode(self)
    }

    /// Whether a message in these mailboxes is to be reported. A mailbox we know nothing about is
    /// new, and new ones are wanted. Labels that are keywords do not count: if somebody does not
    /// want the mail of a mailbox on this device, a label on it does not change that.
    pub fn wants(&self, mailboxes: &[String]) -> bool {
        self.off.is_empty() || mailboxes.iter().any(|m| !self.off.contains(m))
    }

    /// Whether one of these mailboxes has not been seen before.
    pub fn is_strange(&self, mailboxes: &[String]) -> bool {
        mailboxes
            .iter()
            .any(|m| !self.wanted.contains(m) && !self.off.contains(m))
    }

    /// An update may concern a message that was not reported before.
    pub fn may_surprise(&self) -> bool {
        self.hidden || self.unsettled || !self.off.is_empty()
    }

    /// Whether a sync that finishes now, and began with this state, has seen all mail that moved
    /// out of mailboxes nobody had read.
    pub fn settles(&self) -> bool {
        self.unsettled && !self.passes.iter().any(|p| matches!(p.task, Task::Fill(_)))
    }

    /// Takes over which mailboxes the engine wants now. Returns those it names that we know nothing
    /// about. `told`: the mailboxes in the last list it was given, if that is known. When it does
    /// not name one of them, that is no oversight.
    pub fn adjust(
        &mut self,
        scope: &SyncScope,
        now: Timestamp,
        told: Option<&BTreeSet<String>>,
    ) -> Vec<String> {
        let named: HashSet<&str> = scope.mailboxes.iter().map(String::as_str).collect();
        let was_told = |m: &String| told.is_some_and(|told| told.contains(m));
        self.announced.retain(|(m, since)| {
            let is_recent = (0..INTRODUCTION).contains(&now.saturating_sub(*since));
            is_recent && !named.contains(m.as_str()) && !was_told(m)
        });

        let (on, off): (Vec<String>, Vec<String>) = std::mem::take(&mut self.off)
            .into_iter()
            .partition(|m| named.contains(m.as_str()));
        self.off = off;
        let is_new = |m: &str| self.announced.iter().any(|(a, _)| a == m);
        let (keep, drop): (Vec<String>, Vec<String>) = std::mem::take(&mut self.wanted)
            .into_iter()
            .partition(|m| named.contains(m.as_str()) || is_new(m));
        self.wanted = keep;
        for pass in &mut self.passes {
            if let Task::Fill(mailboxes) = &mut pass.task {
                mailboxes.retain(|m| !drop.contains(m));
            }
        }
        self.passes
            .retain(|p| !matches!(&p.task, Task::Fill(m) if m.is_empty()));
        // Mailboxes that are deleted are forgotten. Not every server likes to be asked about them.
        let exists = |m: &String| told.is_none_or(|told| told.contains(m));
        // The store forgets their mail with them, although it may be somewhere else by now.
        let before = self.off.len().saturating_add(drop.len());
        self.off.extend(drop);
        self.off.retain(exists);
        self.unsettled |= self.off.len() < before || !on.is_empty();
        let is_left_out = |m: &&String| !named.contains(m.as_str()) && !self.off.contains(m);
        let left_out: Vec<String> = told
            .into_iter()
            .flatten()
            .filter(is_left_out)
            .cloned()
            .collect();
        self.off.extend(left_out);

        let known: HashSet<&str> = self.wanted.iter().chain(&on).map(String::as_str).collect();
        // The keyword labels we have announced belong to the scope as well. There is nothing to read in
        // them that is not in a mailbox.
        let is_unknown =
            |m: &&String| !known.contains(m.as_str()) && keywords::of_label(m).is_none();
        let unknown = scope.mailboxes.iter().filter(is_unknown).cloned().collect();
        if !on.is_empty() {
            self.fill(on);
        }
        unknown
    }

    /// Mailboxes whose mail was not reported so far, and is wanted from now on.
    pub fn fill(&mut self, mailboxes: Vec<String>) {
        self.wanted.extend(mailboxes.iter().cloned());
        let main = self.passes.iter().position(|p| p.task == Task::All);
        // What the main pass has yet to read will include them.
        let down_to = match main.and_then(|i| self.passes.get(i)) {
            Some(main) => match main.covered_from() {
                None => return,
                // The second it is in may be half done.
                Some(from) => Some(from.saturating_sub(1)),
            },
            None => self.floor,
        };
        self.passes
            .insert(0, Pass::new(Task::Fill(mailboxes), None, down_to));
        // What was deleted while nobody looked is found by asking what is there.
        self.passes.retain(|p| p.task != Task::Check);
        self.passes.push(Pass::new(Task::Check, None, down_to));
    }

    /// Takes over how far back mail is wanted. Returns whether that is worth writing down.
    pub fn reach(&mut self, oldest_wanted: Option<Timestamp>) -> bool {
        const DAY: i64 = 86_400;
        let old = std::mem::replace(&mut self.floor, oldest_wanted);
        // `None` is the beginning of time, and less than any other.
        if oldest_wanted < old && !self.passes.iter().any(|p| p.task == Task::All) {
            self.passes.push(Pass::new(Task::All, old, None));
        }
        match (old, oldest_wanted) {
            // A window that moves with the clock.
            (Some(old), Some(new)) if new > old => new.saturating_sub(old) > DAY,
            (old, new) => old != new,
        }
    }

    /// Where a pass ends, inclusive. `None` with the oldest message.
    pub fn end_of(&self, pass: &Pass) -> Option<Timestamp> {
        pass.down_to.max(self.floor)
    }

    /// The filter for the messages a pass has yet to look at.
    pub fn filter(
        &self,
        task: &Task,
        at: Option<&Place>,
        down_to: Option<Timestamp>,
    ) -> serde_json::Value {
        use serde_json::json;
        let mut filter = serde_json::Map::new();
        if let Some(at) = at {
            filter.insert(
                "before".into(),
                dates::format(at.received_at.saturating_add(1)).into(),
            );
        }
        if let Some(down_to) = down_to {
            filter.insert("after".into(), dates::format(down_to).into());
        }
        let several = match task {
            Task::Fill(mailboxes) => match mailboxes.as_slice() {
                [only] => {
                    filter.insert("inMailbox".into(), json!(only));
                    None
                }
                several => Some(
                    several
                        .iter()
                        .map(|m| json!({ "inMailbox": m }))
                        .collect::<Vec<_>>(),
                ),
            },
            Task::All | Task::Check => {
                if !self.off.is_empty() {
                    filter.insert("inMailboxOtherThan".into(), json!(self.off));
                }
                None
            }
        };
        match several {
            None => filter.into(),
            Some(any) if filter.is_empty() => json!({ "operator": "OR", "conditions": any }),
            Some(any) => {
                json!({ "operator": "AND", "conditions": [filter, { "operator": "OR", "conditions": any }] })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scope(mailboxes: &[&str]) -> SyncScope {
        SyncScope {
            id: "a".into(),
            mailboxes: list(mailboxes),
            rank: 0,
            poll: None,
        }
    }
    fn list(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }
    fn state(wanted: &[&str], off: &[&str]) -> State {
        State::new("a".into(), "e".into(), "m".into(), list(wanted), list(off))
    }
    fn place(t: Timestamp) -> Option<Place> {
        Some(Place {
            received_at: t,
            id: Some("x".into()),
        })
    }

    #[test]
    fn a_mailbox_switched_on_is_filled_down_to_the_main_pass() {
        let mut s = state(&["i"], &["b", "c"]);
        assert!(s.adjust(&scope(&["i", "b"]), 0, None).is_empty());
        assert_eq!(
            (s.wanted.clone(), s.off.clone()),
            (list(&["i", "b"]), list(&["c"]))
        );
        assert_eq!(
            s.passes.len(),
            1,
            "the main pass has not begun and will do it"
        );

        s.passes[0].at = place(1000);
        s.adjust(&scope(&["i", "b", "c"]), 0, None);
        assert!(
            s.off.is_empty() && s.may_surprise() && !s.settles(),
            "not before it is filled"
        );
        assert_eq!(s.passes.len(), 3);
        assert_eq!(
            (&s.passes[0].task, s.passes[0].down_to),
            (&Task::Fill(list(&["c"])), Some(1000))
        );
        assert_eq!(s.passes[1].task, Task::All);
        assert_eq!(
            (&s.passes[2].task, s.passes[2].down_to),
            (&Task::Check, Some(1000))
        );

        s.passes.clear();
        s.adjust(&scope(&["i"]), 0, None);
        assert!(s.passes.is_empty() && s.off.len() == 2);
        s.adjust(&scope(&["i", "c"]), 0, None);
        assert_eq!(s.passes[0].down_to, None, "all the way");
        s.adjust(&scope(&["i"]), 0, None);
        assert_eq!(
            s.passes.iter().map(|p| &p.task).collect::<Vec<_>>(),
            [&Task::Check],
            "nothing left to fill"
        );
    }

    #[test]
    fn a_new_mailbox_has_time_to_become_known() {
        let mut s = state(&["i", "new"], &[]);
        s.announced.push(("new".into(), 1000));
        s.adjust(&scope(&["i"]), 1100, None);
        assert!(s.wants(&list(&["new"])) && s.off.is_empty());
        let mut named = s.clone();
        named.adjust(&scope(&["i", "new"]), 1200, None);
        assert!(named.announced.is_empty());
        named.adjust(&scope(&["i"]), 1201, None);
        assert_eq!(
            named.off,
            ["new"],
            "once named, its absence means something"
        );
        s.adjust(&scope(&["i"]), 1000 + INTRODUCTION, None);
        assert_eq!(s.off, ["new"]);
        // A clock that has been set back.
        let mut s = state(&["i", "new"], &[]);
        s.announced.push(("new".into(), 1000));
        s.adjust(&scope(&["i"]), 10, None);
        assert_eq!(s.off, ["new"]);
    }

    #[test]
    fn what_the_engine_leaves_out_on_purpose() {
        let told = |names: &[&str]| {
            Some(
                names
                    .iter()
                    .map(|n| (*n).to_owned())
                    .collect::<BTreeSet<_>>(),
            )
        };
        let mut s = state(&["i", "new"], &[]);
        s.announced.push(("new".into(), 1000));
        s.adjust(&scope(&["i"]), 1001, told(&["i"]).as_ref());
        assert!(
            s.off.is_empty(),
            "the list was made before there was the mailbox"
        );
        s.adjust(&scope(&["i"]), 1002, told(&["i", "new", "other"]).as_ref());
        assert!(s.announced.is_empty());
        assert_eq!(
            (s.wanted.clone(), s.off.clone()),
            (list(&["i"]), list(&["new", "other"]))
        );
        // Then it is switched on, which is not the same as if it had always been.
        s.passes.clear();
        s.adjust(
            &scope(&["i", "new"]),
            1003,
            told(&["i", "new", "other"]).as_ref(),
        );
        assert_eq!(
            s.passes.iter().map(|p| &p.task).collect::<Vec<_>>(),
            [&Task::Fill(list(&["new"])), &Task::Check]
        );
        // One that is deleted is forgotten, but not at once that there was mail in it.
        s.unsettled = false;
        s.adjust(&scope(&["i"]), 1004, told(&["i", "other"]).as_ref());
        assert_eq!(
            (s.wanted.clone(), s.off.clone(), s.unsettled),
            (list(&["i"]), list(&["other"]), true)
        );
        s.unsettled = false;
        s.adjust(&scope(&["i"]), 1005, told(&["i"]).as_ref());
        assert!(s.off.is_empty() && s.unsettled && s.may_surprise() && s.settles());
        let before = s.clone();
        s.adjust(&scope(&["i"]), 1006, told(&["i"]).as_ref());
        assert_eq!(s, before);
    }

    #[test]
    fn mailboxes_nobody_has_mentioned() {
        let mut s = state(&["i"], &["b"]);
        assert_eq!(s.adjust(&scope(&["i", "x"]), 0, None), ["x"]);
        assert!(s.wants(&list(&["x"])) && s.wants(&list(&["b", "i"])) && !s.wants(&list(&["b"])));
        assert!(!s.wants(&[]), "a message that is nowhere");
        assert!(
            s.adjust(&scope(&["i", "x", "kw:work"]), 0, None)
                .contains(&"x".to_owned())
        );
        let before = s.clone();
        assert_eq!(
            s.adjust(&scope(&["i", "kw:work"]), 0, None),
            [""; 0],
            "a label is not a mailbox"
        );
        assert_eq!(s, before);
        assert!(
            state(&["i"], &[]).wants(&[]),
            "where everything is wanted, that too"
        );
    }

    #[test]
    fn reaching_further_back() {
        const DAY: i64 = 86_400;
        let mut s = state(&["i"], &[]);
        assert!(!s.reach(None));
        assert!(s.reach(Some(50 * DAY)));
        assert_eq!(
            (s.end_of(&s.passes[0]), s.passes.len()),
            (Some(50 * DAY), 1)
        );
        s.passes.clear();
        assert!(!s.reach(Some(50 * DAY + 100)), "only the clock");
        assert!(s.reach(Some(60 * DAY)));
        assert!(s.passes.is_empty());
        assert!(s.reach(Some(10 * DAY)));
        assert_eq!(s.passes, [Pass::new(Task::All, Some(60 * DAY), None)]);
        assert_eq!(
            (s.passes[0].covered_from(), s.end_of(&s.passes[0])),
            (Some(60 * DAY), Some(10 * DAY))
        );
        assert!(s.reach(None));
        assert_eq!((s.passes.len(), s.end_of(&s.passes[0])), (1, None));
        let fill = Pass::new(Task::Fill(vec![]), None, Some(5));
        assert_eq!(s.end_of(&fill), Some(5));
        s.reach(Some(7));
        assert_eq!(s.end_of(&fill), Some(7));
    }

    #[test]
    fn filters() {
        let s = state(&["i"], &["b"]);
        assert_eq!(
            s.filter(&Task::All, None, None),
            json!({ "inMailboxOtherThan": ["b"] })
        );
        let at = Place {
            received_at: 59,
            id: None,
        };
        assert_eq!(
            state(&["i"], &[]).filter(&Task::Check, Some(&at), Some(5)),
            json!({ "before": "1970-01-01T00:01:00Z", "after": "1970-01-01T00:00:05Z" })
        );
        assert_eq!(
            s.filter(&Task::Fill(list(&["x"])), None, None),
            json!({ "inMailbox": "x" })
        );
        let either =
            json!({ "operator": "OR", "conditions": [{ "inMailbox": "x" }, { "inMailbox": "y" }] });
        assert_eq!(s.filter(&Task::Fill(list(&["x", "y"])), None, None), either);
        assert_eq!(
            s.filter(&Task::Fill(list(&["x", "y"])), None, Some(0)),
            json!({ "operator": "AND", "conditions": [{ "after": "1970-01-01T00:00:00Z" }, either] })
        );
    }

    #[test]
    fn stored_and_read_again() {
        let mut s = state(&["i"], &["b"]);
        s.passes[0].at = place(7);
        s.announced.push(("n".into(), 5));
        s.hidden = true;
        let stored = s.write().unwrap();
        assert_eq!(State::read(&stored, "a").unwrap(), s);
        for (state, account) in [
            (stored, "other"),
            (SyncState(b"{}".to_vec()), "a"),
            (SyncState(vec![0xff]), "a"),
        ] {
            assert_eq!(
                State::read(&state, account).unwrap_err().kind,
                pr_types::ErrorKind::StateExpired
            );
        }
        assert!(
            state(&["i"], &[]).write().unwrap().0.len() < 150,
            "it is written with every batch"
        );
    }
}
