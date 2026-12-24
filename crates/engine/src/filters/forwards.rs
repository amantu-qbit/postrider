//! Who has forwarded a message: the server or nobody yet.
//!
//! A message must be forwarded exactly once, by the server or by this computer. The server decides the
//! moment a message arrives, with the script that is there at that moment. We see the message later, up to
//! weeks later, and the filters may be others by then.
//!
//! **The receipt.** Whenever the script forwards something, it also puts the keyword `$Forwarded` on the
//! message, in the same step. A message without it has not been forwarded by the server, whatever we think
//! that the server should have done. That covers nearly everything: a server that was not reached, a script
//! that somebody has switched off, a condition that the server does not see as we do.
//!
//! **Several filters.** The receipt does not say *which* filter has forwarded a message. So the script does it
//! for all of them or for none: if one of several filters that a message may meet cannot be decided by the
//! server, the others leave the message to us, too ([`undecided`]).
//!
//! **Changes.** The script remembers what earlier versions of it have forwarded ([`Era`]). From the time at
//! which a message arrived follows which version has dealt with it, but not in the hour around a change, as
//! the clocks of a server and of a computer differ. So for a while after a change, the new version leaves
//! those messages to us for which the old one would have done something else ([`Ledger::caution`]). A
//! message with a receipt from that time was forwarded by the old one. This is only about messages that
//! meet two filters at once: with one filter, a receipt always means that it is done.

use super::translate::{Meaning, all, always, any, never, not};
use pr_sieve::Condition;
use pr_store::Query;
use pr_types::Timestamp;
use serde::{Deserialize, Serialize};

/// Clients and servers put this on messages that were forwarded.
pub(super) const RECEIPT: &str = "$Forwarded";

/// How far the time at which a message arrived can be from the one at which we have changed the script.
pub(super) const MARGIN: i64 = 3600;
/// How long a new version is careful about what the one before has forwarded.
pub(super) const CARE: i64 = 2 * MARGIN;
/// Versions that are remembered. A message that is older than all of them counts as one of the oldest.
const MOST_ERAS: usize = 12;
/// More changes than this while versions have to be careful about each other, and the server forwards
/// nothing until there is peace. Nobody has to tell apart what it has done meanwhile.
const MOST_RECENT: usize = 6;

/// What a script does about forwarding, one step after the other.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Step {
    /// Which filter.
    #[serde(rename = "k")]
    pub key: String,
    #[serde(rename = "q")]
    pub query: String,
    /// Where the server sends a message that meets it. None, if the filter only stops others.
    #[serde(rename = "to", default, skip_serializing_if = "Vec::is_empty")]
    pub to: Vec<String>,
    /// No other filter follows.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stop: bool,
}

/// What was forwarded from some moment on, until the next one began.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Era {
    pub since: Timestamp,
    pub steps: Vec<Step>,
}

/// Kept in the script, so that every computer knows what the server has done.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct Ledger(pub Vec<Era>);

/// Something that forwards, with its conditions.
struct Sender {
    key: String,
    to: Vec<String>,
    maybe: Condition,
    /// Everything that decides whether it is applied: its own conditions and those of the filters that
    /// stop it.
    depends: Vec<String>,
}

fn maybe(query: &str) -> Condition {
    let (query, error) = Query::parse(query, false);
    match error {
        None => Meaning::of(query.expr()).maybe,
        // Not one of ours, or from another version. It may have meant anything.
        Some(_) => always(),
    }
}

fn senders(steps: &[Step]) -> Vec<Sender> {
    let mut stops: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for step in steps {
        if !step.to.is_empty() {
            let own = std::iter::once(step.query.clone());
            out.push(Sender {
                key: step.key.clone(),
                to: lower(&step.to),
                maybe: maybe(&step.query),
                depends: own.chain(stops.iter().cloned()).collect(),
            });
        }
        if step.stop {
            stops.push(step.query.clone());
        }
    }
    out
}

impl Ledger {
    /// Remember what the next script does.
    pub fn begin(&mut self, steps: Vec<Step>, now: Timestamp) {
        if self.0.is_empty() {
            // Before the first script there was none.
            self.0.push(Era {
                since: 0,
                steps: Vec::new(),
            });
        }
        if self.0.last().is_some_and(|last| last.steps != steps) {
            // Time only goes forward here, whatever a clock says.
            let last = self.0.last().map_or(0, |e| e.since);
            self.0.push(Era {
                since: now.max(last),
                steps,
            });
        }
        self.shorten();
    }

    pub fn shorten(&mut self) {
        let surplus = self.0.len().saturating_sub(MOST_ERAS);
        self.0.drain(..surplus);
    }

    /// Versions that ended so recently that a message of now may still be one of theirs.
    fn recent(&self, now: Timestamp) -> &[Era] {
        let ended_long_ago = |next: &Era| next.since <= now.saturating_sub(CARE);
        let begin = self.0.iter().rposition(ended_long_ago).unwrap_or(0);
        self.0.get(begin..).unwrap_or_default()
    }

    /// There were so many changes that the server should not forward anything for now.
    pub fn is_restless(&self, now: Timestamp) -> bool {
        self.recent(now).len() > MOST_RECENT
    }

