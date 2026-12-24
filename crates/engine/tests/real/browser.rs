use crate::desk::*;
use crate::service::Service;
use crate::tiny::{Authority, Tiny};
use pr_testbed::{Testbed, User};
use pr_types::api::*;
use pr_types::*;
use std::time::{Duration, Instant};

fn provider(tb: &Testbed) -> OAuthProvider {
    OAuthProvider::Custom {
        // By this name it knows itself, which is checked (RFC 8414, 3.3).
        issuer: format!("https://localhost:{}", tb.oauth().https),
    }
}

/// The engine of a build that has a client id for the testbed.
async fn desk(tb: &Testbed) -> Desk {
    let client = OAuthClient {
        provider: provider(tb),
        client_id: "postrider-test".into(),
        client_secret: None,
    };
    Desk::trusting(std::fs::read(tb.ca_file()).unwrap(), vec![client]).await
}

fn with_browser(tb: &Testbed, mut config: AccountConfig) -> AccountConfig {
    config.sign_in = SignIn::Oauth {
        provider: provider(tb),
    };
    // Nobody can agree to a server without a name.
    if let Incoming::Imap { server } | Incoming::Pop3 { server, .. } = &mut config.incoming {
        server.host = "localhost".into();
    }
    if let Outgoing::Smtp { server } = &mut config.outgoing {
        server.host = "localhost".into();
    }
    config
}

async fn start(d: &Desk, user: &User, config: &AccountConfig) -> ApiResult<OAuthStartRes> {
    d.engine
        .accounts_oauth_start(OAuthStartReq {
            email: user.name.clone(),
            config: config.clone(),
        })
        .await
}

/// What the interface hears about a sign-in.
async fn outcome(d: &mut Desk, flow: &str) -> Option<ApiError> {
    d.event("the end of the sign-in", |e| match e {
        AppEvent::Oauth { flow: f, error } if f == flow => Some(error.clone()),
        _ => None,
    })
    .await
}

