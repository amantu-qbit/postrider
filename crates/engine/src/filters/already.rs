//! What a server has done with a message before it came here.
//!
//! The filters decide here about each new message as if there was no server, which gives the whole of what
//! the user wants. What the server has done of it is left out: not because doing it twice would change
//! anything, but because the user may have changed it in the meantime. A message that somebody has put
//! back into the inbox on the phone should not vanish from there when this computer is switched on.
//!
//! But this is only sure if the server had the same filters when the message came, and if they mean the
//! same there. All others are applied again: if that was not necessary, nothing happens.

use super::compose::{Entry, Plan, Site, key_of};
use super::forwards::MARGIN;
use super::note::Note;
use super::shared::{Deed, Names, Shared};
use super::translate::is_unusual;
use crate::rules::{Boxes, Place, Wish};
use pr_sieve::{Action, Outcome};
use pr_types::api::{Rule, RuleAction};
use pr_types::{AccountId, MailboxId, MessageHeaders, RuleId, Timestamp};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// So quickly nobody has changed anything about a new message on another device. If the server should have
/// done something and has not, it does not apply our script.
const JUST_NOW: i64 = 5 * 60;
/// Dovecot stops reading somewhere behind the 250th address.
const MANY: usize = 200;

/// A filter that the server applies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Applied {
    pub key: String,
    /// It recognises all messages that the filter means.
    pub exact: bool,
    /// What of the filter it does.
    pub deeds: Vec<Deed>,
}

/// Which filters a script applies, whoever has written it. `plan` is what we would have written.
pub(super) fn observe(
    entries: &[Entry],
    plan: &Plan,
    script: &[pr_sieve::Rule],
    outcomes: &[Outcome],
    site: &Site,
) -> Vec<Applied> {
    let mut done: HashMap<&str, Vec<&Action>> = HashMap::new();
    for (rule, outcome) in script.iter().zip(outcomes) {
        if outcome.on_server {
            let actions = done.entry(key_of(&rule.id)).or_default();
            actions.extend(&rule.actions);
        }
    }
    // Another version of this program may have other ideas about what a server understands.
    let is_ours = decides(&plan.rules).eq(decides(script));
    let one = |(entry, verdict): (&Entry, &super::compose::Verdict)| {
        let actions = done.get(entry.key.as_str())?;
        let deeds = entry.shared.deeds.iter();
        let deeds: Vec<Deed> = deeds
            .filter(|d| site.is_done(d, actions))
            .cloned()
            .collect();
        (!deeds.is_empty()).then(|| Applied {
            key: entry.key.clone(),
            exact: verdict.exact && is_ours,
            deeds,
        })
    };
    entries.iter().zip(&plan.verdicts).filter_map(one).collect()
}

/// Everything in a script that decides about flags and places.
fn decides(
    script: &[pr_sieve::Rule],
) -> impl Iterator<Item = (&str, &pr_sieve::Condition, &[Action], bool)> {
    let forwards = |r: &&pr_sieve::Rule| r.actions.iter().any(|a| matches!(a, Action::Redirect(_)));
    let does_something = |r: &&pr_sieve::Rule| !r.actions.is_empty() || r.stop;
    script
        .iter()
        .filter(does_something)
        .filter(move |r| !forwards(r))
        .map(|r| (r.id.as_str(), &r.condition, r.actions.as_slice(), r.stop))
}

/// The filters that the server applies, by their ids here.
#[derive(Debug, Clone, Default)]
pub(super) struct There {
    filters: HashMap<RuleId, OneThere>,
    since: Timestamp,
    /// The server had the same list of filters, in the same order.
    is_current: bool,
}

#[derive(Debug, Clone)]
struct OneThere {
    exact: bool,
    /// Only with what the server does of it.
    rule: Rule,
}

impl OneThere {
    fn place(&self, boxes: &Boxes) -> Place {
        let mut wish = Wish::default();
        wish.add(&self.rule, boxes);
        wish.place
    }
}

/// When a message has come, and whether anything in it is hard to compare.
#[derive(Debug, Clone, Copy)]
pub(super) struct Came {
    pub at: Timestamp,
    /// The server may see something in its header in another way than we do.
    pub unusual: bool,
}

impl Came {
    pub fn new(at: Timestamp, headers: &MessageHeaders) -> Self {
        let writers = headers.from.iter().chain(&headers.sender);
        let readers = headers.to.iter().chain(&headers.cc).chain(&headers.bcc);
        let mut people = writers.chain(readers.clone());
        let unusual = headers.from.is_empty()
            || readers.count() > MANY
            || is_unusual(&headers.subject)
            || people.any(|a| a.name.as_deref().is_some_and(is_unusual) || is_unusual(&a.email));
        Self { at, unusual }
    }

