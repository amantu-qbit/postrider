//! Opening the data, locking it, and what concerns the program as a whole.
//!
//! The interface can be locked in two ways. Either only the interface is: the session goes on, and
//! every method refuses to answer. Or the session ends and the key is wiped from memory. Which one
//! is a setting ([`WhileLocked`]).

use crate::account::Connect;
use crate::events::Bus;
use crate::host::Host;
use crate::keyring::{Found, Keyring};
use crate::paths::AllowedPaths;
use crate::session::{Parts, Session};
use crate::{EngineOptions, Resource};
use clocks::{Clocks, Moment, Passed};
use pr_crypto::vault::{MasterKey, purpose};
use pr_store::{Store, StoreKeys};
use pr_types::api::*;
use pr_types::{Error, ErrorKind, Result, Secret};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError, RwLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio_util::sync::{CancellationToken, DropGuard};

mod clocks;
#[cfg(test)]
mod tests;

/// The database and everything else the store keeps are in here, so that nothing else in the data
/// folder can get in its way.
const STORE_DIR: &str = "store";
/// How often to look whether somebody is still there, and whether time has jumped.
const LOOK_EVERY: Duration = Duration::from_secs(10);

pub(crate) struct Inner {
    pub options: Arc<EngineOptions>,
    pub bus: Arc<Bus>,
    pub paths: Arc<AllowedPaths>,
    host: Arc<dyn Host>,
    keyring: Keyring,
    connect: Arc<dyn Connect>,
    hurry: u32,
    phase: RwLock<Phase>,
    /// Held while the phase changes, which can take a while. See [`Inner::change`].
    changing: Arc<tokio::sync::Mutex<()>>,
    /// When somebody has used the interface last.
    active_at: Mutex<Moment>,
    clocks: Mutex<Clocks>,
    /// Wakes the minder: it may be time to lock.
    look: Arc<Notify>,
    started: Instant,
    /// Ends the minder.
    _alive: DropGuard,
}

enum Phase {
    /// The data is not accessible, for this reason. Never `Open`.
    Closed(StoreState),
    Open(Arc<Session>),
}

impl Inner {
    pub async fn start(
        options: EngineOptions,
        host: Arc<dyn Host>,
        connect: Arc<dyn Connect>,
        hurry: u32,
    ) -> Result<Arc<Self>> {
        private_dir(&options.data_dir)?;
        let end = CancellationToken::new();
        let inner = Arc::new(Self {
            keyring: Keyring::new(&options.data_dir, host.clone()),
            options: Arc::new(options),
            bus: Arc::default(),
            paths: Arc::default(),
            host,
            connect,
            hurry: hurry.max(1),
            phase: RwLock::new(Phase::Closed(StoreState::Locked)),
            changing: Arc::default(),
            active_at: Mutex::new(clocks::now()),
            clocks: Mutex::new(Clocks::new(clocks::now())),
            look: Arc::default(),
            started: Instant::now(),
            _alive: end.clone().drop_guard(),
        });
        inner.forget_opened().await;
        if let Err(error) = inner.open_if_possible().await {
            // `app.bootstrap` tries again and says so.
            tracing::warn!(%error, "the data could not be opened");
        }
        let minder = mind(Arc::downgrade(&inner), inner.look.clone());
        tokio::spawn(async move { end.run_until_cancelled(minder).await });
        Ok(inner)
    }

    /// The open session, if the user may see what is in it.
    pub fn session(&self) -> Result<Arc<Session>> {
        match &*self.phase.read().unwrap_or_else(PoisonError::into_inner) {
            Phase::Open(s) if !s.is_shut() => Ok(s.clone()),
            _ => Err(Error::locked("Postrider is locked")),
        }
    }
    /// The same for the program itself, locked or not.
    fn open_session(&self) -> Option<Arc<Session>> {
        match &*self.phase.read().unwrap_or_else(PoisonError::into_inner) {
            Phase::Open(s) => Some(s.clone()),
            Phase::Closed(_) => None,
        }
    }
    fn set(&self, phase: Phase) {
        *self.phase.write().unwrap_or_else(PoisonError::into_inner) = phase;
    }
    fn state(&self) -> StoreState {
        match &*self.phase.read().unwrap_or_else(PoisonError::into_inner) {
            Phase::Open(s) if !s.is_shut() => StoreState::Open,
            Phase::Open(_) => StoreState::Locked,
            Phase::Closed(why) => *why,
        }
    }

    /// For the program around the engine.
    pub fn settings(&self) -> Settings {
        self.open_session()
            .map(|s| shown(&s.settings()))
            .unwrap_or_default()
    }

