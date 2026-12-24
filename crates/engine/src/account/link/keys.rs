//! What an account signs in with.
//!
//! Passwords and tokens stay in the vault until a server asks for them. While settings are being tried,
//! they are not in there yet: then [`Keys`] hands out what the user has just entered, and changes over to
//! the vault as soon as the account is saved, so that connections made for the check can go on.
//!
//! Tokens need more care. With many providers a refresh token works once and brings the next one. If two
//! parts of the program used the same one, the provider would take that for a theft and end the sign-in,
//! so everybody who needs tokens of an account shares one [`Tokens`]. And if the new one got lost, the
//! user would have to sign in again, so an account that stops waits until it is safe.

use crate::session::Session;
use async_trait::async_trait;
use pr_discover::{Grant, OAuthCredentials, SignedIn, TokenStore};
use pr_net::NetContext;
use pr_store::SMTP_PASSWORD;
use pr_types::{
    AccountConfig, AccountId, Credential, CredentialSource, Error, Result, SignIn, api,
};
use secrecy::SecretString;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use tokio::sync::{OnceCell, RwLock};

/// The password of an account in the vault, or the token that takes its place.
pub(crate) const PASSWORD: &str = "password";
/// The result of signing in through the browser.
pub(crate) const GRANT: &str = "oauth";
/// The same for the calendars of an account, where they have a sign-in of their own.
pub(crate) const CALENDAR_GRANT: &str = "calendar_oauth";

fn locked() -> Error {
    Error::locked("Postrider is locked")
}

/// What the user has entered and is not stored yet.
#[derive(Default)]
pub(crate) struct Entered {
    pub password: Option<SecretString>,
    pub smtp_password: Option<SecretString>,
    pub tokens: Option<Arc<Tokens>>,
}

/// For both directions of an account.
#[derive(Clone)]
pub(crate) struct Keys {
    incoming: Source,
    /// `None`: the same as for incoming mail.
    outgoing: Option<Source>,
}

#[derive(Clone)]
enum Source {
    Password(Arc<Password>),
    Tokens(Arc<Approved>),
}

impl Keys {
    /// For an account as it is stored.
    pub fn stored(session: &Arc<Session>, account: &api::Account) -> Self {
        Self::new(
            session,
            &account.config,
            Some(account.id),
            account.own_smtp_password,
            Entered::default(),
        )
    }

    /// Whatever was not entered comes from the vault, where `account` has it.
    pub fn new(
        session: &Arc<Session>,
        config: &AccountConfig,
        account: Option<AccountId>,
        own_smtp_password: bool,
        entered: Entered,
    ) -> Self {
        let password = |name, typed| {
            let is_token = name == PASSWORD && config.sign_in == SignIn::ApiToken;
            let (session, account) = (Arc::downgrade(session), Mutex::new(account));
            Source::Password(Arc::new(Password {
                session,
                account,
                name,
                typed: Mutex::new(typed),
                is_token,
            }))
        };
        let incoming = match &config.sign_in {
            SignIn::Oauth { .. } => {
                let tokens = entered
                    .tokens
                    .unwrap_or_else(|| session.setup.tokens.of(session, account, config, GRANT));
                Source::Tokens(Arc::new(Approved {
                    tokens,
                    config: config.clone(),
                }))
            }
            _ => password(PASSWORD, entered.password),
        };
        let outgoing = own_smtp_password.then(|| password(SMTP_PASSWORD, entered.smtp_password));
        Self { incoming, outgoing }
    }

    pub fn incoming(&self) -> Arc<dyn CredentialSource> {
        self.incoming.source()
    }
    pub fn outgoing(&self) -> Arc<dyn CredentialSource> {
        self.outgoing.as_ref().unwrap_or(&self.incoming).source()
    }

    /// Fails with `Permission` if there is a sign-in through the browser that is not meant for the servers.
    pub async fn check(&self) -> Result<()> {
        match &self.incoming {
            Source::Password(_) => Ok(()),
            Source::Tokens(t) => t.tokens.check(&t.config).await,
        }
    }

    /// The account is stored, and its passwords are. Tokens are stored here, because they may have been
    /// replaced since they were entered.
    pub async fn adopt(&self, session: &Session, id: AccountId) -> Result<()> {
        for source in [Some(&self.incoming), self.outgoing.as_ref()]
            .into_iter()
            .flatten()
        {
            match source {
                Source::Password(p) => p.adopt(id),
                Source::Tokens(t) => t.tokens.adopt(session, id).await?,
            }
        }
        Ok(())
    }

    /// Returns when nothing is on its way to the vault any more.
    pub async fn settle(&self) {
        if let Source::Tokens(t) = &self.incoming {
            t.tokens.settle().await;
        }
    }
}

