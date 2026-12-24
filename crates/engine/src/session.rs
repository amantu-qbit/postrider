//! Everything that exists only while the data is open.

mod changing;
pub(crate) mod network;

pub(crate) use changing::Changing;

use crate::EngineOptions;
use crate::account::{Account, Connect, Keys, Link};
use crate::events::Bus;
use crate::host::Host;
use crate::paths::AllowedPaths;
use crate::tasks::Tasks;
use crate::{
    accounts, actions, arrivals, calendar, filters, keys, lists, mailboxes, outbox, reading, rules,
    search, setup, timers, writing,
};
use pr_crypto::vault::MasterKey;
use pr_net::NetContext;
use pr_store::{AsOf, Changes, Store};
use pr_types::api::{AppEvent, Settings};
use pr_types::{AccountConfig, AccountId, Error, Result, Timestamp};
use std::collections::BTreeMap;
use std::future::poll_fn;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock, Weak};
use std::task::Poll;
use std::time::{Duration, Instant};
use tokio::sync::{Notify, oneshot, watch};

/// Changes that follow each other faster than this reach the interface together. Short enough to look
/// immediate, long enough to save it from repainting for every batch of a large download.
const TELL_EVERY: Duration = Duration::from_millis(50);

/// For a renewed sign-in to reach the store when everything ends.
const SETTLING: Duration = Duration::from_secs(5);

pub(crate) struct Session {
    pub options: Arc<EngineOptions>,
    pub host: Arc<dyn Host>,
    pub paths: Arc<AllowedPaths>,
    pub bus: Arc<Bus>,
    pub store: Store,
    /// Stays in memory as long as the session, because the passphrase can be changed at any time.
    pub master: MasterKey,
    pub tasks: Tasks,
    connect: Arc<dyn Connect>,
    /// `None` once the session has ended. Nothing starts any more then.
    accounts: RwLock<Option<BTreeMap<AccountId, Arc<Account>>>>,
    /// See [`Changing`].
    changing: tokio::sync::Mutex<()>,
    net: watch::Sender<NetContext>,
    settings: RwLock<Arc<Settings>>,
    teller: Mutex<Teller>,
    /// The interface is locked while the work goes on.
    shut: AtomicBool,
    /// Seconds that the clock is ahead. For tests.
    ahead: AtomicI64,
    /// Everything that waits, waits this many times shorter. 1, except in tests.
    hurry: u32,
    /// Deadlines have to be compared with the clock again.
    pub clock_moved: Notify,
    // What the parts of the engine remember, each for itself.
    pub about: accounts::Memory,
    pub actions: actions::Memory,
    pub arrivals: arrivals::Memory,
    pub calendar: calendar::Memory,
    pub filters: filters::Memory,
    pub keys: keys::Memory,
    pub lists: lists::Memory,
    pub mailboxes: mailboxes::Memory,
    pub outbox: outbox::Memory,
    pub reading: reading::Memory,
    pub rules: rules::Memory,
    pub search: search::Memory,
    pub setup: setup::Memory,
    pub timers: timers::Memory,
    pub writing: writing::Memory,
    me: Weak<Session>,
}

struct Teller {
    waiting: Changes,
    /// What the interface knows already. What was asked for earlier can come later.
    told: AsOf,
    scheduled: bool,
    last: Option<Instant>,
}

/// What a session is made of.
pub(crate) struct Parts {
    pub options: Arc<EngineOptions>,
    pub host: Arc<dyn Host>,
    pub paths: Arc<AllowedPaths>,
    pub bus: Arc<Bus>,
    pub store: Store,
    pub master: MasterKey,
    pub connect: Arc<dyn Connect>,
    pub settings: Settings,
    pub hurry: u32,
}

impl Session {
    /// Does not start anything yet; see [`Session::begin`].
    pub fn new(p: Parts) -> Result<Arc<Self>> {
        let (net, _) = network::open(&p.options, &p.settings, Vec::new())?;
        Ok(Arc::new_cyclic(|me| Self {
            options: p.options,
            host: p.host,
            paths: p.paths,
            bus: p.bus,
            store: p.store,
            master: p.master,
            tasks: Tasks::default(),
            connect: p.connect,
            accounts: RwLock::new(Some(BTreeMap::new())),
            changing: tokio::sync::Mutex::default(),
            net: watch::Sender::new(net),
            settings: RwLock::new(Arc::new(p.settings)),
            teller: Mutex::new(Teller {
                waiting: Changes::default(),
                told: AsOf::default(),
                scheduled: false,
                last: None,
            }),
            shut: AtomicBool::new(false),
            ahead: AtomicI64::new(0),
            hurry: p.hurry.max(1),
            clock_moved: Notify::new(),
            about: Default::default(),
            actions: Default::default(),
            arrivals: Default::default(),
            calendar: Default::default(),
            filters: Default::default(),
            keys: Default::default(),
            lists: Default::default(),
            mailboxes: Default::default(),
            outbox: Default::default(),
            reading: Default::default(),
            rules: Default::default(),
            search: Default::default(),
            setup: Default::default(),
            timers: Default::default(),
            writing: Default::default(),
            me: me.clone(),
        }))
    }