    // ── Opening and closing ──

    /// Open, close or erase the data. Once it has begun, it goes on to its end, even if whoever asked for it does
    /// not wait any longer: a session that is only half open or half closed would keep the next one from opening
    /// the data.
    async fn change<T: Send + 'static, F: Future<Output = Result<T>> + Send + 'static>(
        self: &Arc<Self>,
        work: impl FnOnce(Arc<Self>) -> F,
    ) -> Result<T> {
        let changing = self.changing.clone().lock_owned().await;
        let work = work(self.clone());
        let done = tokio::spawn(async move {
            let _changing = changing;
            work.await
        });
        let mistake = |_| {
            Err(Error::internal(
                "This did not work, because of a mistake in Postrider",
            ))
        };
        done.await.unwrap_or_else(mistake)
    }

    async fn open_if_possible(self: &Arc<Self>) -> Result<()> {
        self.change(|inner| async move { inner.open_without_asking().await })
            .await
    }

    /// Open the data if that does not need the user. With `changing` held.
    async fn open_without_asking(&self) -> Result<()> {
        if self.open_session().is_some() {
            return Ok(());
        }
        let has_data = Store::exists(&self.options.data_dir.join(STORE_DIR));
        match self.keyring.find(has_data).await? {
            Found::Needs(why) => {
                self.set(Phase::Closed(why));
                Ok(())
            }
            Found::Key(key) => self.open(key).await,
        }
    }

    /// With `changing` held.
    async fn open(&self, master: MasterKey) -> Result<()> {
        let keys = StoreKeys {
            db: *master.derive(purpose::DB).expose(),
            files: *master.derive(purpose::FILES).expose(),
            secrets: *master.derive(purpose::SECRETS).expose(),
        };
        let store = match Store::open(self.options.data_dir.join(STORE_DIR), keys).await {
            Err(e) if e.kind == ErrorKind::Crypto => {
                return self.cannot_open(StoreState::KeyMissing, &e);
            }
            other => other,
        };
        let begun = async {
            let store = store?;
            let session = Session::new(Parts {
                options: self.options.clone(),
                host: self.host.clone(),
                paths: self.paths.clone(),
                bus: self.bus.clone(),
                settings: crate::settings::load(&store).await?,
                store,
                master,
                connect: self.connect.clone(),
                hurry: self.hurry,
            })?;
            session.begin().await?;
            Ok(session)
        };
        match begun.await {
            Ok(session) => {
                self.somebody_is_here();
                self.set(Phase::Open(session));
                Ok(())
            }
            Err(e) if pr_store::is_damage(&e) => self.cannot_open(StoreState::Damaged, &e),
            // The disk is full, another process has the data, or a newer version wrote it. Nothing is wrong
            // with it, so nobody should be advised to start over.
            Err(e) => Err(e),
        }
    }
    fn cannot_open(&self, why: StoreState, error: &Error) -> Result<()> {
        tracing::warn!(%error, "the store cannot be opened");
        self.set(Phase::Closed(why));
        Ok(())
    }

    /// With `changing` held.
    async fn close(&self, why: StoreState) -> Result<()> {
        let Some(session) = self.open_session() else {
            self.set(Phase::Closed(why));
            return Ok(());
        };
        self.set(Phase::Closed(why));
        session.end().await
    }

    /// Before the program ends.
    pub async fn stop(self: &Arc<Self>) {
        let work = |inner: Arc<Self>| async move {
            let closed = inner.close(StoreState::Locked).await;
            inner.forget_opened().await;
            closed
        };
        if let Err(error) = self.change(work).await {
            tracing::warn!(%error, "the store was not closed properly");
        }
    }

    /// Delete the copies of attachments that other programs were given to open, but not what the user has
    /// changed in them.
    async fn forget_opened(&self) {
        let (dir, downloads) = (
            self.options.opened_dir.clone(),
            self.options.downloads_dir.clone(),
        );
        let done =
            tokio::task::spawn_blocking(move || crate::reading::clear_opened(&dir, &downloads));
        // On Windows a file that is open in another program stays until the next time.
        if !matches!(done.await, Ok(Ok(()))) {
            tracing::warn!("some opened attachments could not be deleted");
        }
    }

    // ── Methods ──

    pub async fn bootstrap(self: &Arc<Self>) -> Result<Bootstrap> {
        // If it is being opened, closed or erased at this moment, what comes of that counts.
        drop(self.changing.lock().await);
        let try_again = match self.state() {
            StoreState::Open => false,
            // Where a passphrase is set, this leads back to the question for it.
            StoreState::Damaged | StoreState::KeyMissing => true,
            // A keychain that was locked may be open by now, or another process has let go of the data.
            StoreState::Locked | StoreState::NeedsPassphrase => !self.keyring.passphrase_set(),
        };
        if try_again {
            self.open_if_possible().await?;
        }
        self.overview().await
    }

