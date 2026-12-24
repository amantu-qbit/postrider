//! Access tokens of a running account: never two refreshes at once, never a lost refresh token.

mod common;

use async_trait::async_trait;
use common::{
    Reply, World,
    oauth::{Fate, Service},
};
use futures_util::future::join_all;
use pr_discover::{Grant, OAuthCredentials, TokenStore};
use pr_net::NetContext;
use pr_types::{
    AccountConfig, AuthMethod, Credential, CredentialSource, Error, ErrorKind, Incoming,
    OAuthProvider, Outgoing, Result, ServerConfig, SignIn, TlsMode,
};
use rand::{RngExt, SeedableRng, rngs::StdRng};
use secrecy::{ExposeSecret, SecretString};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::time::{sleep, timeout};

const LOGIN: &str = "login.example.com";

fn config(host: &str) -> AccountConfig {
    let server = |port| ServerConfig {
        host: host.into(),
        port,
        tls: TlsMode::Implicit,
        username: "jo@example.com".into(),
        auth: AuthMethod::Auto,
    };
    AccountConfig {
        incoming: Incoming::Imap {
            server: server(993),
        },
        outgoing: Outgoing::Smtp {
            server: server(465),
        },
        sieve: None,
        sign_in: SignIn::Oauth {
            provider: OAuthProvider::Custom {
                issuer: format!("https://{LOGIN}"),
            },
        },
    }
}

/// Remembers the grant like the vault does, and can have a bad day.
struct Store {
    kept: Mutex<Value>,
    delay: Duration,
    /// So many of the next attempts fail.
    failures: Mutex<usize>,
    panics: Mutex<usize>,
    /// How often it was asked to save something, and how often it did.
    asked: Mutex<usize>,
    saved: Mutex<usize>,
}

impl Store {
    fn new(refresh_token: &str) -> Self {
        let kept = json!({
            "provider": { "type": "custom", "issuer": format!("https://{LOGIN}") },
            "client_id": "client", "client_secret": null, "token_endpoint": format!("https://{LOGIN}/token"),
            "revocation_endpoint": null, "scope": null, "resources": [], "trusted": { "hosts": [], "domain": null },
            "refresh_token": refresh_token,
        });
        Self {
            kept: Mutex::new(kept),
            delay: Duration::ZERO,
            failures: Mutex::default(),
            panics: Mutex::default(),
            asked: Mutex::default(),
            saved: Mutex::default(),
        }
    }

    fn grant(&self) -> Grant {
        Grant::from_secret(&self.kept.lock().unwrap().to_string().into()).unwrap()
    }

    fn refresh_token(&self) -> String {
        self.kept.lock().unwrap()["refresh_token"]
            .as_str()
            .unwrap()
            .to_owned()
    }
}

fn one_less(count: &Mutex<usize>) -> bool {
    let mut count = count.lock().unwrap();
    let left = *count > 0;
    *count = count.saturating_sub(1);
    left
}

#[async_trait]
impl TokenStore for Store {
    async fn save(&self, grant: &Grant) -> Result<()> {
        *self.asked.lock().unwrap() += 1;
        sleep(self.delay).await;
        assert!(!one_less(&self.panics), "the store is broken");
        if one_less(&self.failures) {
            return Err(Error::storage("The disk is full"));
        }
        *self.kept.lock().unwrap() =
            serde_json::from_str(grant.to_secret().expose_secret()).unwrap();
        *self.saved.lock().unwrap() += 1;
        Ok(())
    }
}

struct Account {
    world: World,
    service: Service,
    store: Arc<Store>,
    credentials: OAuthCredentials,
}

impl Account {
    /// That has signed in before, as after a start of the program.
    async fn new() -> Self {
        Self::with(Store::new("refresh-0")).await
    }

    async fn with(store: Store) -> Self {
        let world = World::new();
        let service = Service::new(LOGIN, "").at(&world, &[LOGIN]);
        service.state().refresh_tokens.insert(store.refresh_token());
        let store = Arc::new(store);
        let credentials = after_start(world.net().await, &store).unwrap();
        Self {
            world,
            service,
            store,
            credentials,
        }
    }

    async fn token(&self) -> Result<String> {
        token(&self.credentials).await
    }

    /// Somebody wants a token, but leaves when this has happened.
    async fn is_left_when(&self, is_so: impl Fn() -> bool) {
        tokio::select! {
            token = self.token() => panic!("{token:?}"),
            () = soon(is_so) => {}
        }
    }