impl Source {
    fn source(&self) -> Arc<dyn CredentialSource> {
        match self {
            Self::Password(p) => p.clone(),
            Self::Tokens(t) => t.clone(),
        }
    }
}

struct Password {
    session: Weak<Session>,
    /// Whose it is in the vault. `None` while the account does not exist.
    account: Mutex<Option<AccountId>>,
    name: &'static str,
    typed: Mutex<Option<SecretString>>,
    /// The server wants it as a bearer token.
    is_token: bool,
}

impl Password {
    fn adopt(&self, id: AccountId) {
        *self.account.lock().unwrap_or_else(PoisonError::into_inner) = Some(id);
        *self.typed.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    async fn stored(&self) -> Result<SecretString> {
        let missing =
            || Error::auth("The password of this account is not on this device. Enter it again");
        let account = *self.account.lock().unwrap_or_else(PoisonError::into_inner);
        let session = self.session.upgrade().ok_or_else(locked)?;
        session
            .store
            .secret(Some(account.ok_or_else(missing)?), self.name)
            .await?
            .ok_or_else(missing)
    }
}

#[async_trait]
impl CredentialSource for Password {
    async fn credential(&self) -> Result<Credential> {
        let typed = self
            .typed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let secret = match typed {
            Some(typed) => typed,
            None => self.stored().await?,
        };
        Ok(if self.is_token {
            Credential::Bearer(secret)
        } else {
            Credential::Password(secret)
        })
    }
    async fn invalidate(&self) {}
}

/// Tokens for the servers in these settings, which need not be the ones the user signed in for.
struct Approved {
    tokens: Arc<Tokens>,
    config: AccountConfig,
}

#[async_trait]
impl CredentialSource for Approved {
    async fn credential(&self) -> Result<Credential> {
        self.tokens.credential(&self.config).await
    }
    async fn invalidate(&self) {
        if let Some(c) = self.tokens.current.get() {
            c.invalidate().await;
        }
    }
}

/// A sign-in through the browser. There is only one for each account.
pub(crate) struct Tokens {
    net: NetContext,
    config: AccountConfig,
    vault: Arc<Vault>,
    /// Read from the vault when somebody needs a token for the first time.
    current: OnceCell<OAuthCredentials>,
    /// Another sign-in has taken its place, or the data is about to be closed.
    retired: AtomicBool,
    /// Held for reading by whoever may renew them.
    renewing: RwLock<()>,
}

impl Tokens {
    fn new(
        session: &Arc<Session>,
        account: Option<AccountId>,
        net: NetContext,
        config: &AccountConfig,
        name: &'static str,
    ) -> Self {
        let vault = Arc::new(Vault {
            session: Arc::downgrade(session),
            account: tokio::sync::Mutex::new(account),
            name,
        });
        Self {
            net,
            config: config.clone(),
            vault,
            current: OnceCell::new(),
            retired: AtomicBool::new(false),
            renewing: RwLock::default(),
        }
    }

    /// The user has just signed in. The tokens belong to no account yet.
    pub fn entered(
        session: &Arc<Session>,
        net: NetContext,
        config: &AccountConfig,
        signed_in: SignedIn,
        name: &'static str,
    ) -> Result<Self> {
        let new = Self::new(session, None, net.clone(), config, name);
        let current = signed_in.into_credentials(net, config, new.vault.clone())?;
        Ok(Self {
            current: OnceCell::new_with(Some(current)),
            ..new
        })
    }

    /// Fails with `Permission` if the tokens must not go to these servers.
    pub async fn check(&self, config: &AccountConfig) -> Result<()> {
        self.current().await?.grant().check_hosts(config)
    }

    /// For whoever talks to the servers in these settings.
    pub fn for_servers(self: Arc<Self>, config: &AccountConfig) -> Arc<dyn CredentialSource> {
        Arc::new(Approved {
            tokens: self,
            config: config.clone(),
        })
    }

    /// For taking back what the user has allowed. `None` if nobody has needed it since the start.
    pub fn grant(&self) -> Option<Grant> {
        self.current.get().map(OAuthCredentials::grant)
    }

    async fn credential(&self, config: &AccountConfig) -> Result<Credential> {
        let _renewing = self.renewing.read().await;
        if self.retired.load(Ordering::SeqCst) {
            return Err(Error::network("This account has been disconnected"));
        }
        self.check(config).await?;
        self.current().await?.credential().await
    }

