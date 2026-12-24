//! Keeping a folder up to date.
//!
//! # The problem
//!
//! `SyncFolderItems` tells what has changed since a *token*, and nothing gets lost with it. But a
//! token for the present costs a walk through the whole folder, 512 items at a time, and nobody
//! wants to wait for that. And it reports the removal only of items that it has mentioned before.
//!
//! # The solution
//!
//! A folder with no more items than fit into one answer has its token at once, and the answer is a
//! complete list at the same time.
//!
//! In a larger one the newest messages are found with `FindItem`, and while [`Phase::Walking`]
//! lasts that is repeated for every sync, so new mail is never late. Meanwhile `backfill` walks and
//! extends this *head* a little. None of it is certain: a message may have disappeared before the
//! walk came to it, and nobody would tell.
//!
//! So when the token has reached the present, [`Phase::Filling`] begins at the top again. For each
//! stretch of the folder it
//!
//! 1. lists what is there, and tells the store that nothing else is (`RetainIds`),
//! 2. follows the token to the present, so that everything on the list has been mentioned,
//! 3. fetches the messages.
//!
//! What exists in step 3 and was on the list in step 1 also existed in step 2. So every message in
//! the store has been mentioned, and whatever happens to it later will be reported. What arrives
//! after step 1 is reported too, wherever in the folder it is sorted in. That is all it takes for
//! the store to end up with exactly the content of the folder, no matter what others do meanwhile
//! and at which point the connection breaks: each step is written down together with the state that
//! is true after it, and each can be repeated.
//!
//! A message that was in the head and has the same change key is not fetched again.

mod changes;
mod fill;
mod follow;
mod head;
mod state;
mod stretch;

use crate::fetch;
use crate::folders::Folders;
use crate::http::Lane;
use crate::items::Listed;
use crate::labels::Labels;
use crate::soap::Soap;
use pr_types::{
    BackfillReport, Error, RemoteChange, RemoteMessage, RemoteRef, Result, SyncBatch, SyncContext,
    SyncReport, SyncState,
};
use state::{Phase, State};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use stretch::Stretch;

pub(crate) use state::is_unchanged;

/// After about this long a call returns, so that queued operations get their turn.
const TURN: Duration = Duration::from_secs(1);
/// What `SyncFolderItems` gives out at most.
const MAX_CHANGES: usize = 512;
/// Batches of messages on their way at the same time, so that the server works while we write.
const AT_ONCE: usize = 2;
/// A screenful or two.
const SCREEN: usize = 50;
/// How many messages of a folder are remembered for [`State::fetch_when_read`].
const MAX_REMEMBERED: usize = 100;

/// What is left of the list of a folder when a call has had its time. Only saves making it again.
#[derive(Default)]
pub(crate) struct Stretches(Mutex<HashMap<String, Stretch>>);

impl Stretches {
    /// More than one folder at a time is not filled.
    const MAX: usize = 4;

    fn put(&self, folder: &str, stretch: Stretch) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if all.len() >= Self::MAX {
            all.clear();
        }
        all.insert(folder.to_owned(), stretch);
    }

    fn take(&self, folder: &str) -> Option<Stretch> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(folder)
    }

    pub fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

/// One call of `sync` or `backfill` for one folder.
pub(crate) struct Folder<'a> {
    pub soap: &'a Soap,
    pub folders: &'a Folders,
    pub labels: &'a Labels,
    pub stretches: &'a Stretches,
    pub id: &'a str,
    pub ctx: &'a dyn SyncContext,
    /// See [`State::fetch_when_read`], where it is kept between calls.
    pub fetch_when_read: Mutex<Vec<String>>,
}

