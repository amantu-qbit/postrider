//! What is known about the filters on a server while nobody looks there, and what our script says
//! about itself.

use super::already::Applied;
use super::forwards::Ledger;
use super::merge::Base;
use super::shared::{Home, is_name, random};
use pr_sieve::{Capabilities, Condition, Rule};
use pr_types::{ErrorKind, RuleId, Timestamp};
use serde::{Deserialize, Serialize};

/// Scripts that are remembered, for whoever changes the filters at the same time.
const MOST_BASES: usize = 8;
/// Names of earlier scripts in a script. A computer that was switched off for weeks has to find the last one
/// that it knows among them, or what was deleted meanwhile would come back with it.
const MOST_STAMPS: usize = 200;

/// One for each account, kept with it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Note {
    /// The server that this is about, and who signs in there. With another one, everything else but the
    /// names of the filters begins anew.
    pub site: String,
    /// When we have looked last. 0: never.
    pub looked: Timestamp,
    pub caps: Capabilities,
    /// Which filter here is which there.
    pub known: Vec<Known>,
    /// Filters that are being taken over from the server, by their digests, until they are in `known`.
    /// If the program ends in between, nobody must think that the user has made them.
    pub arriving: Vec<String>,
    /// What both sides were whenever they were the same, the latest first.
    pub bases: Vec<Base>,
    pub seen: Seen,
    /// Parts of scripts that the server did not accept although it should, by their digests, and why.
    pub refused: Vec<(String, String)>,
    /// The last attempt to reach the server did not work.
    pub failure: Option<Failure>,
}

/// A filter that exists here and on the server.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Known {
    pub id: RuleId,
    pub key: String,
    pub homes: Vec<Home>,
    /// How often it was saved here since the server has last heard of it. This computer wants to be its
    /// home then.
    pub claimed: u32,
    /// Where the user has said on this computer that mail is to be forwarded. Nothing is sent
    /// anywhere else, whatever a server says.
    pub approved: Vec<String>,
}

/// The script on the server.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Seen {
    /// Its name. Empty if there is none of ours.
    pub stamp: String,
    /// It is applied to new mail.
    pub applied: bool,
    /// Something else has changed it, or a newer version of Postrider has written it. It may do
    /// anything.
    pub blind: bool,
    /// Why nothing can be changed there.
    pub problem: Option<String>,
    /// Whose filters are applied as well.
    pub other: Option<String>,
    /// Since when it does what it does, apart from forwarding.
    pub since: Timestamp,
    /// If it was changed by something else: what it did before.
    pub filters: Vec<Applied>,
    pub ledger: Ledger,
    /// What we would have written at that time. If it would be something else now, something that the
    /// script depends on has changed here.
    pub composed: String,
    /// Folders and labels that filters are waiting for, because nobody has heard of them here.
    pub missing: Vec<String>,
    /// Since when it was known here that it leaves out something that ours would do. Another computer has written
    /// it, and that one may not have heard of a folder.
    pub lacks: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Failure {
    pub kind: ErrorKind,
    /// For the user.
    pub message: String,
    pub at: Timestamp,
    /// How often in a row.
    pub times: u32,
}

impl Note {
    pub fn read(text: Option<&str>, site: &str) -> Self {
        let read = text.map(serde_json::from_str::<Self>);
        let mut note = read.and_then(Result::ok).unwrap_or_else(|| {
            if text.is_some() {
                tracing::error!("what is known about filters on a server cannot be read");
            }
            Self::default()
        });
        if note.site != site {
            note = Self {
                site: site.to_owned(),
                known: note.known,
                arriving: note.arriving,
                ..Self::default()
            };
        }
        note
    }