fn signed_in(user: &User, config: &AccountConfig, flow: &str) -> AddAccountReq {
    AddAccountReq {
        password: None,
        oauth_flow: Some(flow.into()),
        ..request(user, config.clone())
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_signs_in_through_the_browser_and_stays_signed_in() {
    let Some(tb) = testbed() else { return };
    let user = tb.user("engine-oauth");
    tb.deliver(&user, &mail("Here"));
    let config = with_browser(&tb, pop3(&tb, &user));
    let mut d = desk(&tb).await;

    let started = start(&d, &user, &config).await.unwrap();
    assert_eq!(
        *d.desktop.opened.lock().unwrap(),
        std::slice::from_ref(&started.auth_url)
    );
    assert_eq!(outcome(&mut d, &started.flow).await, None);
    d.event("the window comes to the front", |e| {
        (*e == AppEvent::Focus).then_some(())
    })
    .await;

    // A wrong setting does not cost the sign-in.
    let mut wrong = config.clone();
    wrong.outgoing = Outgoing::Smtp {
        server: server("localhost", 1, &user.name),
    };
    let e = d
        .engine
        .accounts_add(signed_in(&user, &wrong, &started.flow))
        .await
        .unwrap_err();
    assert_eq!(
        (e.kind, e.server),
        (ErrorKind::Network, Some(ServerPart::Outgoing))
    );
    let account = d
        .engine
        .accounts_add(signed_in(&user, &config, &started.flow))
        .await
        .unwrap();
    d.until_inbox(account.id, 1).await;

    // It is good for one account.
    let req = UpdateAccountReq {
        oauth_flow: Some(started.flow),
        ..change(account.id)
    };
    assert_eq!(d.update(req).await.unwrap_err().kind, ErrorKind::NotFound);

    // Each start needs a new access token, and gets a new refresh token with it. The old one does not work
    // a second time, so one that was not stored would show here.
    for _ in 0..3 {
        d.restart().await;
        d.until_idle(account.id).await;
    }
    // Also if the user quits in the same moment.
    for n in 0..10 {
        d.restart().await;
        tokio::time::sleep(Duration::from_millis(n * 5)).await;
    }
    d.restart().await;
    d.until_idle(account.id).await;

    // Another sign-in takes the place of the first.
    let again = start(&d, &user, &config).await.unwrap();
    assert_eq!(outcome(&mut d, &again.flow).await, None);
    d.update(UpdateAccountReq {
        oauth_flow: Some(again.flow),
        ..change(account.id)
    })
    .await
    .unwrap();
    d.restart().await;
    d.until_idle(account.id).await;
    d.remove(account.id).await;
    d.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_belongs_to_the_address_and_ends_when_nobody_wants_it() {
    let Some(tb) = testbed() else { return };
    let (user, other) = (tb.user("engine-oauth-a"), tb.user("engine-oauth-b"));
    let config = with_browser(&tb, pop3(&tb, &user));
    let mut d = desk(&tb).await;
    let mood = |d: &Desk, mood| *d.desktop.mood.lock().unwrap() = mood;

    let mine = start(&d, &user, &config).await.unwrap().flow;
    assert_eq!(outcome(&mut d, &mine).await, None);
    let for_other = signed_in(&other, &with_browser(&tb, pop3(&tb, &other)), &mine);
    assert_eq!(
        d.engine.accounts_add(for_other).await.unwrap_err().kind,
        ErrorKind::NotFound
    );

    // The user changes their mind.
    mood(&d, Mood::Refuses);
    let flow = start(&d, &user, &config).await.unwrap().flow;
    assert_eq!(
        outcome(&mut d, &flow).await.unwrap().kind,
        ErrorKind::Permission
    );
    // The one before was given up with this.
    assert_eq!(
        d.engine
            .accounts_add(signed_in(&user, &config, &mine))
            .await
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );

    // Without a browser the address is there to be copied, and works.
    mood(&d, Mood::HasNoBrowser);
    let started = start(&d, &user, &config).await.unwrap();
    let net = pr_net::NetContext::new(pr_net::NetOptions {
        extra_roots: pr_net::roots_from_pem(&std::fs::read(tb.ca_file()).unwrap()).unwrap(),
        ..Default::default()
    });
    visit(&net.unwrap(), &started.auth_url, &Mood::Agrees).await;
    assert_eq!(outcome(&mut d, &started.flow).await, None);

    // Given up: nobody listens on this computer any more, and nothing is said.
    mood(&d, Mood::Waits);
    let port = |started: &OAuthStartRes| {
        let page = url::Url::parse(&started.auth_url).unwrap();
        let back = page
            .query_pairs()
            .find(|(k, _)| k == "redirect_uri")
            .unwrap()
            .1
            .into_owned();
        url::Url::parse(&back).unwrap().port().unwrap()
    };
    let is_open = async |port| {
        tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok()
    };
    let first = start(&d, &user, &config).await.unwrap();
    assert!(is_open(port(&first)).await);
    d.engine
        .accounts_oauth_cancel(OAuthFlowRef {
            flow: first.flow.clone(),
        })
        .await
        .unwrap();
    d.engine
        .accounts_oauth_cancel(OAuthFlowRef {
            flow: first.flow.clone(),
        })
        .await
        .unwrap();
    d.until("nobody listens", async || !is_open(port(&first)).await)
        .await;
    // Starting again ends the attempt before, and so does the end of the program.
    let second = start(&d, &user, &config).await.unwrap();
    let third = start(&d, &user, &config).await.unwrap();
    d.until("nobody listens", async || !is_open(port(&second)).await)
        .await;
    assert!(is_open(port(&third)).await);
    d.engine.stop().await;
    assert!(!is_open(port(&third)).await);
}

#[tokio::test(flavor = "multi_thread")]
async fn whoever_comes_back_to_a_locked_program_is_not_signed_in() {
    let Some(tb) = testbed() else { return };
    let user = tb.user("engine-oauth-lock");
    let config = with_browser(&tb, pop3(&tb, &user));
    let mut d = desk(&tb).await;
    let flow = start(&d, &user, &config).await.unwrap().flow;
    assert_eq!(outcome(&mut d, &flow).await, None);
    let passphrase = "correct horse battery staple";
    let req = SetPassphraseReq {
        current: None,
        new: Some(passphrase.into()),
    };
    d.engine.app_set_passphrase(req).await.unwrap();
    d.engine.app_lock(Empty {}).await.unwrap();
    assert_eq!(
        start(&d, &user, &config).await.unwrap_err().kind,
        ErrorKind::Locked
    );
    d.engine
        .app_unlock(UnlockReq {
            passphrase: passphrase.into(),
        })
        .await
        .unwrap();
    let e = d
        .engine
        .accounts_add(signed_in(&user, &config, &flow))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::NotFound);
}

/// An account on servers of our own.
struct Own {
    service: Service,
    tiny: Tiny,
    d: Desk,
    config: AccountConfig,
}

const ANNA: &str = "anna@example.org";

impl Own {
    async fn new() -> Self {
        let ca = Authority::new();
        let service = Service::new(&ca.issue()).await;
        let tiny = Tiny::trusting(&service, &ca.issue()).await;
        let provider = OAuthProvider::Custom {
            issuer: service.issuer.clone(),
        };
        let client = OAuthClient {
            provider: provider.clone(),
            client_id: "postrider-test".into(),
            client_secret: None,
        };
        let config = AccountConfig {
            incoming: Incoming::Pop3 {
                server: server("localhost", tiny.pop, ANNA),
                keep_days: None,
            },
            outgoing: Outgoing::Smtp {
                server: server("localhost", tiny.smtp, ANNA),
            },
            sieve: None,
            sign_in: SignIn::Oauth { provider },
        };
        Self {
            service,
            tiny,
            d: Desk::trusting(ca.pem, vec![client]).await,
            config,
        }
    }

    async fn sign_in(&mut self) -> (String, Option<ApiError>) {
        let req = OAuthStartReq {
            email: ANNA.into(),
            config: self.config.clone(),
        };
        let flow = self.d.engine.accounts_oauth_start(req).await.unwrap().flow;
        let error = outcome(&mut self.d, &flow).await;
        (flow, error)
    }

    async fn add(&self, flow: &str) -> ApiResult<Account> {
        let req = AddAccountReq {
            email: ANNA.into(),
            name: String::new(),
            display_name: String::new(),
            color: None,
            config: self.config.clone(),
            password: None,
            smtp_password: None,
            oauth_flow: Some(flow.into()),
        };
        self.d.engine.accounts_add(req).await
    }
}

/// The provider has thrown the old token away when it sends the new one, and the program ends just then.
#[tokio::test(flavor = "multi_thread")]
async fn quitting_while_a_sign_in_is_renewed_does_not_lose_it() {
    let mut own = Own::new().await;
    let (flow, error) = own.sign_in().await;
    assert_eq!(error, None);
    let id = own.add(&flow).await.unwrap().id;
    own.d.until_idle(id).await;
    own.service.state().delay = Duration::from_millis(200);
    let before = own.service.state().renewed;
    for n in 0..25 {
        own.d.restart().await;
        tokio::time::sleep(Duration::from_millis(n * 12)).await;
    }
    let renewed = own.service.state().renewed - before;
    own.d.restart().await;
    own.d.until_idle(id).await;
    println!("renewed {renewed} times in 25 starts");
    assert!(renewed > 0);
    own.d.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sign_in_that_is_given_up_is_given_back() {
    let mut own = Own::new().await;
    let (flow, _) = own.sign_in().await;
    let token = own.service.valid(ANNA).unwrap();
    own.d
        .engine
        .accounts_oauth_cancel(OAuthFlowRef { flow: flow.clone() })
        .await
        .unwrap();
    own.d
        .until("the permission is gone", async || {
            own.service.state().revoked == [token.clone()]
        })
        .await;
    assert_eq!(own.add(&flow).await.unwrap_err().kind, ErrorKind::NotFound);

    // Not if an account lives on the same permission: with some providers it would end as well.
    let (flow, _) = own.sign_in().await;
    let id = own.add(&flow).await.unwrap().id;
    let (flow, _) = own.sign_in().await;
    own.d
        .engine
        .accounts_oauth_cancel(OAuthFlowRef { flow })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(own.service.state().revoked.len(), 1);

    // With the account the permission goes, but nobody waits for that.
    let (flow, _) = own.sign_in().await;
    own.d
        .update(UpdateAccountReq {
            oauth_flow: Some(flow),
            ..change(id)
        })
        .await
        .unwrap();
    own.d.until_idle(id).await;
    let token = own.service.valid(ANNA).unwrap();
    own.service.state().delay = Duration::from_secs(3);
    let start = Instant::now();
    own.d.remove(id).await;
    assert!(start.elapsed() < Duration::from_secs(3) && own.service.state().revoked.len() == 1);
    own.d
        .until("the permission is gone", async || {
            own.service.state().revoked.last() == Some(&token)
        })
        .await;
    assert_eq!(own.service.valid(ANNA), None);
    own.d.engine.stop().await;
    own.d
        .until("nobody stays connected", async || own.tiny.open() == 0)
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn somebody_else_cannot_sign_in_for_this_address() {
    let mut own = Own::new().await;
    *own.d.desktop.mood.lock().unwrap() = Mood::IsSomebodyElse("ben@example.org".into());
    let (flow, error) = own.sign_in().await;
    assert_eq!(error.unwrap().kind, ErrorKind::Invalid);
    assert_eq!(own.add(&flow).await.unwrap_err().kind, ErrorKind::NotFound);
}

/// Neither for the check nor later.
#[tokio::test(flavor = "multi_thread")]
async fn tokens_go_to_the_servers_the_user_has_agreed_to_and_to_no_other() {
    let mut own = Own::new().await;
    let (flow, _) = own.sign_in().await;
    let id = own.add(&flow).await.unwrap().id;
    own.d.until_idle(id).await;
    own.tiny.seen();
    let mut elsewhere = own.config.clone();
    elsewhere.incoming = Incoming::Pop3 {
        server: server("127.0.0.1", own.tiny.pop, ANNA),
        keep_days: None,
    };
    let e = own
        .d
        .update(UpdateAccountReq {
            config: Some(elsewhere),
            ..change(id)
        })
        .await
        .unwrap_err();
    assert_eq!(
        (e.kind, e.server),
        (ErrorKind::Auth, Some(ServerPart::Incoming)),
        "{e:?}"
    );
    assert_eq!(own.tiny.seen(), [""; 0]);
    own.d.engine.stop().await;
}
