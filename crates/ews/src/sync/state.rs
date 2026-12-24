//! What is remembered about a folder between two calls.

use crate::folders::Print;
use crate::time;
use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use pr_types::{SyncState, Timestamp};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// However unchanged a folder looks, it is synchronised once in this time.
const TRUST: Timestamp = 24 * 3600;

/// See the parent module.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct State {
    /// Where `SyncFolderItems` has stopped. `None` before the walk.
    #[serde(default)]
    pub token: Option<String>,
    pub phase: Phase,
    /// How the folder looked before the last sync that reached the present.
    #[serde(default)]
    pub print: Option<Print>,
    /// When that was.
    #[serde(default)]
    pub synced: Timestamp,
    /// Messages to be fetched when all that the server tells is that somebody has read them. Some
    /// are not in the store because the server could not describe them. The others are drafts,
    /// whose version may be a new one after that.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fetch_when_read: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    /// The token has not reached the present yet.
    Walking { head: Head },
    /// Everything before the mark is in the store and will be kept up to date.
    Filling { mark: Option<Mark>, head: Head },
    /// The whole folder is in the store.
    Complete,
}

/// A position in the list of a folder, which is sorted from new to old.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Mark {
    /// Everything received after this comes before the mark.
    pub time: Timestamp,
    /// Of the items received in this very second, those up to this one come before the mark, or
    /// none if there is no id.
    #[serde(default)]
    pub id: Option<String>,
    /// About how many items come before it.
    pub offset: usize,
}

/// Versions of messages at the top of a folder that the store got during the walk.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Head {
    /// How far down the head reaches.
    pub count: usize,
    /// 8 bytes each, in base64 because the state is JSON.
    versions: String,
}

impl Head {
    pub fn versions(&self) -> HashSet<u64> {
        let bytes = STANDARD_NO_PAD.decode(&self.versions).unwrap_or_default();
        bytes
            .as_chunks()
            .0
            .iter()
            .map(|bytes| u64::from_le_bytes(*bytes))
            .collect()
    }

    /// Adds to the versions that were there.
    pub fn add(&mut self, more: Vec<u64>) {
        let mut versions = self.versions();
        versions.extend(more);
        let bytes: Vec<u8> = versions
            .iter()
            .flat_map(|version| version.to_le_bytes())
            .collect();
        self.versions = STANDARD_NO_PAD.encode(bytes);
    }
}

/// Whether a folder that looks like `now` needs no sync.
pub(crate) fn is_unchanged(state: &SyncState, now: Option<&Print>) -> bool {
    let Ok(state) = state.decode::<State>() else {
        return false;
    };
    let recent = (time::now() - state.synced).abs() < TRUST;
    let walked = !matches!(state.phase, Phase::Walking { .. });
    recent && walked && now.is_some() && state.print.as_ref() == now
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_head_survives_being_written_down() {
        let mut head = Head {
            count: 2,
            ..Head::default()
        };
        head.add(vec![1, u64::MAX]);
        head.add(vec![7, 1]);
        let text = serde_json::to_string(&head).unwrap();
        let head: Head = serde_json::from_str(&text).unwrap();
        assert_eq!(head.versions(), HashSet::from([1, 7, u64::MAX]));
        let damaged = Head {
            count: 1,
            versions: "%%".into(),
        };
        assert!(damaged.versions().is_empty());
    }
}
