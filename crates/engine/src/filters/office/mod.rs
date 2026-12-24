//! What has to change, here and on the server.
//!
//! An [`Office`] has everything that is known here about the filters of one account. Shown what is on the
//! server, it decides what to take over and what to write ([`Office::look`]). Nothing in this file waits for
//! anybody or changes anything, so each decision can be looked at before it is carried out by the
//! [`keeper`](super::keeper).

mod write;

pub(super) use write::Write;

use super::already::{Applied, There, observe};
use super::compose::{Entry, Plan, Site, compose, digest};
use super::forwards::Ledger;
use super::merge::{Base, LeftOut, merge, recognise};
use super::note::{Known, MARKER, Marker, Note, Seen};
use super::shared::{Home, MOST, Names, Shared, Trouble, is_name, name_of, random, short};
use super::slots::{Slot, Taken, arrange};
use crate::rules::examine;
use pr_sieve::{Action, Condition, Filters};
use pr_store::StoredMailbox;
use pr_types::api::{Account, Mailbox, Rule, RuleAction};
use pr_types::{Incoming, MailboxId, RuleId, Timestamp};
use std::collections::{HashMap, HashSet};

/// So long it can take until all computers that are switched on have heard of a change. Until then the
/// one that has forwarded mail for a filter goes on.
const SPREAD: i64 = 120;
/// So long another computer has time to put right itself what its script leaves out. Mostly it only waits for the
/// list of folders.
pub(super) const PATCH_AFTER: i64 = 10 * 60;

/// Everything that a decision about the filters of an account depends on.
pub(super) struct Office {
    pub account: Account,
    pub accounts: Vec<Account>,
    /// Of all accounts.
    pub mailboxes: Vec<Mailbox>,
    /// Those of this account that the server has.
    pub stored: Vec<StoredMailbox>,
    /// Those that are getting other names.
    pub moving: HashSet<MailboxId>,
    /// All, in their order.
    pub rules: Vec<Rule>,
    pub note: Note,
    /// The name of this computer.
    pub device: String,
    pub now: Timestamp,
}

/// The filters of this computer that are about one account.
#[derive(Default)]
pub(super) struct Ours {
    pub entries: Vec<Entry>,
    /// They name a folder that the server does not have yet. Until it does, nobody hears of them.
    waiting: HashSet<String>,
}

/// What to do now.
pub(super) struct Decision {
    pub note: Note,
    /// All filters of this computer as they are to be, if that is anything else than now.
    pub rules: Option<Vec<Slot>>,
    pub deleted: Vec<RuleId>,
    pub write: Option<Write>,
    /// Folders and labels that a filter names and nobody has heard of here.
    pub missing: Vec<String>,
    /// The script has come from somewhere else since we have looked last.
    pub from_elsewhere: bool,
    /// Digests of the filters that are new here.
    pub arriving: Vec<String>,
    /// Addresses to which filters from the server forward mail, and that nobody has entered here.
    pub forwards: Vec<String>,
}

/// What the script of a server says.
#[derive(Default)]
struct Theirs {
    entries: Vec<Entry>,
    marker: Option<Marker>,
    /// Something in it was not made by Postrider, although it looks so.
    has_nonsense: bool,
}

impl Theirs {
    fn read(rules: &[pr_sieve::Rule]) -> Self {
        let mut out = Self::default();
        let mut keys = HashSet::new();
        for rule in rules {
            if rule.id == MARKER {
                out.marker = Marker::read(rule);
                out.has_nonsense |= out.marker.is_none();
            } else if !rule.id.contains('/') {
                match Shared::read(&rule.source) {
                    Ok(shared)
                        if is_name(&rule.id)
                            && out.entries.len() < MOST
                            && keys.insert(rule.id.clone()) =>
                    {
                        out.entries.push(Entry {
                            key: rule.id.clone(),
                            shared,
                        });
                    }
                    _ => out.has_nonsense = true,
                }
            }
        }
        out
    }
}

/// Where the filters of an account are, for noticing that they are somewhere else now.
pub(super) fn address(account: &Account) -> Option<String> {
    let server = account.config.sieve.as_ref()?;
    // Whoever reads mail over POP3 has no folders and no marks on the server, so there is nothing that
    // a filter could do there.
    let has_folders = !matches!(account.config.incoming, Incoming::Pop3 { .. });
    let user = format!("{}:{}:{}", server.host, server.port, server.username);
    has_folders.then(|| short(&user))
}

