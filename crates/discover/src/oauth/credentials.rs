//! Access tokens for a running account.
//!
//! An access token lives for about an hour and is kept in memory only. The refresh token behind it is
//! what must not get lost: many providers replace it with every use, and some take a second use of the
//! old one as a sign of theft and end the access altogether. Hence:
//!
//! * There is one refresh at a time, whoever asks for it, and it runs in a task of its own. The callers
//!   can go away at any moment without interrupting it.
//! * A new refresh token is in the store before anybody gets the access token that came with it. If the
//!   store does not take it, it stays in memory, and the next call tries again to save it before
//!   anything else.
//! * If the answer to a refresh gets lost, it is repeated once and at once. Some providers accept an old
//!   token for a few seconds, for exactly this case.
//!
//! A token is replaced some minutes before it expires, and until then the old one is handed out. So
//! normally nobody waits for a refresh, and a provider that is down for a moment goes unnoticed.

use super::{
    grant::{Grant, TokenStore},
    token::{Failure, Tokens},
};
use async_trait::async_trait;
use futures_util::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use pr_net::NetContext;
use pr_types::{AccountConfig, Credential, CredentialSource, Error, Result};
use secrecy::{ExposeSecret, SecretString};
use std::{
    collections::VecDeque,
    fmt,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant, SystemTime},
};

/// A server that rejects every token must not make this program ask for new ones all the time.
const MAX_REFRESHES: usize = 8;
const PERIOD: Duration = Duration::from_secs(60);
/// After the provider has said no. Some have said it by mistake, so it is not forever. Also the most
/// that it can ask for if it wants to be left alone for a while.
const PAUSE: Duration = Duration::from_secs(290);
/// Before the end of a token, or a part of a short life: from when on to look for a new one, and from
/// when on not to use it any more.
const REPLACE: Duration = Duration::from_secs(300);
const STOP: Duration = Duration::from_secs(30);

/// An access token, and until when it is good.
#[derive(Clone)]
pub(super) struct Token {
    secret: SecretString,
    replace: Moment,
    stop: Moment,
}

/// A point in time by two clocks. The first one stands still while the computer sleeps, and the second
/// can be set to anything. It is past when one of them says so.
#[derive(Clone, Copy)]
struct Moment(Instant, SystemTime);

impl Moment {
    fn after(d: Duration) -> Self {
        let (now, clock) = (Instant::now(), SystemTime::now());
        Self(
            now.checked_add(d).unwrap_or(now),
            clock.checked_add(d).unwrap_or(clock),
        )
    }

    fn is_past(self) -> bool {
        Instant::now() >= self.0 || SystemTime::now() >= self.1
    }
}

impl Token {
    pub(super) fn new(tokens: &Tokens) -> Self {
        let life = tokens.lifetime;
        Self {
            secret: tokens.access.clone(),
            replace: Moment::after(life.saturating_sub(REPLACE.min(life / 3))),
            stop: Moment::after(life.saturating_sub(STOP.min(life / 10))),
        }
    }

    pub(super) fn credential(&self) -> Credential {
        Credential::Bearer(self.secret.clone())
    }
}

/// The [`CredentialSource`] of an account that signs in with OAuth. A clone is the same source.
///
/// Errors: `Auth` means that the user has to sign in again; whatever is transient can be tried later,
/// and then `retry_after` is set if the provider named a time; `Storage` means that a new refresh token
/// could not be saved, and the next call tries it again.
#[derive(Clone)]
pub struct OAuthCredentials(Arc<Inner>);

struct Inner {
    net: NetContext,
    store: Arc<dyn TokenStore>,
    state: Mutex<State>,
}

type Refresh = Shared<BoxFuture<'static, Result<Token>>>;

struct State {
    grant: Grant,
    /// The grant has changed since it was saved.
    unsaved: bool,
    token: Option<Token>,
    /// Somebody has got the token, so a server may have rejected it.
    used: bool,
    running: Option<Refresh>,
    /// When the last refreshes started.
    recent: VecDeque<Instant>,
    /// Until then the provider would say the same again.
    pause: Option<(Instant, Error)>,
}

impl State {
    /// Whether the provider may be asked now.
    fn may_ask(&mut self) -> Result<()> {
        if let Some((until, error)) = &self.pause {
            let left = until.saturating_duration_since(Instant::now());
            if !left.is_zero() {
                let error = error.clone();
                return Err(match error.retry_after {
                    Some(_) => error.with_retry_after(left),
                    None => error,
                });
            }
            self.pause = None;
        }
        self.recent.retain(|started| started.elapsed() < PERIOD);
        if self.recent.len() >= MAX_REFRESHES {
            let wait = self
                .recent
                .front()
                .map_or(PERIOD, |first| PERIOD.saturating_sub(first.elapsed()));
            let error =
                Error::rate_limited("The server keeps rejecting the access tokens of the provider");
            return Err(error.with_retry_after(wait));
        }
        self.recent.push_back(Instant::now());
        Ok(())
    }
}

