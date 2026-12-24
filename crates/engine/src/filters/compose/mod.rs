//! The filters of an account as a list of rules that a server can apply.
//!
//! Here, the first filter that names a folder has decided where a message goes, and archiving gives way to
//! every other place ([`Wish`](crate::rules::Wish)). In a script, the last one wins. So where several filters
//! name folders, the script has two parts: first the folders in the reverse order, so that the first filter
//! comes last, and then everything else in the user's order. Mostly that is not necessary, and each filter is
//! one rule.
//!
//! A filter that ends the filtering has to do so wherever the others run. If the server cannot apply it, or not
//! to all messages that it means, those behind it leave everything to us that it may mean.
//!
//! What a filter wants and the server cannot do is done here. The same goes for the messages that the server
//! does not recognise. So nothing here has to be complete, but nothing may be done there that would not be
//! done here.

mod parts;
mod site;

pub(super) use site::Site;

use super::forwards::{self, Forwarding, Ledger, Step};
use super::shared::{Shared, short};
use super::translate::{Meaning, all, always, any, never, not};
use parts::{in_circles, is_contested, places};
use pr_sieve::{Action, Condition, Outcome, Rule, assess};
use pr_store::Query;
use pr_types::Timestamp;
use site::{Effects, Goal};
use std::collections::HashMap;

/// Each time a server refuses something, the rest is arranged anew. Then it has had its chance.
const ROUNDS: usize = 10;
/// The parts of a filter that forward, one for each address, are numbered.
const FORWARD: &str = "forward";

/// A filter with the name that it has on all computers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entry {
    pub key: String,
    pub shared: Shared,
}

/// A filter that the server applies.
struct Piece<'a> {
    entry: &'a Entry,
    surely: Condition,
    maybe: Condition,
    effects: Effects,
}

/// What becomes of a filter, as far as it can be said without the server.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Verdict {
    /// All of it can run there, but for things that exist only in Postrider.
    pub whole: bool,
    /// Something of it runs there.
    pub partly: bool,
    /// The server recognises all messages that it means.
    pub exact: bool,
    /// Some mail has to come here to be forwarded.
    pub forwards_here: bool,
    /// Whole sentences: what is different on the server, or why something stays here.
    pub remarks: Vec<String>,
}

/// What to put on the server.
#[derive(Debug, Clone, Default)]
pub(super) struct Plan {
    pub rules: Vec<Rule>,
    /// What it forwards, for the ledger.
    pub steps: Vec<Step>,
    /// For each filter, in the same order.
    pub verdicts: Vec<Verdict>,
}

/// Parts that are refused, and why.
type Refused = HashMap<String, String>;
/// Among them, no name of a filter: mail must not go into folders that are not kept here.
const HIDING: &str = "/hiding";

struct Draft {
    plan: Plan,
    /// These are only stored.
    stored: Vec<bool>,
}

/// Arrange the filters for a server.
pub(super) fn compose(entries: &[Entry], site: &Site, ledger: &Ledger, now: Timestamp) -> Plan {
    let mut refused = Refused::new();
    for round in 0..=ROUNDS {
        let mut draft = arrange(entries, site, ledger, now, &refused, round == ROUNDS);
        let outcomes = assess(&draft.plan.rules, &site.caps);
        let known = refused.len();
        if draft.plan.verdicts.iter().any(|v| v.forwards_here) {
            refused.entry(HIDING.to_owned()).or_default();
        }
        let expected = draft.plan.rules.iter().zip(&outcomes).zip(&draft.stored);
        for ((rule, outcome), _) in expected.filter(|(_, is_stored)| !**is_stored) {
            let known = || site.refused.get(&digest(rule)).cloned();
            let why = if outcome.on_server && !site.refused.is_empty() {
                known()
            } else {
                (!outcome.on_server).then(|| outcome.note.clone().unwrap_or_default())
            };
            if let Some(why) = why {
                refused.entry(rule.id.clone()).or_insert(why);
            }
        }
        if refused.len() == known {
            draft.plan.explain(entries, &outcomes);
            return draft.plan;
        }
    }
    Plan::default()
}

impl Plan {
    /// There is something in it that a server can apply.
    pub fn does_something(&self) -> bool {
        let is_real = |r: &Rule| !matches!(r.condition, Condition::OnlyHere(_));
        self.rules.iter().any(is_real)
    }

