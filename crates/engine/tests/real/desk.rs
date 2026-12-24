//! What a user has in front of them: the program, its events, and a browser.

use async_trait::async_trait;
use pr_engine::{Engine, EngineOptions, Events, Host};
use pr_net::{Conn, NetContext, NetOptions};
use pr_testbed::{Server, Testbed, User};
use pr_types::api::*;
use pr_types::*;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use zeroize::Zeroizing;

/// Whatever takes longer than this will not happen any more, even on a computer that is busy.
pub const LIMIT: Duration = Duration::from_secs(60);

pub fn testbed() -> Option<Testbed> {
    let found = Testbed::get();
    if found.is_none() {
        eprintln!("the testbed is not running, so nothing is tested");
    }
    found
}

/// The program around the engine: a keychain, and a browser whose user agrees to everything.
pub struct Desktop {
    key: Mutex<Option<Vec<u8>>>,
    net: NetContext,
    pub opened: Mutex<Vec<String>>,
    pub mood: Mutex<Mood>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mood {
    Agrees,
    /// Signs in as somebody else.
    IsSomebodyElse(String),
    Refuses,
    /// Looks at the page and does nothing.
    Waits,
    HasNoBrowser,
}

#[async_trait]
impl Host for Desktop {
    async fn read_key(&self) -> Result<Option<Zeroizing<Vec<u8>>>> {
        Ok(self.key.lock().unwrap().clone().map(Zeroizing::new))
    }
    async fn write_key(&self, key: &[u8]) -> Result<()> {
        *self.key.lock().unwrap() = Some(key.to_vec());
        Ok(())
    }
    async fn delete_key(&self) -> Result<()> {
        *self.key.lock().unwrap() = None;
        Ok(())
    }
    async fn open_url(&self, url: &str) -> Result<()> {
        self.opened.lock().unwrap().push(url.to_owned());
        let mood = self.mood.lock().unwrap().clone();
        let (net, url) = (self.net.clone(), url.to_owned());
        match mood {
            Mood::HasNoBrowser => return Err(Error::unsupported("There is no browser")),
            Mood::Waits => {}
            _ => drop(tokio::spawn(async move { visit(&net, &url, &mood).await })),
        }
        Ok(())
    }
    async fn open_file(&self, _: &Path) -> Result<()> {
        Ok(())
    }
}

/// Open the page of the provider, and then the one it leads back to.
pub async fn visit(net: &NetContext, page: &str, mood: &Mood) {
    let mut page = url::Url::parse(page).unwrap();
    if let Mood::IsSomebodyElse(who) = mood {
        let rest: Vec<_> = page
            .query_pairs()
            .into_owned()
            .filter(|(k, _)| k != "login_hint")
            .collect();
        page.query_pairs_mut()
            .clear()
            .extend_pairs(rest)
            .append_pair("login_hint", who);
    }
    let state = page
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .unwrap();
    let back = page
        .query_pairs()
        .find(|(k, _)| k == "redirect_uri")
        .map(|(_, v)| v.into_owned())
        .unwrap();
    let back = if *mood == Mood::Refuses {
        // Who says so is named as well (RFC 9207).
        let iss = page.origin().ascii_serialization();
        let answer = [("error", "access_denied"), ("state", &state), ("iss", &iss)];
        url::Url::parse_with_params(&back, answer).unwrap().into()
    } else {
        let (host, port) = (page.host_str().unwrap(), page.port().unwrap());
        let mut conn = net.connect(host, port, TlsMode::Implicit).await.unwrap();
        let path = &page[url::Position::BeforePath..];
        let request =
            format!("GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
        conn.send(request.as_bytes()).await.unwrap();
        location(&mut conn).await
    };
    let back = url::Url::parse(&back).unwrap();
    let port = back.port().unwrap();
    // Nobody listens there any more if the user has given up.
    let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)).await else {
        return;
    };
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}:{port}\r\nAccept: text/html\r\n\r\n",
        &back[url::Position::BeforePath..],
        back.host_str().unwrap()
    );
    let _ = stream.write_all(request.as_bytes()).await;
    let _ = stream.read_to_end(&mut Vec::new()).await;
}

async fn location(conn: &mut Conn) -> String {
    let mut seen = Vec::new();
    loop {
        let line = conn
            .read_line(100_000)
            .await
            .unwrap_or_else(|e| panic!("{e:?} after {seen:?}"));
        let line = String::from_utf8_lossy(&line).into_owned();
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("location")
        {
            return value.trim().to_owned();
        }
        assert!(!line.is_empty(), "the page does not lead back: {seen:?}");
        seen.push(line);
    }
}

pub struct Desk {
    pub engine: Engine,
    pub events: Events,
    pub desktop: Arc<Desktop>,
    options: EngineOptions,
    _dir: TempDir,
}

impl Desk {
    pub async fn new(tb: &Testbed) -> Self {
        Self::trusting(std::fs::read(tb.ca_file()).unwrap(), Vec::new()).await
    }

    /// With certificate authorities and client ids of your choice.
    pub async fn trusting(roots: Vec<u8>, oauth_clients: Vec<OAuthClient>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let extra_roots = pr_net::roots_from_pem(&roots).unwrap();
        let desktop = Arc::new(Desktop {
            key: Mutex::default(),
            net: NetContext::new(NetOptions {
                extra_roots,
                ..NetOptions::default()
            })
            .unwrap(),
            opened: Mutex::default(),
            mood: Mutex::new(Mood::Agrees),
        });
        let options = EngineOptions {
            data_dir: dir.path().join("data"),
            opened_dir: dir.path().join("opened"),
            downloads_dir: dir.path().join("downloads"),
            resource_base: "pr-resource://localhost".into(),
            platform: Platform::Linux,
            version: "0.0.0-test".into(),
            oauth_clients,
            extra_roots: roots,
        };
        let engine = Engine::start(options.clone(), desktop.clone())
            .await
            .unwrap();
        let events = engine.events();
        Self {
            engine,
            events,
            desktop,
            options,
            _dir: dir,
        }
    }

