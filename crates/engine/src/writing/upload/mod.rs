//! The copy of a draft on the server, so that the user can go on writing on another device.
//!
//! The draft in the store counts, and the copy follows: [`QUIET`] after the last change, and every [`LATEST`]
//! while somebody keeps typing. It is a complete message, with its files and hidden recipients, so any program can
//! go on with it. The store queues it, replaces a version that nobody has fetched yet, and has the last copy deleted
//! when the new one is there. So this works in the same way without a connection.
//!
//! What may not lie on a server for others to read is encrypted to the user's own key, or stays here if there is
//! none. That is decided by the same rules as for sending ([`secrets`]).
//!
//! Every version is a new message, as mail servers know no other way, with all its files. So a draft with a large
//! file is not sent again for every sentence: on average it takes no more than [`RATE`]. Whatever has not been
//! uploaded when the program ends follows at the next start, because the store remembers it.
//!
//! No copy is made for accounts that only collect mail and have no Drafts, and for those that are switched off,
//! until they are on again. A server that has no mailbox for drafts gets one.
//!
//! What others do to the copy meanwhile is the subject of [`elsewhere`].

mod elsewhere;
mod trace;
mod trash;

use super::build::{self, Copy};
use super::{drafts, lock, nudge};
use crate::session::Session;
use pr_store::DraftUpload;
use pr_types::{AccountId, DraftId, Error, Result};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::Notify;

/// Without a change for this long.
const QUIET: Duration = Duration::from_secs(5);
/// Changes do not wait longer than this for the last of them.
const LATEST: Duration = Duration::from_secs(30);
/// Bytes per second that the versions of a large draft take on average.
const RATE: u64 = 100_000;
const LONGEST_PAUSE: Duration = Duration::from_secs(600);
/// After something went wrong, and twice as long each time.
const AGAIN: Duration = Duration::from_secs(60);
/// For a message that has to be built while the next version of the draft waits.
const PATIENCE: Duration = Duration::from_secs(5);
/// For everything that waits when the program ends.
const AT_THE_END: Duration = Duration::from_millis(800);
/// Drafts that are remembered.
const MOST: usize = 500;

#[derive(Default)]
pub(super) struct Uploads {
    bell: Notify,
    drafts: Mutex<HashMap<DraftId, Progress>>,
}

/// What happened to a draft since the data was opened.
#[derive(Debug, Clone, Default)]
struct Progress {
    /// The first and the last change that the queue does not have.
    changed: Option<(Instant, Instant)>,
    /// When a version was queued, and its size.
    queued: Option<(Instant, u64)>,
    /// The server does not have it yet, as far as anybody was told.
    is_news: bool,
    failures: u32,
}

impl Uploads {
    /// The draft has changed.
    pub fn touch(&self, id: DraftId) {
        let now = Instant::now();
        let mut all = lock(&self.drafts);
        if all.len() >= MOST {
            all.retain(|_, p| p.changed.is_some());
        }
        let p = all.entry(id).or_default();
        p.changed = Some((p.changed.map_or(now, |(first, _)| first), now));
        p.failures = 0;
        drop(all);
        self.bell.notify_one();
    }
    /// It is gone.
    pub fn forget(&self, id: DraftId) {
        lock(&self.drafts).remove(&id);
    }
    fn progress(&self, id: DraftId) -> Progress {
        lock(&self.drafts).get(&id).cloned().unwrap_or_default()
    }
    /// This version is in the queue, or nothing can be done about it before the next change.
    fn done(&self, id: DraftId, began: Instant, queued: Option<u64>) {
        let mut all = lock(&self.drafts);
        let p = all.entry(id).or_default();
        // What was changed while it was being built is not in it.
        p.changed = p
            .changed
            .filter(|(_, last)| *last > began)
            .map(|(_, last)| (last, last));
        p.queued = queued.map(|size| (Instant::now(), size)).or(p.queued);
        p.is_news = queued.is_some();
        p.failures = 0;
    }
    fn failed(&self, id: DraftId) {
        let mut all = lock(&self.drafts);
        let p = all.entry(id).or_default();
        p.failures += 1;
        let now = Instant::now();
        p.changed = Some((now, now));
    }
    /// Versions of which the interface wants to hear that they have arrived.
    fn news(&self) -> Vec<DraftId> {
        lock(&self.drafts)
            .iter()
            .filter(|(_, p)| p.is_news)
            .map(|(id, _)| *id)
            .collect()
    }
}

impl Progress {
    /// When to upload it. `pace` makes time pass faster in tests.
    fn due(&self, now: Instant, pace: impl Fn(Duration) -> Duration) -> Instant {
        let Some((first, last)) = self.changed else {
            // Left over from the last time, or back from the outbox. If it has been queued already, then the
            // store wanted something else, and asking it again and again would not help.
            return self.queued.map_or(now, |(at, _)| at + pace(QUIET));
        };
        if self.failures > 0 {
            return last + pace((AGAIN * 2u32.pow(self.failures.min(5) - 1)).min(LONGEST_PAUSE));
        }
        // The next change takes a version out of the queue that the account had no time for until then. Somebody
        // who never pauses would wait for another [`LATEST`] each time, so this one follows sooner.
        let latest = if self.is_news { QUIET } else { LATEST };
        let due = (last + pace(QUIET)).min(first + pace(latest));
        let rested = self
            .queued
            .map(|(at, size)| at + pace(Duration::from_secs(size / RATE).min(LONGEST_PAUSE)));
        rested.map_or(due, |r| r.max(due))
    }
}