impl Office {
    pub fn names(&self) -> Names {
        Names::new(&self.account, &self.mailboxes, &self.stored)
    }

    fn site(&self) -> Site {
        let caps = self.note.caps.clone();
        let mut site = Site::new(caps, &self.account, &self.stored);
        site.refused = self.note.refused.iter().cloned().collect();
        let moving = self.stored.iter().filter(|m| self.moving.contains(&m.id));
        let name = |m| name_of(&self.account.config.incoming, m);
        site.moving = moving.map(name).collect();
        site
    }

    /// The filters of this computer. Gives those that are new a name.
    pub fn ours(&mut self) -> Ours {
        let names = self.names();
        let (mut out, mut all_known) = (Ours::default(), Vec::new());
        let about_us = |r: &&Rule| r.account_id.is_none_or(|a| a == self.account.id);
        for rule in self.rules.iter().filter(about_us) {
            let known = self.note.key(rule.id).cloned();
            let mut known = known.unwrap_or_else(|| Known {
                id: rule.id,
                key: random(),
                approved: forwards(rule),
                ..Known::default()
            });
            let mut homes = known.homes.clone();
            if homes.is_empty() {
                homes.push(Home {
                    device: self.device.clone(),
                    since: 0,
                });
            }
            match Shared::of(rule, &names, homes) {
                Ok(shared) => {
                    if known.homes.is_empty() && self.note.arriving.contains(&shared.digest()) {
                        known.approved.clear();
                    }
                    // One for all accounts can be about folders of the others.
                    let is_empty = shared.deeds.is_empty() && !shared.stop;
                    if !(is_empty && rule.account_id.is_none()) {
                        let key = known.key.clone();
                        out.entries.push(Entry { key, shared });
                    }
                }
                Err(_) => drop(out.waiting.insert(known.key.clone())),
            }
            all_known.push(known);
        }
        self.note.known = all_known;
        out
    }

    /// Our own script, as it would be now.
    pub fn plan(&self, entries: &[Entry]) -> Plan {
        compose(entries, &self.site(), &self.note.seen.ledger, self.now)
    }

    /// The filters of which the server does not do all that ours would have it do, by their names.
    pub fn left_out(&self, entries: &[Entry], plan: &Plan) -> HashSet<String> {
        let wanted = expected(entries, plan, &self.site()).into_iter();
        let left_out = wanted.filter(|w| is_missing(w, &self.note.seen.filters));
        left_out.map(|w| w.key).collect()
    }

    /// Whether the server has to hear of something.
    pub fn has_news(&mut self) -> bool {
        let ours = self.ours();
        let seen = &self.note.seen;
        if seen.problem.is_some() {
            // It would not help.
            return false;
        }
        let Some(base) = self.note.current() else {
            return !ours.entries.is_empty();
        };
        let there = base
            .filters
            .iter()
            .filter(|(k, _)| !ours.waiting.contains(k));
        let here = ours.entries.iter().map(|e| (&e.key, e.shared.digest()));
        let is_same = here.eq(there.map(|(k, d)| (k, d.clone())));
        let is_claimed = |e: &Entry| self.note.rule(&e.key).is_some_and(|k| k.claimed > 0);
        let names = self.names();
        !is_same
            || ours.entries.iter().any(is_claimed)
            || seen.missing.iter().any(|name| names.find(name).is_ok())
            || script(&self.plan(&ours.entries).rules) != seen.composed
    }

    pub fn there(&mut self) -> There {
        let ours = self.ours();
        There::new(&self.note, &ours.entries, &self.names(), self.account.id)
    }

