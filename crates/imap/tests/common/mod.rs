//! What the tests against real servers share.
#![allow(dead_code, unused_imports, unused_macros)]

pub mod alike;
pub mod google;
pub mod random;
pub mod store;

use pr_imap::ImapProvider;
use pr_net::{NetContext, NetOptions};
use pr_testbed::{
    Server, Testbed, User,
    imap::{Imap, Message},
};
use pr_types::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
pub use store::{Row, Store, header};

/// No test takes longer than this, except when something hangs.
pub async fn in_time(test: impl Future<Output = ()>) {
    tokio::time::timeout(Duration::from_secs(150), test)
        .await
        .expect("the test ends in time");
}

/// The same test on each server, as three tests.
macro_rules! on_every_server {
    ($($name:ident),* $(,)?) => {$(
        mod $name {
            use pr_testbed::Server;
            #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
            async fn full() {
                if let Some(s) = crate::common::Setup::new(Server::Full, stringify!($name)) {
                    crate::common::in_time(super::$name(s)).await;
                }
            }
            #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
            async fn minimal() {
                if let Some(s) = crate::common::Setup::new(Server::Minimal, stringify!($name)) {
                    crate::common::in_time(super::$name(s)).await;
                }
            }
            #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
            async fn stalwart() {
                if let Some(s) = crate::common::Setup::new(Server::Stalwart, stringify!($name)) {
                    crate::common::in_time(super::$name(s)).await;
                }
            }
        }
    )*};
}
pub(crate) use on_every_server;

/// A user of their own on one of the servers.
pub struct Setup {
    pub testbed: Testbed,
    pub user: User,
}

impl Setup {
    pub fn new(server: Server, tag: &str) -> Option<Self> {
        let testbed = Testbed::get()?;
        let user = testbed.user_on(server, tag);
        Some(Self { testbed, user })
    }

    pub fn server(&self) -> Server {
        self.user.server
    }

    /// Another program of the same user.
    pub fn other(&self) -> Imap {
        self.testbed.imap(&self.user)
    }

    /// The program under test, with an empty store.
    pub fn client(&self) -> Client {
        self.client_at(
            self.testbed.host(),
            self.testbed.ports(self.user.server).imap_plain,
        )
    }

    pub fn client_at(&self, host: &str, port: u16) -> Client {
        let config = ServerConfig {
            host: host.to_owned(),
            port,
            tls: TlsMode::None,
            username: self.user.name.clone(),
            auth: AuthMethod::Auto,
        };
        Client::new(config, &self.user.password)
    }

    /// Makes sure that this folder exists, and returns its name.
    pub fn with_folder(&self, name: &str) -> String {
        let name = self.folder(name);
        let mut other = self.other();
        if !other.folders().iter().any(|f| f.name == name) {
            other.create(&name);
        }
        name
    }

    /// The name of a folder as the server wants it: the minimal one has all of them below INBOX.
    pub fn folder(&self, name: &str) -> String {
        if self.server() == Server::Minimal && name != "INBOX" {
            format!("INBOX.{}", name.replace('/', "."))
        } else {
            name.to_owned()
        }
    }
}

pub struct Client {
    config: ServerConfig,
    password: String,
    pub provider: Arc<ImapProvider>,
    pub store: Arc<Store>,
}

pub fn net() -> NetContext {
    NetContext::new(NetOptions::default()).expect("a context")
}

impl Client {
    pub fn new(config: ServerConfig, password: &str) -> Self {
        let mut client = Self {
            provider: Arc::new(Self::provider(&config, password)),
            config,
            password: password.into(),
            store: Arc::default(),
        };
        client.restart();
        client
    }

    fn provider(config: &ServerConfig, password: &str) -> ImapProvider {
        let credentials = Arc::new(StaticCredential(Credential::Password(
            password.to_owned().into(),
        )));
        ImapProvider::new(net(), config.clone(), credentials)
    }

    /// The program ends and starts again. What is in the store stays.
    pub fn restart(&mut self) {
        self.provider = Arc::new(Self::provider(&self.config, &self.password));
    }

    pub async fn list(&self) -> Vec<RemoteMailbox> {
        let list = self
            .provider
            .list_mailboxes()
            .await
            .expect("a list of mailboxes");
        self.store.set_mailboxes(list.clone());
        list
    }

    pub async fn scopes(&self) -> Vec<SyncScope> {
        self.list().await;
        self.known_scopes()
    }

