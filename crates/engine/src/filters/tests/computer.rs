//! A computer without a store, a session or anything to wait for. It puts the parts together as the keeper
//! does it.

use super::super::note::Note;
use super::super::office::Office;
use super::super::slots::Slot;
use super::desk::{NOW, me, shown, stored};
use super::fake::World;
use pr_store::StoredMailbox;
use pr_types::api::{Account, Rule};
use pr_types::{RuleId, Timestamp};
use std::collections::HashSet;

/// Where a program ends too early.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// Filters from the server are here, but not what is known about them.
    BeforeNote,
    /// The server has the new script, and nobody has heard that.
    BeforeAnswer,
}

pub struct Computer {
    pub device: String,
    /// The first one is the one that has a server for filters.
    pub accounts: Vec<Account>,
    /// Of all accounts.
    pub stored: Vec<StoredMailbox>,
    pub rules: Vec<Rule>,
    next_id: i64,
    pub note: Note,
    /// Folders and labels that somebody has to look for.
    pub missing: Vec<String>,
}

impl Computer {
    /// `name`: one letter.
    pub fn new(name: &str) -> Self {
        Self {
            device: name.repeat(16),
            accounts: vec![me()],
            stored: stored(),
            rules: Vec::new(),
            next_id: 1,
            note: Note::default(),
            missing: Vec::new(),
        }
    }

    /// `rules::save`
    pub fn save(&mut self, mut rule: Rule) -> RuleId {
        if rule.id.0 == 0 {
            rule.id = RuleId(self.next_id);
            self.next_id += 1;
            self.rules.push(rule.clone());
        } else {
            self.note.saving(&rule);
            let old = self.rules.iter_mut().find(|r| r.id == rule.id).unwrap();
            old.clone_from(&rule);
        }
        rule.id
    }

    pub fn office(&self, now: Timestamp) -> Office {
        let own = |m: &&StoredMailbox| m.account_id == self.accounts[0].id;
        Office {
            account: self.accounts[0].clone(),
            accounts: self.accounts.clone(),
            mailboxes: shown(&self.stored),
            stored: self.stored.iter().filter(own).cloned().collect(),
            moving: HashSet::new(),
            rules: self.rules.clone(),
            note: self.note.clone(),
            device: self.device.clone(),
            now,
        }
    }

    /// The filters of the first account by what they do.
    pub fn digests(&self) -> Vec<String> {
        self.office(NOW)
            .ours()
            .entries
            .iter()
            .map(|e| e.shared.digest())
            .collect()
    }

    pub fn names(&self) -> Vec<&str> {
        self.rules.iter().map(|r| r.name.as_str()).collect()
    }

    /// What the keeper does.
    pub fn compare(&mut self, server: &mut World, now: Timestamp, end: Option<End>) {
        for _ in 0..5 {
            let decision = self.office(now).look(server.filters());
            let mut note = decision.note;
            self.missing.extend(decision.missing);
            if let Some(slots) = decision.rules {
                self.note.arriving = decision.arriving;
                self.rules.retain(|r| !decision.deleted.contains(&r.id));
                let mut list = Vec::new();
                for slot in slots {
                    let Slot {
                        mut rule,
                        is_changed,
                        known,
                        ..
                    } = slot;
                    if !is_changed {
                        rule = self.rules.iter().find(|r| r.id == rule.id).unwrap().clone();
                    } else if rule.id.0 == 0 {
                        rule.id = RuleId(self.next_id);
                        self.next_id += 1;
                    }
                    if let Some(mut known) = known {
                        known.id = rule.id;
                        note.known.push(known);
                    }
                    list.push(rule);
                }
                self.rules = list;
                if end == Some(End::BeforeNote) {
                    return;
                }
            }
            note.arriving.clear();
            self.note = note;
            let Some(write) = decision.write else {
                return;
            };
            let installed = server
                .set_rules(&write.rules, write.version.as_deref())
                .unwrap();
            if end == Some(End::BeforeAnswer) {
                return;
            }
            let is_refused = write.was_refused(&installed);
            write.settle(&mut self.note, &installed);
            if !is_refused {
                return;
            }
        }
        panic!("they do not come together");
    }
}
