//! What becomes of a draft when another device was faster.
//!
//! If the copy is deleted or changed elsewhere, and nothing here is newer, then the draft was sent, thrown away or
//! continued there. It leaves Drafts here, too: left behind, it would look like something that still has to be sent.
//! If the message that became of it is here, there is nothing left to keep. Otherwise nobody can tell whether the
//! user has thrown it away or the server has lost it, so it goes to the trash, and can be taken back from there.
//!
//! If there is something newer here, both stay. And if several drafts disappear at once, nobody has done that by
//! hand: the server has lost them, and then the ones here are the only ones left.
//!
//! How many there are, and whether a newer version is on its way, shows after a moment. The program can end before
//! that, so what is still to be decided is noted in the store.

use super::{trace, trash};
use crate::events::Events;
use crate::session::Session;
use crate::writing::{drafts, lock, nudge};
use pr_types::api::{AppEvent, Draft};
use pr_types::{AccountId, DraftId, ErrorKind, Result, Timestamp};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Drafts are looked at this often while mail comes and goes.
const LOOK: Duration = Duration::from_secs(2);
/// More than this many do not disappear between two looks because of what somebody does.
const BY_HAND: usize = 2;
/// Many programs file what they have sent after they have deleted the draft, and Sent may be looked at later than
/// Drafts.
const TRACE: Duration = Duration::from_secs(30);
/// The server is asked this often for what has become of it.
const ASK: Duration = Duration::from_secs(10);
/// The name of the note.
const NOTE: &str = "drafts_lost";

/// The number of a version, and when it was stored or its files were changed.
pub(super) type Version = (u32, Timestamp);

pub(super) fn version(d: &Draft) -> Version {
    (d.rev, d.updated_at)
}

/// The copy of a draft is gone, or it is a different one.
#[derive(Debug, Clone, Copy)]
pub(super) struct Heard {
    at: Instant,
    /// The one that was here then. A later one is nothing that somebody else knew of, also if it cannot be uploaded.
    version: Version,
    /// Few others have disappeared at the same time.
    by_hand: bool,
    /// When the server was asked last for what has become of it.
    asked: Option<Instant>,
}

impl Heard {
    pub fn now(version: Version, by_hand: bool) -> Self {
        Self {
            at: Instant::now(),
            version,
            by_hand,
            asked: None,
        }
    }
}

pub(super) type News = HashMap<DraftId, Heard>;

/// What others do to drafts, and what brings one back.
pub(super) async fn listen(s: &Arc<Session>, mut events: Events) {
    let mut news = remembered(s).await;
    tidy(s).await;
    let after_a_moment = || Instant::now() + s.pace(LOOK);
    let mut look = (!news.is_empty()).then(after_a_moment);
    loop {
        let event = match look {
            Some(at) => match tokio::time::timeout_at(at.into(), events.next()).await {
                Ok(event) => event,
                Err(_) => {
                    look = None;
                    if !news.is_empty() {
                        match decide(s, &mut news).await {
                            Ok(()) => look = (!news.is_empty()).then(after_a_moment),
                            // Perhaps after the next event.
                            Err(error) => {
                                tracing::warn!(%error, "drafts that were changed elsewhere could not be looked at")
                            }
                        }
                        remember(s, &news).await;
                        tidy(s).await;
                    }
                    arrived(s).await;
                    s.writing.uploads.bell.notify_one();
                    continue;
                }
            },
            None => events.next().await,
        };
        match event {
            None => return,
            Some(AppEvent::DraftChanged { draft_id, .. }) => {
                // Not everything that is said about drafts is bad news.
                for draft in only_here(s, [draft_id]).await.unwrap_or_default() {
                    news.insert(draft_id, Heard::now(version(&draft), false));
                    remember(s, &news).await;
                }
            }
            // An undo, an account that was switched on, an upload that was carried out.
            Some(
                AppEvent::ThreadsChanged { .. }
                | AppEvent::AccountsChanged
                | AppEvent::MailboxesChanged,
            ) => {}
            Some(_) => continue,
        }
        look.get_or_insert_with(after_a_moment);
    }
}

/// Those of these drafts that are in Drafts here, and neither on the server nor about to be uploaded.
async fn only_here(s: &Session, ids: impl IntoIterator<Item = DraftId>) -> Result<Vec<Draft>> {
    let mut all = Vec::new();
    for id in ids {
        if let Some(draft) = drafts::stored(s, id).await?.filter(|d| !d.on_server)
            && is_being_written(s, &draft).await?
        {
            all.push(draft);
        }
    }
    // Only now: one that was saved in between would look like one that has been lost.
    let waiting = s.store.draft_uploads().await?;
    all.retain(|d| !waiting.iter().any(|w| w.id == d.id));
    Ok(all)
}