    /// Compare with what is on the server.
    pub fn look(mut self, found: Filters) -> Decision {
        let mut ours = self.ours();
        let now = self.now;
        self.note.looked = now;
        self.note.failure = None;
        self.note.caps = found.capabilities.clone();

        let theirs = Theirs::read(&found.rules);
        let is_newer = theirs.marker.as_ref().is_some_and(Marker::is_newer);
        let cannot_be_read = found.version.is_none() && found.problem.is_some();
        if is_newer || cannot_be_read {
            let newer =
                || "The filters on the server come from a newer version of Postrider".into();
            // Most of the time only little of it is different.
            let filters = std::mem::take(&mut self.note.seen.filters);
            self.note.seen = Seen {
                blind: found.applied,
                problem: found.problem.or_else(|| Some(newer())),
                other: found.other,
                filters: if found.applied { filters } else { Vec::new() },
                ..Seen::default()
            };
            return self.nothing();
        }

        let marker = theirs.marker.as_ref();
        let from_elsewhere = marker.is_some_and(|m| m.stamp != self.note.seen.stamp);
        let base = self.note.common(marker).cloned();
        let own_stamps = self.note.since(base.as_ref());
        for (former, key) in recognise(base.as_ref(), &mut ours.entries, &theirs.entries) {
            let known = self.note.known.iter_mut().find(|k| k.key == former);
            known.into_iter().for_each(|k| k.key.clone_from(&key));
        }
        // Of these the server keeps what it has.
        ours.entries.retain(|e| !ours.waiting.contains(&e.key));
        let there = theirs.entries.iter();
        let kept = there.filter(|e| ours.waiting.contains(&e.key)).cloned();
        ours.entries.extend(kept);
        let mut merged = merge(base.as_ref(), &ours.entries, &theirs.entries);

        // What is new here.
        let names = self.names();
        let (mut taken, mut left_out, mut asleep) =
            (Vec::new(), LeftOut::new(), HashSet::<String>::new());
        let (mut missing, mut arriving, mut forwards_came) = (Vec::new(), Vec::new(), Vec::new());
        let mut room = MOST.saturating_sub(self.rules.len());
        for entry in &merged {
            let known = self.note.rule(&entry.key).cloned();
            let local = ours.entries.iter().find(|e| e.key == entry.key);
            let digest = entry.shared.digest();
            let is_waiting = ours.waiting.contains(&entry.key);
            let is_same = local.is_some_and(|l| l.shared.digest() == digest);
            if let (Some(known), true) = (&known, is_waiting || is_same) {
                taken.push(Taken::Same(known.id));
                continue;
            }
            let id = known.as_ref().map_or(RuleId(0), |k| k.id);
            let offer = if known.is_none() && room == 0 {
                Err(None)
            } else {
                self.offer(&entry.shared, id, &names)
            };
            match offer {
                Ok(rule) => {
                    let approved = known.as_ref().map(|k| k.approved.as_slice());
                    let approved = approved.unwrap_or_default();
                    let is_new = |to: &&str| !approved.iter().any(|a| a.eq_ignore_ascii_case(to));
                    let new = entry.shared.forwards().filter(is_new);
                    forwards_came.extend(new.map(str::to_owned));
                    taken.push(match known {
                        Some(_) => Taken::Changed(rule),
                        None => {
                            room -= 1;
                            let here = Shared::of(&rule, &names, Vec::new());
                            arriving.extend(here.map(|s| s.digest()));
                            let known = Known {
                                key: entry.key.clone(),
                                homes: entry.shared.homes.clone(),
                                ..Known::default()
                            };
                            Taken::New(known, rule)
                        }
                    });
                }
                Err(why) => {
                    missing.extend(why);
                    left_out.insert(entry.key.clone(), local.map(|l| l.shared.digest()));
                    asleep.insert(entry.key.clone());
                    taken.extend(known.map(|k| Taken::Same(k.id)));
                }
            }
        }
        let is_left: HashSet<&str> = merged.iter().map(|e| e.key.as_str()).collect();
        let gone = ours
            .entries
            .iter()
            .filter(|e| !is_left.contains(e.key.as_str()));
        let gone: Vec<RuleId> = gone
            .filter_map(|e| Some(self.note.rule(&e.key)?.id))
            .collect();
        let arranged = arrange(
            &self.rules,
            self.account.id,
            &self.accounts,
            &self.mailboxes,
            taken,
            &gone,
        );

        self.homes(&mut merged, &theirs);
        for entry in &theirs.entries {
            let known = self.note.known.iter_mut().find(|k| k.key == entry.key);
            known
                .into_iter()
                .for_each(|k| k.homes.clone_from(&entry.shared.homes));
        }
        let mut site = self.site();
        site.asleep = asleep;
        let mut ledger = marker.map(|m| m.ledger.clone()).unwrap_or_default();
        ledger.add(&self.note.seen.ledger);
        let plan = compose(&merged, &site, &ledger, now);

        let composed = script(&plan.rules);
        let is_known = !from_elsewhere && marker.is_some();
        let is_needed = plan.does_something();
        // Whatever happens next, this is what is there now.
        let filters = if found.applied {
            observe(&merged, &plan, &found.rules, &found.outcomes, &site)
        } else {
            Vec::new()
        };
        // A folder that is not kept here is no place for mail that has to come here, and the same goes for other
        // computers. Only they know about that.
        let is_free = !plan.verdicts.iter().any(|v| v.forwards_here);
        let is_ours_better = found.problem.is_none()
            && is_free
            && is_poorer(&filters, &expected(&merged, &plan, &site));
        let is_same_script = marker.is_some() && !from_elsewhere;
        let lacks = self.note.seen.lacks.filter(|_| is_same_script);
        let lacks = is_ours_better.then(|| lacks.unwrap_or(now));
        let is_left = lacks.is_some_and(|since| now - since >= PATCH_AFTER);
        let has_anything = !merged.is_empty() || !theirs.entries.is_empty() || theirs.has_nonsense;
        let must_write = found.problem.is_none()
            && has_anything
            && (marker.is_none()
                || theirs.has_nonsense
                || theirs.entries != merged
                || found.outdated
                || is_needed && !found.applied
                || is_left
                || is_known
                    && composed != self.note.seen.composed
                    && composed != script(&found.rules)
                || forwards_secretly(&found.rules, &merged, &site));

        let stamp = marker.map(|m| m.stamp.clone()).unwrap_or_default();
        let before = &self.note.seen;
        let is_as_before = before.applied == found.applied && before.filters == filters;
        let is_as_before = is_as_before && self.note.current().is_some_and(|b| b.stamp == stamp);
        let written = marker.map_or(now, |m| m.at.min(now));
        let since = if is_as_before { before.since } else { written };
        if marker.is_some() {
            self.note
                .remember(Base::of(&stamp, &theirs.entries, &left_out));
        }
        self.note.seen = Seen {
            stamp: stamp.clone(),
            applied: found.applied,
            blind: false,
            problem: found.problem.clone(),
            other: found.other.clone(),
            since,
            filters,
            ledger: ledger.clone(),
            // Until it is written, there is something to write.
            composed: if must_write { String::new() } else { composed },
            missing: missing.clone(),
            lacks,
        };
        if !must_write && found.problem.is_none() {
            // This computer is their home already.
            let known = self.note.known.iter_mut();
            let concerned = known.filter(|k| merged.iter().any(|e| e.key == k.key));
            concerned.for_each(|k| k.claimed = 0);
        }

        let write = must_write.then(|| {
            ledger.begin(plan.steps.clone(), now);
            let before = std::iter::once(stamp)
                .chain(own_stamps)
                .chain(marker.into_iter().flat_map(|m| m.after.iter().cloned()));
            let marker = Marker::new(before, now, ledger);
            let mut rules = plan.rules.clone();
            rules.push(marker.rule());
            let known = self.note.known.iter();
            let claims = known
                .filter(|k| k.claimed > 0)
                .map(|k| (k.key.clone(), k.claimed));
            Write {
                rules,
                version: found.version.clone(),
                entries: merged.clone(),
                left_out: left_out.clone(),
                plan,
                site,
                marker,
                claims: claims.collect(),
            }
        });
        let (rules, deleted) = arranged.unzip();
        Decision {
            note: self.note,
            rules,
            deleted: deleted.unwrap_or_default(),
            write,
            missing,
            from_elsewhere,
            arriving,
            forwards: forwards_came,
        }
    }

