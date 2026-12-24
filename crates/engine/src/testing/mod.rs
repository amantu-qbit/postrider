//! What tests of the engine need.

/// Runs GnuPG and OpenSSL.
#[path = "../../../crypto/tests/common/mod.rs"]
pub mod programs;
pub mod server;

use crate::EngineOptions;
use crate::account::{Account, Connect, Link};
use crate::events::{Bus, Events};
use crate::filters::FilterServer;
use crate::host::fake::FakeHost;
use crate::paths::AllowedPaths;
use crate::session::{Parts, Session};
use pr_crypto::vault::MasterKey;
use pr_store::{MailboxSettings, NewAccount, Store, StoreKeys};
use pr_types::api::{self, Action, AppEvent, Settings, Target, View};
use pr_types::*;
use server::FakeServer;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tempfile::TempDir;

/// How often to look whether something has happened.
const LOOK_EVERY: Duration = Duration::from_millis(5);
/// What has not been there at any of so many looks will not happen any more.
const LOOKS: u32 = 2000;

/// Everything that waits, waits this many times shorter: the 15 s until the next attempt are 75 ms.
const HURRY: u32 = 200;

/// The inbox of all accounts.
pub const INBOX: View = View::Role {
    role: MailboxRole::Inbox,
    account_id: None,
    category: None,
};

/// Finds the server that stands for an address.
#[derive(Default)]
pub struct Switchboard(
    Mutex<HashMap<String, FakeServer>>,
    Mutex<HashMap<String, Arc<dyn FilterServer>>>,
);

impl Connect for Switchboard {
    fn link(&self, _: &Arc<Session>, account: &api::Account) -> Result<Link> {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let server = Arc::new(
            all.get(&account.email)
                .cloned()
                .ok_or_else(|| Error::invalid("no such server"))?,
        );
        let filters = self
            .1
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&account.email)
            .cloned();
        Ok(Link {
            provider: server.clone(),
            submitter: server,
            filters,
        })
    }
}

/// An open session without an interface, one account, and the server behind it.
pub struct Bench {
    pub server: FakeServer,
    pub session: Arc<Session>,
    pub id: AccountId,
    pub events: Events,
    pub settings: Settings,
    /// Mailboxes (`remote_id`) that cannot be the same on both sides, because the server does not let
    /// anybody read them.
    pub unreadable: Vec<String>,
    switchboard: Arc<Switchboard>,
    dir: TempDir,
}

impl Bench {
    /// With what is on the server already. Returns when the inbox is here.
    pub async fn new(server: FakeServer) -> Self {
        let mut b = Self::idle(server).await;
        b.session.begin().await.unwrap();
        b.settled().await;
        b
    }

    /// The account exists, but nothing has begun.
    pub async fn idle(server: FakeServer) -> Self {
        Self::with(server, |server| Incoming::Imap { server }).await
    }

    /// An account that fetches its mail from a drop box and deletes it there after this many days.
    pub async fn drop_box(server: FakeServer, keep_days: Option<u32>) -> Self {
        Self::with(server, |server| Incoming::Pop3 { server, keep_days }).await
    }

    async fn with(server: FakeServer, incoming: impl FnOnce(ServerConfig) -> Incoming) -> Self {
        let dir = folder();
        let switchboard = Arc::new(Switchboard::default());
        let (session, events) = open(dir.path(), &switchboard, &Settings::default()).await;
        let id = add(&session, &switchboard, "me@example.com", &server, incoming).await;
        let (settings, unreadable) = (Settings::default(), Vec::new());
        Self {
            server,
            session,
            id,
            events,
            settings,
            unreadable,
            switchboard,
            dir,
        }
    }

    /// Another account in the same session.
    pub async fn add_account(&self, email: &str, server: &FakeServer) -> AccountId {
        add_account(&self.session, &self.switchboard, email, server).await
    }

    /// From the next start on, this account has a server that applies filters.
    pub async fn with_filters(&self, id: AccountId, server: Arc<dyn FilterServer>) {
        let account = self.session.store.account(id).await.unwrap();
        self.switchboard
            .1
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(account.email, server);
        let mut config = account.config;
        if let Incoming::Imap { server } | Incoming::Pop3 { server, .. } = &config.incoming {
            config.sieve = Some(ServerConfig {
                port: 4190,
                ..server.clone()
            });
        }
        let new = pr_store::AccountSettings {
            config: Some(config),
            ..Default::default()
        };
        self.session.store.update_account(id, new).await.unwrap();
    }

