//! Where each filter runs, in words for the user.

use super::keeper::open;
use super::note::Note;
use super::office::Office;
use super::shared::Home;
use crate::compute::compute;
use crate::session::Session;
use pr_types::api::Rule;
use pr_types::{ErrorKind, Result, RuleId};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Whether servers apply a filter, so that it works while Postrider is not running, and what there is to
/// say about that.
pub(crate) type Place = (bool, Option<String>);

const HERE: &str = "It works while Postrider is running.";
const REST: &str = "Postrider does the rest while it is running.";
const STILL: &str = "The server still applies it, until Postrider can tell it about the change.";

/// Somebody who has got hold of the password could have done that, and it works without this computer.
const FOREIGN: &str = "It was added on another device, and it forwards your mail to an address that nobody has \
                       entered on this one. If you do not know it, delete it and change the password of your \
                       account. If it is yours, save it here once.";
const LEFT_OUT: &str = "Another device has arranged the filters on the server, and this one is not applied there \
                        at the moment.";

/// What becomes of a filter in one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum State {
    /// The server applies it, with these differences.
    There(Vec<String>),
    /// It does not, or not completely.
    Here(String),
    /// It is switched off, and the server has not heard of that yet.
    Still,
}

/// For each of these filters.
pub(crate) async fn explain(s: &Arc<Session>, rules: &[Rule]) -> Result<HashMap<RuleId, Place>> {
    let mut states: HashMap<RuleId, Vec<(String, State)>> = HashMap::new();
    for account in s.store.accounts().await? {
        let concerns = |r: &&Rule| r.account_id.is_none_or(|a| a == account.id);
        let concerned: Vec<RuleId> = rules.iter().filter(concerns).map(|r| r.id).collect();
        // One that is switched off does not say anything about filters for all of them.
        let is_only_one = rules.iter().any(|r| r.account_id == Some(account.id));
        if concerned.is_empty() || !account.enabled && !is_only_one {
            continue;
        }
        let has_server = s
            .account(account.id)
            .is_ok_and(|a| a.link.filters.is_some());
        let office = if has_server {
            open(s, account.id).await?
        } else {
            None
        };
        let known = match office {
            Some(office) => Some(compute(move || office.states()).await?),
            None => None,
        };
        for id in concerned {
            let state = match &known {
                Some(known) => known.get(&id).cloned(),
                None => Some(State::Here(HERE.to_owned())),
            };
            if let Some(state) = state {
                states
                    .entry(id)
                    .or_default()
                    .push((account.email.clone(), state));
            }
        }
    }
    let one = |r: &Rule| {
        let states = states.remove(&r.id).unwrap_or_default();
        (
            r.id,
            if r.enabled {
                together(states)
            } else {
                let is_applied = states.iter().any(|(_, s)| *s == State::Still);
                (is_applied, is_applied.then(|| STILL.to_owned()))
            },
        )
    };
    Ok(rules.iter().map(one).collect())
}

/// One answer for all accounts that a filter is about.
fn together(states: Vec<(String, State)>) -> Place {
    if states.is_empty() {
        return (false, Some(HERE.to_owned()));
    }
    let is_there = states.iter().all(|(_, s)| matches!(s, State::There(_)));
    // Each text once, with the accounts it is about.
    let mut texts: Vec<(String, Vec<String>)> = Vec::new();
    for (email, state) in states {
        let text = match state {
            State::There(remarks) if is_there => remarks.join(" "),
            State::There(remarks) if remarks.is_empty() => "It runs on the server.".to_owned(),
            State::There(remarks) => format!("It runs on the server. {}", remarks.join(" ")),
            State::Here(text) => text,
            State::Still => STILL.to_owned(),
        };
        match texts.iter_mut().find(|(t, _)| *t == text) {
            Some((_, emails)) => emails.push(email),
            None => texts.push((text, vec![email])),
        }
    }
    let is_same = texts.len() == 1;
    let mut out = Vec::new();
    for (text, emails) in texts {
        if text.is_empty() {
            continue;
        }
        out.push(if is_same {
            text
        } else {
            format!("{}: {text}", emails.join(", "))
        });
    }
    (is_there, Some(out.join("\n")).filter(|t| !t.is_empty()))
}

