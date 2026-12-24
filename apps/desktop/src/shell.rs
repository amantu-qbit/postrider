//! The middle of the program: hears of everything, asks [`Flow`] what to do about it, and does it.

use crate::dirs::Dirs;
use crate::flow::{Effect, Flow, Input, World};
use crate::instance::{Instance, Request};
use crate::main_thread::on_main;
use crate::notify::{About, Note, Notifier, Reaction};
use crate::page::Page;
use crate::tray::{Tray, Wish};
use crate::unread::Unread;
use crate::window::Frame;
use crate::{autostart, badge, clipboard, commands, dialogs, memory, system, window};
use pr_engine::Engine;
use pr_types::api::{
    Action, ActionReq, Api as _, AppEvent, ComposeFrom, Empty, PrepareQuitReq, Settings, Target,
    Theme, View,
};
use pr_types::{AccountId, Error, ErrorKind, MailboxRole, Result, ThreadId};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;
use tauri::AppHandle;
use tokio::sync::{Notify, mpsc, watch};

/// Mail that is due gets so long to leave when the user quits, and less when the session ends.
const SENDING: u32 = 5;
const SENDING_IN_A_HURRY: u32 = 2;
/// So long the interface may store what was typed last after the screen has been locked.
const LEAVING: Duration = Duration::from_millis(1500);
/// Longer than anything the engine should need to put its data away.
const STOPPING: Duration = Duration::from_secs(10);

/// `None` while it starts.
pub type Started = watch::Receiver<Option<Result<Engine>>>;

pub struct Shell {
    app: AppHandle,
    dirs: Dirs,
    engine: Started,
    inputs: mpsc::UnboundedSender<Input>,
    page: Page,
    notifier: OnceLock<Notifier>,
    tray: OnceLock<Tray>,
    /// The interface knows its data, so events make sense to it.
    listening: AtomicBool,
    locked: AtomicBool,
    unread: Mutex<Unread>,
    recount: Notify,
    shown_unread: tokio::sync::Mutex<Option<u32>>,
    stopped: AtomicBool,
    /// Where the user has put a file the last time.
    saved_in: Mutex<Option<PathBuf>>,
    pub frame: Frame,
}

impl Shell {
    /// Start everything around the engine. Returns at once.
    pub fn start(
        app: &AppHandle,
        dirs: Dirs,
        engine: Started,
        instance: Instance,
        request: Request,
    ) -> Arc<Self> {
        let (inputs, waiting) = mpsc::unbounded_channel();
        let shell = Arc::new(Self {
            app: app.clone(),
            frame: Frame::new(&dirs),
            dirs,
            engine,
            inputs,
            page: Page::new(app.clone()),
            notifier: OnceLock::new(),
            tray: OnceLock::new(),
            listening: AtomicBool::new(false),
            locked: AtomicBool::new(false),
            unread: Mutex::default(),
            recount: Notify::new(),
            shown_unread: tokio::sync::Mutex::new(None),
            stopped: AtomicBool::new(false),
            saved_in: Mutex::default(),
        });
        let s = shell.clone();
        let _ = shell
            .notifier
            .set(Notifier::new(move |reaction| s.react(reaction)));
        tokio::spawn(shell.clone().run(waiting, instance));
        tokio::spawn(shell.clone().relay());
        tokio::spawn(shell.clone().show_tray(request.background));
        let s = shell.clone();
        tokio::spawn(system::watch(move |event| match event {
            system::Event::Awake => {
                tracing::debug!("the computer is awake");
                if let Some(Ok(engine)) = &*s.engine.borrow() {
                    engine.wake();
                }
            }
            system::Event::Away => {
                let s = s.clone();
                tokio::spawn(async move { s.lock_with_the_screen().await });
            }
            system::Event::End => s.send(Input::Quit { ask: false }),
        }));
        tokio::spawn(shell.clone().count());
        let s = shell.clone();
        tokio::spawn(async move { s.obey(request).await });
        shell
    }