    /// Quit and start again.
    pub async fn restart(&mut self) {
        self.restart_after(0).await;
    }
    /// The same after so many days.
    pub async fn restart_after(&mut self, days: i64) {
        self.session.end().await.unwrap();
        (self.session, self.events) =
            open(self.dir.path(), &self.switchboard, &self.settings).await;
        self.session.store.advance_clock(days * 24 * 3600);
        self.session.pass_time(days * 24 * 3600);
        self.session.begin().await.unwrap();
    }

    pub fn account(&self) -> Arc<Account> {
        self.session.account(self.id).unwrap()
    }

    // ── What the user does ──

    pub async fn act(&self, target: Target, action: Action) -> Option<ActionId> {
        let done = self.session.store.act(target, action).await.unwrap();
        self.session.tell(done.changes);
        for a in self.session.accounts() {
            a.operations_queued();
        }
        done.undo
    }
    pub async fn undo(&self, id: ActionId) {
        self.session
            .tell(self.session.store.undo(id).await.unwrap());
        self.account().operations_queued();
    }
    /// They do not want to have this mailbox (`remote_id`) on this device any more.
    pub async fn stop_keeping(&self, remote_id: &str) -> MailboxId {
        let all = self.session.store.stored_mailboxes(self.id).await.unwrap();
        let id = all
            .iter()
            .find(|m| m.remote.remote_id == remote_id)
            .unwrap()
            .id;
        let off = MailboxSettings {
            synced: Some(false),
            ..MailboxSettings::default()
        };
        self.session
            .store
            .set_mailbox_settings(id, off)
            .await
            .unwrap();
        self.account().selection_changed();
        id
    }
    /// The conversation with this subject.
    pub async fn thread(&self, subject: &str) -> Target {
        let id = self
            .row(subject)
            .await
            .unwrap_or_else(|| panic!("no conversation {subject:?}"))
            .id;
        Target::Threads {
            ids: vec![id],
            view: Some(INBOX),
        }
    }

    // ── What the user sees ──

    pub async fn list(&self, view: View) -> Vec<api::ThreadRow> {
        self.session.store.list(view, 0, 200).await.unwrap().items
    }
    /// Subjects, newest first.
    pub async fn subjects(&self, view: View) -> Vec<String> {
        self.list(view)
            .await
            .into_iter()
            .map(|t| t.subject)
            .collect()
    }
    pub async fn inbox(&self) -> Vec<String> {
        self.subjects(INBOX).await
    }
    pub fn role(&self, role: MailboxRole) -> View {
        View::Role {
            role,
            account_id: Some(self.id),
            category: None,
        }
    }
    pub async fn row(&self, subject: &str) -> Option<api::ThreadRow> {
        let all = View::All {
            account_id: Some(self.id),
        };
        let mut views = vec![
            all,
            self.role(MailboxRole::Trash),
            self.role(MailboxRole::Junk),
        ];
        // Mail of mailboxes that are not kept here is in no list of everything.
        let boxes = self.session.store.stored_mailboxes(self.id).await.unwrap();
        views.extend(
            boxes
                .iter()
                .filter(|b| !b.synced)
                .map(|b| View::Mailbox { mailbox_id: b.id }),
        );
        for view in views {
            if let Some(t) = self
                .list(view)
                .await
                .into_iter()
                .find(|t| t.subject == subject)
            {
                return Some(t);
            }
        }
        None
    }

    // ── Waiting ──

    /// Until this is so.
    pub async fn until<F: Future<Output = bool>>(&self, what: &str, mut check: impl FnMut() -> F) {
        let happens = async {
            while !check().await {
                tokio::time::sleep(LOOK_EVERY).await;
            }
        };
        tokio::select! {
            () = happens => {}
            () = patience() => panic!("{what}: this has not happened. {}", self.state().await),
        }
    }

    /// Until device and server agree and the account has nothing left to do.
    pub async fn settled(&mut self) {
        let mut why = None;
        let happens = async {
            loop {
                why = self.differs().await;
                if why.is_none() {
                    break;
                }
                tokio::time::sleep(LOOK_EVERY * 2).await;
            }
        };
        tokio::select! {
            () = happens => {}
            () = patience() => panic!("{}\n{}", why.unwrap_or_default(), self.state().await),
        }
        while let Ok(Some(_)) = tokio::time::timeout(Duration::ZERO, self.events.next()).await {}
        assert_eq!(self.server.broken_promise(), None);
        if std::env::var_os("JOURNAL").is_some() {
            println!("What the server has seen:\n{}", self.server.journal());
        }
    }