    /// Nobody can have touched it yet.
    pub fn is_fresh(&self, now: Timestamp) -> bool {
        now.saturating_sub(self.at) < JUST_NOW
    }
}

impl There {
    /// `ours`: the filters of this computer for the account as they are now.
    pub fn new(note: &Note, ours: &[Entry], names: &Names, account: AccountId) -> Self {
        let seen = &note.seen;
        if !seen.applied && !seen.blind {
            return Self::default();
        }
        let one = |applied: &super::already::Applied| {
            let id = note.rule(&applied.key)?.id;
            let deeds = Shared {
                deeds: applied.deeds.clone(),
                ..Shared::default()
            };
            let one = OneThere {
                // Somebody has changed the script, so it may do the same as before, or not.
                exact: applied.exact && !seen.blind,
                rule: deeds.rule(id, account, names, 0).ok()?,
            };
            Some((id, one))
        };
        let digests = || ours.iter().map(|e| (e.key.clone(), e.shared.digest()));
        Self {
            filters: seen.filters.iter().filter_map(one).collect(),
            since: seen.since,
            is_current: note
                .current()
                .is_some_and(|b| digests().eq(b.filters.iter().cloned())),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.filters.is_empty()
    }

    /// What the server has done for sure with a message that these filters mean.
    pub fn done(&self, meant: &[RuleId], boxes: &Boxes, came: Came) -> Wish {
        let mut out = Wish::default();
        if !self.is_current || came.unusual || self.since.saturating_add(MARGIN) > came.at {
            return out;
        }
        for one in meant.iter().filter_map(|id| self.filters.get(id)) {
            if one.exact {
                out.add(&one.rule, boxes);
            }
        }
        out
    }

    /// Where the server can have put a message that these filters mean. It has not recognised it for each of
    /// those that are not exact.
    pub fn possible(&self, meant: &[RuleId], boxes: &Boxes) -> Vec<Place> {
        let mut out = Vec::new();
        for one in meant.iter().filter_map(|id| self.filters.get(id)) {
            let place = one.place(boxes);
            // The first one decides, but archiving gives way to all others.
            let decides = one.exact && !matches!(place, Place::Unsaid | Place::Archive);
            if decides {
                out.retain(|p| *p != Place::Archive);
            }
            out.push(place);
            if decides {
                break;
            }
        }
        out
    }

    /// Into which mailboxes the server puts mail.
    pub fn places(&self, boxes: &Boxes) -> Vec<Place> {
        self.filters.values().map(|one| one.place(boxes)).collect()
    }

    /// Whether the server does all of a filter that anybody could miss.
    pub fn is_whole(&self, rule: &Rule) -> bool {
        // Nobody looks at the tab of a message that is not in the inbox.
        let is_here =
            |a: &RuleAction| matches!(a, RuleAction::SetCategory { .. } | RuleAction::Quiet);
        self.is_current
            && self.filters.get(&rule.id).is_some_and(|there| {
                there.exact
                    && rule
                        .actions
                        .iter()
                        .all(|a| is_here(a) || there.rule.actions.contains(a))
            })
    }
}

/// Leave out what is done. If the place is, and the message is not there, somebody has put it back.
pub(super) fn leave_out(wish: &mut Wish, done: &Wish) {
    wish.read &= !done.read;
    wish.star &= !done.star;
    wish.important &= !done.important;
    wish.labels.retain(|id| !done.labels.contains(id));
    if wish.place == done.place {
        wish.place = Place::Unsaid;
    }
}

/// What is left to do with a message that is in a mailbox other than the inbox, or `None` if it was not one
/// of our filters that has put it there: then somebody has decided about it, and it stays as it is.
pub(super) fn left_there(
    wish: &Wish,
    possible: &[Place],
    done: &Wish,
    here: MailboxId,
    mailbox: impl Fn(Place) -> Option<MailboxId>,
) -> Option<Wish> {
    if !possible.iter().any(|p| mailbox(*p) == Some(here)) {
        return None;
    }
    let mut left = wish.clone();
    leave_out(&mut left, done);
    left.place = if mailbox(wish.place) == Some(here) {
        Place::Unsaid
    } else if wish.stays() {
        Place::Inbox
    } else {
        wish.place
    };
    Some(left)
}
