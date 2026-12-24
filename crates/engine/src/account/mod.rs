//! One account: its connection, and the tasks that keep it up to date.
//!
//! * [`Link`] is the connection: made from the settings, never changed.
//! * The *turn* is a lock. `sync`, `backfill` and `apply` of a provider must never overlap, so whoever
//!   calls one of them holds it, for one piece of work of well under a second.
//! * The *worker* ([`worker`]) does everything that nobody waits for. Others tell it what to do through
//!   the methods of [`Account`], which only leave a note and return.
//! * The *watch* ([`watch`]) listens for changes on the server.

mod answer;
mod backoff;
mod due;
mod intake;
mod link;
mod plan;
pub(crate) mod read;
mod status;
#[cfg(test)]
mod tests;
mod texts;
mod watch;
mod worker;

pub(crate) use answer::Arriving;
pub(crate) use intake::take_in;
pub(crate) use link::{
    CALENDAR_GRANT, Connect, Entered, GRANT, Keys, Link, PASSWORD, Register, Servers, Tokens,
    for_calendars,
};

use crate::session::Session;
use crate::setup::servers;
use crate::tasks::Tasks;
use crate::{arrivals, filters};
use backoff::{Patience, refuses_us};
use due::Due;
use pr_mime::AuthServer;
use pr_store::AccountSettings;
use pr_types::api::{self, AppEvent, SyncPhase, SyncStatus};
use pr_types::{
    AccountId, Error, ErrorKind, Incoming, MessageId, OpOutcome, ProviderCaps, RemoteOp, Result,
    SyncScope,
};
use status::Status;
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::{MutexGuard, watch as channel};

/// For so long after the last key or movement somebody is still there: they read.
const ATTENDED: Duration = Duration::from_secs(5 * 60);

pub(crate) struct Account {
    pub id: AccountId,
    /// Its own address, for deciding which copy of a message was meant for the user.
    pub email: String,
    /// Its server is a program on this computer.
    is_nearby: bool,
    /// For drop boxes: days to leave a message there after it was downloaded.
    pub keep_days: Option<u32>,
    pub link: Link,
    status: Status,
    turn: tokio::sync::Mutex<()>,
    due: Due,
    /// Whether the worker has a connection.
    online: channel::Sender<bool>,
    /// What the watch has to listen to. Empty until the worker knows.
    scopes: channel::Sender<Arc<[SyncScope]>>,
    /// Those of them whose older mail the worker goes on to fetch. `None` until it knows.
    filling: Mutex<Option<BTreeSet<String>>>,
    /// When somebody has used the interface last.
    attended_at: Mutex<Option<Instant>>,
    /// Whether the server announces changes at the moment.
    listening: AtomicBool,
    /// Counts up when connections that look alive may be dead.
    generation: channel::Sender<u64>,
    /// The generation since which the worker has replaced them.
    sound: AtomicU64,
    /// Connections have been used for more than asking whether there is anything new, and the worker has not
    /// noticed yet.
    used: AtomicBool,
    /// How many messages and texts have come for the first time since the program began.
    received: AtomicU64,
    caps: Mutex<ProviderCaps>,
    auth_server: Mutex<Option<AuthServer>>,
    /// Texts being downloaded, for those who want the same one.
    loading: Mutex<HashMap<MessageId, texts::Loading>>,
    tasks: Tasks,
    /// Everything that waits, waits this many times shorter.
    hurry: u32,
}

impl Account {
    pub async fn new(session: &Session, row: &api::Account, link: Link) -> Result<Arc<Self>> {
        let last = session
            .store
            .scopes(row.id)
            .await?
            .iter()
            .filter_map(|s| s.synced_at)
            .max();
        let known = link::incoming_host(&row.config).and_then(arrivals::known_server);
        let auth_server = match known {
            None => arrivals::learned_server(session, row.id).await?,
            known => known,
        };
        Ok(Arc::new(Self {
            id: row.id,
            email: row.email.clone(),
            is_nearby: servers::incoming(&row.config).is_some_and(|e| e.is_here()),
            keep_days: match row.config.incoming {
                Incoming::Pop3 { keep_days, .. } => keep_days,
                _ => None,
            },
            link,
            status: Status::new(session.bus.clone(), row.id, last),
            turn: tokio::sync::Mutex::default(),
            due: Due::default(),
            online: channel::Sender::new(false),
            scopes: channel::Sender::new(Arc::default()),
            filling: Mutex::default(),
            attended_at: Mutex::default(),
            listening: AtomicBool::new(false),
            generation: channel::Sender::new(0),
            sound: AtomicU64::new(0),
            used: AtomicBool::new(false),
            received: AtomicU64::new(0),
            caps: Mutex::new(row.caps.clone()),
            auth_server: Mutex::new(auth_server),
            loading: Mutex::default(),
            tasks: Tasks::default(),
            hurry: session.hurry(),
        }))
    }