    /// The state as it is, also if it is a bad one. The user has to see that before anything is tried again.
    async fn overview(&self) -> Result<Bootstrap> {
        let mut out = Bootstrap {
            version: self.options.version.clone(),
            platform: self.options.platform,
            resource_base: self.options.resource_base.clone(),
            store: self.state(),
            passphrase_set: self.keyring.passphrase_set(),
            accounts: Vec::new(),
            mailboxes: Vec::new(),
            settings: Settings::default(),
            sync: Vec::new(),
            templates: Vec::new(),
            tabs: Vec::new(),
            outbox: Vec::new(),
        };
        let Ok(s) = self.session() else {
            return Ok(out);
        };
        out.settings = shown(&s.settings());
        out.sync = s.accounts().iter().map(|a| a.status()).collect();
        (
            out.accounts,
            out.mailboxes,
            out.templates,
            out.tabs,
            out.outbox,
        ) = tokio::try_join!(
            s.store.accounts(),
            s.store.mailboxes(),
            s.store.templates(),
            s.store.tabs(),
            crate::outbox::list(&s)
        )?;
        Ok(out)
    }

    pub async fn unlock(self: &Arc<Self>, req: UnlockReq) -> Result<Bootstrap> {
        self.change(|inner| async move { inner.unlock_now(req).await })
            .await?;
        self.overview().await
    }

    /// With `changing` held.
    async fn unlock_now(&self, req: UnlockReq) -> Result<()> {
        if self.state() == StoreState::Open {
            return Ok(());
        }
        // Slow on purpose, so guessing is, too.
        let key = self.keyring.unlock(req.passphrase.into_inner()).await?;
        // Before the door opens, or the minder closes it again.
        self.somebody_is_here();
        match self.open_session() {
            Some(s) => s.shut(false),
            None => self.open(key).await?,
        }
        self.keyring.forget_keychain().await;
        if self.state() == StoreState::Open {
            self.bus.send(AppEvent::Unlocked);
        }
        Ok(())
    }

    pub async fn lock(self: &Arc<Self>) -> Result<()> {
        if !self.keyring.passphrase_set() {
            return Err(Error::invalid("Set a passphrase first"));
        }
        self.change(|inner| async move { inner.lock_now().await })
            .await
    }

    /// With `changing` held, and only if there is a passphrase.
    async fn lock_now(&self) -> Result<()> {
        let Some(s) = self.open_session().filter(|s| !s.is_shut()) else {
            return Ok(());
        };
        // First of all, whatever follows.
        s.shut(true);
        crate::reading::forget(&s);
        self.bus.send(AppEvent::Locked);
        self.forget_opened().await;
        if s.settings().while_locked == WhileLocked::Disconnect {
            self.close(StoreState::Locked).await?;
        }
        Ok(())
    }

    pub async fn set_passphrase(self: &Arc<Self>, req: SetPassphraseReq) -> Result<()> {
        self.change(|inner| async move { inner.set_passphrase_now(req).await })
            .await
    }

    /// With `changing` held.
    async fn set_passphrase_now(&self, req: SetPassphraseReq) -> Result<()> {
        let new = req.new.map(Secret::into_inner);
        match (self.state(), self.open_session()) {
            (StoreState::Open, Some(s)) => {
                let key = MasterKey::from_bytes(s.master.expose())?;
                self.keyring
                    .change(key, req.current.map(Secret::into_inner), new)
                    .await?;
                Ok(())
            }
            (StoreState::NeedsPassphrase, _) => {
                let new = new.ok_or_else(|| Error::invalid("This system needs a passphrase"))?;
                let key = self.keyring.create_with_passphrase(new).await?;
                self.open(key).await?;
                self.bus.send(AppEvent::Unlocked);
                Ok(())
            }
            _ => Err(Error::locked("Postrider is locked")),
        }
    }

    /// Erase everything and start empty.
    pub async fn reset(self: &Arc<Self>) -> Result<Bootstrap> {
        let work = |inner: Arc<Self>| async move {
            inner.close(StoreState::Locked).await?;
            inner.forget_opened().await;
            // First the data: a key without data is harmless, data without a key looks like a loss.
            Store::erase(&inner.options.data_dir.join(STORE_DIR)).await?;
            inner.keyring.erase().await?;
            inner.open_without_asking().await
        };
        self.change(work).await?;
        self.overview().await
    }