    /// Without asking the server.
    pub fn known_scopes(&self) -> Vec<SyncScope> {
        self.provider.scopes(&self.store.lock().known_mailboxes())
    }

    pub async fn scope(&self, id: &str) -> SyncScope {
        let mut scopes = self.known_scopes();
        if !scopes.iter().any(|s| s.id == id) {
            scopes = self.scopes().await;
        }
        scopes
            .into_iter()
            .find(|s| s.id == id)
            .unwrap_or_else(|| panic!("there is no scope {id}"))
    }

    /// Brings one scope up to date, as the engine would.
    pub async fn try_sync(&self, scope: &SyncScope) -> Result<SyncReport> {
        let mut total = SyncReport::default();
        let began = self.store.lock().commits;
        for _ in 0..1000 {
            let report = match self
                .provider
                .sync(scope, &self.store.context(&scope.id))
                .await
            {
                Err(e) if e.kind == ErrorKind::StateExpired => {
                    self.store.reset(&scope.id);
                    continue;
                }
                other => other?,
            };
            total.added += report.added;
            total.updated += report.updated;
            total.removed += report.removed;
            if !report.more {
                self.store.lock().seen.insert(scope.id.clone(), began);
                return Ok(total);
            }
        }
        panic!("sync of {} does not end", scope.id)
    }

    pub async fn sync(&self, id: &str) -> SyncReport {
        self.try_sync(&self.scope(id).await)
            .await
            .unwrap_or_else(|e| panic!("sync of {id}: {e} {:?}", e.detail))
    }

    pub async fn try_backfill(&self, scope: &SyncScope) -> Result<u32> {
        let mut added = 0;
        for _ in 0..10_000 {
            let report = self
                .provider
                .backfill(scope, &self.store.context(&scope.id))
                .await?;
            added += report.added;
            if report.done {
                return Ok(added);
            }
        }
        panic!("backfill of {} does not end", scope.id)
    }

    pub async fn backfill(&self, id: &str) -> u32 {
        let scope = self.scope(id).await;
        self.try_backfill(&scope)
            .await
            .unwrap_or_else(|e| panic!("backfill of {id}: {e} {:?}", e.detail))
    }

    pub async fn trim(&self) {
        self.provider.trim().await;
    }

    /// Everything the server has.
    pub async fn everything(&self) {
        for scope in self.scopes().await {
            self.try_sync(&scope)
                .await
                .unwrap_or_else(|e| panic!("sync of {}: {e} {:?}", scope.id, e.detail));
            self.try_backfill(&scope)
                .await
                .unwrap_or_else(|e| panic!("backfill of {}: {e} {:?}", scope.id, e.detail));
        }
    }

    /// Every scope, whether something is known to have happened or not.
    pub async fn sync_all(&self) {
        for scope in self.known_scopes() {
            self.sync(&scope.id).await;
        }
    }

    /// Asks which scopes have changed.
    pub async fn changed(&self) -> Vec<String> {
        let scopes: Vec<_> = self
            .known_scopes()
            .into_iter()
            .map(|s| (self.store.lock().states.get(&s.id).cloned(), s))
            .map(|(a, b)| (b, a))
            .collect();
        self.provider.changed(&scopes).await.expect("an answer")
    }

    /// Syncs what has changed, and only that.
    pub async fn catch_up(&self) -> Vec<String> {
        let changed = self.changed().await;
        for id in &changed {
            self.sync(id).await;
        }
        changed
    }

    /// Panics if the store does not have exactly what the server has in these folders, or in all.
    pub fn compare(&self, server: &mut Imap, folders: &[&str]) {
        let names: Vec<String> = if folders.is_empty() {
            let scopes: BTreeSet<String> = self.known_scopes().into_iter().map(|s| s.id).collect();
            let list = server
                .folders()
                .into_iter()
                .filter(|f| !f.has_attribute("\\Noselect"));
            list.map(|f| f.name)
                .filter(|n| scopes.contains(n))
                .collect()
        } else {
            folders.iter().map(|f| (*f).to_owned()).collect()
        };
        for name in names {
            let theirs: BTreeMap<u32, Message> = server
                .messages(&name)
                .into_iter()
                .filter(|m| !m.has_flag("\\Deleted"))
                .map(|m| (m.uid, m))
                .collect();
            let ours = self.store.rows_in(&name);
            let mut wrong = Vec::new();
            for uid in theirs.keys().chain(ours.keys()).collect::<BTreeSet<_>>() {
                match (theirs.get(uid), ours.get(uid)) {
                    (Some(m), Some(row)) => {
                        wrong.extend(differences(m, row, &name).map(|d| format!("UID {uid}: {d}")))
                    }
                    (Some(_), None) => wrong.push(format!("UID {uid} is missing here")),
                    (None, _) => wrong.push(format!("UID {uid} is not on the server any more")),
                }
            }
            let n = wrong.len();
            wrong.truncate(12);
            assert!(
                n == 0,
                "{n} differences in {name} ({} there, {} here):\n{}",
                theirs.len(),
                ours.len(),
                wrong.join("\n")
            );
        }
    }
}