    fn nothing(self) -> Decision {
        Decision {
            note: self.note,
            rules: None,
            deleted: Vec::new(),
            write: None,
            missing: Vec::new(),
            from_elsewhere: false,
            arriving: Vec::new(),
            forwards: Vec::new(),
        }
    }

    /// A filter from the server as one of this computer, if it could have been saved here. Otherwise the
    /// folder that is missing for it, or nothing if it is something else.
    fn offer(&self, shared: &Shared, id: RuleId, names: &Names) -> Result<Rule, Option<String>> {
        let rule = shared.rule(id, self.account.id, names, 0);
        let mut rule = rule.map_err(|t| match t {
            Trouble::Folder(name) => Some(name),
            Trouble::Nonsense => None,
        })?;
        // One for every account can be about a folder of another one, and then it only stops others here.
        let only_stops = rule.actions.is_empty() && rule.stop;
        rule.actions.extend(only_stops.then_some(RuleAction::Quiet));
        examine(&mut rule, &self.accounts, &self.mailboxes).map_err(|_| None)?;
        if only_stops {
            rule.actions.clear();
        }
        Ok(rule)
    }

    /// Who forwards what the server does not: the computer that somebody has saved a filter on.
    fn homes(&self, merged: &mut [Entry], theirs: &Theirs) {
        let there: HashMap<&str, &Vec<Home>> = theirs
            .entries
            .iter()
            .map(|e| (e.key.as_str(), &e.shared.homes))
            .collect();
        for entry in merged {
            if let Some(homes) = there.get(entry.key.as_str()) {
                entry.shared.homes.clone_from(homes);
            }
            let is_claimed = |k: &&Known| k.key == entry.key && k.claimed > 0;
            if self.note.known.iter().any(|k| is_claimed(&k)) {
                let since = self.now.saturating_add(SPREAD);
                entry.shared.homes = Home::moved(&entry.shared.homes, &self.device, since);
            }
        }
    }
}

