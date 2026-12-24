//! What the interface shows about an account's connection.

use crate::events::Bus;
use pr_types::api::{AppEvent, SyncPhase, SyncStatus};
use pr_types::{AccountId, Error, Timestamp};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A number that changes more often than this only flickers.
const PROGRESS_EVERY: Duration = Duration::from_millis(500);

pub(crate) struct Status {
    bus: Arc<Bus>,
    inner: Mutex<Inner>,
}

struct Inner {
    now: SyncStatus,
    told: Instant,
    older: Older,
}

/// How far the scopes are whose older mail is being fetched. The user sees one number for all of them: that
/// every mailbox is read by itself is not their business, and a number that starts over tells them nothing.
#[derive(Default)]
struct Older {
    /// How many messages a scope has, according to the list of mailboxes.
    expected: HashMap<String, u64>,
    /// How many are here, and how many there are. Complete ones stay until everything is here.
    scopes: HashMap<String, (u64, u64)>,
}

impl Older {
    /// `None` if nothing is missing, as far as anybody knows.
    fn progress(&self) -> Option<(u64, u64)> {
        let (done, total) = self
            .scopes
            .values()
            .fold((0, 0), |(d, t), (done, total)| (d + done, t + total));
        (done < total).then_some((done, total))
    }

    fn show_in(&self, s: &mut SyncStatus) {
        (s.done, s.total) = self
            .progress()
            .filter(|_| s.state == SyncPhase::Backfilling)
            .unzip();
    }
}

impl Status {
    pub fn new(bus: Arc<Bus>, account_id: AccountId, last_sync: Option<Timestamp>) -> Self {
        let now = SyncStatus {
            account_id,
            state: SyncPhase::Offline,
            done: None,
            total: None,
            error: None,
            last_sync,
        };
        Self {
            bus,
            inner: Mutex::new(Inner {
                now,
                told: Instant::now(),
                older: Older::default(),
            }),
        }
    }

    pub fn get(&self) -> SyncStatus {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .now
            .clone()
    }

    fn change(&self, f: impl FnOnce(&mut SyncStatus, &mut Older)) {
        let mut lock = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let i = &mut *lock;
        let before = i.now.clone();
        f(&mut i.now, &mut i.older);
        if i.now == before {
            return;
        }
        // Progress alone can wait, everything else is news. So is its beginning, and its end.
        let goes_on = before.total.is_some() && i.now.total.is_some();
        let only_progress = SyncStatus {
            done: before.done,
            total: before.total,
            ..i.now.clone()
        } == before;
        if goes_on && only_progress && i.told.elapsed() < PROGRESS_EVERY {
            return;
        }
        i.told = Instant::now();
        // Sent while the lock is held, or two changes could arrive in the wrong order.
        self.bus.send(AppEvent::Sync {
            status: i.now.clone(),
        });
    }

    /// The connection works, and this is what it is used for.
    pub fn phase(&self, state: SyncPhase) {
        self.change(|s, older| {
            // Connecting again proves nothing yet.
            if state != SyncPhase::Connecting {
                s.error = None;
            }
            if state == SyncPhase::Idle {
                older.scopes.clear();
            }
            // Between two portions of older mail the servers are asked for news. Showing that would only flicker.
            let goes_on = state == SyncPhase::Syncing
                && s.state == SyncPhase::Backfilling
                && older.progress().is_some();
            if !goes_on {
                s.state = state;
            }
            older.show_in(s);
        });
    }

    /// So many messages are in these scopes, according to the list of mailboxes.
    pub fn expect(&self, sizes: HashMap<String, u64>) {
        self.change(|_, older| older.expected = sizes);
    }

    /// These scopes lack older mail. Any other has all that it will get.
    pub fn filling(&self, scopes: &BTreeSet<String>) {
        self.change(|s, older| {
            older
                .scopes
                .iter_mut()
                .filter(|(id, _)| !scopes.contains(*id))
                .for_each(|(_, (done, total))| *done = *total);
            for id in scopes {
                if !older.scopes.contains_key(id) {
                    let total = older.expected.get(id).copied().unwrap_or(0);
                    older.scopes.insert(id.clone(), (0, total));
                }
            }
            older.show_in(s);
        });
    }

    /// A provider has read so much of this scope. It also says that of news in one that lacks nothing.
    pub fn progress(&self, scope: &str, done: u64, total: Option<u64>) {
        self.change(|s, older| {
            let Some(o) = older.scopes.get_mut(scope) else {
                return;
            };
            // What has just arrived is counted from the top, but everything below is still here.
            let done = done.max(o.0);
            *o = (done, total.unwrap_or(o.1).max(done));
            older.show_in(s);
        });
    }