/// Keeps the copies up to date, for as long as the session lasts.
pub(crate) async fn run(s: Arc<Session>) {
    let events = s.bus.overhear();
    tokio::join!(elsewhere::listen(&s, events), keep_up(&s));
}

/// Before the program ends: queue what still waits, as far as there is time. The rest follows at the next start.
pub(crate) async fn finish(s: &Arc<Session>) {
    let all = async {
        for w in s.store.draft_uploads().await.unwrap_or_default() {
            if s.writing.uploads.progress(w.id).failures == 0
                && is_enabled(s, &w).await
                && let Err(error) = upload(s, w.id).await
            {
                tracing::info!(%error, "a draft could not be queued before the end");
            }
        }
    };
    if tokio::time::timeout(AT_THE_END, all).await.is_err() {
        tracing::debug!("not all drafts were queued before the end");
    }
}

async fn keep_up(s: &Arc<Session>) {
    loop {
        let next = match round(s).await {
            Ok(next) => next,
            Err(error) => {
                tracing::warn!(%error, "drafts could not be looked through");
                Some(Instant::now() + s.pace(AGAIN))
            }
        };
        let bell = s.writing.uploads.bell.notified();
        match next {
            Some(at) => {
                let _ = tokio::time::timeout_at(at.into(), bell).await;
            }
            None => bell.await,
        }
    }
}

/// Upload what is due. Returns when the next one is.
async fn round(s: &Arc<Session>) -> Result<Option<Instant>> {
    let mut next = None::<Instant>;
    for w in s.store.draft_uploads().await? {
        let due = s
            .writing
            .uploads
            .progress(w.id)
            .due(Instant::now(), |d| s.pace(d));
        if due > Instant::now() {
            next = Some(next.map_or(due, |n| n.min(due)));
            continue;
        }
        // It waits until the account is switched on, which comes with an event.
        if !is_enabled(s, &w).await {
            continue;
        }
        if let Err(error) = upload(s, w.id).await {
            tracing::info!(%error, "a draft could not be uploaded");
            s.writing.uploads.failed(w.id);
            let again = s
                .writing
                .uploads
                .progress(w.id)
                .due(Instant::now(), |d| s.pace(d));
            next = Some(next.map_or(again, |n| n.min(again)));
        }
    }
    Ok(next)
}

async fn is_enabled(s: &Session, w: &DraftUpload) -> bool {
    s.store.account(w.account_id).await.is_ok_and(|a| a.enabled)
}

/// What has become of an attempt to queue a draft.
enum Attempt {
    Done,
    /// It was changed before the message was complete.
    Outdated,
    /// Nobody else may read this version, and there is no key for a copy that only the user can.
    Secret {
        rev: u32,
        account: AccountId,
    },
}

/// Queue the draft as it is now, or take its copy away if there must not be one.
pub(super) async fn upload(s: &Arc<Session>, id: DraftId) -> Result<()> {
    let first = attempt(s, id).await?;
    if matches!(first, Attempt::Done) {
        return Ok(());
    }
    let _order = s.writing.order.lock().await;
    let next = match first {
        // It would happen again and again to a large draft of somebody who writes without a pause. So the next
        // version waits for this one, but not for a server that has a picture of the quote.
        Attempt::Outdated => match tokio::time::timeout(PATIENCE, attempt(s, id)).await {
            Ok(done) => done?,
            Err(_) => Attempt::Outdated,
        },
        other => other,
    };
    if let Attempt::Secret { rev, account } = next
        // Only this version must stay here.
        && drafts::stored(s, id).await?.is_some_and(|d| d.rev == rev)
    {
        s.tell(s.store.withdraw_draft(id).await?);
        nudge(s, [account]);
    }
    Ok(())
}

async fn attempt(s: &Arc<Session>, id: DraftId) -> Result<Attempt> {
    let began = Instant::now();
    let uploads = &s.writing.uploads;
    // Before the draft is read. The store refuses the file if something was attached or taken away since.
    let mut file = s.store.create_file()?;
    let Some(draft) = drafts::stored(s, id).await? else {
        // Sent or discarded a moment ago.
        uploads.done(id, began, None);
        return Ok(Attempt::Done);
    };
    let (rev, account) = (draft.rev, draft.account_id);
    let Some(Copy { message, headers }) = build::copy(s, &draft).await? else {
        uploads.done(id, began, None);
        return Ok(Attempt::Secret { rev, account });
    };
    tokio::io::copy(&mut message.open().await?, &mut file)
        .await
        .map_err(not_written)?;
    file.shutdown().await.map_err(not_written)?;
    let file = file.finish(false).await?;
    let size = file.len();
    let changes = s.store.upload_draft(id, rev, file, headers).await?;
    // The store says nothing if it did not want this version. It may have it already.
    if changes.is_empty() && s.store.draft_uploads().await?.iter().any(|w| w.id == id) {
        return Ok(Attempt::Outdated);
    }
    uploads.done(id, began, Some(size));
    s.tell(changes);
    nudge(s, [account]);
    Ok(Attempt::Done)
}

fn not_written(e: std::io::Error) -> Error {
    tracing::debug!(kind = ?e.kind(), "the copy of a draft could not be written");
    Error::storage("The copy of a draft could not be written to the disk")
}

#[cfg(test)]
mod tests;
