//! Setting accounts up, with servers in memory. How the real ones behave is tried in `crates/engine/tests`.

mod adding;
mod internet;
mod interrupted;
mod proxies;
mod removing;
mod updating;

use super::*;
use crate::events::{Bus, Events};
use crate::host::fake::FakeHost;
use crate::paths::AllowedPaths;
use crate::session::Parts;
use crate::testing::server::{FakeServer, Style, mail};
use crate::testing::{INBOX, open_store, options};
use internet::{Internet, Trouble};
use pr_crypto::vault::MasterKey;
use pr_types::api::{AppEvent, Settings, SyncPhase};
use pr_types::*;
use secrecy::ExposeSecret;
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// Whatever takes longer than this will not happen any more, even on a computer that is busy.
const LIMIT: Duration = Duration::from_secs(20);

/// A session without accounts, and the internet around it.
struct Desk {
    session: Arc<Session>,
    events: Events,
    internet: Arc<Internet>,
    dir: TempDir,
}

impl Desk {
    /// With a provider at `example.org` where the password is `right` and the inbox has one message.
    async fn new() -> Self {
        let internet = Arc::new(Internet::default());
        let server = FakeServer::new(Style::Folders);
        server.deliver("INBOX", mail("friend@example.net", "Hello", "How are you?"));
        internet.add("imap.example.org", 993, "right", &server);
        internet.add("smtp.example.org", 465, "right", &server);
        let dir = tempfile::tempdir().unwrap();
        let (session, events) = open(&dir, &internet).await;
        session.begin().await.unwrap();
        Self {
            session,
            events,
            internet,
            dir,
        }
    }

    /// Quit and start again.
    async fn restart(&mut self) {
        self.session.end().await.unwrap();
        assert_eq!(self.internet.world().open, 0, "connections are left over");
        self.reopen().await;
    }
    /// Start again after a crash: nobody has said goodbye.
    async fn reopen(&mut self) {
        (self.session, self.events) = open(&self.dir, &self.internet).await;
        self.session.begin().await.unwrap();
    }

    async fn accounts(&self) -> Vec<Account> {
        self.session.store.accounts().await.unwrap()
    }
    async fn secret(&self, id: AccountId, name: &str) -> Option<String> {
        self.session
            .store
            .secret(Some(id), name)
            .await
            .unwrap()
            .map(|s| s.expose_secret().to_owned())
    }

    async fn until<F: Future<Output = bool>>(&self, what: &str, mut check: impl FnMut() -> F) {
        let start = Instant::now();
        while !check().await {
            assert!(start.elapsed() < LIMIT, "{what}: this has not happened");
            tokio::time::sleep(Duration::from_millis(3)).await;
        }
    }
    /// Until these are the subjects in the inbox of all accounts.
    async fn until_inbox(&self, expected: &[&str]) {
        self.until("the inbox", async || self.inbox().await == expected)
            .await;
    }
    async fn inbox(&self) -> Vec<String> {
        let all = self.session.store.list(INBOX, 0, 200).await.unwrap().items;
        let mut all: Vec<String> = all.into_iter().map(|t| t.subject).collect();
        all.sort();
        all
    }
    async fn until_idle(&self, id: AccountId) {
        self.until("idle", async || {
            self.session
                .account(id)
                .is_ok_and(|a| a.status().state == SyncPhase::Idle)
        })
        .await;
    }
    /// What has been sent to the interface until now.
    async fn said(&mut self) -> Vec<AppEvent> {
        let mut all = Vec::new();
        while let Ok(Some(e)) =
            tokio::time::timeout(Duration::from_millis(1), self.events.next()).await
        {
            all.push(e);
        }
        all
    }

    /// Nothing is left of an attempt.
    async fn assert_untouched(&self) {
        assert!(self.accounts().await.is_empty() && self.session.accounts().is_empty());
        assert_eq!(
            self.session
                .store
                .note(None, "account_before")
                .await
                .unwrap(),
            None
        );
        self.until("all connections are closed", async || {
            self.internet.world().open == 0
        })
        .await;
    }
}

async fn open(dir: &TempDir, internet: &Arc<Internet>) -> (Arc<Session>, Events) {
    let bus = Arc::new(Bus::default());
    let events = bus.subscribe();
    let store = open_store(dir.path()).await;
    let settings = store.settings().await.unwrap();
    let session = Session::new(Parts {
        options: Arc::new(options(dir.path())),
        host: Arc::new(FakeHost::default()),
        paths: Arc::new(AllowedPaths::default()),
        bus,
        store,
        master: MasterKey::from_bytes(&[7; 32]).unwrap(),
        connect: Arc::new(internet.clone()),
        settings,
        // The limits for a server must not end what is only slow because this computer is busy.
        hurry: 20,
    });
    (session.unwrap(), events)
}

fn server(host: &str, port: u16, user: &str) -> ServerConfig {
    ServerConfig {
        host: host.into(),
        port,
        tls: TlsMode::Implicit,
        username: user.into(),
        auth: AuthMethod::Auto,
    }
}

fn at_example_org(user: &str) -> AccountConfig {
    AccountConfig {
        incoming: Incoming::Imap {
            server: server("imap.example.org", 993, user),
        },
        outgoing: Outgoing::Smtp {
            server: server("smtp.example.org", 465, user),
        },
        sieve: None,
        sign_in: SignIn::Password,
    }
}

fn request(email: &str, password: &str) -> AddAccountReq {
    AddAccountReq {
        email: email.into(),
        name: String::new(),
        display_name: "Anna Example".into(),
        color: None,
        config: at_example_org(email),
        password: Some(Secret::from(password)),
        smtp_password: None,
        oauth_flow: None,
    }
}

fn change(id: AccountId) -> UpdateAccountReq {
    UpdateAccountReq {
        account_id: id,
        name: None,
        color: None,
        enabled: None,
        position: None,
        config: None,
        password: None,
        smtp_password: None,
        oauth_flow: None,
    }
}

/// Signed in as `anna@example.org`, with the inbox downloaded.
async fn desk_with_account() -> (Desk, Account) {
    let mut d = Desk::new().await;
    let account = add(&d.session, request("anna@example.org", "right"))
        .await
        .unwrap();
    d.until_inbox(&["Hello"]).await;
    d.until_idle(account.id).await;
    d.internet.forget_seen();
    d.said().await;
    (d, account)
}

fn with_smtp_at(config: &AccountConfig, server: ServerConfig) -> AccountConfig {
    AccountConfig {
        outgoing: Outgoing::Smtp { server },
        ..config.clone()
    }
}