impl Folder<'_> {
    const LANE: Lane = Lane::Background;

    pub async fn sync(&self) -> Result<SyncReport> {
        match self.resume()? {
            None => self.begin().await,
            Some(state) if matches!(state.phase, Phase::Walking { .. }) => {
                self.refresh(state).await
            }
            Some(mut state) => self.follow(&mut state, Vec::new()).await,
        }
    }

    pub async fn backfill(&self) -> Result<BackfillReport> {
        let Some(state) = self.resume()? else {
            let report = self.begin().await?;
            return Ok(BackfillReport {
                added: report.added,
                done: false,
            });
        };
        match state.phase {
            Phase::Walking { .. } => self.walk(state).await,
            Phase::Filling { .. } => self.fill(state).await,
            Phase::Complete => Ok(BackfillReport {
                added: 0,
                done: true,
            }),
        }
    }

    fn state(&self) -> Result<Option<State>> {
        self.ctx.state().map(|state| state.decode()).transpose()
    }

    /// The state at the beginning of a call.
    fn resume(&self) -> Result<Option<State>> {
        let state = self.state()?;
        if let Some(state) = &state {
            self.fetch_when_read().clone_from(&state.fetch_when_read);
        }
        Ok(state)
    }

    fn fetch_when_read(&self) -> MutexGuard<'_, Vec<String>> {
        self.fetch_when_read
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn check_cancelled(&self) -> Result<()> {
        if self.ctx.is_cancelled() {
            return Err(Error::cancelled("The synchronisation was cancelled"));
        }
        Ok(())
    }

    /// Whether a message is too old to be wanted. One without a date is not: it may be a draft.
    fn is_too_old(&self, item: &Listed) -> bool {
        self.ctx
            .oldest_wanted()
            .zip(item.received)
            .is_some_and(|(oldest, at)| at < oldest)
    }

    async fn fetch(&self, items: &[Listed]) -> Result<Vec<RemoteMessage>> {
        let ids: Vec<&str> = items
            .iter()
            .filter(|i| i.is_mail)
            .map(|i| i.id.as_str())
            .collect();
        let found = fetch::messages(self.soap, Self::LANE, &ids, Some(self.id)).await?;
        let mut ids = self.fetch_when_read();
        for id in found.left_out {
            remember(&mut ids, id);
        }
        Ok(found.messages)
    }

    /// [`State::fetch_when_read`] as it is after these changes.
    fn after(&self, changes: &[RemoteChange]) -> Vec<String> {
        let mut ids = self.fetch_when_read();
        for change in changes {
            let (r, is_draft) = match change {
                RemoteChange::Upsert(message) => (&message.r#ref, message.revision.is_some()),
                RemoteChange::Remove(r) => (r, false),
                _ => continue,
            };
            let RemoteRef::Id(id) = r else {
                continue;
            };
            if is_draft {
                remember(&mut ids, id.clone());
            } else {
                ids.retain(|other| other != id);
            }
        }
        ids.clone()
    }

    /// Writes changes and the state that is true after them, and introduces labels that the store
    /// has not seen.
    async fn commit(&self, changes: Vec<RemoteChange>, state: &State) -> Result<()> {
        let labels = changes.iter().flat_map(|change| match change {
            RemoteChange::Upsert(message) => message.mailboxes.as_slice(),
            RemoteChange::Update {
                mailboxes: Some(mailboxes),
                ..
            } => mailboxes.as_slice(),
            _ => &[],
        });
        let labels: Vec<&str> = labels
            .map(String::as_str)
            .filter(|id| *id != self.id)
            .collect();
        let new = self.labels.introduce(self.soap, Self::LANE, &labels).await;
        let introductions = new
            .iter()
            .cloned()
            .map(|label| RemoteChange::Mailbox(Box::new(label)));
        let changes: Vec<RemoteChange> = introductions.chain(changes).collect();
        let state = State {
            fetch_when_read: self.after(&changes),
            ..state.clone()
        };
        self.ctx
            .commit(SyncBatch {
                changes,
                state: Some(SyncState::encode(&state)?),
            })
            .await?;
        self.labels.introduced(new.iter());
        Ok(())
    }
}

/// Adds an id, in place of the oldest one if there are too many.
fn remember(ids: &mut Vec<String>, id: String) {
    ids.retain(|other| *other != id);
    if ids.len() >= MAX_REMEMBERED {
        ids.remove(0);
    }
    ids.push(id);
}

/// Whether a call has used up its time.
fn is_over(begun: Instant) -> bool {
    begun.elapsed() >= TURN
}

fn upserts(messages: Vec<RemoteMessage>) -> impl Iterator<Item = RemoteChange> {
    messages
        .into_iter()
        .map(|message| RemoteChange::Upsert(Box::new(message)))
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}
