//! Computers whose accounts are on real servers of the testbed, which deliver real mail. Without the
//! testbed, these tests say so and do nothing.

mod away;
mod folders;
mod moving;
mod others;
mod replying;
mod sharing;

use crate::account::Servers;
use crate::events::{Bus, Events};
use crate::filters::keeper::load;
use crate::filters::note::Note;
use crate::host::fake::FakeHost;
use crate::mailboxes;
use crate::outbox::Letter;
use crate::paths::AllowedPaths;
use crate::rules;
use crate::rules::tests::rule;
use crate::session::{Parts, Session};
use crate::setup;
use crate::testing::{folder, open_store, options};
use pr_crypto::vault::MasterKey;
use pr_net::{NetContext, NetOptions};
use pr_sieve::SieveClient;
use pr_store::StoredMailbox;
use pr_testbed::imap::decode_name;
use pr_testbed::{Server, Testbed, User, wait_until};
use pr_types::api::{AddAccountReq, CreateMailboxReq, Rule, RuleAction, Settings, SyncPhase};
use pr_types::*;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::io::AsyncReadExt;

/// Whatever takes longer than this will not happen any more, even on a computer that is busy.
pub const LIMIT: Duration = Duration::from_secs(120);
/// Everything that waits, waits this many times shorter.
const HURRY: u32 = 20;

pub fn testbed() -> Option<Testbed> {
    let found = Testbed::get();
    if found.is_none() {
        eprintln!("the testbed is not running, so nothing is tested");
    }
    found
}

fn endpoint(port: u16, tls: TlsMode, user: &User) -> ServerConfig {
    ServerConfig {
        host: "localhost".into(),
        port,
        tls,
        username: user.name.clone(),
        auth: AuthMethod::Auto,
    }
}

/// How the user's mail program would be set up.
pub fn config(tb: &Testbed, user: &User) -> AccountConfig {
    let ports = tb.ports(user.server);
    let name = user.name.replace("@minimal.test", "@full.test");
    AccountConfig {
        incoming: Incoming::Imap {
            server: endpoint(ports.imaps, TlsMode::Implicit, user),
        },
        outgoing: Outgoing::Smtp {
            server: ServerConfig {
                username: name,
                ..endpoint(
                    tb.submission(user.server).submissions,
                    TlsMode::Implicit,
                    user,
                )
            },
        },
        sieve: ports
            .sieve
            .map(|port| endpoint(port, TlsMode::StartTls, user)),
        sign_in: SignIn::Password,
    }
}

/// The same with JMAP. The server for filters is named, because it is not at the usual port.
pub fn jmap(tb: &Testbed, user: &User) -> AccountConfig {
    AccountConfig {
        incoming: Incoming::Jmap {
            session_url: tb.jmap().session_url.clone(),
            username: user.name.clone(),
        },
        outgoing: Outgoing::SameAsIncoming,
        ..config(tb, user)
    }
}

/// A network in which the servers of the testbed are believed.
pub fn network(tb: &Testbed) -> NetContext {
    let options = NetOptions {
        extra_roots: vec![tb.ca_der().to_vec().into()],
        ..NetOptions::default()
    };
    NetContext::new(options).unwrap()
}

/// The filters of this user, without the engine.
pub fn client(tb: &Testbed, user: &User) -> SieveClient {
    let port = tb.ports(user.server).sieve.expect("a server with filters");
    let password = Credential::Password(user.password.clone().into());
    let server = endpoint(port, TlsMode::StartTls, user);
    SieveClient::new(network(tb), server, Arc::new(StaticCredential(password)))
}

pub struct Real {
    pub session: Arc<Session>,
    pub id: AccountId,
    pub events: Events,
    pub is_on: bool,
    /// What it has sent before it was switched off the last time.
    before: Vec<Letter>,
    roots: Vec<u8>,
    dir: TempDir,
}

impl Real {
    /// A new computer with this account. Returns when its mail is here.
    pub async fn new(tb: &Testbed, user: &User) -> Self {
        Self::with(tb, user, config(tb, user)).await
    }

    pub async fn with(tb: &Testbed, user: &User, config: AccountConfig) -> Self {
        let dir = folder();
        let roots = std::fs::read(tb.ca_file()).unwrap();
        let (session, events) = open(&dir, &roots).await;
        session.begin().await.unwrap();
        let req = AddAccountReq {
            email: user.name.clone(),
            name: String::new(),
            display_name: "Anna Example".into(),
            color: None,
            config,
            password: Some(user.password.as_str().into()),
            smtp_password: None,
            oauth_flow: None,
        };
        let id = setup::add(&session, req).await.unwrap().id;
        let new = Self {
            session,
            id,
            events,
            is_on: true,
            before: Vec::new(),
            roots,
            dir,
        };
        new.idle().await;
        new
    }

    /// Switch the computer off, and on again.
    pub async fn stop(&mut self) {
        self.session.end().await.unwrap();
        let letters = std::mem::take(&mut *self.session.outbox.posted.lock().unwrap());
        self.before.extend(letters);
        self.is_on = false;
    }
    pub async fn start(&mut self) {
        (self.session, self.events) = open(&self.dir, &self.roots).await;
        self.session.begin().await.unwrap();
        self.is_on = true;
        self.idle().await;
    }