    /// Quit and start again.
    pub async fn restart(&mut self) {
        self.engine.stop().await;
        self.engine = Engine::start(self.options.clone(), self.desktop.clone())
            .await
            .unwrap();
        self.events = self.engine.events();
    }

    pub async fn add(&self, user: &User, config: AccountConfig) -> ApiResult<Account> {
        self.engine.accounts_add(request(user, config)).await
    }
    pub async fn update(&self, req: UpdateAccountReq) -> ApiResult<Account> {
        self.engine.accounts_update(req).await
    }
    pub async fn remove(&self, id: AccountId) {
        self.engine
            .accounts_remove(AccountRef { account_id: id })
            .await
            .unwrap();
    }

    pub async fn state(&self) -> Bootstrap {
        self.engine.app_bootstrap(Empty {}).await.unwrap()
    }
    pub async fn accounts(&self) -> Vec<Account> {
        self.state().await.accounts
    }
    pub async fn status(&self, id: AccountId) -> Option<SyncStatus> {
        self.state()
            .await
            .sync
            .into_iter()
            .find(|s| s.account_id == id)
    }
    /// Messages in the inbox of an account, as far as they are here.
    pub async fn inbox(&self, id: AccountId) -> u32 {
        let is_inbox = |m: &&Mailbox| m.account_id == id && m.role == Some(MailboxRole::Inbox);
        self.state()
            .await
            .mailboxes
            .iter()
            .find(is_inbox)
            .map_or(0, |m| m.total)
    }

    pub async fn until<F: Future<Output = bool>>(&self, what: &str, mut check: impl FnMut() -> F) {
        let start = Instant::now();
        while !check().await {
            if start.elapsed() > LIMIT {
                let state = self.state().await;
                let outbox = self.engine.outbox_list(Empty {}).await;
                panic!(
                    "{what}: this has not happened. {:?} {outbox:?} {:?}",
                    state.sync, state.mailboxes
                );
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    pub async fn until_inbox(&self, id: AccountId, total: u32) {
        self.until("mail in the inbox", async || self.inbox(id).await == total)
            .await;
    }
    pub async fn until_idle(&self, id: AccountId) {
        let idle = async || {
            self.status(id)
                .await
                .is_some_and(|s| s.state == SyncPhase::Idle)
        };
        self.until("the account is up to date", idle).await;
    }
    /// The error that an account shows.
    pub async fn trouble(&self, id: AccountId) -> ApiError {
        let start = Instant::now();
        loop {
            if let Some(error) = self.status(id).await.and_then(|s| s.error) {
                return error;
            }
            assert!(start.elapsed() < LIMIT, "account {id:?} has no trouble");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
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
        tokio::time::timeout(LIMIT, found)
            .await
            .unwrap_or_else(|_| panic!("{what}: no such event"))
    }
    /// Forget the events until now.
    pub async fn forget_events(&mut self) {
        while let Ok(Some(_)) =
            tokio::time::timeout(Duration::from_millis(1), self.events.next()).await
        {}
    }
}

pub fn server(host: &str, port: u16, username: &str) -> ServerConfig {
    ServerConfig {
        host: host.into(),
        port,
        tls: TlsMode::Implicit,
        username: username.into(),
        auth: AuthMethod::Auto,
    }
}

fn smtp(tb: &Testbed, user: &User) -> Outgoing {
    // Postfix knows the users of the first server only. The password is the same.
    let name = user.name.replace("@minimal.test", "@full.test");
    Outgoing::Smtp {
        server: server(tb.host(), tb.submission(user.server).submissions, &name),
    }
}
pub fn imap(tb: &Testbed, user: &User) -> AccountConfig {
    let server = server(tb.host(), tb.ports(user.server).imaps, &user.name);
    AccountConfig {
        incoming: Incoming::Imap { server },
        outgoing: smtp(tb, user),
        sieve: None,
        sign_in: SignIn::Password,
    }
}
pub fn pop3(tb: &Testbed, user: &User) -> AccountConfig {
    let server = server(tb.host(), tb.ports(user.server).pop3s, &user.name);
    AccountConfig {
        incoming: Incoming::Pop3 {
            server,
            keep_days: None,
        },
        ..imap(tb, user)
    }
}
pub fn jmap(tb: &Testbed, user: &User) -> AccountConfig {
    assert_eq!(user.server, Server::Stalwart);
    AccountConfig {
        incoming: Incoming::Jmap {
            session_url: tb.jmap().session_url.clone(),
            username: user.name.clone(),
        },
        outgoing: Outgoing::SameAsIncoming,
        sieve: None,
        sign_in: SignIn::Password,
    }
}

pub fn request(user: &User, config: AccountConfig) -> AddAccountReq {
    AddAccountReq {
        email: user.name.clone(),
        name: String::new(),
        display_name: "Anna Example".into(),
        color: None,
        config,
        password: Some(user.password.as_str().into()),
        smtp_password: None,
        oauth_flow: None,
    }
}

pub fn change(account_id: AccountId) -> UpdateAccountReq {
    UpdateAccountReq {
        account_id,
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

/// A small message with an id of its own.
pub fn mail(subject: &str) -> Vec<u8> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(1);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    format!(
        "From: Max <max@example.com>\r\nTo: Anna <anna@example.org>\r\nSubject: {subject}\r\n\
         Message-ID: <{now}.{n}@example.com>\r\n\r\nHello\r\n"
    )
    .into_bytes()
}
