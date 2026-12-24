//! Mail servers in memory that know passwords, and remember what they got to see.

use crate::account::{Connect, Keys, Link};
use crate::session::Session;
use crate::testing::server::FakeServer;
use async_trait::async_trait;
use pr_net::NetContext;
use pr_types::*;
use secrecy::ExposeSecret;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::io::AsyncWrite;
use tokio::sync::{OnceCell, mpsc};

#[derive(Default)]
pub struct Internet(Mutex<World>);

#[derive(Default)]
pub struct World {
    machines: BTreeMap<(String, u16), Machine>,
    /// Passwords, in the order in which they came.
    pub seen: Vec<SignInSeen>,
    /// The settings that came to be corrected.
    pub typed: Vec<Typed>,
    /// What is wrong with them.
    pub correct: Option<fn(&mut AccountConfig)>,
    /// Links that are connected and have not been closed.
    pub open: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInSeen {
    pub at: String,
    pub user: String,
    pub password: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Typed {
    pub config: AccountConfig,
    pub incoming: String,
    pub outgoing: Option<String>,
}

#[derive(Clone)]
pub struct Machine {
    pub password: String,
    pub mail: FakeServer,
    pub trouble: Trouble,
    /// How long it thinks about a password.
    pub delay: Duration,
    /// Further addresses of everybody who signs in.
    pub addresses: Vec<Address>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    None,
    /// Accepts the connection and says nothing.
    Hangs,
    Fails(ErrorKind),
    /// Somebody else is in there, this many times.
    Busy(usize),
}

impl Internet {
    pub fn world(&self) -> MutexGuard<'_, World> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// A server where everybody has the same password.
    pub fn add(&self, host: &str, port: u16, password: &str, mail: &FakeServer) {
        let machine = Machine {
            password: password.into(),
            mail: mail.clone(),
            trouble: Trouble::None,
            delay: Duration::ZERO,
            addresses: Vec::new(),
        };
        self.world().machines.insert((host.into(), port), machine);
    }
    pub fn change(&self, host: &str, change: impl Fn(&mut Machine)) {
        let mut world = self.world();
        let mut found = world
            .machines
            .iter_mut()
            .filter(|((h, _), _)| h == host)
            .peekable();
        assert!(found.peek().is_some(), "there is no {host}");
        found.for_each(|(_, m)| change(m));
    }
    /// The mail on a server.
    pub fn world_mail(&self, host: &str) -> FakeServer {
        let world = self.world();
        let found = world.machines.iter().find(|((h, _), _)| h == host);
        found
            .map(|(_, m)| m.mail.clone())
            .expect("there is no such server")
    }
    /// The passwords that came to a server.
    pub fn seen(&self, at: &str) -> Vec<String> {
        self.world()
            .seen
            .iter()
            .filter(|s| s.at == at)
            .map(|s| s.password.clone())
            .collect()
    }
    pub fn forget_seen(&self) {
        self.world().seen.clear();
    }
}

#[async_trait]
impl Connect for Arc<Internet> {
    fn link(&self, session: &Arc<Session>, account: &api::Account) -> Result<Link> {
        self.trial(session, &account.config, &Keys::stored(session, account))
    }
    fn trial(&self, _: &Arc<Session>, config: &AccountConfig, keys: &Keys) -> Result<Link> {
        let caller = |server: &ServerConfig, keys| {
            Arc::new(Caller {
                internet: self.clone(),
                server: server.clone(),
                keys,
                mailbox: OnceCell::new(),
                closed: AtomicBool::new(false),
            })
        };
        let (Incoming::Imap { server } | Incoming::Pop3 { server, .. }) = &config.incoming else {
            return Err(Error::unsupported("Not here"));
        };
        let Outgoing::Smtp { server: out } = &config.outgoing else {
            return Err(Error::unsupported("Not here"));
        };
        Ok(Link {
            provider: caller(server, keys.incoming()),
            submitter: caller(out, keys.outgoing()),
            filters: None,
        })
    }
    async fn correct(
        &self,
        _: &NetContext,
        _: &str,
        config: &AccountConfig,
        typed: pr_discover::Keys<'_>,
    ) -> Result<AccountConfig> {
        let mut world = self.world();
        world.typed.push(Typed {
            config: config.clone(),
            incoming: text(typed.incoming),
            outgoing: typed.outgoing.map(text),
        });
        let mut config = config.clone();
        if let Some(correct) = world.correct {
            correct(&mut config);
        }
        Ok(config)
    }
}

fn text(secret: &Credential) -> String {
    let (Credential::Password(secret) | Credential::Bearer(secret)) = secret;
    secret.expose_secret().to_owned()
}

/// A connection, made when it is needed.
struct Caller {
    internet: Arc<Internet>,
    server: ServerConfig,
    keys: Arc<dyn CredentialSource>,
    mailbox: OnceCell<Machine>,
    closed: AtomicBool,
}

impl Caller {
    async fn call(&self) -> Result<&FakeServer> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(Error::network("This was closed"));
        }
        Ok(&self.mailbox.get_or_try_init(|| self.sign_in()).await?.mail)
    }