    async fn current(&self) -> Result<&OAuthCredentials> {
        self.current
            .get_or_try_init(|| async {
                let missing =
                    || Error::auth("This account is not signed in on this device. Sign in again");
                let id = (*self.vault.account.lock().await).ok_or_else(missing)?;
                let session = self.vault.session.upgrade().ok_or_else(locked)?;
                let secret = session
                    .store
                    .secret(Some(id), self.vault.name)
                    .await?
                    .ok_or_else(missing)?;
                let grant = Grant::from_secret(&secret)?;
                OAuthCredentials::new(self.net.clone(), &self.config, grant, self.vault.clone())
            })
            .await
    }

    pub async fn adopt(self: &Arc<Self>, session: &Session, id: AccountId) -> Result<()> {
        {
            let mut account = self.vault.account.lock().await;
            if *account == Some(id) {
                return Ok(());
            }
            // While the lock is held no newer grant can be saved, and afterwards every newer one is.
            if let Some(c) = self.current.get() {
                session
                    .store
                    .set_secret(Some(id), self.vault.name, &c.grant().to_secret())
                    .await?;
            }
            *account = Some(id);
        }
        self.vault.register(session).belong_to(id, self);
        Ok(())
    }

    async fn settle(&self) {
        if let Some(c) = self.current.get()
            && let Err(error) = c.settle().await
        {
            tracing::warn!(%error, "a renewed sign-in could not be saved");
        }
    }

    /// Nobody gets a token from here on. Returns when the last one is safe.
    pub async fn retire(&self) {
        self.retired.store(true, Ordering::SeqCst);
        // Whoever was faster may have started to renew them.
        drop(self.renewing.write().await);
        self.settle().await;
    }
}

/// The sign-in for the calendars of an account, where that is another one than for mail.
pub(crate) fn for_calendars(
    session: &Arc<Session>,
    account: AccountId,
    config: &AccountConfig,
) -> Arc<dyn CredentialSource> {
    let all = &session.setup.calendar_tokens;
    all.of(session, Some(account), config, CALENDAR_GRANT)
        .for_servers(config)
}

/// Where a renewed sign-in is kept.
struct Vault {
    session: Weak<Session>,
    /// `None` until the account exists. Locked while something is written, so that nothing older can
    /// overtake it.
    account: tokio::sync::Mutex<Option<AccountId>>,
    /// [`GRANT`] or [`CALENDAR_GRANT`].
    name: &'static str,
}

impl Vault {
    fn register<'a>(&self, session: &'a Session) -> &'a Register {
        match self.name {
            CALENDAR_GRANT => &session.setup.calendar_tokens,
            _ => &session.setup.tokens,
        }
    }
}

#[async_trait]
impl TokenStore for Vault {
    async fn save(&self, grant: &Grant) -> Result<()> {
        let account = self.account.lock().await;
        // [`Tokens::adopt`] saves the one that is current by then.
        let Some(id) = *account else { return Ok(()) };
        let session = self.session.upgrade().ok_or_else(locked)?;
        session
            .store
            .set_secret(Some(id), self.name, &grant.to_secret())
            .await
    }
}

/// The tokens that are in use, by account.
#[derive(Default)]
pub(crate) struct Register(Mutex<Vec<(AccountId, Weak<Tokens>)>>);

impl Register {
    /// The ones in use, or those in the vault.
    fn of(
        &self,
        session: &Arc<Session>,
        account: Option<AccountId>,
        config: &AccountConfig,
        name: &'static str,
    ) -> Arc<Tokens> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let known = all
            .iter()
            .filter(|(id, _)| Some(*id) == account)
            .find_map(|(_, t)| t.upgrade());
        if let Some(tokens) = known.filter(|t| !t.retired.load(Ordering::SeqCst)) {
            return tokens;
        }
        let tokens = Arc::new(Tokens::new(session, account, session.net(), config, name));
        if let Some(id) = account {
            all.retain(|(other, t)| *other != id && t.strong_count() > 0);
            all.push((id, Arc::downgrade(&tokens)));
        }
        tokens
    }

    fn belong_to(&self, id: AccountId, tokens: &Arc<Tokens>) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|(other, t)| *other != id && t.strong_count() > 0);
        all.push((id, Arc::downgrade(tokens)));
    }

    /// See [`Tokens::retire`].
    pub async fn retire(&self, account: AccountId) {
        let tokens = {
            let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            all.iter()
                .find(|(id, _)| *id == account)
                .and_then(|(_, t)| t.upgrade())
        };
        if let Some(tokens) = tokens {
            tokens.retire().await;
        }
    }

    /// The same for all accounts at once.
    pub async fn retire_all(&self) {
        let all = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        let mut retiring = tokio::task::JoinSet::new();
        for tokens in all.into_iter().filter_map(|(_, t)| t.upgrade()) {
            retiring.spawn(async move { tokens.retire().await });
        }
        while retiring.join_next().await.is_some() {}
    }
}
