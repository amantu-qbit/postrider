//! What syncs bring to the mailboxes of an account, as far as the task that looks at it has to know.

use crate::session::Session;
use pr_store::ScopeStatus;
use pr_types::{AccountId, SyncScope};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};
use tokio::sync::Notify;

/// What the task has to know about one account.
#[derive(Default)]
pub(in crate::filters) struct Tray {
    pub(super) bell: Notify,
    /// Mailboxes that have been synced since the last look, by their names on the server.
    synced: Mutex<HashMap<String, Synced>>,
    /// Scopes that have been complete before.
    known: Mutex<HashSet<String>>,
}

#[derive(Debug, Default, Clone, Copy)]
pub(super) struct Synced {
    /// There was no complete sync before, so what it brings is old, whenever it was received.
    pub is_first: bool,
    pub is_over: bool,
}

impl Tray {
    fn synced(&self) -> MutexGuard<'_, HashMap<String, Synced>> {
        self.synced.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn known(&self) -> MutexGuard<'_, HashSet<String>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What has been synced since the last time. Whatever still goes on is there the next time, too.
    pub(super) fn take(&self) -> HashMap<String, Synced> {
        let mut synced = self.synced();
        let all = synced.clone();
        synced.retain(|_, one| !one.is_over);
        all
    }

    pub(super) fn put_back(&self, all: HashMap<String, Synced>) {
        let mut synced = self.synced();
        for (name, old) in all {
            let one = synced.entry(name).or_insert(old);
            one.is_first |= old.is_first;
        }
    }

    /// Whether a first sync of this mailbox has begun since the last [`take`](Self::take), or still goes on.
    pub(super) fn is_first(&self, name: &str) -> bool {
        self.synced().get(name).is_some_and(|one| one.is_first)
    }
}

/// A sync begins, or goes on. Whoever stores what it brings waits for this.
pub(crate) async fn syncs(s: &Session, account: AccountId, scope: &SyncScope) {
    let desk = s.filters.desk(account);
    if desk.tray.known().contains(&scope.id) {
        return;
    }
    let Ok(scopes) = s.store.scopes(account).await else {
        return;
    };
    let is_complete = |one: &ScopeStatus| one.scope == scope.id && one.synced_at.is_some();
    if scopes.iter().any(is_complete) {
        desk.tray.known().insert(scope.id.clone());
        return;
    }
    let first = Synced {
        is_first: true,
        is_over: false,
    };
    let names = scope.mailboxes.iter().cloned();
    desk.tray
        .put_back(names.map(|name| (name, first)).collect());
}

/// A sync is over, or a part of it. If it `goes_on`, there is more to come.
pub(crate) fn synced(s: &Session, account: AccountId, scope: &SyncScope, goes_on: bool) {
    let desk = s.filters.desk(account);
    if !goes_on {
        let mut synced = desk.tray.synced();
        for name in &scope.mailboxes {
            synced.entry(name.clone()).or_default().is_over = true;
        }
    }
    desk.tray.bell.notify_one();
}