    pub fn write(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// What of this the user can see in the list of filters.
    pub fn news(&self) -> impl PartialEq {
        let failure = self.failure.as_ref().map(|f| (f.kind, f.message.clone()));
        let seen = (
            self.seen.stamp.clone(),
            self.seen.applied,
            self.seen.problem.clone(),
        );
        (self.looked > 0, seen, failure)
    }

    pub fn key(&self, id: RuleId) -> Option<&Known> {
        self.known.iter().find(|k| k.id == id)
    }

    pub fn rule(&self, key: &str) -> Option<&Known> {
        self.known.iter().find(|k| k.key == key)
    }

    /// The last list that both sides have had.
    pub fn common(&self, marker: Option<&Marker>) -> Option<&Base> {
        let marker = marker?;
        let known = std::iter::once(&marker.stamp)
            .chain(&marker.after)
            .find_map(|stamp| self.bases.iter().find(|b| b.stamp == *stamp));
        // It does not go back any further, so what is known here is older than that, and not something else.
        let goes_on = || marker.after.len() >= MOST_STAMPS;
        known.or_else(|| self.bases.first().filter(|_| goes_on()))
    }

    /// Scripts that others may have seen since the last one that both sides have had. If another one has taken
    /// their place, this is how they learn that nothing of them was lost.
    pub fn since(&self, common: Option<&Base>) -> Vec<String> {
        let is_common = |b: &Base| common.is_some_and(|c| c.stamp == b.stamp);
        let end = self.bases.iter().position(is_common);
        let since = self.bases.iter().take(end.unwrap_or(self.bases.len()));
        since.map(|b| b.stamp.clone()).collect()
    }

    pub fn remember(&mut self, base: Base) {
        self.bases.retain(|b| b.stamp != base.stamp);
        self.bases.insert(0, base);
        self.bases.truncate(MOST_BASES);
    }

    /// The list that is on the server, as far as both sides have had it.
    pub fn current(&self) -> Option<&Base> {
        let latest = self.bases.first();
        latest.filter(|b| b.stamp == self.seen.stamp && !self.seen.blind)
    }
}

/// What the script says about itself, in a rule that does nothing. It stays if there are no filters any
/// more, so that a script that was deleted is something else than one without filters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Marker {
    /// Of what all of this means. Whoever changes that counts on.
    pub v: u32,
    /// The name of this script. No other one has it.
    pub stamp: String,
    /// The scripts that it was made from, the latest first.
    pub after: Vec<String>,
    /// When it was written.
    pub at: Timestamp,
    #[serde(rename = "sent", default)]
    pub ledger: Ledger,
}

/// The version of the filters in [`Marker::v`].
pub(super) const VERSION: u32 = 1;
/// The id of the rule that is a [`Marker`]. No filter is called so.
pub(super) const MARKER: &str = "postrider";
const LONGEST_MARKER: usize = 2_000_000;

impl Marker {
    pub fn new(after: impl IntoIterator<Item = String>, at: Timestamp, ledger: Ledger) -> Self {
        let mut out = Self {
            v: VERSION,
            stamp: random(),
            after: Vec::new(),
            at,
            ledger,
        };
        for stamp in after {
            if out.after.len() < MOST_STAMPS && !stamp.is_empty() && !out.after.contains(&stamp) {
                out.after.push(stamp);
            }
        }
        out
    }

    pub fn rule(&self) -> Rule {
        Rule {
            id: MARKER.to_owned(),
            name: "Postrider".to_owned(),
            condition: Condition::OnlyHere("what this is".to_owned()),
            actions: Vec::new(),
            stop: false,
            source: serde_json::to_string(self).unwrap_or_default(),
        }
    }

    /// `None` if it is none, or has been made up.
    pub fn read(rule: &Rule) -> Option<Self> {
        #[derive(Deserialize)]
        struct Version {
            v: u32,
        }
        if rule.id != MARKER || rule.source.len() > LONGEST_MARKER {
            return None;
        }
        let Version { v } = serde_json::from_str(&rule.source).ok()?;
        if v > VERSION {
            // Nobody knows what else is in it.
            return Some(Self {
                v,
                ..Self::default()
            });
        }
        let marker: Self = serde_json::from_str(&rule.source).ok()?;
        let is_sound = is_name(&marker.stamp)
            && marker.after.len() <= MOST_STAMPS
            && marker.after.iter().all(|s| is_name(s))
            && marker.ledger.is_sound();
        is_sound.then_some(marker)
    }

