//! What the rest of the program calls the labels.
//!
//! When somebody renames a label, its messages do not count as changed. The list of mailboxes tells
//! it, because the label keeps its UIDVALIDITY, and the store then gives the new name to the label
//! it has. But a message can show the new name before that, when something else about it changes.
//! If the store heard of a label with this name then, it would have two for the same thing, and one
//! of them would be dropped with the next list, and be gone from its messages.
//!
//! So a name that the store does not have is looked up on the server before it is reported. If it
//! is a new name for something old, the old one is reported until the store has taken over the
//! list.

use super::own_name;
use crate::{facts::Facts, mailboxes, session::Session};
use pr_types::{RemoteMailbox, Result};
use std::collections::{HashMap, HashSet};

/// More names that the server does not list are not remembered.
const MOST_HIDDEN: usize = 10_000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Names {
    /// The labels that the store has, with the id that survives a rename.
    ours: HashMap<String, Option<String>>,
    /// Names that the store does not have, and what to report instead. `None` for a label that the
    /// user has hidden from IMAP: it is in no list, so the store would drop it again.
    theirs: HashMap<String, Option<String>>,
}

impl Names {
    /// The store is given this list now.
    pub fn replace(&mut self, list: &[RemoteMailbox]) {
        self.ours.clear();
        self.add(list);
    }

    /// The store has these, perhaps among others.
    pub fn add(&mut self, some: &[RemoteMailbox]) {
        let some = || some.iter().filter(|m| own_name(&m.remote_id).is_some());
        let now: HashMap<&String, &String> = some()
            .filter_map(|m| Some((m.stable_id.as_ref()?, &m.remote_id)))
            .collect();
        self.ours.retain(|name, id| {
            let name_now = id.as_ref().and_then(|id| now.get(id));
            name_now.is_none_or(|n| *n == name)
        });
        let new = some().map(|m| (m.remote_id.clone(), m.stable_id.clone()));
        self.ours.extend(new);
        let ours = &self.ours;
        self.theirs.retain(|name, instead| {
            !ours.contains_key(name) && instead.as_ref().is_none_or(|i| ours.contains_key(i))
        });
    }

    /// The store is told that these have been renamed.
    pub fn rename(&mut self, renamed: &[(String, String)]) {
        for (old, new) in renamed {
            if let Some(id) = self.ours.remove(old) {
                self.ours.insert(new.clone(), id);
                self.theirs.remove(new);
            }
        }
    }

    pub fn remove(&mut self, id: &str) {
        self.ours.remove(id);
    }

    pub fn has(&self, id: &str) -> bool {
        self.ours.contains_key(id)
    }

    /// The server has to be asked what this is.
    pub fn is_unknown(&self, id: &str) -> bool {
        own_name(id).is_some() && !self.ours.contains_key(id) && !self.theirs.contains_key(id)
    }

    /// What to call this label, if anything.
    pub fn ours(&self, id: String) -> Option<String> {
        self.theirs.get(&id).cloned().unwrap_or(Some(id))
    }

    /// These are the mailboxes of the server at the moment. Somebody has asked because of the names
    /// in `unknown`.
    fn compare(&mut self, listed: &[RemoteMailbox], unknown: &[String]) {
        let ours: HashMap<&String, &String> = self
            .ours
            .iter()
            .filter_map(|(name, id)| Some((id.as_ref()?, name)))
            .collect();
        let new = listed
            .iter()
            .filter(|m| own_name(&m.remote_id).is_some() && !self.ours.contains_key(&m.remote_id));
        let mut theirs: HashMap<String, Option<String>> = new
            .map(|m| {
                let old = m.stable_id.as_ref().and_then(|id| ours.get(id).copied());
                let instead = old.unwrap_or(&m.remote_id);
                (m.remote_id.clone(), Some(instead.clone()))
            })
            .collect();
        let listed: HashSet<&String> = listed.iter().map(|m| &m.remote_id).collect();
        let before = self.theirs.iter().filter(|(_, instead)| instead.is_none());
        let hidden = unknown.iter().chain(before.map(|(name, _)| name));
        theirs.extend(
            hidden
                .filter(|name| !listed.contains(name))
                .take(MOST_HIDDEN)
                .map(|name| (name.clone(), None)),
        );
        self.theirs = theirs;
    }
}