    /// Which messages a script with these steps must leave to us, because a receipt on them would not
    /// say who has put it there.
    pub fn caution(&self, steps: &[Step], now: Timestamp) -> Condition {
        let new = senders(steps);
        if new.is_empty() {
            return never();
        }
        any(self
            .recent(now)
            .iter()
            .map(|old| contradiction(&senders(&old.steps), &new)))
    }

    /// When [`caution`](Self::caution) will be about less than now.
    pub fn calms_down(&self, now: Timestamp) -> Option<Timestamp> {
        let recent = self.recent(now);
        let next = recent.get(1)?;
        Some(next.since.saturating_add(CARE))
    }

    /// Which versions can have dealt with a message, first the oldest.
    fn at(&self, received_at: Timestamp) -> impl Iterator<Item = &Era> {
        let last = self.0.len().saturating_sub(1);
        self.0.iter().enumerate().filter_map(move |(n, era)| {
            let begun = n == 0 || era.since.saturating_sub(MARGIN) <= received_at;
            let next = self.0.get(n + 1).map(|e| e.since);
            let over = next.is_some_and(|next| next.saturating_add(MARGIN) <= received_at);
            (begun && (n == last || !over)).then_some(era)
        })
    }

    /// The queries that [`done`](Self::done) asks about.
    pub fn questions(&self, received_at: Timestamp) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for step in self.at(received_at).flat_map(|e| &e.steps) {
            if !out.contains(&step.query.as_str()) {
                out.push(&step.query);
            }
        }
        out
    }

    /// What the server has done with a message that has a receipt, or may have done if several versions come
    /// into question. `meets` says whether it meets a query, or `None` if nobody can say that any more. Empty
    /// if the receipt is not from one of our scripts: somebody has forwarded it by hand.
    pub fn done(&self, received_at: Timestamp, meets: impl Fn(&str) -> Option<bool>) -> Vec<&Step> {
        let mut out: Vec<&Step> = Vec::new();
        for era in self.at(received_at) {
            let mut done = Vec::new();
            for step in &era.steps {
                let is_met = meets(&step.query);
                if is_met == Some(false) {
                    continue;
                }
                done.extend((!step.to.is_empty()).then_some(step));
                // If this is not certain, a later one may have forwarded it. Something has.
                if step.stop && is_met == Some(true) {
                    break;
                }
            }
            // A later version leaves alone what an earlier one may have forwarded for another filter.
            if out.is_empty() || !is_contradiction(&out, &done) {
                done.retain(|step| !out.contains(step));
                out.append(&mut done);
            }
        }
        out
    }

    pub fn is_sound(&self) -> bool {
        const LONGEST: usize = 10_000;
        let is_sound = |s: &Step| {
            s.key.len() <= 100
                && s.query.len() <= LONGEST
                && s.to.len() <= 100
                && s.to.iter().all(|to| to.len() <= 1000)
        };
        self.0.len() <= MOST_ERAS
            && self.0.is_sorted_by_key(|e| e.since)
            && self.0.iter().all(|e| e.steps.len() <= super::shared::MOST)
            && self.0.iter().flat_map(|e| &e.steps).all(is_sound)
    }
}

/// Messages that both would forward, but not for the same filters.
fn contradiction(old: &[Sender], new: &[Sender]) -> Condition {
    if old.is_empty() {
        return never();
    }
    let is_same = |a: &&Sender, all: &[Sender]| {
        let same = |b: &Sender| a.key == b.key && a.to == b.to && a.depends == b.depends;
        all.iter().any(same)
    };
    let changed = old
        .iter()
        .filter(|s| !is_same(s, new))
        .chain(new.iter().filter(|s| !is_same(s, old)));
    any(changed.map(|changed| {
        // One and the same filter, or the same address: whichever it was, it is done.
        let is_other = |s: &&Sender| s.key != changed.key && s.to != changed.to;
        let others = old.iter().chain(new).filter(is_other);
        all([changed.maybe.clone(), any(others.map(|s| s.maybe.clone()))])
    }))
}

/// The same for a message that meets all of these.
fn is_contradiction(old: &[&Step], new: &[&Step]) -> bool {
    let has_same_address = |a: &Step, b: &Step| lower(&a.to) == lower(&b.to);
    let is_in =
        |a: &Step, all: &[&Step]| all.iter().any(|b| a.key == b.key && has_same_address(a, b));
    let mut changed = old
        .iter()
        .filter(|s| !is_in(s, new))
        .chain(new.iter().filter(|s| !is_in(s, old)));
    changed.any(|changed| {
        let is_other = |s: &&Step| s.key != changed.key && !has_same_address(s, changed);
        old.iter().chain(new).any(is_other)
    })
}

fn lower(addresses: &[String]) -> Vec<String> {
    addresses.iter().map(|to| to.to_lowercase()).collect()
}

/// A filter of the script that forwards.
pub(super) struct Forwarding {
    /// When the server applies it.
    pub surely: Condition,
    /// When we would.
    pub maybe: Condition,
}

/// Messages of which the server would forward some for one filter, but does not know whether another one
/// means them as well.
pub(super) fn undecided(all_of_them: &[Forwarding]) -> Condition {
    let doubtful = all_of_them.iter().enumerate();
    any(doubtful.filter(|(_, f)| f.surely != f.maybe).map(|(n, f)| {
        let others = all_of_them.iter().enumerate().filter(|(m, _)| *m != n);
        all([
            f.maybe.clone(),
            not(f.surely.clone()),
            any(others.map(|(_, o)| o.surely.clone())),
        ])
    }))
}
