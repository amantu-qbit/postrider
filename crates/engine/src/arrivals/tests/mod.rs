//! New mail from the server to the notification, with everything that can go wrong in between.

mod crash;
mod filters;
mod forwarding;
mod server;
mod speed;
mod telling;
mod texts;

use super::At;
use crate::account::Account;
use crate::events::Events;
use crate::outbox::Letter;
use crate::rules::tests::{BOTH, mailbox, run, save};
use crate::testing::Bench;
use crate::testing::server::{FakeServer, Style, mail};
use bytes::Bytes;
use pr_types::api::{AppEvent, NotifyKind};
use pr_types::{AccountId, Error, ErrorKind, Result};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;

const ANN: &str = "Ann Example <ann@example.org>";
const SHOP: &str = "Shop <news@shop.example>";

// ── What goes wrong ──

/// Something that goes wrong at a certain point.
#[derive(Default)]
pub(crate) struct Trouble(Mutex<Plan>);

#[derive(Default)]
struct Plan {
    /// Where, how, and how often still.
    next: Option<(At, How, u32)>,
    /// The program has "ended".
    dead: bool,
    /// Points that were reached, and when.
    seen: Vec<(At, Instant)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum How {
    /// Nothing happens in this part from here on, as if the program had ended.
    End,
    Fail(ErrorKind),
}

impl Trouble {
    fn lock(&self) -> std::sync::MutexGuard<'_, Plan> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub fn plan(&self, at: At, how: How, times: u32) {
        self.lock().next = Some((at, how, times));
    }
    pub fn is_dead(&self) -> bool {
        self.lock().dead
    }
    pub fn count(&self, at: At) -> usize {
        self.lock().seen.iter().filter(|(p, _)| *p == at).count()
    }
    /// How long it took from the point before to this one, altogether.
    pub fn time_to(&self, at: At) -> Duration {
        let plan = self.lock();
        plan.seen
            .windows(2)
            .filter(|w| w[1].0 == at)
            .map(|w| w[1].1 - w[0].1)
            .sum()
    }

    pub async fn at(&self, point: At) -> Result<()> {
        let result = {
            let mut plan = self.lock();
            let due = matches!(&plan.next, Some((at, _, times)) if *at == point && *times > 0);
            if !plan.dead {
                plan.seen.push((point, Instant::now()));
            }
            match &mut plan.next {
                Some((_, how, times)) if due => {
                    *times -= 1;
                    let how = *how;
                    plan.dead |= how == How::End;
                    match how {
                        How::Fail(kind) => Some(Err(Error::new(kind, "This went wrong"))),
                        // The session waits for this to end, so it has to.
                        How::End if point == At::Posted => Some(Err(Error::cancelled("The end"))),
                        How::End => None,
                    }
                }
                _ => (!plan.dead).then_some(Ok(())),
            }
        };
        match result {
            Some(r) => r,
            None => std::future::pending().await,
        }
    }
}

// ── What the user hears ──

#[derive(Debug, Clone, PartialEq)]
struct Note {
    kind: NotifyKind,
    account_id: AccountId,
    title: String,
    body: String,
    more: u32,
    sound: bool,
}

/// Listens to notifications from now on.
struct Ears(Events);

impl Ears {
    fn new(b: &Bench) -> Self {
        Self(b.session.bus.subscribe())
    }
    /// All that has been said so far.
    async fn heard(&mut self) -> Vec<Note> {
        heard(&mut self.0).await
    }
    /// The subjects, or what is said instead of them.
    async fn subjects(&mut self) -> Vec<String> {
        let first_line = |n: Note| n.body.lines().next().unwrap_or_default().to_owned();
        self.heard().await.into_iter().map(first_line).collect()
    }
}

async fn heard(events: &mut Events) -> Vec<Note> {
    let mut out = Vec::new();
    while let Ok(Some(e)) = tokio::time::timeout(Duration::ZERO, events.next()).await {
        if let AppEvent::Notify {
            kind,
            account_id,
            title,
            body,
            more,
            sound,
            ..
        } = e
        {
            out.push(Note {
                kind,
                account_id,
                title,
                body,
                more,
                sound,
            });
        }
    }
    out
}

// ── Waiting ──

/// Until everything on the server is here, everything that is new has been dealt with, in all accounts, and
/// the server knows what was decided.
async fn rest(b: &mut Bench) {
    b.settled().await;
    b.until("new mail is dealt with", || async {
        for a in b.session.accounts() {
            let left = b.session.store.arrivals(a.id, 1).await.unwrap();
            let desk = b.session.arrivals.desk(a.id);
            let state = desk.lock();
            if !left.is_empty()
                || state.busy
                || state.timer
                || state.syncing
                || state.news.count > 0
            {
                return false;
            }
        }
        !b.session.arrivals.trouble.is_dead()
    })
    .await;
    b.settled().await;
}

/// Another account, for which mail that comes from now on is new.
async fn second_account(b: &Bench, server: &FakeServer) -> AccountId {
    let id = b.add_account("other@example.com", server).await;
    b.until("the other account is here", || async {
        let scopes = b.session.store.scopes(id).await.unwrap();
        !scopes.is_empty() && scopes.iter().all(|s| s.state.is_some())
    })
    .await;
    id
}

/// Bring several messages in one sync, like after a night without a connection.
async fn overnight(b: &Bench, account: &Arc<Account>, server: &FakeServer, deliver: impl FnOnce()) {
    server.offline(true);
    b.until("the connection is gone", || async { !account.is_online() })
        .await;
    deliver();
    server.offline(false);
}

/// What the outbox was given, as it would go out.
async fn posted(b: &Bench) -> Vec<(Letter, Bytes)> {
    let letters = b.session.outbox.posted.lock().unwrap().clone();
    let mut out = Vec::new();
    for letter in letters {
        let mut raw = Vec::new();
        letter
            .message
            .open()
            .await
            .unwrap()
            .read_to_end(&mut raw)
            .await
            .unwrap();
        assert_eq!(raw.len() as u64, letter.message.len());
        out.push((letter, raw.into()));
    }
    out
}