    /// How often the service was asked for tokens.
    fn asked(&self) -> usize {
        self.service.state().asked.len()
    }

    fn next(&self, fates: impl IntoIterator<Item = Fate>) {
        self.service.state().next.extend(fates);
    }
}

fn after_start(net: NetContext, store: &Arc<Store>) -> Result<OAuthCredentials> {
    OAuthCredentials::new(
        net,
        &config("imap.example.com"),
        store.grant(),
        store.clone(),
    )
}

async fn token(credentials: &OAuthCredentials) -> Result<String> {
    match credentials.credential().await? {
        Credential::Bearer(token) => Ok(token.expose_secret().to_owned()),
        Credential::Password(_) => panic!("this is a token"),
    }
}

/// Waits until it is so.
async fn soon(is_so: impl Fn() -> bool) {
    let wait = async {
        while !is_so() {
            sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(Duration::from_secs(10), wait).await.unwrap();
}

fn no(error: &str) -> Fate {
    Fate::Is(Reply::json(
        400,
        json!({ "error": error, "error_description": "jo@example.com" }),
    ))
}

#[tokio::test]
async fn any_number_of_callers_cause_one_refresh() {
    let account = Account::new().await;
    account.next([Fate::Slow(Duration::from_millis(200))]);
    let tokens = join_all((0..50).map(|_| account.token())).await;
    let tokens: HashSet<_> = tokens.into_iter().map(Result::unwrap).collect();
    assert_eq!((tokens.len(), account.asked()), (1, 1));
    // And later ones none.
    assert!(tokens.contains(&account.token().await.unwrap()));
    assert_eq!(account.asked(), 1);
    let form = &account.service.state().asked[0];
    assert_eq!(form["refresh_token"], "refresh-0");
    assert!(
        !form.contains_key("scope"),
        "the user may have agreed to less than was asked for"
    );
}

#[tokio::test]
async fn a_new_refresh_token_is_safe_before_anybody_gets_the_access_token() {
    let store = Store {
        delay: Duration::from_millis(100),
        ..Store::new("refresh-0")
    };
    let account = Account::with(store).await;
    account.token().await.unwrap();
    assert!(
        account
            .service
            .state()
            .refresh_tokens
            .contains(&account.store.refresh_token())
    );
    // One that stays the same is not saved again.
    account.service.state().rotates = false;
    account.credentials.invalidate().await;
    account.token().await.unwrap();
    assert_eq!(
        (account.asked(), *account.store.saved.lock().unwrap()),
        (2, 1)
    );
}

#[tokio::test]
async fn a_store_that_fails_costs_nothing_but_time() {
    let account = Account::new().await;
    *account.store.failures.lock().unwrap() = 2;
    for _ in 0..2 {
        assert_eq!(account.token().await.unwrap_err().kind, ErrorKind::Storage);
    }
    let token = account.token().await.unwrap();
    assert_eq!(account.service.state().access_tokens, [token]);
    assert_eq!(account.asked(), 1, "the refresh token was not used again");
    assert!(
        account
            .service
            .state()
            .refresh_tokens
            .contains(&account.store.refresh_token())
    );
}

#[tokio::test]
async fn an_error_in_the_store_does_not_block_the_account() {
    let account = Account::new().await;
    *account.store.panics.lock().unwrap() = 1;
    assert_eq!(account.token().await.unwrap_err().kind, ErrorKind::Internal);
    account.token().await.unwrap();
    assert_eq!(account.asked(), 1);
}

#[tokio::test]
async fn callers_can_go_away_at_any_moment() {
    let store = Store {
        delay: Duration::from_millis(300),
        ..Store::new("refresh-0")
    };
    let account = Account::with(store).await;
    account.next([Fate::Slow(Duration::from_millis(300))]);
    // During the request, and while the store is busy.
    account.is_left_when(|| account.asked() == 1).await;
    let is_saving = || *account.store.asked.lock().unwrap() == 1;
    account.is_left_when(is_saving).await;
    account.token().await.unwrap();
    assert_eq!(account.asked(), 1);
    // Nor does it matter if nobody is left at all.
    account.next([Fate::Slow(Duration::from_millis(300))]);
    account.credentials.invalidate().await;
    account.is_left_when(|| account.asked() == 2).await;
    let Account {
        service,
        store,
        credentials,
        ..
    } = account;
    drop(credentials);
    let is_safe = || {
        let state = service.state();
        state.asked.len() == 2 && state.refresh_tokens.contains(&store.refresh_token())
    };
    soon(is_safe).await;
}

#[tokio::test]
async fn before_the_program_ends_a_new_refresh_token_is_saved() {
    let store = Store {
        delay: Duration::from_millis(100),
        ..Store::new("refresh-0")
    };
    let account = Account::with(store).await;
    account.next([Fate::Slow(Duration::from_millis(300))]);
    *account.store.failures.lock().unwrap() = 1;
    account.is_left_when(|| account.asked() == 1).await;
    account.credentials.settle().await.unwrap();
    assert!(
        account
            .service
            .state()
            .refresh_tokens
            .contains(&account.store.refresh_token())
    );
    // With nothing to do it does nothing.
    account.credentials.settle().await.unwrap();
    assert_eq!(
        (account.asked(), *account.store.saved.lock().unwrap()),
        (1, 1)
    );
}

#[tokio::test]
async fn the_answer_can_get_lost() {
    // With a service that accepts the old token once more, nobody notices.
    let account = Account::new().await;
    account.service.state().forgives = true;
    account.next([Fate::Lost]);
    account.token().await.unwrap();
    assert_eq!(account.asked(), 2);
    assert!(
        account
            .service
            .state()
            .refresh_tokens
            .contains(&account.store.refresh_token())
    );
    // With a strict one the user has to sign in again.
    let account = Account::new().await;
    account.next([Fate::Lost]);
    assert_eq!(account.token().await.unwrap_err().kind, ErrorKind::Auth);
    // If nothing arrives twice, nothing is certain, so it can be tried later.
    let account = Account::new().await;
    account.next([Fate::Is(Reply::lost()), Fate::Is(Reply::lost())]);
    assert!(account.token().await.unwrap_err().kind.is_transient());
    account.token().await.unwrap();
}

#[tokio::test]
async fn a_crash_after_the_refresh_leaves_the_account_usable_or_says_so() {
    for forgives in [true, false] {
        let account = Account::with(Store {
            delay: Duration::from_secs(60),
            ..Store::new("refresh-0")
        })
        .await;
        account.service.state().forgives = forgives;
        // The service has replaced the token, and the program ends before the new one is saved.
        let is_saving = || *account.store.asked.lock().unwrap() == 1;
        account.is_left_when(is_saving).await;
        assert_eq!(
            (account.asked(), account.store.refresh_token().as_str()),
            (1, "refresh-0")
        );
        let store = Arc::new(Store::new(&account.store.refresh_token()));
        let again = after_start(account.world.net().await, &store).unwrap();
        let result = token(&again).await;
        assert_eq!(
            result.map_err(|e| e.kind).err(),
            (!forgives).then_some(ErrorKind::Auth)
        );
    }
    // Saved, but nobody has seen the access token.
    let account = Account::new().await;
    account.token().await.unwrap();
    let again = after_start(account.world.net().await, &account.store).unwrap();
    token(&again).await.unwrap();
    assert!(
        account
            .service
            .state()
            .refresh_tokens
            .contains(&account.store.refresh_token())
    );
}

#[tokio::test]
async fn sign_in_again_and_try_later_are_told_apart() {
    for (error, kind) in [
        ("invalid_grant", ErrorKind::Auth),
        ("invalid_client", ErrorKind::Auth),
        ("access_denied", ErrorKind::Permission),
        ("interaction_required", ErrorKind::Auth),
    ] {
        let account = Account::new().await;
        account.next([no(error)]);
        let e = account.token().await.unwrap_err();
        assert_eq!(e.kind, kind, "{error}");
        assert!(!e.message.contains('@') && e.detail.is_some_and(|d| d.contains(error)));
        // It would not help to ask all the time.
        account.credentials.invalidate().await;
        assert_eq!(account.token().await.unwrap_err().kind, kind);
        assert_eq!(account.asked(), 1);
    }
    for (fate, kind) in [
        (no("temporarily_unavailable"), ErrorKind::Network),
        (Fate::Is(Reply::new(500, "")), ErrorKind::Network),
        // A page of a firewall says nothing about the account.
        (
            Fate::Is(Reply::new(403, "<html>blocked")),
            ErrorKind::Network,
        ),
        (
            Fate::Is(Reply::redirect("https://hotel.test/pay")),
            ErrorKind::Network,
        ),
    ] {
        let account = Account::new().await;
        account.next([fate]);
        let e = account.token().await.unwrap_err();
        assert_eq!(e.kind, kind, "{e:?}");
        assert_eq!(e.retry_after, None);
        account.token().await.unwrap();
        assert_eq!(account.asked(), 2);
    }
}

#[tokio::test]
async fn a_provider_that_wants_to_be_left_alone_is() {
    let account = Account::new().await;
    let busy = |seconds| Fate::Is(Reply::new(429, "").with("Retry-After", seconds));
    account.next([busy("3")]);
    let e = account.token().await.unwrap_err();
    assert_eq!(
        (e.kind, e.retry_after),
        (ErrorKind::RateLimited, Some(Duration::from_secs(3)))
    );
    sleep(Duration::from_millis(300)).await;
    let e = account.token().await.unwrap_err();
    let left = e.retry_after.unwrap();
    assert!(left < Duration::from_millis(2800), "{left:?}");
    assert_eq!(account.asked(), 1);
    sleep(left).await;
    account.token().await.unwrap();
    // It cannot ask for ever.
    account.credentials.invalidate().await;
    account.next([busy("99999999999")]);
    account.token().await.unwrap_err();
    let e = account.token().await.unwrap_err();
    assert!(e.retry_after.is_some_and(|d| d < Duration::from_secs(300)));
}

#[tokio::test]
async fn a_rejected_token_is_replaced_once() {
    let account = Account::new().await;
    let first = account.token().await.unwrap();
    // Ten connections had it, and all of them were thrown out.
    let tokens = join_all((0..10).map(|_| async {
        account.credentials.invalidate().await;
        account.token().await.unwrap()
    }));
    let tokens: HashSet<_> = tokens.await.into_iter().collect();
    assert!(tokens.len() == 1 && !tokens.contains(&first));
    assert_eq!(account.asked(), 2);
}

#[tokio::test]
async fn a_token_that_nobody_has_tried_yet_is_not_thrown_away() {
    let account = Account::new().await;
    account.token().await.unwrap();
    account.credentials.invalidate().await;
    // The caller leaves, but the new token comes.
    account.next([Fate::Slow(Duration::from_millis(300))]);
    account.is_left_when(|| account.asked() == 2).await;
    account.credentials.settle().await.unwrap();
    // This is about the first one.
    account.credentials.invalidate().await;
    account.token().await.unwrap();
    assert_eq!(account.asked(), 2);
}

#[tokio::test]
async fn nobody_waits_for_the_replacement_of_a_token_that_is_still_good() {
    let account = Account::new().await;
    account.service.state().lifetime = json!(6);
    let first = account.token().await.unwrap();
    sleep(Duration::from_millis(4100)).await;
    // Two thirds of its life are over. The provider takes its time.
    account.service.state().lifetime = json!("3600");
    account.next([Fate::Slow(Duration::from_millis(1500))]);
    let started = Instant::now();
    for _ in 0..5 {
        assert_eq!(account.token().await.unwrap(), first);
    }
    assert!(
        started.elapsed() < Duration::from_millis(1200),
        "{:?}",
        started.elapsed()
    );
    // The new one comes although nobody asks for a token any more.
    soon(|| account.asked() == 2).await;
    account.credentials.settle().await.unwrap();
    let second = account.token().await.unwrap();
    assert!(second != first && account.asked() == 2);
    // The first would be dead by now.
    sleep(Duration::from_millis(1500)).await;
    assert_eq!(account.token().await.unwrap(), second);
}

#[tokio::test]
async fn a_provider_that_is_down_goes_unnoticed_while_the_token_is_good() {
    let account = Account::new().await;
    account.service.state().lifetime = json!(6);
    let first = account.token().await.unwrap();
    sleep(Duration::from_millis(4100)).await;
    account.next((0..3).map(|_| Fate::Is(Reply::new(503, ""))));
    for _ in 0..3 {
        assert_eq!(account.token().await.unwrap(), first);
        sleep(Duration::from_millis(50)).await;
    }
    // After its end it is not used any more.
    sleep(Duration::from_millis(1500)).await;
    account.service.state().next.clear();
    account.next([Fate::Is(Reply::new(503, ""))]);
    assert_eq!(account.token().await.unwrap_err().kind, ErrorKind::Network);
    assert_ne!(account.token().await.unwrap(), first);
}

#[tokio::test]
async fn a_server_that_rejects_every_token_does_not_cause_endless_refreshes() {
    let account = Account::new().await;
    let mut last = Ok(String::new());
    for _ in 0..30 {
        account.credentials.invalidate().await;
        last = account.token().await;
    }
    assert!(account.asked() <= 8, "{}", account.asked());
    let e = last.unwrap_err();
    assert_eq!(e.kind, ErrorKind::RateLimited);
    assert!(
        e.retry_after
            .is_some_and(|d| d <= Duration::from_secs(60) && d >= Duration::from_secs(30)),
        "{e:?}"
    );
}

#[tokio::test]
async fn tokens_are_not_handed_out_for_other_servers() {
    let world = World::new();
    let store = Arc::new(Store::new("refresh-0"));
    let new = |config: &AccountConfig, net| {
        OAuthCredentials::new(net, config, store.grant(), store.clone())
    };
    let net = world.net().await;
    assert!(new(&config("mail.example.com"), net.clone()).is_ok());
    for bad in ["imap.evil.test", "example.com.evil.test", "imap.gmail.com"] {
        assert_eq!(
            new(&config(bad), net.clone()).unwrap_err().kind,
            ErrorKind::Permission,
            "{bad}"
        );
    }
    let mut password = config("mail.example.com");
    password.sign_in = SignIn::Password;
    assert!(new(&password, net).is_err());
}

#[test]
fn nothing_secret_is_shown() {
    let store = Store::new("refresh-0");
    assert!(!format!("{:?}", store.grant()).contains("refresh-0"));
    let e =
        Grant::from_secret(&SecretString::from("{\"refresh_token\":\"refresh-0\"")).unwrap_err();
    assert!(!format!("{e:?}").contains("refresh-0"));
}

/// Everything at once: callers that come, go away and complain, a store with bad days, a service that is
/// slow, fails or loses answers. In half of the rounds it takes back all access as soon as it sees an
/// old refresh token. In the others it accepts one, and answers get lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whatever_happens_no_refresh_token_is_used_twice_or_lost() {
    let seed: u64 = rand::rng().random();
    println!("seed {seed}");
    let mut rng = StdRng::seed_from_u64(seed);
    let (mut refreshes, mut handed_out) = (0, 0);
    for round in 0.. {
        // On a busy machine many callers leave before anything has happened. Then there are more rounds.
        if round >= 60 && refreshes > 100 && handed_out > 100 {
            println!("{refreshes} refreshes and {handed_out} tokens handed out in {round} rounds");
            break;
        }
        assert!(round < 1000, "{refreshes} refreshes prove nothing");
        let store = Store {
            delay: Duration::from_millis(rng.random_range(0..4)),
            ..Store::new("refresh-0")
        };
        let account = Account::with(store).await;
        let forgives = round % 2 == 1;
        account.service.state().forgives = forgives;
        for _ in 0..rng.random_range(5..40) {
            match rng.random_range(0..12) {
                0..4 => account.credentials.invalidate().await,
                4 => *account.store.failures.lock().unwrap() = rng.random_range(1..3),
                5 => account.next([Fate::Slow(Duration::from_millis(rng.random_range(0..10)))]),
                6 => account.next([Fate::Is(Reply::new(500, ""))]),
                7 if forgives => account.next([Fate::Lost]),
                _ => {
                    let callers = (0..rng.random_range(1..6)).map(|_| {
                        // Every other one waits for longer than any answer takes, or on a slow computer nobody gets one.
                        let patience = Duration::from_millis(match rng.random_range(0..24) {
                            short @ 0..12 => short,
                            _ => 2_000,
                        });
                        timeout(patience, account.token())
                    });
                    for token in join_all(callers.collect::<Vec<_>>())
                        .await
                        .into_iter()
                        .flatten()
                        .flatten()
                    {
                        handed_out += 1;
                        assert!(account.service.state().access_tokens.contains(&token));
                        // What came with it is safe.
                        let kept = account.store.refresh_token();
                        assert!(
                            account.service.state().refresh_tokens.contains(&kept),
                            "round {round}"
                        );
                    }
                }
            }
        }
        *account.store.failures.lock().unwrap() = 0;
        account.credentials.settle().await.unwrap();
        account.service.state().next.clear();
        let state = account.service.state();
        // At a strict service a second use would have ended everything.
        let used: Vec<_> = state
            .asked
            .iter()
            .map(|form| form["refresh_token"].clone())
            .collect();
        let kept = account.store.refresh_token();
        let is_good = state.refresh_tokens.contains(&kept)
            || forgives && state.old_refresh_tokens.contains(&kept);
        assert!(is_good, "round {round}: {kept} after {used:?}");
        refreshes += used.len();
    }
}