/// One that was thrown away is not. It is a message like others.
pub(super) async fn is_being_written(s: &Session, draft: &Draft) -> Result<bool> {
    let Some(thread) = draft.thread_id else {
        return Ok(false);
    };
    match s.store.thread(thread).await {
        Ok(t) => Ok(t.detail.drafts.iter().any(|d| d.id == draft.id)),
        Err(e) if e.kind == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Somebody else has deleted the copies of these drafts, or changed them. What cannot be decided yet remains in
/// `news`.
pub(super) async fn decide(s: &Arc<Session>, news: &mut News) -> Result<()> {
    let mut lost: BTreeMap<AccountId, Vec<(Draft, Heard)>> = BTreeMap::new();
    for draft in only_here(s, news.keys().copied().collect::<Vec<_>>()).await? {
        let heard = news.get(&draft.id).copied();
        if let Some(heard) = heard.filter(|h| h.version == version(&draft)) {
            let of_account = lost.entry(draft.account_id).or_default();
            of_account.push((draft, heard));
        }
    }
    // The others can still be there: next to the version of somebody else, in another folder, or in the trash, from
    // where they can be taken back.
    news.retain(|id, _| lost.values().flatten().any(|(d, _)| d.id == *id));
    for (account, mut all) in lost {
        if s.store.queued_operations(Some(account)).await? > 0 {
            // A version of one of them may be on its way at this moment.
            continue;
        }
        let count = all.iter().filter(|(_, h)| !h.by_hand).count();
        if count > BY_HAND {
            tracing::info!(
                count,
                "drafts have disappeared from the server, and stay here"
            );
            let (before, now): (Vec<_>, Vec<_>) = all.into_iter().partition(|(_, h)| h.by_hand);
            for (d, _) in &now {
                news.remove(&d.id);
            }
            all = before;
        }
        for (draft, heard) in all {
            let goes_on = trace::goes_on(s, &draft).await?;
            if !goes_on && heard.at.elapsed() < s.pace(TRACE) {
                let is_due = heard.asked.is_none_or(|at| at.elapsed() >= s.pace(ASK));
                if is_due {
                    trace::ask(s, account).await?;
                }
                news.entry(draft.id).and_modify(|h| {
                    h.by_hand = true;
                    if is_due {
                        h.asked = Some(Instant::now());
                    }
                });
                continue;
            }
            // From here on nobody may save it.
            let _order = s.writing.order.lock().await;
            let now = only_here(s, [draft.id]).await?;
            if now.first().map(version) != Some(heard.version)
                || s.store.queued_operations(Some(account)).await? > 0
            {
                // The user is at it at this moment. The next look will show what has become of it.
                continue;
            }
            let changes = if goes_on {
                Some(s.store.discard_draft(draft.id).await?.1)
            } else {
                trash::put(s, &draft).await?
            };
            news.remove(&draft.id);
            // One too many is better than one too few.
            let Some(changes) = changes else { continue };
            s.writing.uploads.forget(draft.id);
            s.tell(changes);
            nudge(s, [account]);
            // Until now it was only known that something has happened to the copy.
            s.send(AppEvent::DraftChanged {
                draft_id: draft.id,
                gone: true,
            });
        }
    }
    Ok(())
}

async fn tidy(s: &Arc<Session>) {
    if let Err(error) = trash::empty(s).await {
        tracing::debug!(%error, "old drafts in the trash could not be deleted");
    }
}

async fn remember(s: &Session, news: &News) {
    let all: Vec<_> = news
        .iter()
        .map(|(id, h)| (id, h.version, h.by_hand))
        .collect();
    let note = serde_json::to_string(&all).ok().filter(|_| !all.is_empty());
    if let Err(error) = s.store.set_note(None, NOTE, note.as_deref()).await {
        tracing::debug!(%error, "it could not be noted which drafts were changed elsewhere");
    }
}

async fn remembered(s: &Session) -> News {
    let note = s.store.note(None, NOTE).await.ok().flatten();
    let all = note.and_then(|n| serde_json::from_str::<Vec<(DraftId, Version, bool)>>(&n).ok());
    let heard = |(id, version, by_hand)| (id, Heard::now(version, by_hand));
    all.unwrap_or_default().into_iter().map(heard).collect()
}

/// Say so when a copy has arrived, because the interface shows where a draft is safe.
async fn arrived(s: &Arc<Session>) {
    for id in s.writing.uploads.news() {
        let on_server = match s.store.draft(id).await {
            Ok(d) => d.on_server,
            Err(e) if e.kind == ErrorKind::NotFound => false,
            Err(_) => continue,
        };
        if on_server {
            if let Some(p) = lock(&s.writing.uploads.drafts).get_mut(&id) {
                p.is_news = false;
            }
            s.send(AppEvent::DraftChanged {
                draft_id: id,
                gone: false,
            });
        }
    }
}
