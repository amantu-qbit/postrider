//! A fingerprint of a folder: if it is the same as before, nothing in the folder has changed.
//!
//! Exchange counts and dates changes itself. Asking for that costs one request for all folders,
//! where asking each of them for changes would cost one per folder. Microsoft recommends the same
//! two properties for finding out what was missed while a subscription was interrupted.

use crate::items::extended;
use crate::time;
use crate::xml::Element;
use pr_types::Timestamp;
use serde::{Deserialize, Serialize};

/// PidTagLocalCommitTimeMax: when something in the folder last changed.
const CHANGED: u16 = 0x670a;
/// PidTagDeletedCountTotal: how many items have ever been deleted from it.
const DELETED: u16 = 0x670b;

/// See the module.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Print {
    changed: String,
    deleted: Option<String>,
    total: Option<String>,
    unread: Option<String>,
}

impl Print {
    /// `None` if the server does not say when the folder changed, or if that was in this second:
    /// the time has no fractions, so one more change would look the same.
    pub fn read(folder: Element<'_>, now: Timestamp) -> Option<Self> {
        let changed = extended(folder, CHANGED)?.trim().to_owned();
        if time::parse(&changed)? + 2 > now {
            return None;
        }
        let text = |name: &str| folder.child_text(name).map(|t| t.trim().to_owned());
        Some(Self {
            changed,
            deleted: extended(folder, DELETED).map(|t| t.trim().to_owned()),
            total: text("TotalCount"),
            unread: text("UnreadCount"),
        })
    }
}