/// Finds out what these labels are, and what others are called now. No other command may be under
/// way.
pub(crate) async fn look_up(s: &mut Session, facts: &Facts, unknown: &[String]) -> Result<()> {
    let listed = mailboxes::list(s, facts).await?;
    facts.change_names(|names| names.compare(&listed, unknown));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::google::label;

    fn list(some: &[(&str, &str)]) -> Vec<RemoteMailbox> {
        some.iter()
            .map(|(name, id)| RemoteMailbox {
                stable_id: (!id.is_empty()).then(|| (*id).to_owned()),
                ..label(&format!("gl:{name}"), vec![(*name).to_owned()], None, None)
            })
            .collect()
    }

    fn named(names: &Names, name: &str) -> Option<String> {
        let id = names.ours(format!("gl:{name}"))?;
        Some(id.trim_start_matches("gl:").to_owned())
    }

    fn unknown(names: &Names, name: &str) -> bool {
        names.is_unknown(&format!("gl:{name}"))
    }

    #[test]
    fn a_new_name_is_reported_when_the_store_has_it() {
        let mut n = Names::default();
        n.replace(&list(&[("\\Inbox", ""), ("Work", "7"), ("Work/Tax", "8")]));
        assert!(!unknown(&n, "Work") && !unknown(&n, "\\Inbox") && unknown(&n, "Job"));

        let now = list(&[
            ("\\Inbox", ""),
            ("Job", "7"),
            ("Job/Tax", "8"),
            ("New", "9"),
        ]);
        n.compare(&now, &["gl:Job".into(), "gl:Hidden".into()]);
        assert_eq!(named(&n, "Job").as_deref(), Some("Work"));
        assert_eq!(named(&n, "Job/Tax").as_deref(), Some("Work/Tax"));
        assert_eq!(named(&n, "New").as_deref(), Some("New"));
        assert_eq!(named(&n, "Hidden"), None);
        assert!(
            !["Job", "Job/Tax", "New", "Hidden"]
                .iter()
                .any(|l| unknown(&n, l))
        );
        assert!(!n.has("gl:New"), "nobody has told the store");

        // What the store has from before does not change that, and a new list does.
        n.add(&list(&[("Work", "7")]));
        assert_eq!(named(&n, "Job").as_deref(), Some("Work"));
        n.replace(&now);
        assert_eq!(named(&n, "Job").as_deref(), Some("Job"));
        assert!(unknown(&n, "Work") && !unknown(&n, "Hidden"));
        n.replace(&list(&[("Hidden", "10")]));
        assert_eq!(named(&n, "Hidden").as_deref(), Some("Hidden"));
    }

    #[test]
    fn our_own_changes_are_known() {
        let mut n = Names::default();
        n.add(&list(&[("a", "1"), ("a/b", "2")]));
        // Somebody sees the new name before we know that the rename has worked.
        n.compare(&list(&[("c", "1"), ("c/b", "2")]), &["gl:c".into()]);
        assert_eq!(named(&n, "c").as_deref(), Some("a"));
        n.rename(&[
            ("gl:a".into(), "gl:c".into()),
            ("gl:a/b".into(), "gl:c/b".into()),
        ]);
        n.add(&list(&[("c", "1")]));
        assert_eq!(named(&n, "c/b").as_deref(), Some("c/b"));
        assert!(n.has("gl:c") && !n.has("gl:a"));
        n.remove("gl:c");
        assert!(unknown(&n, "c"));
    }

    #[test]
    fn without_ids_a_new_name_is_a_new_label() {
        let mut n = Names::default();
        n.replace(&list(&[("a", "")]));
        n.compare(&list(&[("b", "")]), &["gl:b".into()]);
        assert_eq!(named(&n, "b").as_deref(), Some("b"));
        assert_eq!(named(&n, "a").as_deref(), Some("a"));
    }
}