impl OAuthCredentials {
    /// For an account that has signed in before. Fails with `Permission` if the tokens must not go to
    /// the servers in `config`, see [`Grant::check_hosts`]. It needs a tokio runtime when it is used.
    pub fn new(
        net: NetContext,
        config: &AccountConfig,
        grant: Grant,
        store: Arc<dyn TokenStore>,
    ) -> Result<Self> {
        Self::with(net, config, grant, None, store)
    }

    pub(super) fn with(
        net: NetContext,
        config: &AccountConfig,
        grant: Grant,
        token: Option<Token>,
        store: Arc<dyn TokenStore>,
    ) -> Result<Self> {
        grant.check_hosts(config)?;
        let state = State {
            grant,
            unsaved: false,
            token,
            used: false,
            running: None,
            recent: VecDeque::new(),
            pause: None,
        };
        Ok(Self(Arc::new(Inner {
            net,
            store,
            state: Mutex::new(state),
        })))
    }

    /// The grant as it is now, for [`revoke`](super::revoke).
    pub fn grant(&self) -> Grant {
        self.0.lock().grant.clone()
    }

    /// Waits for a refresh that is running and for its result to be saved. Call this before the program
    /// ends: a new refresh token that has arrived but is not saved would be lost, and the user would
    /// have to sign in again.
    pub async fn settle(&self) -> Result<()> {
        let running = self.0.lock().running.clone();
        if let Some(running) = running {
            // Only the store matters here, and that is asked next.
            let _ = running.await;
        }
        self.0.save().await
    }

    /// Several callers can wait for one refresh, and it goes on if none does.
    fn refresh(&self, state: &mut State) -> Refresh {
        let start = || {
            let running = Running(self.0.clone());
            let task = tokio::spawn(async move { running.0.renew().await });
            let ended = |e: tokio::task::JoinError| {
                Err(if e.is_panic() {
                    Error::internal(
                        "The access could not be renewed because of an error in this program",
                    )
                } else {
                    Error::cancelled("The program is about to end")
                })
            };
            async move { task.await.unwrap_or_else(ended) }
                .boxed()
                .shared()
        };
        state.running.get_or_insert_with(start).clone()
    }
}

/// Makes room for the next refresh when this one ends, in whatever way.
struct Running(Arc<Inner>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0.lock().running = None;
    }
}

#[async_trait]
impl CredentialSource for OAuthCredentials {
    async fn credential(&self) -> Result<Credential> {
        let refresh = {
            let mut state = self.0.lock();
            if let Some(token) = state
                .token
                .clone()
                .filter(|t| !t.stop.is_past() && !state.unsaved)
            {
                state.used = true;
                if token.replace.is_past() {
                    // Runs by itself. The next caller gets the new one.
                    drop(self.refresh(&mut state));
                }
                return Ok(token.credential());
            }
            self.refresh(&mut state)
        };
        let token = refresh.await?;
        self.0.lock().used = true;
        Ok(token.credential())
    }

    /// Several connections can use one token, and each reports it when it is rejected. By then there may
    /// be a new one, which stays if nobody has tried it yet.
    async fn invalidate(&self) {
        let mut state = self.0.lock();
        if state.used {
            state.token = None;
        }
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs once at a time, and nothing else changes the grant.
    async fn renew(&self) -> Result<Token> {
        self.save().await?;
        let grant = {
            let mut state = self.lock();
            // This one was only waiting for its refresh token to be saved.
            if let Some(token) = state.token.clone().filter(|t| !t.replace.is_past()) {
                return Ok(token);
            }
            state.may_ask()?;
            state.grant.clone()
        };
        let mut result = grant.refresh(&self.net).await;
        if result.as_ref().is_err_and(|f| f.lost) {
            tracing::debug!("the answer to a token refresh was lost, asking again");
            result = grant.refresh(&self.net).await;
        }
        let tokens = match result {
            Ok(tokens) => tokens,
            Err(Failure { error, refused, .. }) => {
                let mut state = self.lock();
                if refused {
                    state.token = None;
                }
                let pause = if refused {
                    Some(PAUSE)
                } else {
                    error.retry_after.map(|d| d.min(PAUSE))
                };
                state.pause = pause.map(|d| (Instant::now() + d, error.clone()));
                return Err(error);
            }
        };
        let token = Token::new(&tokens);
        {
            let mut state = self.lock();
            let old = state.grant.refresh_token.expose_secret();
            if let Some(new) = tokens.refresh.filter(|new| new.expose_secret() != old) {
                state.grant.refresh_token = new;
                state.unsaved = true;
            }
            state.token = Some(token.clone());
            state.used = false;
        }
        self.save().await?;
        Ok(token)
    }

    /// Makes the present grant safe, if it is not.
    async fn save(&self) -> Result<()> {
        let grant = {
            let state = self.lock();
            if !state.unsaved {
                return Ok(());
            }
            state.grant.clone()
        };
        self.store.save(&grant).await?;
        let mut state = self.lock();
        if state.grant.refresh_token.expose_secret() == grant.refresh_token.expose_secret() {
            state.unsaved = false;
        }
        Ok(())
    }
}

impl fmt::Debug for OAuthCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("OAuthCredentials")
            .field(&self.0.lock().grant)
            .finish()
    }
}
