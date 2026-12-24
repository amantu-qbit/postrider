//! Messages that this version of the program cannot read.
//!
//! One that made a parser panic would do so every time it is opened, and in some cases take its time
//! first. It is noted, so that this happens once. The next version may know better.

use super::attached::is_attached;
use crate::session::Session;
use pr_store::StoredMessage;
use pr_types::{Error, ErrorKind, MessageId, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::sync::Arc;
use tokio::sync::Mutex;

pub(super) const NOTE: &str = "unreadable";
/// If there are more, something else is wrong, and the oldest are forgotten.
const MOST: usize = 1000;

/// What the note says. It is read once.
#[derive(Default)]
pub(super) struct Marks(Mutex<Option<Known>>);

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Known {
    version: String,
    /// Nothing can be read of these.
    all: BTreeSet<i64>,
    /// Only the design of these is beyond us, the plain text is not.
    design: BTreeSet<i64>,
}

impl Marks {
    async fn with<T>(&self, s: &Session, f: impl FnOnce(&mut Known) -> T) -> Result<T> {
        let mut known = self.0.lock().await;
        let known = match &mut *known {
            Some(k) => k,
            none => {
                let note = s.store.note(None, NOTE).await?;
                let old: Known = note
                    .and_then(|n| serde_json::from_str(&n).ok())
                    .unwrap_or_default();
                let version = s.options.version.clone();
                none.insert(if old.version == version {
                    old
                } else {
                    Known {
                        version,
                        ..Known::default()
                    }
                })
            }
        };
        Ok(f(known))
    }

    async fn add(&self, s: &Session, id: MessageId, list: fn(&mut Known) -> &mut BTreeSet<i64>) {
        if is_attached(id) {
            // After the next start, its number belongs to another one.
            return;
        }
        let note = self.with(s, |known| {
            let list = list(known);
            list.insert(id.0);
            while list.len() > MOST {
                list.pop_first();
            }
            serde_json::to_string(known).ok()
        });
        // Without the note it is tried again after the next start, which does no harm.
        if let Ok(Some(note)) = note.await {
            let _ = s.store.set_note(None, NOTE, Some(&note)).await;
        }
    }
}

/// Why this message cannot be read, if that is known already.
pub(super) async fn unreadable(s: &Arc<Session>, m: &StoredMessage) -> Result<Option<Error>> {
    let known = s.reading.marks.with(s, |k| k.all.contains(&m.id.0)).await?;
    Ok(known.then(reason))
}

/// Returns what to tell the user.
pub(super) async fn mark_unreadable(s: &Arc<Session>, id: MessageId) -> Error {
    tracing::warn!(id = id.0, "this message cannot be read");
    s.reading.marks.add(s, id, |k| &mut k.all).await;
    reason()
}

/// Whether to show the plain text, although there is a design.
pub(super) async fn is_text_only(s: &Arc<Session>, id: MessageId) -> Result<bool> {
    s.reading.marks.with(s, |k| k.design.contains(&id.0)).await
}

pub(super) async fn mark_text_only(s: &Arc<Session>, id: MessageId) {
    tracing::warn!(id = id.0, "the design of this message cannot be shown");
    s.reading.marks.add(s, id, |k| &mut k.design).await;
}

pub(super) fn reason() -> Error {
    Error::new(
        ErrorKind::Unsupported,
        "Postrider cannot read this message. You can look at its source or save it as a file.",
    )
}

/// A place where a test can make a parser fail, with a message that says so.
#[cfg(test)]
pub(super) fn trip(step: &str, content: &[u8]) {
    let wanted = format!("[panic in {step}]");
    let start = content.get(..content.len().min(20_000)).unwrap_or_default();
    if start.windows(wanted.len()).any(|w| w == wanted.as_bytes()) {
        TRIPS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        panic!("as the message wants it");
    }
}
/// How often one has failed.
#[cfg(test)]
pub(super) static TRIPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(not(test))]
pub(super) fn trip(_: &str, _: &[u8]) {}