    /// The first difference between what the server has and what the user sees.
    async fn differs(&self) -> Option<String> {
        if self
            .session
            .store
            .queued_operations(Some(self.id))
            .await
            .unwrap()
            > 0
        {
            return Some("operations wait".into());
        }
        let state = self.account().status().state;
        if state != api::SyncPhase::Idle {
            return Some(format!("it is {state:?}"));
        }
        let boxes = self.session.store.stored_mailboxes(self.id).await.unwrap();
        // Servers do not list the labels that are nothing but marks on messages.
        let is_mark = |id: &String| id.starts_with("kw:");
        let mut here: Vec<_> = boxes
            .iter()
            .map(|m| m.remote.remote_id.clone())
            .filter(|id| !is_mark(id))
            .collect();
        here.sort();
        if here != self.server.mailboxes() {
            return Some(format!(
                "mailboxes: here {here:?}, there {:?}",
                self.server.mailboxes()
            ));
        }
        for b in boxes
            .iter()
            .filter(|b| !self.unreadable.contains(&b.remote.remote_id))
        {
            let name = &b.remote.remote_id;
            let mut there: Vec<_> = self
                .server
                .messages(name)
                .into_iter()
                .map(|m| {
                    (
                        m.message_id.unwrap_or_default(),
                        m.flags & (Flags::SEEN | Flags::FLAGGED),
                    )
                })
                .collect();
            let mut here = Vec::new();
            let mut after = MessageId(0);
            loop {
                let ids = self
                    .session
                    .store
                    .messages_after(None, Some(b.id), after, 500)
                    .await
                    .unwrap();
                let Some(last) = ids.last() else { break };
                after = *last;
                for id in ids {
                    // It can have become part of another one since the list was read.
                    let Ok(m) = self.session.store.message(id).await else {
                        return Some(format!("{name}: message {id} has just disappeared"));
                    };
                    here.push((
                        m.headers.message_id.unwrap_or_default(),
                        m.flags & (Flags::SEEN | Flags::FLAGGED),
                    ));
                }
            }
            let key = |a: &(String, Flags)| (a.0.clone(), a.1.bits());
            here.sort_by_key(key);
            there.sort_by_key(key);
            if here != there {
                let only = |a: &[(String, Flags)], b: &[(String, Flags)]| {
                    a.iter()
                        .filter(|m| !b.contains(m))
                        .cloned()
                        .collect::<Vec<_>>()
                };
                let (extra, missing) = (only(&here, &there), only(&there, &here));
                return Some(format!(
                    "{name}: {} here, {} there; only here {extra:?}, only there {missing:?}",
                    here.len(),
                    there.len()
                ));
            }
        }
        None
    }

    async fn state(&self) -> String {
        let scopes = self.session.store.scopes(self.id).await.unwrap();
        let scope = |s: &pr_store::ScopeStatus| {
            let state = s
                .state
                .as_ref()
                .map(|s| String::from_utf8_lossy(&s.0).into_owned())
                .unwrap_or_default();
            format!("  {} complete: {}, {state}", s.scope, s.complete)
        };
        let scopes = scopes.iter().map(scope).collect::<Vec<_>>().join("\n");
        let queue = self.queue().await;
        let next = self.session.store.next_operation(self.id).await;
        let (status, journal) = (
            self.session.account(self.id).map(|a| a.status()),
            self.server.journal(),
        );
        format!("{status:?}\n{scopes}\n  {queue}\n{next:?}\nWhat the server has seen:\n{journal}")
    }

    #[cfg(debug_assertions)]
    async fn queue(&self) -> String {
        self.session
            .store
            .explain(self.id)
            .await
            .map_or_else(|e| format!("{e:?}"), |q| q.join("\n  "))
    }
    /// It names mail, so the store of a finished program does not tell.
    #[cfg(not(debug_assertions))]
    async fn queue(&self) -> String {
        "a debug build says what is queued".into()
    }

    /// The next event that is meant.
    pub async fn event<T>(&mut self, what: &str, mut is: impl FnMut(&AppEvent) -> Option<T>) -> T {
        let found = async {
            loop {
                let e = self.events.next().await.expect("the engine is gone");
                if let Some(t) = is(&e) {
                    return t;
                }
            }
        };
        in_time(what, found).await
    }
}

/// Returns when it makes no sense to wait any longer. That is after some 12 s, or later on a computer that is
/// busy, where everything takes longer.
///
/// An hour of the engine is 18 s, so what it does only once in an hour does not happen in time.
async fn patience() {
    for _ in 0..LOOKS {
        tokio::time::sleep(LOOK_EVERY).await;
    }
}

/// For what must not take for ever.
pub async fn in_time<T>(what: &str, happens: impl Future<Output = T>) -> T {
    tokio::select! {
        t = happens => t,
        () = patience() => panic!("{what}: this has not happened"),
    }
}