    pub async fn until<F: Future<Output = bool>>(&self, what: &str, mut check: impl FnMut() -> F) {
        let start = Instant::now();
        while !check().await {
            if start.elapsed() > LIMIT {
                let status = self.session.account(self.id).map(|a| a.status());
                let note = self.note().await;
                panic!("{what}: this has not happened. {status:?} {note:#?}");
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Until the account has nothing to do any more.
    pub async fn idle(&self) {
        let is_idle = async || {
            let account = self.session.account(self.id).unwrap();
            account.status().state == SyncPhase::Idle
        };
        self.until("everything is up to date", is_idle).await;
    }

    pub(super) async fn note(&self) -> Option<Note> {
        let account = self.session.store.account(self.id).await.unwrap();
        load(&self.session, &account).await.unwrap()
    }

    /// Until the server and this computer have the same filters.
    pub async fn agreed(&self) {
        let is_calm = async || {
            let note = self.note().await.unwrap();
            note.looked > 0
                && note.failure.is_none()
                && !self.session.filters.is_busy(self.id)
                && note.known.iter().all(|k| k.claimed == 0)
        };
        self.until("both sides have the same filters", is_calm)
            .await;
    }

    /// Compare both sides now. In real life this happens when the user opens the page after a while.
    pub async fn look(&self) {
        self.session.filters.desk(self.id).look(LIMIT).await;
        self.agreed().await;
    }

    /// Until new mail is dealt with, whatever filters want to do with it.
    pub async fn rested(&self) {
        let is_calm = async || {
            let left = self.session.store.arrivals(self.id, 1).await.unwrap();
            left.is_empty() && self.session.arrivals.forwards.is_idle()
        };
        for _ in 0..2 {
            self.idle().await;
            self.until("new mail is dealt with", is_calm).await;
        }
    }

    /// Look for mail now, whatever the server announces.
    pub async fn sync(&self) {
        let everything = api::SyncNowReq { account_id: None };
        crate::accounts::sync_now(&self.session, everything)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        self.rested().await;
    }

    /// Save a filter as the page with the filters does.
    pub async fn save(&self, name: &str, query: &str, actions: &[RuleAction]) -> Rule {
        let new = Rule {
            name: name.into(),
            ..rule(0, query, actions)
        };
        rules::save(&self.session, new).await.unwrap()
    }

    pub async fn rules(&self) -> Vec<Rule> {
        rules::list(&self.session).await.unwrap()
    }

    /// Everything that this computer has forwarded since it was made: the subject, and who gets it.
    pub async fn forwarded(&self) -> Vec<(String, String)> {
        let letters = self.session.outbox.posted.lock().unwrap().clone();
        let mut out = Vec::new();
        for letter in self.before.iter().chain(&letters) {
            let mut raw = String::new();
            let mut file = letter.message.open().await.unwrap();
            file.read_to_string(&mut raw).await.unwrap();
            let subject = raw.lines().find_map(|l| l.strip_prefix("Subject: Fwd: "));
            let subject = subject.expect("a forwarded message").to_owned();
            out.push((subject, letter.envelope.rcpt_to.join(", ")));
        }
        out
    }

    pub async fn label(&self, name: &str) -> MailboxId {
        let req = CreateMailboxReq {
            account_id: self.id,
            name: name.into(),
            parent_id: None,
            kind: MailboxKind::Label,
            color: None,
        };
        mailboxes::create(&self.session, req).await.unwrap().id
    }

    pub async fn to_folder(&self, folder: &str) -> RuleAction {
        RuleAction::Move {
            mailbox_id: self.mailbox(folder).await,
        }
    }

    pub async fn mailbox(&self, name: &str) -> MailboxId {
        let all = self.session.store.stored_mailboxes(self.id).await.unwrap();
        let is_it = |m: &&StoredMailbox| m.remote.path == [name];
        let found = all.iter().find(is_it);
        found.unwrap_or_else(|| panic!("no mailbox {name}")).id
    }
}

async fn open(dir: &TempDir, roots: &[u8]) -> (Arc<Session>, Events) {
    let bus = Arc::new(Bus::default());
    let events = bus.subscribe();
    let store = open_store(dir.path()).await;
    let options = crate::EngineOptions {
        extra_roots: roots.to_vec(),
        ..options(dir.path())
    };
    let session = Session::new(Parts {
        options: Arc::new(options),
        host: Arc::new(FakeHost::default()),
        paths: Arc::new(AllowedPaths::default()),
        bus,
        store,
        master: MasterKey::from_bytes(&[7; 32]).unwrap(),
        connect: Arc::new(Servers),
        settings: Settings::default(),
        hurry: HURRY,
    });
    (session.unwrap(), events)
}

/// A message that can be told from all others by its subject.
pub fn mail(from: &str, to: &User, subject: &str) -> Vec<u8> {
    let id = subject.replace(' ', ".");
    format!(
        "Message-ID: <{id}@example.org>\r\nDate: Wed, 23 Dec 2026 10:00:00 +0000\r\nFrom: {from}\r\n\
         To: {}\r\nSubject: {subject}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain\r\n\r\nHello.\r\n",
        to.name
    )
    .into_bytes()
}

/// Bob writes.
pub fn deliver(tb: &Testbed, user: &User, subject: &str) {
    tb.deliver(user, &mail("Bob <bob@x.test>", user, subject));
}

/// Bob sends a file with the name "report.pdf".
pub fn deliver_report(tb: &Testbed, user: &User, subject: &str) {
    let plain = String::from_utf8(mail("Bob <bob@x.test>", user, subject)).unwrap();
    let mixed = plain.replace(
        "Content-Type: text/plain\r\n\r\nHello.\r\n",
        "Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n\
         --b\r\nContent-Type: text/plain\r\n\r\nHello.\r\n\
         --b\r\nContent-Type: application/pdf; name=\"report.pdf\"\r\n\
         Content-Disposition: attachment; filename=\"report.pdf\"\r\n\r\n%PDF\r\n--b--\r\n",
    );
    assert_ne!(plain, mixed);
    tb.deliver(user, mixed.as_bytes());
}

/// Somebody writes who can get a reply.
pub fn send(tb: &Testbed, from: &User, to: &User, subject: &str) {
    send_with(tb, from, to, subject, "");
}

/// The same with more headers.
pub fn send_with(tb: &Testbed, from: &User, to: &User, subject: &str, headers: &str) {
    let stream = TcpStream::connect((tb.host(), tb.ports(to.server).lmtp)).unwrap();
    let mut server = BufReader::new(stream);
    let mut say = |line: &str, code: &str| {
        server.get_mut().write_all(line.as_bytes()).unwrap();
        loop {
            let mut answer = String::new();
            server.read_line(&mut answer).unwrap();
            assert!(answer.starts_with(code), "{line}: {answer}");
            if answer.as_bytes()[3] == b' ' {
                break;
            }
        }
    };
    let raw = String::from_utf8(mail(&from.name, to, subject)).unwrap();
    say("", "220");
    say("LHLO localhost\r\n", "250");
    say(&format!("MAIL FROM:<{}>\r\n", from.name), "250");
    say(&format!("RCPT TO:<{}>\r\n", to.name), "250");
    say("DATA\r\n", "354");
    say(&format!("{headers}{raw}.\r\n"), "250");
    say("QUIT\r\n", "221");
}

/// A folder by its name, and flags.
pub type Spot = (String, BTreeSet<String>);

/// Where every message of these tests is, by its subject, whoever has put it there. Keywords are in small letters, as some
/// servers keep them.
pub fn spots(tb: &Testbed, user: &User) -> BTreeMap<String, Vec<Spot>> {
    let mut imap = tb.imap(user);
    let folders = imap.folders();
    let mut out: BTreeMap<String, Vec<Spot>> = BTreeMap::new();
    for folder in folders
        .into_iter()
        .filter(|f| !f.has_attribute("\\Noselect"))
    {
        for message in imap.messages(&folder.name) {
            // A reply, for example, or what a computer has forwarded.
            let Some(id) = message.message_id else {
                continue;
            };
            let Some(subject) = id.strip_suffix("@example.org") else {
                continue;
            };
            let subject = subject.replace('.', " ");
            // The servers note some things themselves.
            let plain = |f: String| match f.starts_with('\\') {
                true => f,
                false => f.to_lowercase(),
            };
            let flags = message.flags.into_iter().map(plain);
            let flags = flags.filter(|f| !f.starts_with("$has")).collect();
            let name = decode_name(&folder.name);
            out.entry(subject).or_default().push((name, flags));
        }
    }
    out.values_mut().for_each(|s| s.sort());
    out
}

/// The subjects of the mail that computers have forwarded to this user, as often as it has arrived.
pub fn from_computers(tb: &Testbed, user: &User) -> Vec<String> {
    let mut imap = tb.imap(user);
    let mut out = Vec::new();
    for folder in imap.folders() {
        if folder.has_attribute("\\Noselect") {
            continue;
        }
        for message in imap.messages(&folder.name) {
            let raw = imap.raw(&folder.name, message.uid);
            let raw = String::from_utf8_lossy(&raw);
            let subject = raw.lines().find_map(|l| l.strip_prefix("Subject: Fwd: "));
            out.extend(subject.map(str::to_owned));
        }
    }
    out.sort();
    out
}

/// Until these messages have arrived, wherever that is.
pub fn arrived(tb: &Testbed, user: &User, subjects: &[&str]) -> BTreeMap<String, Vec<Spot>> {
    wait_until(LIMIT, "mail arrives", || {
        let there = spots(tb, user);
        let has_all = subjects.iter().all(|s| there.contains_key(*s));
        has_all.then_some(there)
    })
}

/// A number from the environment, for looking further than usual.
pub fn number(name: &str, usual: u64) -> u64 {
    let value = std::env::var(name).ok();
    value.map_or(usual, |v| v.parse().expect("a number"))
}

/// Servers that apply filters.
pub const SERVERS: [Server; 2] = [Server::Full, Server::Stalwart];
