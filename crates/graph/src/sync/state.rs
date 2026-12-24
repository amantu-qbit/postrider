//! What is remembered about a folder between calls, on disk and in memory.

use crate::model::Message;
use pr_types::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};

/// The state of one scope, as the store keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Progress {
    pub feed: Feed,
    /// How far the folder has been read, newest first.
    pub pass: Pass,
    /// Received later than this is new mail.
    pub top: Timestamp,
    /// New mail that has been skipped to show the newest first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<Stretch>,
    /// What the pass had read before the link was there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<Stretch>,
    /// Messages in the folder, as far as we know.
    #[serde(default)]
    pub total: u64,
    /// How many the feed has named until the link was there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub named: Option<u64>,
    /// Messages the pass has read.
    #[serde(default)]
    pub listed: u64,
    /// How often in a row the folder ended too early.
    #[serde(default)]
    pub doubts: u8,
    /// When the newest messages were last compared with the feed.
    #[serde(default)]
    pub checked: Timestamp,
}

/// Where changes come from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Feed {
    /// The service names every message in the folder before it gives us the link for changes.
    Opening {
        link: String,
        named: u64,
        failures: u8,
    },
    /// The link for changes, and since when we have it. `mid` is set for one that leads to more
    /// changes rather than to later ones.
    Open {
        link: String,
        since: Timestamp,
        #[serde(default)]
        mid: bool,
    },
    /// The service refuses. We do without until `retry`. The link we had may work again then.
    Closed {
        retry: Timestamp,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<String>,
    },
}

/// A part of the folder that is to be read from the top once more.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Stretch {
    /// It ends at this date,
    pub from: Timestamp,
    /// and has been read up to here.
    pub at: Cursor,
    /// So many messages were there.
    #[serde(default)]
    pub listed: u64,
}

impl Stretch {
    pub fn since(from: Timestamp) -> Self {
        Self {
            from,
            at: Cursor::default(),
            listed: 0,
        }
    }