/// For what depends on how long something takes. On a computer that is busy that can be anything, but not
/// each time.
pub async fn one_of_several<T: std::fmt::Debug>(
    mut attempt: impl AsyncFnMut() -> T,
    is_fine: impl Fn(&T) -> bool,
) -> T {
    let mut seen = Vec::new();
    while seen.len() < 6 {
        let result = attempt().await;
        if is_fine(&result) {
            return result;
        }
        seen.push(result);
    }
    panic!("none of these is fine: {seen:?}");
}

/// So many minutes after the same moment last month: long enough ago for what a drop box may forget, and not too
/// long ago for texts to be kept on this device, whatever day it is.
pub fn last_month(minutes: impl Into<i64>) -> Timestamp {
    static THEN: std::sync::OnceLock<Timestamp> = std::sync::OnceLock::new();
    THEN.get_or_init(|| server::now() - 30 * 24 * 3600) + minutes.into() * 60
}

/// For the data of a test. In memory where there is such a place, because the disk of a busy computer can
/// take seconds to confirm a write.
pub fn folder() -> TempDir {
    let name = "postrider-test-";
    let place = |dir: &Path| tempfile::Builder::new().prefix(name).tempdir_in(dir);
    place(Path::new("/dev/shm"))
        .or_else(|_| place(&std::env::temp_dir()))
        .unwrap()
}

async fn open(
    dir: &Path,
    switchboard: &Arc<Switchboard>,
    settings: &Settings,
) -> (Arc<Session>, Events) {
    let bus = Arc::new(Bus::default());
    let events = bus.subscribe();
    let store = open_store(dir).await;
    let session = Session::new(Parts {
        options: Arc::new(options(dir)),
        host: Arc::new(FakeHost::default()),
        paths: Arc::new(AllowedPaths::default()),
        bus,
        store,
        master: MasterKey::from_bytes(&[7; 32]).unwrap(),
        connect: switchboard.clone(),
        settings: settings.clone(),
        hurry: HURRY,
    });
    (session.unwrap(), events)
}

/// The store of a test. Once it was closed it can be opened again.
pub async fn open_store(dir: &Path) -> Store {
    // SQLCipher, the way `libsqlite3-sys` builds it, refuses a second thread while another one is opening the
    // first database of the process.
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let mut tries = 0;
    loop {
        let keys = StoreKeys {
            db: [1; 32],
            files: [2; 32],
            secrets: [3; 32],
        };
        let one = ONE.lock().await;
        // Not in the temporary folder itself, whose permissions are not ours.
        let opened = Store::open(dir.join("store"), keys).await;
        drop(one);
        match opened {
            // A program that another test starts at this moment shares the lock of the store that has just been
            // closed, until it runs.
            Err(e) if e.kind == pr_types::ErrorKind::Conflict && tries < 100 => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            store => return store.unwrap(),
        }
    }
}

pub fn options(dir: &Path) -> EngineOptions {
    EngineOptions {
        data_dir: dir.join("data"),
        opened_dir: dir.join("opened"),
        downloads_dir: dir.join("downloads"),
        resource_base: "pr-resource://localhost".into(),
        platform: api::Platform::Linux,
        version: "0.0.0-test".into(),
        oauth_clients: Vec::new(),
        extra_roots: Vec::new(),
    }
}

/// It starts at once.
pub async fn add_account(
    session: &Arc<Session>,
    switchboard: &Switchboard,
    email: &str,
    server: &FakeServer,
) -> AccountId {
    let id = add(session, switchboard, email, server, |server| {
        Incoming::Imap { server }
    })
    .await;
    session
        .start_account(session.store.account(id).await.unwrap())
        .await
        .unwrap();
    id
}

async fn add(
    session: &Arc<Session>,
    switchboard: &Switchboard,
    email: &str,
    server: &FakeServer,
    incoming: impl FnOnce(ServerConfig) -> Incoming,
) -> AccountId {
    server.gets_client();
    switchboard
        .0
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(email.into(), server.clone());
    let server = ServerConfig {
        host: "mail.example.com".into(),
        port: 993,
        tls: TlsMode::Implicit,
        username: email.into(),
        auth: AuthMethod::Auto,
    };
    let config = AccountConfig {
        incoming: incoming(server.clone()),
        outgoing: Outgoing::Smtp { server },
        sieve: None,
        sign_in: SignIn::Password,
    };
    let caps = ProviderCaps::default();
    let new = NewAccount {
        email: email.into(),
        name: String::new(),
        display_name: "Me".into(),
        config,
        caps,
    };
    session.store.add_account(new).await.unwrap().id
}