    pub fn is_newer(&self) -> bool {
        self.v > VERSION
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(stamp: &str) -> Base {
        Base {
            stamp: stamp.into(),
            filters: Vec::new(),
        }
    }

    #[test]
    fn a_note_is_about_one_server() {
        let mut note = Note::read(None, "a");
        note.looked = 7;
        note.known.push(Known {
            id: RuleId(3),
            key: "k".into(),
            ..Known::default()
        });
        note.remember(base("s"));
        assert_eq!(Note::read(Some(&note.write()), "a"), note);
        // The filters are the same, but nothing else is.
        let moved = Note::read(Some(&note.write()), "b");
        assert_eq!((moved.looked, moved.bases.len()), (0, 0));
        assert_eq!(moved.known, note.known);
        // One that is damaged is as good as none.
        for text in ["", "{", "[]", "{\"looked\":\"yesterday\"}"] {
            let read = Note::read(Some(text), "a");
            assert_eq!((read.site.as_str(), read.looked), ("a", 0), "{text}");
        }
    }

    #[test]
    fn the_last_script_that_both_sides_know_is_the_base() {
        let mut note = Note::default();
        (1..=10).for_each(|n| note.remember(base(&format!("s{n}"))));
        assert_eq!(note.bases.len(), MOST_BASES);
        let common = |stamp: &str, after: &[&str]| {
            let after = after.iter().map(|s| (*s).to_owned());
            let mut marker = Marker::new(after, 0, Ledger::default());
            marker.stamp = stamp.into();
            note.common(Some(&marker)).map(|b| b.stamp.clone())
        };
        assert_eq!(common("s10", &["s9"]).as_deref(), Some("s10"));
        assert_eq!(common("x", &["y", "s8", "s9"]).as_deref(), Some("s8"));
        // Older than all that is said, or something that has never been here.
        let many: Vec<String> = (0..MOST_STAMPS).map(|n| format!("m{n}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert_eq!(common("x", &many).as_deref(), Some("s10"));
        assert_eq!(common("x", &["s1"]), None);
        assert_eq!(note.common(None), None);
        let since = |stamp| note.since(note.bases.iter().find(|b| b.stamp == stamp));
        assert_eq!(since("s8"), ["s10", "s9"]);
        assert_eq!(since("s1").len(), MOST_BASES);
    }

    #[test]
    fn a_marker_is_believed_only_if_it_could_be_one() {
        let marker = Marker::new(["a".into(), "b".into(), "a".into()], 5, Ledger::default());
        assert_eq!(marker.after, ["a", "b"]);
        assert_eq!(Marker::read(&marker.rule()).as_ref(), Some(&marker));
        let with = |source: String| Rule {
            source,
            ..marker.rule()
        };
        let text = marker.rule().source;
        for (from, to) in [
            ("\"v\":1", "\"v\":\"1\""),
            ("\"after\":[\"a\"", "\"after\":[\"a b\""),
            (marker.stamp.as_str(), ""),
            ("\"at\":5", "\"at\":1e99"),
            ("\"sent\":[]", "\"sent\":[{\"since\":0,\"steps\":7}]"),
        ] {
            assert!(text.contains(from), "{from}");
            assert_eq!(Marker::read(&with(text.replace(from, to))), None, "{to}");
        }
        assert_eq!(Marker::read(&with("[".repeat(100_000))), None);
        // From the future, with whatever it may have.
        let newer = Marker::read(&with("{\"v\":2,\"stamp\":[7]}".into())).unwrap();
        assert!(newer.is_newer() && !marker.is_newer());
        // One of our filters.
        let mut rule = marker.rule();
        rule.id = "0123456789abcdef".into();
        assert_eq!(Marker::read(&rule), None);
    }
}