    /// What is left of it when the folder goes on at `next`.
    pub fn after(&self, next: Option<&Cursor>, listed: usize) -> Option<Self> {
        let at = next.filter(|c| c.within.is_some() || c.before.is_none_or(|b| b > self.from))?;
        Some(Self {
            from: self.from,
            at: at.clone(),
            listed: self.listed.saturating_add(listed as u64),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Pass {
    At(Cursor),
    Done,
}

/// A place in a folder sorted by date, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Cursor {
    /// Received before this. `None` is the top.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<Timestamp>,
    /// More messages were received within one second than fit into a page. This many of them have
    /// been read, and this was the last one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub within: Option<(usize, String)>,
}

impl Cursor {
    pub fn before(t: Timestamp) -> Self {
        Self {
            before: Some(t),
            within: None,
        }
    }
}

/// Which version of which message was handed to the store last, as far as we remember. It saves
/// reading a message again that the service names, so it may forget but must never be wrong:
/// whoever changes a message or removes it from the store does so here as well.
#[derive(Default)]
pub(crate) struct Seen {
    entries: HashMap<u64, Entry>,
    hasher: RandomState,
}

struct Entry {
    version: u64,
    folder: u64,
    received: Timestamp,
}

/// Something about a message that is still to be noted.
pub(super) struct Note(u64, Option<Entry>);

/// Between one and two megabytes.
const MAX_SEEN: usize = 28_000;

impl Seen {
    /// Everything that can change about a message without its content. `None` if the service did not
    /// say all of it.
    pub fn version(&self, m: &Message, folder: &str) -> Option<u64> {
        let key = m.change_key.as_deref()?;
        let flag = m.flag.as_ref()?.flag_status.as_deref()?;
        let folder = m.parent_folder_id.as_deref().unwrap_or(folder);
        Some(self.hasher.hash_one((
            key,
            flag,
            m.is_read?,
            m.categories.as_ref()?,
            m.received()?,
            folder,
        )))
    }

    pub fn is_current(&self, m: &Message, folder: &str) -> bool {
        let known = self.entries.get(&self.hasher.hash_one(&m.id));
        known.is_some_and(|e| Some(e.version) == self.version(m, folder))
    }

    /// The versions of these messages, to be noted once the store has them. Those that do not say
    /// where they are are in `folder`.
    pub(super) fn describe(&self, messages: &[Message], folder: &str) -> Vec<Note> {
        let describe = |m: &Message| {
            let folder = m.parent_folder_id.as_deref().unwrap_or(folder);
            let entry = |version| Entry {
                version,
                folder: self.hasher.hash_one(folder),
                received: m.received().unwrap_or(0),
            };
            Note(
                self.hasher.hash_one(&m.id),
                self.version(m, folder).map(entry),
            )
        };
        messages.iter().map(describe).collect()
    }

    pub(super) fn note(&mut self, notes: Vec<Note>) {
        for Note(id, entry) in notes {
            let Some(entry) = entry else { continue };
            if self.entries.len() >= MAX_SEEN {
                let mut keep = false;
                self.entries.retain(|_, _| {
                    keep = !keep;
                    keep
                });
            }
            self.entries.insert(id, entry);
        }
    }

    pub(super) fn forget_noted(&mut self, notes: &[Note]) {
        for Note(id, _) in notes {
            self.entries.remove(id);
        }
    }

    pub fn forget<'a>(&mut self, ids: impl IntoIterator<Item = &'a str>) {
        for id in ids {
            self.entries.remove(&self.hasher.hash_one(id));
        }
    }

    /// The store keeps only these of the messages in a range of dates.
    pub fn retain(&mut self, folder: &str, from: Timestamp, until: Timestamp, present: &[String]) {
        let folder = self.hasher.hash_one(folder);
        let present: HashSet<u64> = present.iter().map(|id| self.hasher.hash_one(id)).collect();
        self.entries.retain(|id, e| {
            e.folder != folder || !(from..until).contains(&e.received) || present.contains(id)
        });
    }

    /// The store may have nothing from this folder any more.
    pub fn forget_folder(&mut self, folder: &str) {
        let folder = self.hasher.hash_one(folder);
        self.entries.retain(|_, e| e.folder != folder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::SyncState;

    fn message(read: bool, categories: &str) -> Message {
        let json = format!(
            r#"{{"id":"a","changeKey":"K","isRead":{read},"flag":{{"flagStatus":"notFlagged"}},
                "categories":{categories},"receivedDateTime":"2026-12-23T09:00:00Z"}}"#
        );
        serde_json::from_str(&json).unwrap()
    }

    #[test]
    fn only_exactly_the_same_is_current() {
        let mut seen = Seen::default();
        let m = message(false, "[]");
        assert!(!seen.is_current(&m, "F"));
        let note = |seen: &mut Seen| {
            let notes = seen.describe(std::slice::from_ref(&m), "F");
            seen.note(notes);
        };
        note(&mut seen);
        assert!(seen.is_current(&m, "F"));
        assert!(!seen.is_current(&m, "G"));
        assert!(!seen.is_current(&message(true, "[]"), "F"));
        assert!(!seen.is_current(&message(false, "[\"Red\"]"), "F"));
        // The service left something out.
        assert!(!seen.is_current(&message(false, "null"), "F"));
        seen.forget(["a"]);
        assert!(!seen.is_current(&m, "F"));

        // What the store drops because it was not in a list has to come again.
        let received = m.received().unwrap();
        note(&mut seen);
        seen.retain("F", received + 1, i64::MAX, &[]);
        seen.retain("F", 1, received, &[]);
        seen.retain("G", 1, i64::MAX, &[]);
        seen.retain("F", 1, i64::MAX, &["a".into()]);
        assert!(seen.is_current(&m, "F"));
        seen.retain("F", received, received + 1, &["b".into()]);
        assert!(!seen.is_current(&m, "F"));
        note(&mut seen);
        seen.forget_folder("G");
        assert!(seen.is_current(&m, "F"));
        seen.forget_folder("F");
        assert!(!seen.is_current(&m, "F"));
    }

    #[test]
    fn memory_has_a_limit() {
        let mut seen = Seen::default();
        let notes = (0..3 * MAX_SEEN as u64).map(|i| {
            Note(
                i,
                Some(Entry {
                    version: i,
                    folder: 0,
                    received: 0,
                }),
            )
        });
        seen.note(notes.collect());
        assert!(seen.entries.len() <= MAX_SEEN && seen.entries.len() > MAX_SEEN / 3);
    }

    #[test]
    fn a_stretch_ends_where_it_should() {
        let s = Stretch::since(50);
        let next = s.after(Some(&Cursor::before(60)), 10).unwrap();
        assert_eq!(
            next,
            Stretch {
                from: 50,
                at: Cursor::before(60),
                listed: 10
            }
        );
        assert_eq!(next.after(Some(&Cursor::before(50)), 10), None);
        assert_eq!(next.after(None, 10), None);
        let within = Cursor {
            before: Some(50),
            within: Some((5, "a".into())),
        };
        assert_eq!(next.after(Some(&within), 1).unwrap().listed, 11);
    }

    #[test]
    fn states_are_small_and_come_back() {
        let progress = Progress {
            feed: Feed::Open {
                link: "/me/x?$deltatoken=y".into(),
                since: 5,
                mid: false,
            },
            pass: Pass::At(Cursor {
                before: Some(7),
                within: Some((20, "id".into())),
            }),
            top: 9,
            gap: Some(Stretch {
                from: 1,
                at: Cursor::before(2),
                listed: 3,
            }),
            review: None,
            total: 3,
            named: None,
            listed: 4,
            doubts: 0,
            checked: 0,
        };
        let state = SyncState::encode(&progress).unwrap();
        assert!(state.0.len() < 300);
        assert_eq!(state.decode::<Progress>().unwrap(), progress);
        assert!(SyncState(b"{}".to_vec()).decode::<Progress>().is_err());
    }
}
