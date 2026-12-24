//! Signing in: which way, with what, and above all not too often.
//!
//! Exchange accounts are Windows accounts, and Windows locks an account for everybody after a few
//! wrong passwords, often five. So a password that is not known to work is sent on one connection
//! while the others wait for the outcome, and one that was refused is not sent again until it
//! changes or half an hour has passed. The latter is for servers that refuse everybody while their
//! domain controller is away.

mod ntlm;
mod offers;

pub(crate) use ntlm::{Challenge, Fresh, Identity, Negotiate, binding_token};
pub(crate) use offers::Offers;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use pr_types::{Credential, CredentialSource, Error, Result};
use secrecy::{ExposeSecret, SecretString};
use std::hash::{BuildHasher, RandomState};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// How long a refused password is not tried again.
const REFUSED_FOR: Duration = Duration::from_secs(30 * 60);
/// How long a success allows several connections to sign in at once. After a night's sleep all of
/// them come back together, and the password may have been changed in the meantime.
const PROVEN_FOR: Duration = Duration::from_secs(60);

/// How a password travels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scheme {
    /// As the answer to a challenge. The server learns whether it is right, but not what it is.
    Ntlm,
    /// As it is, inside TLS.
    Basic,
}

/// What to sign in with, right now.
pub(crate) enum Key {
    Password(Password),
    /// An OAuth token, as the value of the `Authorization` field.
    Token(Zeroizing<String>),
}

/// A password and how to recognise it without keeping it.
pub(crate) struct Password {
    secret: SecretString,
    mark: u64,
}

/// One account at one server: how it signs in, and whether its password works.
pub(crate) struct Account {
    username: String,
    source: Arc<dyn CredentialSource>,
    memory: Mutex<Memory>,
    /// Held while a password is sent of which nobody knows whether it is right.
    trying: tokio::sync::Mutex<()>,
    /// Marks are of use only in this process.
    marker: RandomState,
}

#[derive(Default)]
struct Memory {
    scheme: Option<Scheme>,
    /// The mark of the password that worked last, and when.
    works: Option<(u64, Instant)>,
    refused: Option<(u64, Instant)>,
}

/// Permission to send a password.
pub(crate) struct Attempt<'a> {
    account: &'a Account,
    mark: u64,
    _alone: Option<tokio::sync::MutexGuard<'a, ()>>,
}

impl Account {
    pub fn new(username: String, source: Arc<dyn CredentialSource>) -> Self {
        Self {
            username: username.trim().to_owned(),
            source,
            memory: Mutex::default(),
            trying: tokio::sync::Mutex::default(),
            marker: RandomState::new(),
        }
    }

    /// As the user entered it.
    pub fn username(&self) -> &str {
        &self.username
    }

    /// The way that worked before.
    pub fn scheme(&self) -> Option<Scheme> {
        self.memory().scheme
    }

    pub fn remember_scheme(&self, scheme: Scheme) {
        self.memory().scheme = Some(scheme);
    }

    /// The current password or token.
    pub async fn key(&self) -> Result<Key> {
        Ok(match self.source.credential().await? {
            Credential::Password(secret) => {
                let mark = self.marker.hash_one(secret.expose_secret());
                Key::Password(Password { secret, mark })
            }
            Credential::Bearer(token) => {
                Key::Token(Zeroizing::new(format!("Bearer {}", token.expose_secret())))
            }
        })
    }

    /// The token was refused. Asks for another one next time.
    pub async fn discard_token(&self) {
        self.source.invalidate().await;
    }

