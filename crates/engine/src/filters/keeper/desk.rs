//! What is known about the filters of an account, and what somebody wants to happen with them.

use super::super::note::Note;
use super::super::office::{Office, address};
use super::super::shared::random;
use super::super::sorted::Tray;
use super::MINUTE;
use crate::mailboxes;
use crate::session::Session;
use pr_types::api::{self, AppEvent};
use pr_types::{AccountId, Error, Result, Timestamp};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{Notify, watch};

/// Names of notes in the store.
const NOTE: &str = "filters";
const DEVICE: &str = "filters.device";
/// If somebody wonders whether the script is applied, but we have looked just before.
const DOUBT_AFTER: i64 = 10 * MINUTE;
/// And if somebody looks at the list of filters.
const OLD: i64 = 5 * MINUTE;

/// The filters of one account.
#[derive(Default)]
pub(in crate::filters) struct Desk {
    pub(super) bell: Notify,
    pub(super) wants: Mutex<Wants>,
    /// How many of the wishes for a look have been fulfilled.
    looks: watch::Sender<u64>,
    /// As it is in the store.
    note: Mutex<Option<Arc<Note>>>,
    /// Labels that we have tried to create.
    pub(super) created: Mutex<HashSet<String>>,
    /// For the task that looks at mail in folders.
    pub tray: Tray,
    /// Held by whoever sends an automatic reply to the server.
    pub reply: tokio::sync::Mutex<()>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Wants {
    /// How often something has changed here.
    pub changes: u64,
    /// How many of these changes were looked at and are on the server, as far as they concern it.
    pub told: u64,
    /// Whatever is known is not enough. Counts how often somebody has said so.
    pub looks: u64,
    /// Another computer may be writing at this moment.
    pub look_again: Option<Timestamp>,
    /// Somebody is talking to the server, and may send it what was true a moment ago.
    at_work: bool,
    /// The last time somebody had doubts.
    doubted: Timestamp,
}

impl Default for Wants {
    fn default() -> Self {
        Self {
            // Perhaps the last change has not reached the server before the program ended.
            changes: 1,
            told: 0,
            looks: 0,
            look_again: None,
            at_work: false,
            doubted: 0,
        }
    }
}

impl Wants {
    pub fn has_news(&self) -> bool {
        self.changes > self.told
    }
}

pub(super) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Desk {
    pub fn changed(&self) {
        lock(&self.wants).changes += 1;
        self.bell.notify_one();
    }

    /// Whether a script may be on its way that knows nothing of the last changes.
    pub fn is_at_work(&self) -> bool {
        lock(&self.wants).at_work
    }

    /// To be kept by whoever talks to the server, with the wishes for a look that this will fulfil.
    pub(super) fn works(&self) -> (AtWork<'_>, u64) {
        let mut wants = lock(&self.wants);
        wants.at_work = true;
        (AtWork(self), wants.looks)
    }

    /// Have somebody look at the server. Returns the number of this wish.
    pub fn wish(&self) -> u64 {
        let mine = {
            let mut wants = lock(&self.wants);
            wants.looks += 1;
            wants.looks
        };
        self.bell.notify_one();
        mine
    }

    /// Wait until somebody has looked at the server from now on, or has tried to.
    pub async fn look(&self, patience: Duration) {
        let mut looks = self.looks.subscribe();
        let mine = self.wish();
        let done = looks.wait_for(|done| *done >= mine);
        let _ = tokio::time::timeout(patience, done).await;
    }

    /// The same for whoever is content with a look that has begun already.
    pub async fn any_look(&self, patience: Duration) {
        let mut looks = self.looks.subscribe();
        if self.is_at_work() {
            let _ = tokio::time::timeout(patience, looks.changed()).await;
        } else {
            self.look(patience).await;
        }
    }

    /// Somebody wants to see how things are.
    pub fn is_seen(&self, now: Timestamp) {
        let is_old = |n: &Arc<Note>| now.saturating_sub(n.looked) >= OLD;
        if lock(&self.note).as_ref().is_some_and(is_old) {
            self.wish();
        }
    }

    /// The server has not done what it should have. Perhaps somebody has switched our script off.
    pub fn doubts(&self, now: Timestamp) {
        let is_new = {
            let mut wants = lock(&self.wants);
            let is_new = now.saturating_sub(wants.doubted) >= DOUBT_AFTER;
            if is_new {
                wants.doubted = now;
            }
            is_new
        };
        if is_new {
            self.wish();
        }
    }

    /// Whether somebody waits for a look.
    pub(super) fn is_asked(&self) -> bool {
        lock(&self.wants).looks > *self.looks.borrow()
    }

    /// Whoever has asked up to this wish need not wait any longer.
    pub(super) fn answer(&self, up_to: u64) {
        self.looks.send_modify(|done| *done = up_to.max(*done));
    }
}

pub(super) struct AtWork<'a>(&'a Desk);