    pub fn app(&self) -> &AppHandle {
        &self.app
    }

    pub fn dirs(&self) -> &Dirs {
        &self.dirs
    }

    /// Offered for the next file: the folder of the last one, and the downloads at first.
    pub fn folder(&self) -> PathBuf {
        let last = self
            .saved_in
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        last.filter(|folder| folder.is_dir())
            .unwrap_or_else(|| self.dirs.downloads.clone())
    }

    pub fn saved_in(&self, folder: Option<&Path>) {
        if let Some(folder) = folder {
            *self.saved_in.lock().unwrap_or_else(PoisonError::into_inner) = Some(folder.to_owned());
        }
    }

    pub fn page(&self) -> &Page {
        &self.page
    }

    pub fn send(&self, input: Input) {
        let _ = self.inputs.send(input);
    }

    /// Waits until it has started, which can take as long as the user needs to unlock the keychain.
    pub async fn engine(&self) -> Result<Engine> {
        let mut engine = self.engine.clone();
        let started = engine
            .wait_for(Option::is_some)
            .await
            .map_err(|_| Error::internal("The program is closing"))?;
        started
            .clone()
            .unwrap_or_else(|| Err(Error::internal("Not started")))
    }

    fn settings(&self) -> Option<Settings> {
        match &*self.engine.borrow() {
            Some(Ok(engine)) => Some(engine.settings()),
            _ => None,
        }
    }

    pub fn theme(&self) -> Theme {
        self.settings().map_or(Theme::System, |s| s.theme)
    }

    /// Announce to the engine what the user chose, before the interface can ask for it.
    pub async fn allow(&self, paths: impl IntoIterator<Item = PathBuf>) -> Result<Vec<String>> {
        let engine = self.engine().await?;
        let mut names = Vec::new();
        for path in paths {
            names.push(commands::as_text(&path)?);
            engine.allow_path(path);
        }
        Ok(names)
    }

    /// Files have been dropped onto the window. Where from, nobody knows.
    pub async fn dropped(&self, paths: Vec<PathBuf>, x: f64, y: f64) {
        #[derive(serde::Serialize)]
        struct Dropped {
            paths: Vec<String>,
            x: f64,
            y: f64,
        }
        let real = paths
            .into_iter()
            .filter(|p| commands::is_real(p))
            .filter(|p| commands::as_text(p).is_ok());
        match self.allow(real).await {
            Ok(paths) if !paths.is_empty() => {
                self.page.send("files-dropped", &Dropped { paths, x, y })
            }
            _ => {}
        }
    }

    /// On the icons outside of the window.
    pub async fn show_unread(&self, count: u32) {
        let mut shown = self.shown_unread.lock().await;
        if *shown == Some(count) {
            return;
        }
        // At the start there is nothing to take away.
        if shown.is_some() || count > 0 {
            badge::set(&self.app, count).await;
        }
        if let Some(tray) = self.tray.get() {
            tray.set_unread(count).await;
        }
        *shown = Some(count);
    }

    /// Another start of the program, or this one.
    pub async fn obey(&self, request: Request) {
        #[cfg(debug_assertions)]
        if let Some(event) = request.inject {
            match serde_json::from_value(event) {
                Ok(event) => self.on_event(event).await,
                Err(_) => tracing::warn!("this is no event"),
            }
            return;
        }
        let token = request.token;
        match request.mailto {
            Some(url) => self.send(Input::ShowFor {
                event: AppEvent::OpenComposer {
                    from: ComposeFrom::Mailto { url },
                },
                token,
            }),
            None if request.background => {}
            None => self.send(Input::Show { token }),
        }
    }

