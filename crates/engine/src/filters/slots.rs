//! Taking filters over without getting those of other accounts mixed up.
//!
//! There is one list of filters for all accounts, and some of them are for every account. The list that a
//! server has is about one account. So a change that was made there must not reach the others: a filter
//! for every account that is changed, deleted or put into another order there becomes one for each
//! account.

use super::note::Known;
use pr_types::api::{Account, Mailbox, Rule, RuleAction};
use pr_types::{AccountId, RuleId};
use std::collections::{HashMap, HashSet};

/// A filter of the account, in the order that both sides are to have.
pub(super) enum Taken {
    /// As it is here.
    Same(RuleId),
    /// In place of the one here with the same id.
    Changed(Rule),
    /// With what is known about it, but for its id.
    New(Known, Rule),
}

/// One filter of the new list.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Slot {
    pub rule: Rule,
    /// It has to be stored.
    pub is_changed: bool,
    /// If it comes from the server and is new here.
    pub known: Option<Known>,
    /// It was made out of this one, for its account.
    pub instead_of: Option<RuleId>,
}

impl Slot {
    fn same(rule: &Rule) -> Self {
        Self {
            rule: rule.clone(),
            is_changed: false,
            known: None,
            instead_of: None,
        }
    }
}

/// The new list of all filters, and those that are to be deleted. `None` if nothing changes.
pub(super) fn arrange(
    rules: &[Rule],
    account: AccountId,
    accounts: &[Account],
    mailboxes: &[Mailbox],
    taken: Vec<Taken>,
    gone: &[RuleId],
) -> Option<(Vec<Slot>, Vec<RuleId>)> {
    let place: HashMap<RuleId, usize> = rules.iter().enumerate().map(|(n, r)| (r.id, n)).collect();
    let is_for_all = |id: RuleId| {
        let rule = place.get(&id).and_then(|n| rules.get(*n));
        rule.is_some_and(|r| r.account_id.is_none())
    };
    let id = |t: &Taken| match t {
        Taken::Same(id) => Some(*id),
        Taken::Changed(rule) => Some(rule.id),
        Taken::New(..) => None,
    };
    let in_order = |ids: &[RuleId]| ids.is_sorted_by_key(|id| place.get(id).copied());
    let old: Vec<RuleId> = taken.iter().filter_map(id).collect();
    let is_ordered = in_order(&old);
    if is_ordered && gone.is_empty() && taken.iter().all(|t| matches!(t, Taken::Same(_))) {
        return None;
    }

    // These are not for all accounts any more.
    let changed = taken
        .iter()
        .filter(|t| matches!(t, Taken::Changed(_)))
        .filter_map(id);
    let mut split: HashSet<RuleId> = changed.chain(gone.iter().copied()).collect();
    split.retain(|id| is_for_all(*id));
    let for_all: Vec<RuleId> = old.iter().copied().filter(|id| is_for_all(*id)).collect();
    if !in_order(&for_all) {
        split.extend(for_all);
    }

    let gone: HashSet<RuleId> = gone.iter().copied().collect();
    // What stays where it is. If the order is another one, only the filters of the account move.
    let is_ours = |r: &Rule| r.account_id == Some(account) || split.contains(&r.id);
    let moves = |r: &Rule| !is_ordered && is_ours(r) && old.contains(&r.id);
    let mut out: Vec<Slot> = Vec::with_capacity(rules.len() + taken.len());
    let mut first = None;
    for rule in rules {
        if split.contains(&rule.id) {
            let others = accounts.iter().filter(|a| a.id != account);
            let copies = others.filter_map(|a| copy(rule, a.id, mailboxes));
            // If the program has ended in the middle of this, some of them are here already.
            out.extend(copies.filter(|c| !rules.iter().any(|r| is_same(r, &c.rule))));
        }
        if is_ours(rule) && first.is_none() {
            first = Some(out.len());
        }
        if !gone.contains(&rule.id) && !moves(rule) {
            out.push(Slot::same(rule));
        }
    }

    // And the others behind those that they follow.
    let find = |out: &[Slot], id: RuleId| out.iter().position(|s| s.rule.id == id && id.0 != 0);
    let anchor = old.iter().find_map(|id| find(&out, *id));
    let mut next = anchor.map_or(first.unwrap_or(out.len()), |a| {
        first.map_or(a, |f| f.min(a))
    });
    if first.is_none() && anchor.is_none() {
        next = out.len();
    }
    for t in taken {
        let slot = match t {
            Taken::Same(id) => {
                if let Some(at) = find(&out, id) {
                    let becomes_ours = split.contains(&id);
                    if let Some(slot) = out.get_mut(at).filter(|_| becomes_ours) {
                        narrow(&mut slot.rule, account, mailboxes);
                        slot.is_changed = true;
                    }
                    next = at + 1;
                    continue;
                }
                let Some(rule) = place.get(&id).and_then(|n| rules.get(*n)) else {
                    continue;
                };
                let mut slot = Slot::same(rule);
                if split.contains(&id) {
                    narrow(&mut slot.rule, account, mailboxes);
                    slot.is_changed = true;
                }
                slot
            }
            Taken::Changed(rule) => {
                if let Some(at) = find(&out, rule.id) {
                    if let Some(slot) = out.get_mut(at) {
                        (slot.rule, slot.is_changed) = (rule, true);
                    }
                    next = at + 1;
                    continue;
                }
                Slot {
                    rule,
                    is_changed: true,
                    known: None,
                    instead_of: None,
                }
            }
            Taken::New(known, rule) => Slot {
                rule,
                is_changed: true,
                known: Some(known),
                instead_of: None,
            },
        };
        next = next.min(out.len());
        out.insert(next, slot);
        next += 1;
    }
    let deleted = rules
        .iter()
        .map(|r| r.id)
        .filter(|id| gone.contains(id))
        .collect();
    Some((out, deleted))
}

fn is_same(a: &Rule, b: &Rule) -> bool {
    let same = Rule {
        id: a.id,
        position: a.position,
        on_server: a.on_server,
        server_note: a.server_note.clone(),
        ..b.clone()
    };
    *a == same
}

/// A filter for every account as one for this account alone. `None` if nothing is left of it. One that only
/// has something to do elsewhere can still stop those behind it.
fn copy(rule: &Rule, account: AccountId, mailboxes: &[Mailbox]) -> Option<Slot> {
    let mut copy = rule.clone();
    copy.id = RuleId(0);
    narrow(&mut copy, account, mailboxes);
    (!copy.actions.is_empty() || copy.stop).then_some(Slot {
        rule: copy,
        is_changed: true,
        known: None,
        instead_of: Some(rule.id),
    })
}

fn narrow(rule: &mut Rule, account: AccountId, mailboxes: &[Mailbox]) {
    rule.account_id = Some(account);
    let is_foreign = |id| {
        mailboxes
            .iter()
            .any(|m| m.id == id && m.account_id != account)
    };
    rule.actions.retain(|a| match a {
        RuleAction::AddLabel { mailbox_id } | RuleAction::Move { mailbox_id } => {
            !is_foreign(*mailbox_id)
        }
        _ => true,
    });
}
