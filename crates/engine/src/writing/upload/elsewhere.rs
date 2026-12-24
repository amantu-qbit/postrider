//! What becomes of a draft when another device was faster.
//!
//! If the copy is deleted or changed elsewhere, and nothing here is newer, then the draft was sent, thrown away or
//! continued there. It is discarded here, too: left behind, it would look like something that still has to be sent.
//! A message that another program has made of it is in Drafts like every other. If there is something newer here,
//! both stay. And if several drafts disappear at once, nobody has done that by hand: the server has lost them, and
//! then the ones here are the only ones left.
//!
//! How many there are, and whether a newer version is on its way, shows after a moment. The program can end before
//! that, so what is still to be decided is noted in the store.

use crate::events::Events;
use crate::session::Session;
use crate::writing::{drafts, lock, nudge};
use pr_types::api::AppEvent;
use pr_types::{AccountId, DraftId, ErrorKind, Result};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Drafts are looked at this often while mail comes and goes.
const LOOK: Duration = Duration::from_secs(2);
/// More than this many do not disappear between two looks because of what somebody does.
const BY_HAND: usize = 2;
/// The name of the note.
const NOTE: &str = "drafts_lost";

/// Whether the copy of a draft is gone or only different, and when that was heard.
type News = HashMap<DraftId, (bool, Instant)>;

/// What others do to drafts, and what brings one back.
pub(super) async fn listen(s: &Arc<Session>, mut events: Events) {
    let mut news = remembered(s).await;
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
            Some(AppEvent::DraftChanged { draft_id, gone }) => {
                // Not everything that is said about drafts is bad news.
                if is_lost(s, draft_id).await {
                    news.insert(draft_id, (gone, Instant::now()));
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

/// It is here, and not on the server.
async fn is_lost(s: &Session, id: DraftId) -> bool {
    let stored = drafts::stored(s, id).await;
    stored.is_ok_and(|d| d.is_some_and(|d| !d.on_server))
}

/// Somebody else has deleted the copies of these drafts, or changed them. What cannot be decided yet remains in
/// `news`.
async fn decide(s: &Arc<Session>, news: &mut News) -> Result<()> {
    let _order = s.writing.order.lock().await;
    let waiting = s.store.draft_uploads().await?;
    let mut lost: BTreeMap<AccountId, News> = BTreeMap::new();
    for (id, (gone, heard)) in news.iter() {
        let queued = s.writing.uploads.progress(*id).queued;
        let is_newer =
            waiting.iter().any(|w| w.id == *id) || queued.is_some_and(|(at, _)| at > *heard);
        // It can still be there: next to the version of somebody else, in another folder, or in the trash, from
        // where it can be taken back.
        let draft = drafts::stored(s, *id).await?;
        if let Some(draft) = draft.filter(|d| !d.on_server && !is_newer) {
            let of_account = lost.entry(draft.account_id).or_default();
            of_account.insert(*id, (*gone, *heard));
        }
    }
    news.retain(|id, _| lost.values().any(|all| all.contains_key(id)));
    for (account, all) in lost {
        if s.store.queued_operations(Some(account)).await? > 0 {
            // A version of one of them may be on its way at this moment.
            continue;
        }
        if all.len() > BY_HAND {
            let count = all.len();
            tracing::info!(
                count,
                "drafts have disappeared from the server, and stay here"
            );
            news.retain(|id, _| !all.contains_key(id));
            continue;
        }
        for id in all.into_keys() {
            let (_, changes) = s.store.discard_draft(id).await?;
            news.remove(&id);
            s.writing.uploads.forget(id);
            s.tell(changes);
            nudge(s, [account]);
            // Until now it was only known that something has happened to the copy.
            s.send(AppEvent::DraftChanged {
                draft_id: id,
                gone: true,
            });
        }
    }
    Ok(())
}

async fn remember(s: &Session, news: &News) {
    let all: Vec<(DraftId, bool)> = news.iter().map(|(id, (gone, _))| (*id, *gone)).collect();
    let note = serde_json::to_string(&all).ok().filter(|_| !all.is_empty());
    if let Err(error) = s.store.set_note(None, NOTE, note.as_deref()).await {
        tracing::debug!(%error, "it could not be noted which drafts were changed elsewhere");
    }
}

async fn remembered(s: &Session) -> News {
    let note = s.store.note(None, NOTE).await.ok().flatten();
    let all = note.and_then(|n| serde_json::from_str::<Vec<(DraftId, bool)>>(&n).ok());
    let now = Instant::now();
    let all = all.unwrap_or_default().into_iter();
    all.map(|(id, gone)| (id, (gone, now))).collect()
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