impl Office {
    /// For each filter that is about this account.
    pub(super) fn states(mut self) -> HashMap<RuleId, State> {
        let ours = self.ours();
        let plan = self.plan(&ours.entries);
        let note = &self.note;
        let left_out = self.left_out(&ours.entries, &plan);
        let base: Vec<_> = note.current().iter().flat_map(|b| &b.filters).collect();
        let keys: HashSet<&str> = ours.entries.iter().map(|e| e.key.as_str()).collect();
        let known: HashSet<&str> = base.iter().map(|(k, _)| k.as_str()).collect();
        // Which of two filters comes first decides where mail goes, so one that was moved is another one.
        let here = ours
            .entries
            .iter()
            .filter(|e| known.contains(e.key.as_str()));
        let base: HashMap<&str, &str> = base
            .into_iter()
            .filter(|(k, _)| keys.contains(k.as_str()))
            .zip(here)
            .filter(|((k, _), e)| *k == e.key)
            .map(|((k, d), _)| (k.as_str(), d.as_str()))
            .collect();
        let mut out = HashMap::new();
        for (entry, verdict) in ours.entries.iter().zip(&plan.verdicts) {
            let Some(known) = note.rule(&entry.key) else {
                continue;
            };
            if !entry.shared.on {
                if note.seen.applied && note.seen.filters.iter().any(|f| f.key == entry.key) {
                    out.insert(known.id, State::Still);
                }
                continue;
            }
            let state = |reasons: &[String], ending: &str| {
                let all = reasons.iter().map(String::as_str).chain([ending]);
                State::Here(all.collect::<Vec<_>>().join(" "))
            };
            let mut remarks = verdict.remarks.clone();
            if entry.shared.forwards().next().is_some() && verdict.forwards_here {
                let homes = &entry.shared.homes;
                let is_home = Home::responsible(homes, self.now) == Some(self.device.as_str());
                if !is_home {
                    remarks.push(
                        "What the server does not forward is forwarded by the computer on which this \
                         filter was saved last. Save it here if that is to be this one."
                            .to_owned(),
                    );
                }
            }
            let is_known = |to| known.approved.iter().any(|a| a.eq_ignore_ascii_case(to));
            if !entry.shared.forwards().all(is_known) {
                remarks.push(FOREIGN.to_owned());
            }
            let is_all = verdict.whole && verdict.exact && !verdict.forwards_here;
            let ending = if verdict.partly { REST } else { HERE };
            let is_there = base.get(entry.key.as_str()) == Some(&entry.shared.digest().as_str());
            let is_current = is_there && note.seen.applied;
            out.insert(
                known.id,
                if note.looked == 0 {
                    state(&[unknown(note)], HERE)
                } else if !verdict.whole && !verdict.partly {
                    state(&remarks, HERE)
                } else if let Some(why) = trouble(note, is_current, &entry.key) {
                    state(&[why], HERE)
                } else if left_out.contains(&entry.key) {
                    state(&[LEFT_OUT.to_owned()], HERE)
                } else if is_all {
                    State::There(remarks)
                } else {
                    state(&remarks, ending)
                },
            );
        }
        // Those that name a folder which is still to be created, and those that have nothing to do with
        // this account.
        for rule in self
            .rules
            .iter()
            .filter(|r| r.account_id == Some(self.account.id))
        {
            let text = "Its folder is not on the server yet.";
            out.entry(rule.id)
                .or_insert_with(|| State::Here(format!("{text} {HERE}")));
        }
        out
    }
}

/// Why nobody knows what the server can do.
fn unknown(note: &Note) -> String {
    match failure(note) {
        Some(why) => format!("{why} So nobody knows yet whether this filter can run there."),
        None => {
            "Postrider has not asked the server yet whether this filter can run there.".to_owned()
        }
    }
}

/// Why the server does not apply what it should.
fn trouble(note: &Note, is_current: bool, key: &str) -> Option<String> {
    let seen = &note.seen;
    if let Some(problem) = &seen.problem {
        let problem = problem.trim_end_matches('.');
        // The script has our name, and still it is not touched.
        let help = if seen.blind {
            " If you do not need what is there, delete the script “postrider” in the webmail, and it is \
             written again."
        } else {
            ""
        };
        return Some(format!("{problem}.{help}"));
    }
    if is_current {
        return None;
    }
    let mut out = "This change is not on the server yet.".to_owned();
    if seen.applied && seen.filters.iter().any(|f| f.key == key) {
        // It may forward mail to an address that the user has just corrected.
        out.push_str(" Until it is, the server applies this filter as it was before.");
    }
    if let Some(why) = failure(note) {
        out.push(' ');
        out.push_str(&why);
    }
    Some(out)
}

fn failure(note: &Note) -> Option<String> {
    let failure = note.failure.as_ref()?;
    Some(match failure.kind {
        ErrorKind::Network | ErrorKind::Timeout => {
            "The server for filters cannot be reached at the moment.".to_owned()
        }
        ErrorKind::Auth => {
            "The server for filters does not accept the password of this account.".to_owned()
        }
        ErrorKind::Conflict => "Another computer is changing the filters there.".to_owned(),
        _ => format!("{}.", failure.message.trim_end_matches('.')),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn there(remarks: &[&str]) -> State {
        State::There(remarks.iter().map(|r| (*r).to_owned()).collect())
    }
    fn here(text: &str) -> State {
        State::Here(text.into())
    }
    fn say(states: &[(&str, State)]) -> Place {
        together(
            states
                .iter()
                .map(|(a, s)| ((*a).to_owned(), s.clone()))
                .collect(),
        )
    }

    #[test]
    fn a_filter_for_several_accounts_names_those_that_differ() {
        assert_eq!(say(&[]), (false, Some(HERE.into())));
        assert_eq!(say(&[("a@x", there(&[]))]), (true, None));
        assert_eq!(
            say(&[("a@x", there(&[])), ("b@x", there(&[]))]),
            (true, None)
        );
        assert_eq!(say(&[("a@x", here("No."))]), (false, Some("No.".into())));
        // One text for all of them.
        assert_eq!(
            say(&[("a@x", here("No.")), ("b@x", here("No."))]),
            (false, Some("No.".into()))
        );
        let mixed = say(&[
            ("a@x", there(&[])),
            ("b@x", here("No.")),
            ("c@x", there(&[])),
        ]);
        let text = "a@x, c@x: It runs on the server.\nb@x: No.";
        assert_eq!(mixed, (false, Some(text.into())));
        // It runs everywhere, but not in the same way.
        let differs = say(&[
            ("a@x", there(&["Files count as text."])),
            ("b@x", there(&[])),
        ]);
        assert_eq!(differs, (true, Some("a@x: Files count as text.".into())));
    }
}