impl Drop for AtWork<'_> {
    fn drop(&mut self) {
        lock(&self.0.wants).at_work = false;
    }
}

/// The name of this computer. It says nothing about it.
pub(in crate::filters) async fn device(s: &Session) -> Result<String> {
    let name = s.filters.device.get_or_try_init(|| async {
        if let Some(name) = s.store.note(None, DEVICE).await? {
            return Ok(name);
        }
        let name = random();
        s.store.set_note(None, DEVICE, Some(&name)).await?;
        Ok::<_, Error>(name)
    });
    name.await.cloned()
}

/// What is known about the filters of an account on its server. `None` if they cannot be there.
pub(in crate::filters) async fn load(s: &Session, account: &api::Account) -> Result<Option<Note>> {
    let Some(site) = address(account) else {
        return Ok(None);
    };
    let desk = s.filters.desk(account.id);
    let known = lock(&desk.note).clone();
    if let Some(note) = known.filter(|n| n.site == site) {
        return Ok(Some(Note::clone(&note)));
    }
    let text = s.store.note(Some(account.id), NOTE).await?;
    let note = Note::read(text.as_deref(), &site);
    // Whoever has written one in the meantime knows better.
    let mut slot = lock(&desk.note);
    if slot.as_ref().is_none_or(|n| n.site != site) {
        *slot = Some(Arc::new(note.clone()));
    }
    Ok(Some(note))
}

/// With the books in hand.
pub(in crate::filters) async fn store(s: &Session, account: AccountId, note: Note) -> Result<()> {
    let desk = s.filters.desk(account);
    let before = lock(&desk.note).clone();
    if before.as_deref() == Some(&note) {
        return Ok(());
    }
    // If this fails, nobody knows what is in the store.
    *lock(&desk.note) = None;
    s.store
        .set_note(Some(account), NOTE, Some(&note.write()))
        .await?;
    let is_news = before.is_some_and(|b| b.news() != note.news());
    *lock(&desk.note) = Some(Arc::new(note));
    if is_news {
        // The list of filters says something else now. There is no event of its own for it.
        s.send(AppEvent::SettingsChanged);
    }
    Ok(())
}

/// Everything that is known here. `None` if the account has no server for filters.
pub(in crate::filters) async fn open(s: &Session, id: AccountId) -> Result<Option<Office>> {
    let accounts = s.store.accounts().await?;
    let account = accounts.iter().find(|a| a.id == id).cloned();
    let account = account.ok_or_else(|| Error::not_found("This account no longer exists"))?;
    let Some(note) = load(s, &account).await? else {
        return Ok(None);
    };
    let mut stored = s.store.stored_mailboxes(id).await?;
    let mut mailboxes = s.store.mailboxes().await?;
    // Whatever is put into them now would be gone with them.
    let doomed = mailboxes::doomed(s);
    stored.retain(|m| !doomed.contains(&m.id));
    mailboxes.retain(|m| !doomed.contains(&m.id));
    let moving = &s.filters.moving;
    let moving = lock(moving).iter().copied().collect();
    Ok(Some(Office {
        moving,
        stored,
        mailboxes,
        rules: s.store.rules().await?,
        device: device(s).await?,
        now: s.now(),
        account,
        accounts,
        note,
    }))
}

#[cfg(test)]
impl super::super::Memory {
    /// How the last attempt to reach the server has ended, and how much is known.
    pub(in crate::filters) fn note(&self, account: AccountId) -> Option<Arc<Note>> {
        lock(&self.desk(account).note).clone()
    }

    /// Whether there is something to tell the server, or somebody waits to hear from it.
    pub(in crate::filters) fn is_busy(&self, account: AccountId) -> bool {
        let desk = self.desk(account);
        let has_news = lock(&desk.wants).has_news();
        has_news || desk.is_asked()
    }
}