    /// Everything the server has told us is stored.
    pub fn synced(&self, at: Timestamp) {
        self.change(|s, _| s.last_sync = Some(at));
    }

    /// Without a connection there is nothing to report but that; everything else is shown to the user.
    pub fn failed(&self, error: &Error) {
        self.change(|s, _| {
            s.state = if error.is_transient() {
                SyncPhase::Offline
            } else {
                SyncPhase::Error
            };
            (s.done, s.total) = (None, None);
            s.error = Some(error.clone().into());
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> (Status, crate::Events) {
        let bus = Arc::new(Bus::default());
        let events = bus.subscribe();
        (Status::new(bus, AccountId(1), None), events)
    }

    fn ids(all: &[&str]) -> BTreeSet<String> {
        all.iter().map(|i| (*i).to_owned()).collect()
    }

    async fn all(s: Status, mut events: crate::Events) -> Vec<SyncStatus> {
        drop(s);
        let mut out = Vec::new();
        while let Some(AppEvent::Sync { status }) = events.next().await {
            out.push(status);
        }
        out
    }

    #[tokio::test]
    async fn tells_what_changed_once() {
        let (s, events) = status();
        s.phase(SyncPhase::Connecting);
        s.phase(SyncPhase::Connecting);
        s.phase(SyncPhase::Idle);
        s.synced(5);
        s.synced(5);
        let told = all(s, events).await;
        assert_eq!(
            told.iter().map(|t| t.state).collect::<Vec<_>>(),
            [SyncPhase::Connecting, SyncPhase::Idle, SyncPhase::Idle]
        );
        assert_eq!(told[2].last_sync, Some(5));
    }

    #[tokio::test]
    async fn an_error_stays_until_something_works() {
        let (s, events) = status();
        s.failed(&Error::auth("wrong password"));
        s.phase(SyncPhase::Connecting);
        assert!(s.get().error.is_some());
        s.phase(SyncPhase::Idle);
        assert!(s.get().error.is_none());
        s.failed(&Error::network("no route"));
        assert_eq!(s.get().state, SyncPhase::Offline);
        assert_eq!(all(s, events).await.len(), 4);
    }

    #[tokio::test]
    async fn progress_does_not_flood_the_interface() {
        let (s, events) = status();
        s.phase(SyncPhase::Backfilling);
        s.filling(&ids(&["INBOX"]));
        (0..10_000).for_each(|n| s.progress("INBOX", n, Some(10_000)));
        assert_eq!(
            s.get().done,
            Some(9_999),
            "the latest is there for whoever asks"
        );
        s.phase(SyncPhase::Idle);
        assert_eq!(s.get().done, None);
        assert!(all(s, events).await.len() < 10);
    }

    #[test]
    fn the_mailboxes_of_an_account_are_counted_together() {
        use SyncPhase::{Backfilling, Idle, Syncing};
        let (s, _events) = status();
        let seen = || {
            let s = s.get();
            (s.state, s.done.zip(s.total))
        };
        s.expect([("Sent".to_owned(), 600)].into());
        s.phase(Syncing);
        s.filling(&ids(&["INBOX", "Sent"]));
        s.progress("INBOX", 250, Some(400));
        assert_eq!(seen(), (Syncing, None));
        s.phase(Backfilling);
        assert_eq!(
            seen(),
            (Backfilling, Some((250, 1_000))),
            "what is in Sent is known before anybody has looked into it"
        );
        // Something new comes in between.
        s.phase(Syncing);
        s.progress("INBOX", 1, Some(401));
        assert_eq!(seen(), (Backfilling, Some((250, 1_001))));
        s.filling(&ids(&["Sent"]));
        assert_eq!(seen(), (Backfilling, Some((401, 1_001))));
        // The server goes away and comes back.
        s.failed(&Error::network("no route"));
        assert_eq!(s.get().total, None);
        s.phase(Syncing);
        assert_eq!(
            seen(),
            (Syncing, None),
            "first of all it is asked what is new"
        );
        s.phase(Backfilling);
        assert_eq!(seen(), (Backfilling, Some((401, 1_001))));
        s.progress("Sent", 600, Some(600));
        assert_eq!(
            seen(),
            (Backfilling, None),
            "texts may still be missing, but no message"
        );
        s.filling(&ids(&[]));
        s.phase(Idle);
        // From now on that is only a message that has arrived.
        s.phase(Syncing);
        s.progress("INBOX", 1, Some(402));
        assert_eq!(seen(), (Syncing, None));
    }
}