    /// Before the program ends: send what is due, and say what remains.
    pub async fn prepare_quit(&self, req: PrepareQuitReq) -> Result<Vec<OutboxItem>> {
        // Also while locked: nothing in the answer is shown then, but it is still sent.
        let Some(s) = self.open_session() else {
            return Ok(Vec::new());
        };
        crate::writing::finish(&s).await;
        crate::outbox::finish(&s, Duration::from_secs(u64::from(req.wait_secs))).await
    }

    pub async fn open_url(&self, req: OpenUrlReq) -> Result<OpenUrlRes> {
        crate::links::open_url(&self.session()?, req).await
    }

    pub async fn diagnostics(&self) -> Result<Diagnostics> {
        crate::diagnostics::diagnostics(&self.session()?, self.started.elapsed()).await
    }

    pub async fn set_settings(&self, new: Settings) -> Result<Settings> {
        crate::settings::set(&self.session()?, new, self.keyring.passphrase_set()).await
    }

    /// A picture for the webview.
    pub async fn resource(&self, path: &str) -> Resource {
        match self.session() {
            Ok(s) => crate::reading::resource(&s, path).await,
            Err(_) => Resource {
                status: 403,
                content_type: "text/plain",
                body: Vec::new(),
            },
        }
    }

    // ── What the program around it reports ──

    pub fn active(&self) {
        if self.is_left() {
            // This is the first key after a night, and nobody has noticed yet that it was one.
            self.look.notify_one();
        } else {
            self.somebody_is_here();
        }
    }
    fn somebody_is_here(&self) {
        *self
            .active_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = clocks::now();
        if let Some(s) = self.open_session() {
            s.accounts().iter().for_each(|a| a.attended());
            s.calendar.attended();
        }
    }
    pub fn wake(&self) {
        self.look.notify_one();
        if let Some(s) = self.open_session() {
            // Nothing tells us that a connection from before the sleep is dead. A request on one waits a minute.
            s.net().forget_connections();
            s.accounts().iter().for_each(|a| a.wake());
            s.calendar.wake_all();
            s.time_jumped();
        }
    }
    pub fn trim(&self) {
        if let Some(s) = self.open_session() {
            s.trim();
        }
    }

    fn compare_clocks(&self) {
        let passed = self
            .clocks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .look(clocks::now(), LOOK_EVERY);
        match (passed, self.open_session()) {
            (Passed::Asleep, _) => self.wake(),
            (Passed::WithAJump, Some(s)) => {
                // What was put off until a certain time is due earlier or later than expected.
                s.time_jumped();
                // Certificates have a time of their own, and whoever puts the clock right waits for mail.
                for a in s.accounts() {
                    if a.status()
                        .error
                        .is_some_and(|e| e.kind == ErrorKind::Certificate)
                    {
                        a.sync_now();
                    }
                }
            }
            _ => {}
        }
    }

    /// It is open, nobody has been there for a while, and it can be locked.
    fn is_left(&self) -> bool {
        let Ok(s) = self.session() else { return false };
        let minutes = u64::from(s.settings().auto_lock_minutes);
        let (at, clock) = *self
            .active_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // The first does not count sleep everywhere, and the second says nothing if it was set back.
        let left = at.elapsed().max(clock.elapsed().unwrap_or_default());
        minutes > 0 && left >= Duration::from_secs(minutes * 60) && self.keyring.passphrase_set()
    }

    async fn lock_if_left(&self) {
        if !self.is_left() {
            return;
        }
        let _changing = self.changing.lock().await;
        // Somebody may have been faster: with the passphrase, or by removing it.
        if self.is_left()
            && let Err(error) = self.lock_now().await
        {
            tracing::warn!(%error, "could not lock");
        }
    }
}

/// The settings as the interface may see them, and the program around it.
pub(crate) fn shown(s: &Settings) -> Settings {
    let mut s = s.clone();
    if let Some(p) = &mut s.proxy {
        p.password = None;
    }
    s
}

/// Runs beside the session, because it may end it.
async fn mind(inner: Weak<Inner>, look: Arc<Notify>) {
    loop {
        tokio::select! {
            () = tokio::time::sleep(LOOK_EVERY) => {}
            () = look.notified() => {}
        }
        let Some(inner) = inner.upgrade() else { return };
        inner.compare_clocks();
        inner.lock_if_left().await;
    }
}

fn private_dir(dir: &Path) -> Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    let made = builder.create(dir);
    #[cfg(unix)]
    let made = made.and_then(|()| {
        // It may have been there before.
        std::fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))
    });
    made.map_err(|e| Error::storage(format!("The data folder cannot be used: {}", e.kind())))
}