    /// Add what a server would do differently.
    fn explain(&mut self, entries: &[Entry], outcomes: &[Outcome]) {
        for (rule, outcome) in self.rules.iter().zip(outcomes) {
            let Some(note) = outcome.note.as_ref().filter(|_| outcome.on_server) else {
                continue;
            };
            let filter = entries.iter().position(|e| e.key == key_of(&rule.id));
            if let Some(verdict) = filter.and_then(|n| self.verdicts.get_mut(n)) {
                verdict.remark(note);
            }
        }
    }
}

impl Verdict {
    fn remark(&mut self, text: &str) {
        let text = format!("{}.", text.trim_end_matches('.'));
        if !self.remarks.contains(&text) {
            self.remarks.push(text);
        }
    }
}

/// What a part of a script does, for remembering that a server has refused it.
pub(super) fn digest(rule: &Rule) -> String {
    let rule = Rule {
        name: String::new(),
        source: String::new(),
        ..rule.clone()
    };
    short(&serde_json::to_string(&rule).unwrap_or_default())
}

/// Which filter a rule of a script belongs to.
pub(super) fn key_of(id: &str) -> &str {
    id.split_once('/').map_or(id, |(key, _)| key)
}

/// `hopeless`: the server has refused so much that it only gets to keep the filters.
fn arrange(
    entries: &[Entry],
    site: &Site,
    ledger: &Ledger,
    now: Timestamp,
    refused: &Refused,
    hopeless: bool,
) -> Draft {
    let mut verdicts: Vec<Verdict> = Vec::with_capacity(entries.len());
    let mut pieces: Vec<Option<Piece>> = Vec::with_capacity(entries.len());
    // What earlier filters mean that end the filtering, as far as the server does not do that.
    let mut blocked: Vec<(Condition, &str)> = Vec::new();
    // What earlier filters keep out of Junk.
    let mut never_junk: Vec<Condition> = Vec::new();
    let mut steps: Vec<Step> = Vec::new();
    // Without variables, a script forgets that an earlier filter wants mail to stay in the inbox.
    let forgets = !site.caps.has("variables");
    let mut keeps = false;
    let must_see = refused.contains_key(HIDING);
    let restless = ledger.is_restless(now);

    for entry in entries {
        let shared = &entry.shared;
        let mut verdict = Verdict::default();
        let query = Query::parse(&shared.query, false);
        let meaning = match &query {
            (query, None)
                if !query.is_empty() && shared.on && !site.asleep.contains(&entry.key) =>
            {
                Meaning::of(query.expr())
            }
            // One that is not understood does nothing here either, and does not stop others.
            _ => {
                verdicts.push(verdict);
                pieces.push(None);
                continue;
            }
        };
        let mut effects = Effects::of(shared, site);
        effects
            .here
            .iter()
            .for_each(|h| verdict.remark(&format!("The server cannot {h}")));
        let folder = effects.goal.as_ref().and_then(Goal::folder);
        let closed = folder.and_then(|name| {
            if site.moving.contains(name) {
                Some("Its folder is just getting another name")
            } else if must_see && !site.is_synced(name) {
                Some(
                    "The folder is not kept on this device, and mail in it would be hidden from filters \
                     that only run here",
                )
            } else {
                None
            }
        });
        if let Some(why) = closed {
            effects.goal = None;
            verdict.remark(why);
        }

        let main_refused = refused.get(&entry.key);
        let stopper = blocked.iter().find(|(c, _)| *c == always());
        let surely = all([
            meaning.surely.clone(),
            not(any(blocked.iter().map(|(c, _)| c.clone()))),
        ]);
        let mut is_there = false;
        if let Some(what) = meaning.unknown {
            verdict.remark(&format!("The server does not know {what}"));
        } else if hopeless {
            verdict.remark("The server does not accept these filters");
        } else if let Some((_, name)) = stopper {
            verdict.remark(&format!(
                "{} comes first and only runs here, and it can keep this one from being applied",
                quoted(name)
            ));
        } else if let Some(why) = main_refused {
            verdict.remark(why);
        } else if surely == never() {
            verdict.remark("On the server, new mail is never like this");
        } else {
            is_there = true;
        }

        if is_there {
            if let Some(Goal::Junk(_)) = effects.goal
                && !never_junk.is_empty()
            {
                // Said first, and only known here.
                effects.goal = None;
                verdict.remark("Another filter keeps mail out of Junk, which only works here");
            }
            if let Some(why) = refused.get(&format!("{}/place", entry.key)) {
                verdict.remark(why);
                effects.goal = None;
            }
            let stays = effects.goal == Some(Goal::Inbox);
            if keeps && !stays && effects.goal.is_some() {
                effects.goal = None;
                verdict.remark(
                    "Another filter keeps some of this mail in the inbox, which this server cannot take into \
                     account",
                );
            }
            keeps |= forgets && stays && !shared.stop;
            // If one of them stays here, all of them do, because they leave the same receipt.
            let refusal = (0..effects.forwards.len())
                .find_map(|n| refused.get(&format!("{}/{FORWARD}{n}", entry.key)));
            if let Some(why) = refusal {
                verdict.remark(why);
                effects.forwards.clear();
            }
            if restless && !effects.forwards.is_empty() {
                effects.forwards.clear();
                verdict.remark(
                    "After many changes in a short time, the server begins to forward mail again in a \
                     few hours",
                );
            }
        }

        let to = if is_there {
            effects.forwards.clone()
        } else {
            Vec::new()
        };
        if !to.is_empty() || shared.stop {
            steps.push(Step {
                key: entry.key.clone(),
                query: shared.query.clone(),
                to,
                stop: shared.stop,
            });
        }
        verdict.exact = is_there && meaning.is_exact() && blocked.is_empty();
        if let (true, Some((_, name))) = (is_there, blocked.first()) {
            verdict.remark(&format!(
                "Mail that {} may mean is filtered here, because that filter comes first and only runs here",
                quoted(name)
            ));
        }
        if effects.never_junk {
            never_junk.push(meaning.maybe.clone());
        }
        if shared.stop && !(is_there && meaning.is_exact()) {
            blocked.push((meaning.maybe.clone(), &shared.name));
        }
        if is_there && effects.is_nothing() && !shared.stop && verdict.remarks.is_empty() {
            verdict.remark("Tabs and notifications exist only in Postrider");
        }
        verdict.whole = is_there && effects.is_whole(shared);
        verdict.partly = is_there && !effects.is_nothing();
        if verdict.partly && !meaning.is_exact() {
            verdict.remark("The server does not recognise all mail that this filter means");
        }
        verdict.forwards_here =
            shared.forwards().next().is_some() && !(verdict.whole && verdict.exact);
        let piece = Piece {
            entry,
            surely,
            maybe: meaning.maybe,
            effects,
        };
        pieces.push(is_there.then_some(piece));
        verdicts.push(verdict);
    }
    while steps.last().is_some_and(|s| s.to.is_empty()) {
        steps.pop();
    }

    let mut draft = Draft {
        plan: Plan {
            rules: Vec::new(),
            steps,
            verdicts,
        },
        stored: Vec::new(),
    };
    let there: Vec<&Piece> = pieces.iter().flatten().collect();
    let in_two_parts = site.caps.has("variables") && is_contested(&there);
    if in_two_parts {
        places(&there, &mut draft);
    }
    let forwarding: Vec<Forwarding> = there
        .iter()
        .filter(|p| !p.effects.forwards.is_empty())
        .map(|p| Forwarding {
            surely: p.surely.clone(),
            maybe: p.maybe.clone(),
        })
        .collect();
    let caution = ledger.caution(&draft.plan.steps, now);
    if caution != never() {
        let senders = draft.plan.verdicts.iter_mut().zip(entries);
        let senders = senders.filter(|(_, e)| e.shared.on && e.shared.forwards().next().is_some());
        senders.for_each(|(v, _)| v.forwards_here = true);
    }
    let leave = any([forwards::undecided(&forwarding), caution, in_circles(site)]);
    for (entry, piece) in entries.iter().zip(&pieces) {
        let mut main = Rule {
            id: entry.key.clone(),
            name: entry.shared.name.clone(),
            condition: Condition::OnlyHere("what this filter means".into()),
            actions: Vec::new(),
            stop: false,
            source: entry.shared.write(),
        };
        let mut is_stored = true;
        if let Some(piece) = piece {
            draft.forward(piece, &leave);
            let flags = piece.effects.flags.iter().cloned().map(Action::Flag);
            main.actions.extend(flags);
            if !in_two_parts {
                main.actions
                    .extend(piece.effects.goal.as_ref().map(Goal::action));
            }
            main.stop = entry.shared.stop;
            if !main.actions.is_empty() || main.stop {
                main.condition = piece.surely.clone();
                is_stored = false;
            }
        }
        draft.plan.rules.push(main);
        draft.stored.push(is_stored);
    }
    draft
}

fn quoted(name: &str) -> String {
    if name.is_empty() {
        "Another filter".to_owned()
    } else {
        format!("“{name}”")
    }
}