/// What a server does of each filter if it has this script of ours.
fn expected(entries: &[Entry], plan: &Plan, site: &Site) -> Vec<Applied> {
    let outcomes = pr_sieve::assess(&plan.rules, &site.caps);
    observe(entries, plan, &plan.rules, &outcomes, site)
}

/// Whether some of what is expected of this filter is not done.
fn is_missing(wanted: &Applied, done: &[Applied]) -> bool {
    let done = done.iter().find(|d| d.key == wanted.key);
    !done.is_some_and(|done| wanted.deeds.iter().all(|d| done.deeds.contains(d)))
}

/// Whether ours would do more, and nothing less. If each of two computers knows something that the other does not,
/// they would go on correcting each other for ever.
fn is_poorer(done: &[Applied], ours: &[Applied]) -> bool {
    ours.iter().any(|o| is_missing(o, done)) && !done.iter().any(|d| is_missing(d, ours))
}

/// Addresses that a filter forwards to.
pub(super) fn forwards(rule: &Rule) -> Vec<String> {
    let to = |a: &RuleAction| match a {
        RuleAction::Forward { to } => Some(to.clone()),
        _ => None,
    };
    rule.actions.iter().filter_map(to).collect()
}

/// A digest of what a script does. The marker says nothing about that, and neither do filters that are only
/// kept there, of which some may not even exist here.
fn script(rules: &[pr_sieve::Rule]) -> String {
    let is_applied = |r: &&pr_sieve::Rule| !matches!(r.condition, Condition::OnlyHere(_));
    let parts: Vec<String> = rules.iter().filter(is_applied).map(digest).collect();
    short(&parts.join(" "))
}

/// Mail goes somewhere, and no filter that the user can see says so.
fn forwards_secretly(script: &[pr_sieve::Rule], visible: &[Entry], site: &Site) -> bool {
    let visible = visible
        .iter()
        .filter(|e| e.shared.on && !site.asleep.contains(&e.key));
    let to: HashSet<&str> = visible.flat_map(|e| e.shared.forwards()).collect();
    let actions = script.iter().flat_map(|r| &r.actions);
    actions
        .into_iter()
        .any(|a| matches!(a, Action::Redirect(address) if !to.contains(address.as_str())))
}

impl Ledger {
    /// What another script has forwarded that this one does not know about, because somebody has written it
    /// at the same time.
    pub fn add(&mut self, other: &Self) {
        for era in &other.0 {
            if !self.0.contains(era) {
                self.0.push(era.clone());
            }
        }
        self.0.sort_by_key(|e| e.since);
        self.shorten();
    }
}