fn differences(m: &Message, row: &Row, folder: &str) -> Option<String> {
    let mut flags = Flags::empty();
    let mut labels = BTreeSet::from([folder.to_owned()]);
    for f in &m.flags {
        match Flags::from_keyword(f) {
            Some(known) => flags |= known,
            None => match f.to_ascii_lowercase().as_str() {
                "\\seen" => flags |= Flags::SEEN,
                "\\answered" => flags |= Flags::ANSWERED,
                "\\flagged" => flags |= Flags::FLAGGED,
                "\\draft" => flags |= Flags::DRAFT,
                k if k.starts_with("$label") || !k.starts_with(['$', '\\']) => {
                    labels.insert(format!("kw:{k}"));
                }
                _ => {}
            },
        }
    }
    let known = Flags::SEEN | Flags::ANSWERED | Flags::FLAGGED | Flags::DRAFT;
    if !row.known.contains(known) {
        return Some(format!("knows only {:?}", row.known));
    }
    if flags & row.known != row.flags {
        return Some(format!(
            "flags {:?} there, {:?} here",
            flags & row.known,
            row.flags
        ));
    }
    if labels != row.mailboxes {
        return Some(format!("labels {labels:?} there, {:?} here", row.mailboxes));
    }
    if m.size != row.size || m.received_at != row.received_at {
        return Some(format!(
            "size and date {:?} there, {:?} here",
            (m.size, m.received_at),
            (row.size, row.received_at)
        ));
    }
    if m.message_id.is_some() && m.message_id != row.message_id {
        return Some(format!(
            "Message-ID {:?} there, {:?} here",
            m.message_id, row.message_id
        ));
    }
    None
}

/// A small message that can be told from others.
pub fn mail(n: usize) -> Vec<u8> {
    format!(
        "From: Someone <someone@example.org>\r\nTo: me@example.com\r\nSubject: Message {n}\r\n\
         Message-ID: <{}>\r\nDate: Mon, 21 Dec 2026 10:00:00 +0000\r\n\r\nThis is number {n}.\r\n",
        id_of(n)
    )
    .into_bytes()
}

pub fn id_of(n: usize) -> String {
    format!("message-{n}@example.org")
}

/// Puts messages with these numbers into a folder, some of them read. Returns their UIDs.
pub fn append(server: &mut Imap, folder: &str, numbers: std::ops::Range<usize>) -> Vec<u32> {
    let mails: Vec<Vec<u8>> = numbers.clone().map(mail).collect();
    let mut uids = Vec::new();
    let all: Vec<(&[u8], &[&str], i64)> = numbers
        .zip(&mails)
        .map(|(n, m)| {
            let flags: &[&str] = match n % 5 {
                0 => &[],
                1 => &["\\Seen", "\\Answered"],
                2 => &["\\Seen", "\\Flagged"],
                _ => &["\\Seen"],
            };
            (m.as_slice(), flags, 1_766_000_000 + n as i64 * 60)
        })
        .collect();
    for some in all.chunks(200) {
        uids.extend(append_some(server, folder, some));
    }
    uids
}

/// The minimal server has no MULTIAPPEND and does not say the UIDs.
fn append_some(server: &mut Imap, folder: &str, mails: &[(&[u8], &[&str], i64)]) -> Vec<u32> {
    server.append_all(folder, mails)
}

/// The names of the scopes a list of ids stands for, for comparison.
pub fn set<S: AsRef<str>>(ids: &[S]) -> BTreeSet<String> {
    ids.iter().map(|s| s.as_ref().to_owned()).collect()
}