    /// Start working: connect all accounts, send what is due. An account that cannot be started says so in
    /// its status. Fails only if the data cannot be read, and is closed again then.
    pub async fn begin(self: &Arc<Self>) -> Result<()> {
        let ready = async {
            setup::tidy_up(self).await?;
            // Before the first connection: some servers are only believed because of them.
            self.net()
                .set_exceptions(setup::certificates::exceptions(self).await?);
            self.change_accounts().await.start_all().await
        };
        if let Err(e) = ready.await {
            // What has started would keep the data open, and so keep the next attempt from opening it.
            let _ = self.end().await;
            return Err(e);
        }
        self.tasks.spawn(outbox::run(self.clone()));
        self.tasks.spawn(calendar::run(self.clone()));
        self.tasks.spawn(timers::run(self.clone()));
        self.tasks.spawn(writing::run(self.clone()));
        Ok(())
    }

    /// Stop working and close the data. Everything that is stored stays.
    pub async fn end(&self) -> Result<()> {
        self.setup.give_up();
        let all = self
            .accounts
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .unwrap_or_default();
        let stopping: Vec<_> = all
            .into_values()
            .map(|a| tokio::spawn(async move { a.stop().await }))
            .collect();
        self.tasks.stop().await;
        for s in stopping {
            let _ = s.await;
        }
        keys::forget(self);
        // Somebody may have needed a new token after its account had stopped, for sending. If the one that
        // came with it was lost, the user would have to sign in again.
        let settled = async {
            tokio::join!(
                self.setup.tokens.retire_all(),
                self.setup.calendar_tokens.retire_all()
            )
        };
        if tokio::time::timeout(SETTLING, settled).await.is_err() {
            tracing::warn!("a sign-in was still being renewed at the end");
        }
        self.store.close().await
    }