    async fn sign_in(&self) -> Result<Machine> {
        let at = (self.server.host.clone(), self.server.port);
        let machine = self.internet.world().machines.get(&at).cloned();
        let machine = machine.ok_or_else(|| Error::network("There is no such server"))?;
        tokio::time::sleep(machine.delay).await;
        match machine.trouble {
            Trouble::None => {}
            Trouble::Hangs => std::future::pending().await,
            Trouble::Fails(kind) => return Err(Error::new(kind, "The server has a problem")),
            Trouble::Busy(n) => {
                let left = if n > 1 {
                    Trouble::Busy(n - 1)
                } else {
                    Trouble::None
                };
                self.internet.change(&at.0, |m| m.trouble = left.clone());
                return Err(Error::network("Somebody is in there")
                    .with_retry_after(Duration::from_secs(30)));
            }
        }
        let password = text(&self.keys.credential().await?);
        let is_right = password == machine.password;
        let seen = SignInSeen {
            at: format!("{}:{}", at.0, at.1),
            user: self.server.username.clone(),
            password,
        };
        let mut world = self.internet.world();
        world.seen.push(seen);
        if !is_right {
            return Err(Error::auth("The server did not accept the password"));
        }
        world.open += 1;
        Ok(machine)
    }

    fn hang_up(&self) {
        if !self.closed.swap(true, Ordering::SeqCst) && self.mailbox.initialized() {
            self.internet.world().open -= 1;
        }
    }
}

impl Drop for Caller {
    fn drop(&mut self) {
        self.hang_up();
    }
}

#[async_trait]
impl MailProvider for Caller {
    async fn verify(&self) -> Result<ProviderCaps> {
        MailProvider::verify(self.call().await?).await
    }
    async fn list_mailboxes(&self) -> Result<Vec<RemoteMailbox>> {
        self.call().await?.list_mailboxes().await
    }
    fn scopes(&self, mailboxes: &[RemoteMailbox]) -> Vec<SyncScope> {
        self.mailbox
            .get()
            .map(|m| m.mail.scopes(mailboxes))
            .unwrap_or_default()
    }
    async fn changed(&self, scopes: &[(SyncScope, Option<SyncState>)]) -> Result<Vec<String>> {
        self.call().await?.changed(scopes).await
    }
    async fn sync(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<SyncReport> {
        self.call().await?.sync(scope, ctx).await
    }
    async fn backfill(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<BackfillReport> {
        self.call().await?.backfill(scope, ctx).await
    }
    async fn watch(&self, scopes: &[SyncScope], signals: mpsc::Sender<RemoteSignal>) -> Result<()> {
        self.call().await?.watch(scopes, signals).await
    }
    async fn fetch_messages(&self, refs: &[RemoteRef]) -> Result<Vec<RemoteMessage>> {
        self.call().await?.fetch_messages(refs).await
    }
    async fn fetch_content(
        &self,
        all: Vec<ContentRequest>,
        p: Priority,
        sink: &dyn ContentSink,
    ) -> Result<()> {
        self.call().await?.fetch_content(all, p, sink).await
    }
    async fn fetch_raw(
        &self,
        r: &RemoteRef,
        p: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        self.call().await?.fetch_raw(r, p, out).await
    }
    async fn fetch_part(
        &self,
        r: &RemoteRef,
        part: &RemotePart,
        p: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        self.call().await?.fetch_part(r, part, p, out).await
    }
    async fn apply(&self, op: RemoteOp<'_>, retry: bool) -> Result<OpOutcome> {
        self.call().await?.apply(op, retry).await
    }
    async fn search(&self, query: &RemoteQuery, limit: u32) -> Result<Vec<RemoteRef>> {
        self.call().await?.search(query, limit).await
    }
    async fn quota(&self) -> Result<Option<Quota>> {
        self.call().await?.quota().await
    }
    async fn vacation(&self) -> Result<Vacation> {
        self.call().await?.vacation().await
    }
    async fn set_vacation(&self, v: &Vacation) -> Result<()> {
        self.call().await?.set_vacation(v).await
    }
    async fn identities(&self) -> Result<Vec<Address>> {
        self.call().await?;
        Ok(self
            .mailbox
            .get()
            .map(|m| m.addresses.clone())
            .unwrap_or_default())
    }
    async fn close(&self) {
        self.hang_up();
    }
}

#[async_trait]
impl MailSubmitter for Caller {
    async fn verify(&self) -> Result<SubmitCaps> {
        MailSubmitter::verify(self.call().await?).await
    }
    async fn submit(&self, env: &Envelope, message: &dyn MessageSource) -> Result<SubmitReceipt> {
        self.call().await?.submit(env, message).await
    }
}