    pub fn start(self: &Arc<Self>, session: &Arc<Session>) {
        self.tasks.spawn(worker::run(session.clone(), self.clone()));
        self.tasks.spawn(watch::run(session.clone(), self.clone()));
        self.tasks
            .spawn(filters::sort(session.clone(), self.clone()));
        self.tasks.finish(filters::keep(
            session.clone(),
            self.clone(),
            self.tasks.end(),
        ));
    }

    pub async fn stop(&self) {
        self.tasks.stop().await;
        self.link.provider.close().await;
        self.online.send_replace(false);
    }

    /// Wait until nobody syncs or changes anything on the server, and keep it that way. Drop it as
    /// soon as possible: every click and every new message waits behind it.
    pub async fn turn(&self) -> MutexGuard<'_, ()> {
        self.turn.lock().await
    }

    /// Change something on the server while the user waits for it. The turn has to be kept until the change
    /// is noted here as well: otherwise an answer that the server gave before could take it back.
    pub async fn apply(&self, turn: &MutexGuard<'_, ()>, op: RemoteOp<'_>) -> Result<OpOutcome> {
        self.apply_again(turn, op, false).await
    }

    /// The same for what may have been done already. `retry`: the server is asked first whether it was.
    pub async fn apply_again(
        &self,
        _turn: &MutexGuard<'_, ()>,
        op: RemoteOp<'_>,
        retry: bool,
    ) -> Result<OpOutcome> {
        let result = self
            .answer(&Arriving::default(), self.link.provider.apply(op, retry))
            .await;
        self.heard(result.as_ref().err());
        result
    }

    /// How long to wait after a connection has failed.
    fn patience(&self, error: &Error) -> Patience {
        if self.is_nearby {
            Patience::nearby(error)
        } else {
            Patience::with(error)
        }
    }

    fn pace(&self, d: Duration) -> Duration {
        d / self.hurry
    }

    /// Messages or texts have come that were not here before.
    fn has_received(&self, n: u32) {
        self.received.fetch_add(n.into(), Ordering::Relaxed);
    }
    fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }

    // ── What the worker should do next ──

    /// The queue of operations has something for this account.
    pub fn operations_queued(&self) {
        self.due.ask(|w| w.operations = true);
    }
    /// The list of mailboxes is no longer what it was.
    pub fn mailboxes_changed(&self) {
        self.due.ask(|w| w.mailboxes = true);
    }
    /// The user keeps other mailboxes on this device than before, one of them has to be read again from the
    /// beginning, or the provider may want them to be asked at other intervals.
    pub fn selection_changed(&self) {
        self.due.ask(|w| w.selection = true);
    }
    /// Something may have changed anywhere.
    fn look_around(&self) {
        self.due.ask(|w| w.ask_all = true);
    }
    /// The server has mentioned a mailbox that was in no list, during a sync or in the answer to a search.
    /// It is synced from now on, and the next list tells the rest about it.
    pub fn mailbox_appeared(&self) {
        self.due.ask(|w| (w.selection, w.mailboxes) = (true, true));
    }
    /// Something is new in the mailbox with this `remote_id`, for example a copy of a sent message.
    pub fn mailbox_changed(&self, remote_id: &str) {
        let scopes = self.scopes.borrow().clone();
        let ids = scopes
            .iter()
            .filter(|s| s.mailboxes.iter().any(|m| m == remote_id))
            .map(|s| s.id.clone());
        self.due.ask(|w| w.scopes.extend(ids));
    }
    /// More texts are to be kept on this device than before.
    pub fn window_changed(&self) {
        self.due.ask(|w| w.window = true);
    }
    /// The user looks at this mailbox: bring it up to date before others.
    pub fn visit(&self, remote_id: &str) {
        self.due.ask(|w| w.visit = Some(remote_id.to_owned()));
    }
    /// Somebody uses the interface, which says so every few seconds as long as they do. Servers that do
    /// not tell us about new mail are asked more often then.
    pub fn attended(&self) {
        let before = self
            .attended_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .replace(Instant::now());
        if !self.is_recent(before) {
            // They have come back.
            self.due.ask(|_| ());
        }
    }
    pub fn is_attended(&self) -> bool {
        self.is_recent(
            *self
                .attended_at
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }
    fn is_recent(&self, at: Option<Instant>) -> bool {
        at.is_some_and(|at| at.elapsed() < self.pace(ATTENDED))
    }
    /// The user wants to know whether there is anything new, and does not care about waiting times.
    pub fn sync_now(&self) {
        self.due
            .ask(|w| (w.wake, w.ask_all, w.look, w.mailboxes) = (true, true, true, true));
    }
    /// The computer was asleep or the network is another one. Whoever waits for an answer of the server
    /// gives it a few more seconds, and then the worker starts over with new connections.
    pub fn wake(&self) {
        self.generation.send_modify(|g| *g += 1);
        self.due.ask(|w| (w.wake, w.ask_all) = (true, true));
    }

    // ── How it is doing ──

    pub fn status(&self) -> SyncStatus {
        self.status.get()
    }
    pub fn is_online(&self) -> bool {
        *self.online.borrow()
    }
    /// The server announces changes at the moment, so nobody has to ask it.
    pub fn is_listening(&self) -> bool {
        self.listening.load(Ordering::Relaxed)
    }
    fn listens(&self, yes: bool) {
        self.listening.store(yes, Ordering::Relaxed);
        self.due.ask(|w| w.listening = Some(yes));
    }
    /// Changes whenever the connection comes or goes.
    pub fn online(&self) -> channel::Receiver<bool> {
        self.online.subscribe()
    }
    /// Whether older mail of these mailboxes (`remote_id`), or of any if there are none, is on its way.
    /// It is not while there is no connection, nor while the server refuses to go on.
    pub fn is_filling(&self, mailboxes: &[String]) -> bool {
        if !self.is_online() {
            // Only the first attempt is a reason to hope.
            let status = self.status();
            return status.state == SyncPhase::Connecting && status.error.is_none();
        }
        let filling = self.filling.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(filling) = &*filling else {
            return true;
        };
        let scopes = self.scopes.borrow();
        let mut own = scopes
            .iter()
            .filter(|s| s.mailboxes.iter().any(|m| mailboxes.contains(m)))
            .peekable();
        // What no scope feeds shows messages of the others: a keyword, or a folder like "Flagged".
        if own.peek().is_none() {
            !filling.is_empty()
        } else {
            own.any(|s| filling.contains(&s.id))
        }
    }
    pub fn caps(&self) -> ProviderCaps {
        self.caps
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
    /// What it can do is something else than before. With the books of the filters in hand, because their
    /// server can do something, too.
    pub async fn set_caps(&self, session: &Session, caps: ProviderCaps) -> Result<()> {
        if caps != self.caps() {
            let new = AccountSettings {
                caps: Some(caps.clone()),
                ..AccountSettings::default()
            };
            session.store.update_account(self.id, new).await?;
            *self.caps.lock().unwrap_or_else(PoisonError::into_inner) = caps;
            session.send(AppEvent::AccountsChanged);
        }
        Ok(())
    }
    /// A request outside the worker has met this error, or none. It tells the worker what it does not
    /// know yet: that the connection is gone, or back.
    pub fn heard(&self, error: Option<&Error>) {
        if !self.used.swap(true, Ordering::SeqCst) {
            // It has to be given back in a while.
            self.due.ask(|_| ());
        }
        match error {
            None if !self.is_online() => self.due.ask(|w| w.wake = true),
            // It is there, and wants to be left alone.
            Some(e) if e.kind == ErrorKind::RateLimited => self.due.ask(|w| w.limited = true),
            // Asking on the connection we have would not tell: it goes on after the password was changed.
            Some(e) if self.is_online() && refuses_us(e.kind) => self.due.ask(|w| w.doubt = true),
            Some(e) if self.is_online() && (e.is_transient() || e.kind.needs_user()) => {
                self.look_around()
            }
            _ => {}
        }
    }

    /// Whose word about senders counts.
    pub fn auth_server(&self) -> Option<AuthServer> {
        self.auth_server
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
    pub fn set_auth_server(&self, server: Option<AuthServer>) {
        *self
            .auth_server
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = server;
    }

    /// Lists of this account may be complete now, or never will be.
    pub fn coverage_changed(&self, session: &Session, error: Option<&Error>) {
        session.send(AppEvent::CoverageChanged {
            account_id: self.id,
            error: error.map(|e| e.clone().into()),
        });
    }
}
