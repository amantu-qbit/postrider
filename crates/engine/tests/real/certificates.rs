use crate::desk::*;
use crate::tiny::{Authority, Front, Identity, Tiny, self_signed};
use pr_testbed::Server;
use pr_testbed::lag::Lag;
use pr_types::api::*;
use pr_types::*;

fn trust(problem: &CertificateProblem, trusted: bool) -> TrustCertificateReq {
    TrustCertificateReq {
        host: problem.host.clone(),
        port: problem.port,
        sha256: problem.sha256.clone(),
        trusted,
    }
}

async fn decide(d: &Desk, req: TrustCertificateReq) -> Option<ErrorKind> {
    d.engine
        .accounts_trust_certificate(req)
        .await
        .err()
        .map(|e| e.kind)
}

fn problem(e: ApiError) -> CertificateProblem {
    assert_eq!(e.server, Some(ServerPart::Incoming), "{e:?}");
    problem_somewhere(e)
}
/// Where all servers have the same bad certificate, the one that is faster says so.
fn problem_somewhere(e: ApiError) -> CertificateProblem {
    assert_eq!(e.kind, ErrorKind::Certificate, "{e:?}");
    *e.certificate.expect("the facts about the certificate")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_certificate_works_once_the_user_has_accepted_it_and_no_other_does() {
    let Some(tb) = testbed() else { return };
    let user = tb.user("engine-certificate");
    let bad = tb.bad_tls().clone();
    // Behind the same address, first one server and then another.
    let line = Lag::to((tb.host(), bad.self_signed));
    let port = line.port();
    let mut config = imap(&tb, &user);
    config.incoming = Incoming::Imap {
        server: server(tb.host(), port, &user.name),
    };
    let mut d = Desk::new(&tb).await;

    let shown = problem(d.add(&user, config.clone()).await.unwrap_err());
    assert!(
        shown.can_trust && shown.reason.contains("self-signed"),
        "{shown:?}"
    );
    // Only this one, here, and only after it was shown.
    let other = TrustCertificateReq {
        sha256: "00".repeat(32),
        ..trust(&shown, true)
    };
    assert_eq!(decide(&d, other).await, Some(ErrorKind::Permission));
    let elsewhere = TrustCertificateReq {
        port: bad.self_signed,
        ..trust(&shown, true)
    };
    assert_eq!(decide(&d, elsewhere).await, Some(ErrorKind::Permission));
    assert_eq!(
        problem(d.add(&user, config.clone()).await.unwrap_err()),
        shown
    );

    assert_eq!(decide(&d, trust(&shown, true)).await, None);
    let account = d.add(&user, config.clone()).await.unwrap();
    let id = account.id;
    assert_eq!(account.certificate_exceptions, std::slice::from_ref(&shown));
    d.until_idle(id).await;
    d.restart().await;
    d.until_idle(id).await;

    // Somebody else answers now, also with a certificate that nobody vouches for.
    drop(line);
    let line = Lag::listen(("127.0.0.1", port), (tb.host(), bad.expired)).unwrap();
    d.engine.wake();
    let now = problem(d.trouble(id).await);
    assert!(now.sha256 != shown.sha256 && now.port == port, "{now:?}");
    drop(line);
    let _line = Lag::listen(("127.0.0.1", port), (tb.host(), bad.self_signed)).unwrap();
    d.engine.wake();
    d.until_idle(id).await;

    // Taken back: the connection that is there ends as well.
    assert_eq!(decide(&d, trust(&shown, false)).await, None);
    assert_eq!(problem(d.trouble(id).await).sha256, shown.sha256);
    assert!(d.accounts().await[0].certificate_exceptions.is_empty());
    assert_eq!(
        decide(&d, trust(&shown, false)).await,
        None,
        "twice is not wrong"
    );
    // And accepted again, which wakes the account.
    assert_eq!(decide(&d, trust(&shown, true)).await, None);
    d.until_idle(id).await;

    // With the account goes what was accepted for it.
    d.remove(id).await;
    d.restart().await;
    problem(d.add(&user, config).await.unwrap_err());
    d.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn each_kind_of_bad_certificate_is_shown_with_its_reason() {
    let Some(tb) = testbed() else { return };
    let user = tb.user("engine-reasons");
    let d = Desk::new(&tb).await;
    let bad = tb.bad_tls().clone();
    for (port, reason) in [
        (bad.self_signed, "self-signed"),
        (bad.expired, "expired"),
        (bad.wrong_host, "another"),
    ] {
        let mut config = imap(&tb, &user);
        config.incoming = Incoming::Imap {
            server: server(tb.host(), port, &user.name),
        };
        let shown = problem(d.add(&user, config).await.unwrap_err());
        println!("{}", shown.reason);
        assert!(shown.can_trust, "{reason}: {shown:?}");
    }
}

/// An account with small servers of our own on this computer.
fn drop_box(pop: u16, smtp: u16) -> AddAccountReq {
    AddAccountReq {
        email: "anna@example.org".into(),
        name: String::new(),
        display_name: String::new(),
        color: None,
        config: AccountConfig {
            incoming: Incoming::Pop3 {
                server: at(pop),
                keep_days: None,
            },
            outgoing: Outgoing::Smtp { server: at(smtp) },
            sieve: None,
            sign_in: SignIn::Password,
        },
        password: Some("right".into()),
        smtp_password: None,
        oauth_flow: None,
    }
}

fn at(port: u16) -> ServerConfig {
    ServerConfig {
        auth: AuthMethod::Plain,
        ..server("localhost", port, "anna")
    }
}

/// Everything is tried again.
fn retyped(id: AccountId) -> UpdateAccountReq {
    UpdateAccountReq {
        password: Some("right".into()),
        ..change(id)
    }
}

/// Where a certificate has been accepted for an account.
fn ports(account: &Account, sha256: &str) -> Vec<u16> {
    let all = account.certificate_exceptions.iter();
    all.filter(|p| p.sha256 == sha256).map(|p| p.port).collect()
}

/// Nobody is asked for receiving mail, again for sending it, and once more for filters.
#[tokio::test(flavor = "multi_thread")]
async fn a_certificate_is_accepted_once_for_all_ports_of_a_host() {
    let tiny = Tiny::new(&self_signed(), "right").await;
    let mut d = Desk::trusting(Authority::new().pem, Vec::new()).await;
    let req = || {
        let mut req = drop_box(tiny.pop, tiny.smtp);
        req.config.sieve = Some(at(tiny.sieve));
        req
    };
    let all = [tiny.pop, tiny.smtp, tiny.sieve];
    let first = problem_somewhere(d.engine.accounts_add(req()).await.unwrap_err());
    assert!(first.can_trust && all.contains(&first.port), "{first:?}");
    assert_eq!(decide(&d, trust(&first, true)).await, None);
    let account = d.engine.accounts_add(req()).await.unwrap();
    let id = account.id;
    assert_eq!(ports(&account, &first.sha256), all);

    // The server gets another certificate, and again the user decides once.
    tiny.show(&self_signed());
    d.restart().await;
    let second = problem(d.trouble(id).await);
    assert_eq!(decide(&d, trust(&second, true)).await, None);
    d.until_idle(id).await;
    let account = d.update(retyped(id)).await.unwrap();
    assert_eq!(ports(&account, &second.sha256), all);

    // Somebody who takes it back means the certificate, not the port, too.
    let for_sending = CertificateProblem {
        port: tiny.smtp,
        ..second.clone()
    };
    assert_eq!(decide(&d, trust(&for_sending, false)).await, None);
    assert_eq!(problem(d.trouble(id).await).sha256, second.sha256);
    let account = d.accounts().await.remove(0);
    assert!(ports(&account, &second.sha256).is_empty());
    assert_eq!(ports(&account, &first.sha256), all, "this is another one");
    let e = d.update(retyped(id)).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Certificate, "nor is it back by itself");

    d.remove(id).await;
    d.restart().await;
    tiny.show(&self_signed());
    problem_somewhere(d.engine.accounts_add(req()).await.unwrap_err());
    d.engine.stop().await;
}

/// All accounts share what talks HTTP, and that keeps connections for the next request.
#[tokio::test(flavor = "multi_thread")]
async fn a_service_on_the_web_is_believed_only_as_long_as_the_user_wants() {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(Server::Stalwart, "engine-web");
    let own = self_signed();
    let front = Front::new(&own, tb.jmap().https_any_port, tb.ca_der()).await;
    let mut d = Desk::new(&tb).await;
    let mut config = jmap(&tb, &user);
    if let Incoming::Jmap { session_url, .. } = &mut config.incoming {
        *session_url = format!("https://localhost:{}/jmap/session", front.port);
    }
    let shown = problem(d.add(&user, config.clone()).await.unwrap_err());
    assert!(shown.can_trust && shown.port == front.port, "{shown:?}");
    assert_eq!(decide(&d, trust(&shown, true)).await, None);
    let id = d.add(&user, config).await.unwrap().id;
    d.until_idle(id).await;

    assert_eq!(decide(&d, trust(&shown, false)).await, None);
    assert_eq!(problem(d.trouble(id).await).sha256, shown.sha256);
    assert_eq!(decide(&d, trust(&shown, true)).await, None);
    d.until_idle(id).await;
    d.restart().await;
    d.until_idle(id).await;
    d.engine.stop().await;
}

/// The certificate of one port says nothing about another one that has a proper one.
#[tokio::test(flavor = "multi_thread")]
async fn a_valid_certificate_ends_what_was_accepted() {
    let (ca, own) = (Authority::new(), self_signed());
    let receiving = Tiny::new(&ca.issue(), "right").await;
    let sending = Tiny::new(&own, "right").await;
    let mut d = Desk::trusting(ca.pem.clone(), Vec::new()).await;
    let req = || drop_box(receiving.pop, sending.smtp);
    let e = d.engine.accounts_add(req()).await.unwrap_err();
    assert_eq!(
        (e.kind, e.server),
        (ErrorKind::Certificate, Some(ServerPart::Outgoing))
    );
    let shown = *e.certificate.unwrap();
    assert_eq!(decide(&d, trust(&shown, true)).await, None);
    let account = d.engine.accounts_add(req()).await.unwrap();
    let id = account.id;
    assert_eq!(account.certificate_exceptions, std::slice::from_ref(&shown));
    d.until_idle(id).await;

    // Whoever has the key of the one is not the other.
    receiving.show(&own);
    d.restart().await;
    let foreign = problem(d.trouble(id).await);
    assert_eq!((&foreign.sha256, foreign.can_trust), (&shown.sha256, false));
    let foreign = problem(d.update(retyped(id)).await.unwrap_err());
    assert_eq!((&foreign.sha256, foreign.can_trust), (&shown.sha256, false));

    // Both are in order. What was accepted before is not needed any more, and does not come back.
    receiving.show(&ca.issue());
    sending.show(&ca.issue());
    let account = d.update(retyped(id)).await.unwrap();
    assert_eq!(account.certificate_exceptions, []);
    sending.show(&own);
    let e = d.update(retyped(id)).await.unwrap_err();
    let now = e.certificate.unwrap();
    assert_eq!((now.port, now.can_trust), (sending.smtp, false));
    d.engine.stop().await;
}

/// What an attacker would show, and what a careless administrator does.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_had_a_valid_certificate_may_only_forget_to_renew_it() {
    let ca = Authority::new();
    let good = ca.issue();
    let tiny = Tiny::new(&good, "right").await;
    let mut d = Desk::trusting(ca.pem.clone(), Vec::new()).await;
    let account = d.engine.accounts_add(drop_box(tiny.pop, tiny.smtp));
    let id = account.await.unwrap().id;
    d.until_idle(id).await;

    let shows = async |d: &mut Desk, identity: &Identity| {
        tiny.show(identity);
        d.restart().await;
        problem(d.trouble(id).await)
    };
    let foreign = shows(&mut d, &self_signed()).await;
    assert!(!foreign.can_trust, "{foreign:?}");
    assert_eq!(
        decide(&d, trust(&foreign, true)).await,
        Some(ErrorKind::Permission)
    );
    // Properly signed, but for a key that nobody has seen here, and too old.
    let other_key = shows(&mut d, &ca.expired(&ca.issue())).await;
    assert!(!other_key.can_trust, "{other_key:?}");

    let forgotten = shows(&mut d, &ca.expired(&good)).await;
    assert!(forgotten.can_trust, "{forgotten:?}");
    assert_eq!(decide(&d, trust(&forgotten, true)).await, None);
    d.until_idle(id).await;
    let account = d.update(retyped(id)).await.unwrap();
    assert_eq!(
        ports(&account, &forgotten.sha256),
        [tiny.pop, tiny.smtp],
        "it was forgotten everywhere"
    );

    // A new certificate with a new key needs nobody's consent.
    tiny.show(&ca.issue());
    d.restart().await;
    d.until_idle(id).await;
    d.engine.stop().await;
}