    /// Do something to its end, even if whoever asked for it is gone before.
    ///
    /// The first step is taken right here. Of two orders that follow each other quickly the later one has to
    /// count, and tasks do not begin in the order in which they are made.
    pub async fn finish<T: Send + 'static>(
        &self,
        work: impl Future<Output = Result<T>> + Send + 'static,
    ) -> Result<T> {
        let mistake = || Error::internal("This did not work, because of a mistake in Postrider");
        let mut work = Box::pin(work);
        let first =
            poll_fn(|cx| Poll::Ready(catch_unwind(AssertUnwindSafe(|| work.as_mut().poll(cx)))));
        match first.await {
            Ok(Poll::Ready(result)) => return result,
            Ok(Poll::Pending) => {}
            Err(_) => return Err(mistake()),
        }
        let (tell, told) = oneshot::channel();
        self.tasks.finish(async move {
            let _ = tell.send(work.await);
        });
        // Nothing but a panic keeps it from telling.
        told.await.unwrap_or_else(|_| Err(mistake()))
    }

    // ── Time ──

    pub fn now(&self) -> Timestamp {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
        now.saturating_add(self.ahead.load(Ordering::Relaxed))
    }
    #[cfg(test)]
    pub fn pass_time(&self, seconds: i64) {
        self.ahead.fetch_add(seconds, Ordering::Relaxed);
        self.time_jumped();
    }
    /// How long to wait for something that takes `d`.
    pub fn pace(&self, d: Duration) -> Duration {
        d / self.hurry
    }
    pub fn hurry(&self) -> u32 {
        self.hurry
    }

    // ── Settings and network ──

    pub fn settings(&self) -> Arc<Settings> {
        self.settings
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
    /// They have been stored already. The network is not touched; see [`Session::reconnect`].
    pub fn set_settings(&self, new: Settings) {
        *self
            .settings
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Arc::new(new);
    }
    pub fn net(&self) -> NetContext {
        self.net.borrow().clone()
    }
    /// For whoever has to know that [`Session::net`] is another one now.
    pub fn net_changes(&self) -> watch::Receiver<NetContext> {
        self.net.subscribe()
    }
    /// After the proxy was changed: everything goes through the new one, and nothing stays connected
    /// through the old one. What is being sent is finished first.
    ///
    /// `Invalid` if the settings of the proxy make no sense. Then nothing is connected at all.
    pub async fn reconnect(self: &Arc<Self>) -> Result<()> {
        let me = self.clone();
        self.finish(async move { me.change_accounts().await.reconnect().await })
            .await
    }

    // ── What the program around it reports ──

    /// More time has passed than the timers know, or a deadline has changed. Whoever snoozes something or
    /// schedules a message says so here.
    pub fn time_jumped(&self) {
        self.clock_moved.notify_waiters();
    }
    /// Nobody looks at the moment, so memory is better used by others.
    pub fn trim(self: &Arc<Self>) {
        let me = self.clone();
        self.tasks.spawn(async move {
            crate::reading::forget(&me);
            let _ = me.store.trim().await;
        });
    }

    /// Nobody may read what is on the screen, but work goes on. Except for signing in: whoever comes back
    /// from the browser now need not be the one who went there.
    pub fn shut(&self, shut: bool) {
        self.shut.store(shut, Ordering::SeqCst);
        if shut {
            self.setup.end_sign_ins();
        }
    }
    pub fn is_shut(&self) -> bool {
        self.shut.load(Ordering::SeqCst)
    }

    // ── Accounts ──

    pub fn account(&self, id: AccountId) -> Result<Arc<Account>> {
        let all = self.accounts.read().unwrap_or_else(PoisonError::into_inner);
        let found = all.as_ref().and_then(|all| all.get(&id).cloned());
        found.ok_or_else(|| Error::not_found("This account no longer exists"))
    }
    pub fn accounts(&self) -> Vec<Arc<Account>> {
        let all = self.accounts.read().unwrap_or_else(PoisonError::into_inner);
        all.iter().flat_map(|all| all.values().cloned()).collect()
    }
    /// Begin to work for an account, with its current settings. One that runs already is replaced.
    #[cfg(test)]
    pub async fn start_account(self: &Arc<Self>, row: pr_types::api::Account) -> Result<()> {
        self.change_accounts().await.start(row, None).await
    }
    #[cfg(test)]
    pub async fn stop_account(self: &Arc<Self>, id: AccountId) {
        self.change_accounts().await.remove(id).await;
    }
    /// Connections with settings and passwords that are not stored.
    pub fn trial(self: &Arc<Self>, config: &AccountConfig, keys: &Keys) -> Result<Link> {
        self.connect.trial(self, config, keys)
    }
    /// See [`Connect::correct`].
    pub async fn correct(
        &self,
        net: &NetContext,
        email: &str,
        config: &AccountConfig,
        typed: pr_discover::Keys<'_>,
    ) -> Result<AccountConfig> {
        self.connect.correct(net, email, config, typed).await
    }
    pub async fn change_accounts(self: &Arc<Self>) -> Changing<'_> {
        Changing::new(self, self.changing.lock().await)
    }

    // ── The interface ──

    /// Tell the interface what a write has changed. The only way to do so.
    pub fn tell(&self, changes: Changes) {
        if changes.is_empty() {
            return;
        }
        let mut t = self.teller.lock().unwrap_or_else(PoisonError::into_inner);
        t.waiting.merge(changes);
        if t.scheduled {
            return;
        }
        let rest = t
            .last
            .map_or(Duration::ZERO, |l| TELL_EVERY.saturating_sub(l.elapsed()));
        if rest.is_zero() {
            self.tell_now(&mut t);
            return;
        }
        t.scheduled = true;
        let me = self.me.clone();
        self.tasks.finish(async move {
            tokio::time::sleep(rest).await;
            if let Some(s) = me.upgrade() {
                let mut t = s.teller.lock().unwrap_or_else(PoisonError::into_inner);
                t.scheduled = false;
                s.tell_now(&mut t);
            }
        });
    }
    fn tell_now(&self, t: &mut Teller) {
        t.last = Some(Instant::now());
        let news = std::mem::take(&mut t.waiting).newer_than(&mut t.told);
        for e in news.events() {
            self.bus.send(e);
        }
    }
    pub fn send(&self, event: AppEvent) {
        reading::heard(self, &event);
        self.bus.send(event);
    }
}