    /// Carries out one decision after the other. Ends with the program.
    async fn run(self: Arc<Self>, mut inputs: mpsc::UnboundedReceiver<Input>, instance: Instance) {
        let shell = self.clone();
        let (_lock, listening) = instance.listen(move |request| {
            let shell = shell.clone();
            async move { shell.obey(request).await }
        });
        let mut listening = Some(listening);
        let mut flow = Flow::new();
        while let Some(input) = inputs.recv().await {
            let effects = flow.handle(input, self.world().await);
            self.listening.store(flow.listening(), Ordering::Release);
            for effect in effects {
                if effect == Effect::Stop {
                    drop(listening.take());
                }
                self.carry_out(effect).await;
            }
        }
    }

    async fn world(&self) -> World {
        let visible = async {
            match self.tray.get() {
                Some(tray) => tray.is_visible().await,
                None => false,
            }
        };
        // Without a running engine there is nothing that could go on in the background.
        World {
            tray: visible.await,
            close_to_tray: self.settings().is_some_and(|s| s.close_to_tray),
        }
    }

    async fn carry_out(self: &Arc<Self>, effect: Effect) {
        match effect {
            Effect::Open { token } => {
                if let Err(e) = window::open(self, token).await {
                    tracing::error!(kind = ?e.kind, "there can be no window");
                    self.send(Input::Quit { ask: false });
                }
            }
            Effect::Raise { token } => window::raise(self, token).await,
            Effect::Drop => {
                window::drop(self).await;
                if let Some(Ok(engine)) = &*self.engine.borrow() {
                    engine.trim();
                }
                self.recount.notify_one();
                tokio::spawn(async {
                    // The engine and WebKit take a moment to let go.
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    memory::trim();
                });
            }
            Effect::Tell(event) => self.page.send("engine", &event),
            Effect::AskToSave => self.page.send("closing", &()),
            Effect::After(time, ticket) => {
                let shell = self.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(time).await;
                    shell.send(Input::Waited { ticket });
                });
            }
            Effect::Prepare { ticket, patient } => {
                let shell = self.clone();
                tokio::spawn(async move {
                    let unsent = shell.prepare_quit(patient).await;
                    shell.send(Input::Prepared { ticket, unsent });
                });
            }
            Effect::Ask(unsent) => {
                let shell = self.clone();
                tokio::spawn(async move {
                    // If nobody can be asked, nothing is lost: the messages stay in the outbox.
                    let quit = dialogs::ask_to_quit(&shell.app, unsent)
                        .await
                        .unwrap_or(true);
                    shell.send(Input::Answered { quit });
                });
            }
            Effect::Stop => self.stop().await,
        }
    }

    async fn prepare_quit(&self, patient: bool) -> Vec<pr_types::api::OutboxItem> {
        let Some(Ok(engine)) = self.engine.borrow().clone() else {
            return Vec::new();
        };
        let wait_secs = if patient { SENDING } else { SENDING_IN_A_HURRY };
        let limit = Duration::from_secs(u64::from(wait_secs) + 2);
        match tokio::time::timeout(limit, engine.app_prepare_quit(PrepareQuitReq { wait_secs }))
            .await
        {
            Ok(Ok(unsent)) => unsent,
            _ => Vec::new(),
        }
    }

    async fn stop(self: &Arc<Self>) {
        // First what can be seen.
        window::hide(self).await;
        if let Some(notifier) = self.notifier.get() {
            notifier.finish().await;
        }
        if let Some(tray) = self.tray.get() {
            tray.close().await;
        }
        let _ = on_main(&self.app, clipboard::keep).await;
        self.stop_engine().await;
        self.app.exit(0);
    }

    /// Puts the data away. Fine to call again.
    pub async fn stop_engine(&self) {
        let engine = self.engine.borrow().clone();
        if let Some(Ok(engine)) = engine
            && !self.stopped.swap(true, Ordering::AcqRel)
            && tokio::time::timeout(STOPPING, engine.stop()).await.is_err()
        {
            tracing::error!("the engine did not stop in time");
        }
    }

    async fn show_tray(self: Arc<Self>, background: bool) {
        let shell = self.clone();
        let tray = Tray::new(&self.app, move |wish| match wish {
            Wish::Open { token } => shell.send(Input::Show { token }),
            Wish::Write { token } => {
                let event = AppEvent::OpenComposer {
                    from: ComposeFrom::Blank { account_id: None },
                };
                shell.send(Input::ShowFor { event, token });
            }
            Wish::Quit => shell.send(Input::Quit { ask: true }),
            #[cfg(target_os = "linux")]
            Wish::Changed => shell.send(Input::Tray),
        });
        if let Some(tray) = tray.await {
            let _ = self.tray.set(tray);
        }
        if background {
            // Makes sure that somebody can see that the program is there.
            self.send(Input::Tray);
        }
    }

    /// Listens to the engine for as long as there is one.
    async fn relay(self: Arc<Self>) {
        let Ok(engine) = self.engine().await else {
            return;
        };
        let mut events = engine.events();
        self.on_open(&engine).await;
        if self.locked.load(Ordering::Acquire) && !self.frame.is_open() {
            self.notify(Note::locked_at_start());
        }
        while let Some(event) = events.next().await {
            if matches!(event, AppEvent::Unlocked) {
                self.on_open(&engine).await;
            }
            self.on_event(event).await;
        }
    }

    /// The data has become readable, or perhaps not.
    async fn on_open(&self, engine: &Engine) {
        // Not with `app.bootstrap`, which would ask the keychain once more.
        let locked = engine
            .mailboxes_list(Empty {})
            .await
            .is_err_and(|e| e.kind == ErrorKind::Locked);
        self.locked.store(locked, Ordering::Release);
        tracing::debug!(locked, "whether the mail can be read");
        if !locked {
            self.on_settings().await;
            self.recount.notify_one();
        }
    }

    async fn on_event(&self, event: AppEvent) {
        let listening = self.listening.load(Ordering::Acquire);
        match &event {
            AppEvent::Notify { .. } | AppEvent::Remind { .. } => {
                if let Some(note) = Note::from_event(&event, self.locked.load(Ordering::Acquire)) {
                    self.notify(note);
                }
            }
            AppEvent::Locked => {
                self.locked.store(true, Ordering::Release);
                tracing::debug!(locked = true, "whether the mail can be read");
                if let Some(notifier) = self.notifier.get() {
                    notifier.close_all();
                }
                self.show_unread(0).await;
            }
            AppEvent::SettingsChanged => self.on_settings().await,
            AppEvent::Counts { counts, .. } => {
                let total = {
                    let mut unread = self.unread.lock().unwrap_or_else(PoisonError::into_inner);
                    unread.update(counts);
                    unread.total()
                };
                if !listening {
                    self.show_unread(total).await;
                }
            }
            AppEvent::AccountsChanged | AppEvent::MailboxesChanged => self.recount.notify_one(),
            // These do not come from the engine but from here, and must arrive also if the window has to
            // be opened for them.
            AppEvent::OpenThread { .. }
            | AppEvent::OpenEvent { .. }
            | AppEvent::OpenComposer { .. }
            | AppEvent::FollowLink { .. } => {
                self.send(Input::ShowFor { event, token: None });
                return;
            }
            AppEvent::Focus => self.send(Input::Show { token: None }),
            _ => {}
        }
        if listening {
            self.page.send("engine", &event);
        }
    }

    async fn on_settings(&self) {
        let Some(settings) = self.settings() else {
            return;
        };
        self.speak(&settings.language).await;
        window::dress(self, settings.theme).await;
        let dirs = self.dirs.clone();
        let _ =
            tokio::task::spawn_blocking(move || autostart::set(&dirs, settings.launch_at_login))
                .await;
    }

    /// Outside of the interface, which knows by itself.
    async fn speak(&self, language: &str) {
        if !crate::language::choose(language) {
            return;
        }
        if let Some(tray) = self.tray.get() {
            tray.reword().await;
            if let Some(count) = *self.shown_unread.lock().await {
                tray.set_unread(count).await;
            }
        }
        #[cfg(target_os = "macos")]
        {
            let app = self.app.clone();
            let _ = on_main(&self.app, move || {
                if let Ok(menu) = crate::menu_bar::build(&app) {
                    let _ = app.set_menu(menu);
                }
            })
            .await;
        }
    }

    /// The desktop has switched between light and dark.
    pub async fn on_desktop_theme(&self) {
        window::dress(self, self.theme()).await;
    }

    /// The user has left. Whoever wants the mail to be locked after a while without them wants it now.
    async fn lock_with_the_screen(&self) {
        let Some(Ok(engine)) = self.engine.borrow().clone() else {
            return;
        };
        if engine.settings().auto_lock_minutes == 0 {
            return;
        }
        if self.listening.load(Ordering::Acquire) {
            // It locks by itself as soon as everything is stored, unless it hangs or something cannot be.
            self.page.send("leaving", &());
            let end = tokio::time::Instant::now() + LEAVING;
            while tokio::time::Instant::now() < end {
                if self.locked.load(Ordering::Acquire) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        // Of no effect if it is locked already, and refused without a passphrase.
        if let Err(e) = engine.app_lock(Empty {}).await {
            tracing::debug!(kind = ?e.kind, "not locked together with the screen");
        }
    }

    /// Counts unread mail while the interface is not there to do it.
    async fn count(self: Arc<Self>) {
        loop {
            self.recount.notified().await;
            // Changes come in groups.
            tokio::time::sleep(Duration::from_millis(300)).await;
            if self.listening.load(Ordering::Acquire) || self.locked.load(Ordering::Acquire) {
                continue;
            }
            let Some(Ok(engine)) = self.engine.borrow().clone() else {
                continue;
            };
            let Ok(all) = engine.app_bootstrap(Empty {}).await else {
                continue;
            };
            let is_on = |id| all.accounts.iter().any(|a| a.id == id && a.enabled);
            let unread = Unread::new(&all.mailboxes, is_on);
            let total = unread.total();
            *self.unread.lock().unwrap_or_else(PoisonError::into_inner) = unread;
            self.show_unread(total).await;
        }
    }

    fn notify(&self, note: Note) {
        if let Some(notifier) = self.notifier.get() {
            notifier.show(note);
        }
    }

    /// The user did something with a notification.
    fn react(self: &Arc<Self>, reaction: Reaction) {
        let (account, thread, action) = match reaction {
            Reaction::Open {
                about: Some(about),
                token,
            } => {
                let event = match about {
                    About::Thread(thread_id) => AppEvent::OpenThread { thread_id },
                    About::Event(event) => AppEvent::OpenEvent { event },
                };
                return self.send(Input::ShowFor { event, token });
            }
            Reaction::Open { about: None, token } => return self.send(Input::Show { token }),
            Reaction::Archive { account, thread } => (account, thread, Action::Archive),
            Reaction::MarkRead { account, thread } => (account, thread, Action::MarkRead),
        };
        let shell = self.clone();
        tokio::spawn(async move { shell.apply(account, thread, action).await });
    }

    async fn apply(&self, account: AccountId, thread: ThreadId, action: Action) {
        let view = View::Role {
            role: MailboxRole::Inbox,
            account_id: Some(account),
            category: None,
        };
        let request = ActionReq {
            target: Target::Threads {
                ids: vec![thread],
                view: Some(view),
            },
            action,
        };
        let Some(Ok(engine)) = self.engine.borrow().clone() else {
            return;
        };
        if let Err(e) = engine.actions_apply(request).await {
            tracing::warn!(kind = ?e.kind, "what was chosen in a notification could not be done");
        }
    }
}
