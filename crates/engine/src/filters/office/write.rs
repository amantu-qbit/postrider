//! A script on its way to the server.

use super::super::already::observe;
use super::super::compose::{Entry, Plan, Site, digest};
use super::super::merge::{Base, LeftOut};
use super::super::note::{Marker, Note, Seen};
use super::super::shared::MOST;
use super::script;
use pr_sieve::Installed;

/// A script for the server, and what to remember when it is there.
pub(in crate::filters) struct Write {
    pub rules: Vec<pr_sieve::Rule>,
    pub version: Option<String>,
    pub(super) entries: Vec<Entry>,
    pub(super) left_out: LeftOut,
    pub(super) plan: Plan,
    pub(super) site: Site,
    pub(super) marker: Marker,
    pub(super) claims: Vec<(String, u32)>,
}

impl Write {
    /// The server has taken it, as far as it says. Remember that.
    pub fn settle(self, note: &mut Note, installed: &Installed) {
        if let Some(problem) = &installed.problem {
            note.seen.problem = Some(problem.clone());
            return;
        }
        let refused = self.plan.rules.iter().zip(&installed.outcomes);
        let expected = pr_sieve::assess(&self.plan.rules, &self.site.caps);
        let refused = refused
            .zip(&expected)
            .filter(|((_, is), was)| was.on_server && !is.on_server);
        for ((rule, outcome), _) in refused {
            let why = outcome.note.clone().unwrap_or_default();
            note.refused.retain(|(d, _)| *d != digest(rule));
            note.refused.push((digest(rule), why));
        }
        // They are only good for filters that still exist.
        let surplus = note.refused.len().saturating_sub(MOST);
        note.refused.drain(..surplus);

        let applied = self.plan.does_something();
        let filters = if applied {
            observe(
                &self.entries,
                &self.plan,
                &self.plan.rules,
                &installed.outcomes,
                &self.site,
            )
        } else {
            Vec::new()
        };
        note.remember(Base::of(&self.marker.stamp, &self.entries, &self.left_out));
        let is_as_before = note.seen.applied == applied
            && note.seen.filters == filters
            && note
                .bases
                .get(1)
                .is_some_and(|b| Some(&b.filters) == note.bases.first().map(|b| &b.filters));
        note.seen = Seen {
            stamp: self.marker.stamp,
            applied,
            blind: false,
            problem: None,
            other: note.seen.other.take(),
            since: if is_as_before {
                note.seen.since
            } else {
                self.marker.at
            },
            filters,
            ledger: self.marker.ledger,
            composed: script(&self.plan.rules),
            missing: std::mem::take(&mut note.seen.missing),
            lacks: None,
        };
        for entry in self.entries {
            if let Some(known) = note.known.iter_mut().find(|k| k.key == entry.key) {
                known.homes = entry.shared.homes;
                let claim = self.claims.iter().find(|(k, _)| *k == entry.key);
                // It may have been saved again in the meantime.
                known.claimed = known.claimed.saturating_sub(claim.map_or(0, |(_, n)| *n));
            }
        }
    }

    /// Whether the server has refused something that it should know, so that the others have to be arranged
    /// anew.
    pub fn was_refused(&self, installed: &Installed) -> bool {
        let expected = pr_sieve::assess(&self.plan.rules, &self.site.caps);
        let both = installed.outcomes.iter().zip(&expected);
        installed.problem.is_none()
            && both
                .into_iter()
                .any(|(is, was)| was.on_server && !is.on_server)
    }
}