    /// Asks for permission to send this password. Waits while another connection finds out whether
    /// it works, and fails if it is known not to.
    pub async fn attempt(&self, password: &Password) -> Result<Attempt<'_>> {
        let mark = password.mark;
        if self.is_proven(mark) {
            return Ok(Attempt {
                account: self,
                mark,
                _alone: None,
            });
        }
        let alone = self.trying.lock().await;
        let refused = self.memory().refused;
        if refused.is_some_and(|(refused, when)| refused == mark && when.elapsed() < REFUSED_FOR) {
            return Err(refusal());
        }
        let alone = (!self.is_proven(mark)).then_some(alone);
        Ok(Attempt {
            account: self,
            mark,
            _alone: alone,
        })
    }

    fn is_proven(&self, mark: u64) -> bool {
        self.memory()
            .works
            .is_some_and(|(works, when)| works == mark && when.elapsed() < PROVEN_FOR)
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.memory.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The `Authorization` field for [`Scheme::Basic`].
    pub fn basic(&self, password: &Password) -> Zeroizing<String> {
        let pair = Zeroizing::new(format!("{}:{}", self.username, password.expose()));
        let mut field = Zeroizing::new(String::with_capacity(8 + pair.len().div_ceil(3) * 4));
        field.push_str("Basic ");
        STANDARD.encode_string(pair.as_bytes(), &mut field);
        field
    }
}

impl Password {
    pub fn expose(&self) -> &str {
        self.secret.expose_secret()
    }
}

impl Attempt<'_> {
    pub fn succeeded(self) {
        let mut memory = self.account.memory();
        memory.works = Some((self.mark, Instant::now()));
        memory.refused = None;
    }

    /// Returns the error to report.
    pub async fn refused(self) -> Error {
        {
            let mut memory = self.account.memory();
            memory.refused = Some((self.mark, Instant::now()));
            memory.works = memory.works.filter(|(works, _)| *works != self.mark);
        }
        self.account.source.invalidate().await;
        refusal()
    }
}

fn refusal() -> Error {
    Error::auth("The server did not accept the user name or the password")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Changing(Mutex<&'static str>);
    #[async_trait::async_trait]
    impl CredentialSource for Changing {
        async fn credential(&self) -> Result<Credential> {
            Ok(Credential::Password(SecretString::from(
                *self.0.lock().unwrap(),
            )))
        }
        async fn invalidate(&self) {}
    }

    async fn password(account: &Account) -> Password {
        match account.key().await.unwrap() {
            Key::Password(password) => password,
            Key::Token(_) => panic!("not a token"),
        }
    }

    #[tokio::test]
    async fn a_refused_password_is_sent_once_however_many_ask() {
        let source = Arc::new(Changing(Mutex::new("wrong")));
        let account = Arc::new(Account::new("a".into(), source.clone()));
        let sent = Arc::new(AtomicUsize::new(0));
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..20 {
            let (account, sent) = (account.clone(), sent.clone());
            tasks.spawn(async move {
                let password = password(&account).await;
                let attempt = account.attempt(&password).await?;
                sent.fetch_add(1, Ordering::SeqCst);
                tokio::task::yield_now().await;
                Err::<(), _>(attempt.refused().await)
            });
        }
        while let Some(result) = tasks.join_next().await {
            assert_eq!(result.unwrap().unwrap_err().kind, pr_types::ErrorKind::Auth);
        }
        assert_eq!(sent.load(Ordering::SeqCst), 1);

        // Another password gets its chance, and then nobody has to wait.
        *source.0.lock().unwrap() = "right";
        let right = password(&account).await;
        account.attempt(&right).await.unwrap().succeeded();
        let first = account.attempt(&right).await.unwrap();
        let second = account.attempt(&right).await.unwrap();
        first.succeeded();
        // A password that worked and does no more is not repeated either.
        second.refused().await;
        assert!(account.attempt(&right).await.is_err());
    }

    #[tokio::test]
    async fn an_abandoned_attempt_lets_the_next_one_try() {
        let account = Account::new("a".into(), Arc::new(Changing(Mutex::new("p"))));
        let password = password(&account).await;
        drop(account.attempt(&password).await.unwrap());
        let next = account.attempt(&password);
        assert!(
            tokio::time::timeout(Duration::from_secs(5), next)
                .await
                .unwrap()
                .is_ok()
        );
    }

    #[tokio::test]
    async fn basic_is_base64_of_name_and_password() {
        let account = Account::new(" CORP\\eva ".into(), Arc::new(Changing(Mutex::new("p:ä"))));
        let password = password(&account).await;
        assert_eq!(*account.basic(&password), "Basic Q09SUFxldmE6cDrDpA==");
    }
}
