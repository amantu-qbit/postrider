//! With real servers: Dovecot, Postfix and Stalwart of the testbed. Their names lead there through the
//! test world. Without the testbed these tests say so and do nothing.

mod common;

use async_trait::async_trait;
use common::{World, oauth::visit};
use pr_discover::{
    Flow, Grant, Keys, OAuthCredentials, SignInRequest, TokenStore, discover, revoke, start,
    try_settings,
};
use pr_net::NetContext;
use pr_testbed::{
    Server, Testbed, User,
    lag::{Fault, Lag, Side},
};
use pr_types::{
    AccountConfig, AuthMethod, Credential, CredentialSource, ErrorKind, Incoming, OAuthProvider,
    Outgoing, Result, ServerConfig, SignIn, TlsMode,
    api::{Candidate, OAuthClient},
};
use reqwest::StatusCode;
use secrecy::ExposeSecret;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// The servers under the names that their users know.
fn world(tb: &Testbed) -> World {
    let world = World::new();
    world.trust(tb.ca_der());
    let (full, sending) = (tb.full(), tb.postfix());
    world
        .real("imap.full.test", 993, full.imaps)
        .real("imap.full.test", 143, full.imap);
    world
        .real("imap.full.test", 995, full.pop3s)
        .real("imap.full.test", 4190, full.sieve.unwrap());
    world.real("smtp.full.test", 465, sending.submissions).real(
        "smtp.full.test",
        587,
        sending.submission,
    );
    let (mail, sending) = (tb.stalwart(), tb.submission(Server::Stalwart));
    for host in [
        "stalwart.test",
        "autoconfig.stalwart.test",
        "ua-auto-config.stalwart.test",
        "mail.stalwart.test",
    ] {
        world.real(host, 443, tb.jmap().https);
    }
    world
        .real("mail.stalwart.test", 993, mail.imaps)
        .real("mail.stalwart.test", 995, mail.pop3s);
    world.real("mail.stalwart.test", 4190, mail.sieve.unwrap());
    world
        .real("mail.stalwart.test", 465, sending.submissions)
        .real("mail.stalwart.test", 587, sending.submission);
    world
}

fn deliver(tb: &Testbed, user: &User, subject: &str) {
    let mail = format!(
        "From: max@example.com\r\nTo: {}\r\nSubject: {subject}\r\n\r\nHello\r\n",
        user.name
    );
    tb.deliver(user, mail.as_bytes());
}

fn password(user: &User) -> Credential {
    Credential::Password(user.password.as_str().into())
}

async fn attempt(
    net: &NetContext,
    user: &User,
    config: &AccountConfig,
    key: &Credential,
) -> Result<AccountConfig> {
    try_settings(
        net,
        &user.name,
        config,
        Some(Keys {
            incoming: key,
            outgoing: None,
        }),
    )
    .await
}

fn incoming(config: &AccountConfig) -> &ServerConfig {
    match &config.incoming {
        Incoming::Imap { server } | Incoming::Pop3 { server, .. } => server,
        other => panic!("{other:?}"),
    }
}

fn secret(credential: &Credential) -> &str {
    let (Credential::Bearer(s) | Credential::Password(s)) = credential;
    s.expose_secret()
}

/// The subjects in the inbox, read with the token as the only secret. `None` if it is not accepted.
async fn read_with_imap(
    net: &NetContext,
    server: &ServerConfig,
    token: &Credential,
) -> Option<Vec<String>> {
    use base64::{Engine as _, prelude::BASE64_STANDARD};
    let mut conn = net
        .connect(&server.host, server.port, server.tls)
        .await
        .unwrap();
    let login = format!(
        "user={}\u{1}auth=Bearer {}\u{1}\u{1}",
        server.username,
        secret(token)
    );
    let login = format!("AUTHENTICATE XOAUTH2 {}", BASE64_STANDARD.encode(login));
    conn.read_line(10_000).await.unwrap();
    let mut subjects = Vec::new();
    for (i, command) in [
        &login,
        "SELECT INBOX",
        "FETCH 1:* BODY.PEEK[HEADER.FIELDS (SUBJECT)]",
    ]
    .iter()
    .enumerate()
    {
        conn.send(format!("{i} {command}\r\n").as_bytes())
            .await
            .unwrap();
        loop {
            let line = String::from_utf8(conn.read_line(10_000).await.unwrap().to_vec()).unwrap();
            subjects.extend(line.strip_prefix("Subject: ").map(|s| s.trim().to_owned()));
            if line.starts_with('+') {
                // The reason why not.
                conn.send(b"\r\n").await.unwrap();
            } else if line.starts_with(&format!("{i} NO")) && i == 0 {
                return None;
            } else if line.starts_with(&format!("{i} ")) {
                assert!(line.contains(" OK"), "{line}");
                break;
            }
        }
    }
    Some(subjects)
}

async fn read_with_jmap(
    net: &NetContext,
    session_url: &str,
    token: &Credential,
) -> Option<Vec<String>> {
    let client = net.http_account();
    let response = client
        .get(session_url)
        .bearer_auth(secret(token))
        .send()
        .await
        .unwrap();
    if response.status() == StatusCode::UNAUTHORIZED {
        return None;
    }
    let session: Value = response.json().await.unwrap();
    let account = &session["primaryAccounts"]["urn:ietf:params:jmap:mail"];
    let call = json!({
        "using": ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"],
        "methodCalls": [
            ["Email/query", { "accountId": account }, "0"],
            ["Email/get", {
                "accountId": account, "properties": ["subject"],
                "#ids": { "resultOf": "0", "name": "Email/query", "path": "/ids" },
            }, "1"],
        ],
    });
    let api = session["apiUrl"].as_str().unwrap();
    let answer = client
        .post(api)
        .bearer_auth(secret(token))
        .json(&call)
        .send()
        .await
        .unwrap();
    let answer: Value = answer.json().await.unwrap();
    let list = answer["methodResponses"][1][1]["list"]
        .as_array()
        .unwrap_or_else(|| panic!("{answer}"));
    Some(
        list.iter()
            .map(|e| e["subject"].as_str().unwrap().to_owned())
            .collect(),
    )
}

#[derive(Default)]
struct Store(Mutex<Vec<Grant>>);

#[async_trait]
impl TokenStore for Store {
    async fn save(&self, grant: &Grant) -> Result<()> {
        self.0.lock().unwrap().push(grant.clone());
        Ok(())
    }
}

/// The user types name and password at Stalwart and agrees. Returns where the browser is sent.
async fn agree_at_stalwart(net: &NetContext, flow: &Flow, user: &User) -> String {
    let (page, query) = flow.auth_url().split_once('?').unwrap();
    assert_eq!(page, "https://localhost:22443/login");
    // The page itself is a program that sends this.
    let form = json!({
        "type": "authCode", "accountName": user.name, "accountSecret": user.password, "query": query, "consent": true,
    });
    let answer = net
        .http()
        .post("https://localhost:22443/api/auth")
        .json(&form)
        .send()
        .await
        .unwrap();
    let answer: Value = answer.json().await.unwrap();
    assert_eq!(answer["type"], "authenticated", "{answer}");
    answer["location"].as_str().unwrap().to_owned()
}

fn find(all: &[Candidate], mut is: impl FnMut(&AccountConfig) -> bool) -> &AccountConfig {
    &all.iter()
        .find(|c| is(&c.config))
        .unwrap_or_else(|| panic!("{all:#?}"))
        .config
}

fn has_browser(config: &AccountConfig) -> bool {
    matches!(config.sign_in, SignIn::Oauth { .. })
}

#[tokio::test(flavor = "multi_thread")]
async fn stalwart_needs_nothing_but_the_address_and_the_password() {
    let Some(tb) = Testbed::get() else { return };
    let (world, user) = (world(&tb), tb.user_on(Server::Stalwart, "discover"));
    let net = world.net().await;
    let started = Instant::now();
    let found = discover(&net, &world, &user.name, &[]).await.unwrap();
    println!(
        "found after {:?}: {:?}",
        started.elapsed(),
        found
            .candidates
            .iter()
            .map(|c| &c.label)
            .collect::<Vec<_>>()
    );
    assert_eq!(found.provider, "stalwart.test");
    assert!(
        found
            .candidates
            .iter()
            .all(|c| c.unverified_hosts.is_empty() && !c.needs_client_id),
        "{found:#?}"
    );
    let first = &found.candidates[0];
    assert!(
        matches!(&first.config.incoming, Incoming::Jmap { .. }),
        "{first:?}"
    );
    assert_eq!(world.heard_outside("stalwart.test"), "");
    // That it can be reached under two names makes no difference.
    let mut ways: Vec<_> = found
        .candidates
        .iter()
        .map(|c| c.label.split([' ', ',']).next())
        .collect();
    ways.sort_unstable();
    assert_eq!(
        ways,
        ["IMAP", "IMAP", "JMAP", "JMAP", "POP3", "POP3"].map(Some),
        "each with and without the browser"
    );
    // The filters of IMAP are there, too.
    let imap = find(&found.candidates, |c| {
        matches!(c.incoming, Incoming::Imap { .. }) && !has_browser(c)
    });
    assert_eq!(
        imap.sieve.as_ref().map(|s| (s.host.as_str(), s.port)),
        Some(("mail.stalwart.test", 4190))
    );
    // Everything that takes a password works with it.
    let mut tried = 0;
    for candidate in found
        .candidates
        .iter()
        .filter(|c| c.config.sign_in == SignIn::Password)
    {
        assert_eq!(
            attempt(&net, &user, &candidate.config, &password(&user))
                .await
                .unwrap(),
            candidate.config
        );
        let e = attempt(
            &net,
            &user,
            &candidate.config,
            &Credential::Password("wrong".into()),
        )
        .await
        .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Auth, "{}: {e:?}", candidate.label);
        tried += 1;
    }
    assert!(tried >= 3, "JMAP, IMAP and POP3: {found:#?}");
    tb.remove(&user);
}

#[tokio::test(flavor = "multi_thread")]
async fn at_stalwart_one_can_sign_in_with_the_browser_and_read_mail() {
    let Some(tb) = Testbed::get() else { return };
    let (world, user) = (world(&tb), tb.user_on(Server::Stalwart, "oauth"));
    deliver(&tb, &user, "Read with a token");
    let net = world.net().await;
    let found = discover(&net, &world, &user.name, &[]).await.unwrap();
    let mut protocols = Vec::new();
    for candidate in found.candidates.iter().filter(|c| has_browser(&c.config)) {
        let config = &candidate.config;
        let request = SignInRequest {
            email: &user.name,
            config,
            aliases: &[],
            confirmed: &[],
            clients: &[],
        };
        // The program has never been here, so this registers it.
        let flow = start(&net, &request).await.unwrap();
        assert_eq!(flow.host(), "localhost");
        let back = agree_at_stalwart(&net, &flow, &user).await;
        let (signed_in, page) = tokio::join!(flow.finish(), visit(&back));
        assert!(page.unwrap().contains("Go back to Postrider"));
        let signed_in = signed_in.unwrap();
        assert_eq!(signed_in.address(), Some(user.name.as_str()));
        let token = signed_in.credential(config).unwrap();
        // All servers of the account accept it, those for sending and for filters included.
        assert_eq!(
            attempt(&net, &user, config, &token).await.unwrap(),
            *config,
            "{}",
            candidate.label
        );

        let store = Arc::new(Store::default());
        let first = signed_in.grant().clone();
        let credentials = signed_in
            .into_credentials(net.clone(), config, store.clone())
            .unwrap();
        assert_eq!(
            secret(&credentials.credential().await.unwrap()),
            secret(&token)
        );
        let read = async |token: &Credential| match &config.incoming {
            Incoming::Jmap { session_url, .. } => read_with_jmap(&net, session_url, token).await,
            Incoming::Imap { server } => read_with_imap(&net, server, token).await,
            other => panic!("{other:?}"),
        };
        if !matches!(config.incoming, Incoming::Pop3 { .. }) {
            assert_eq!(read(&token).await.unwrap(), ["Read with a token"]);
        }

        // A new one, and with it a new refresh token, which is saved.
        credentials.invalidate().await;
        let started = Instant::now();
        let second = credentials.credential().await.unwrap();
        println!("{}: refreshed in {:?}", candidate.label, started.elapsed());
        assert_ne!(secret(&second), secret(&token));
        assert_eq!(store.0.lock().unwrap().len(), 1);
        if !matches!(config.incoming, Incoming::Pop3 { .. }) {
            assert_eq!(read(&second).await.unwrap(), ["Read with a token"]);
        }
        assert!(revoke(&net, &credentials.grant()).await.unwrap());
        for grant in [credentials.grant(), first] {
            let after = OAuthCredentials::new(net.clone(), config, grant, store.clone()).unwrap();
            assert_eq!(after.credential().await.unwrap_err().kind, ErrorKind::Auth);
        }
        protocols.extend(candidate.label.split(',').next());
    }
    protocols.sort_unstable();
    assert_eq!(protocols, ["IMAP", "JMAP", "POP3"]);
    tb.remove(&user);
}

/// Stalwart accepts a refresh token once. If it comes again within a minute, the answer is the same;
/// after that, all access is withdrawn.
#[tokio::test(flavor = "multi_thread")]
async fn at_stalwart_an_answer_that_gets_lost_does_not_end_the_access() {
    let Some(tb) = Testbed::get() else { return };
    let (world, user) = (world(&tb), tb.user_on(Server::Stalwart, "lost"));
    let net = world.net().await;
    let found = discover(&net, &world, &user.name, &[]).await.unwrap();
    let config = find(&found.candidates, has_browser);
    let request = SignInRequest {
        email: &user.name,
        config,
        aliases: &[],
        confirmed: &[],
        clients: &[],
    };
    let flow = start(&net, &request).await.unwrap();
    let back = agree_at_stalwart(&net, &flow, &user).await;
    let (signed_in, _) = tokio::join!(flow.finish(), visit(&back));
    // The same, but tokens come over a connection that can break.
    let lag = Lag::to((tb.host(), tb.jmap().https));
    let grant = signed_in.unwrap().grant().to_secret();
    let detour = format!("https://localhost:{}/auth/token", lag.port());
    let grant = grant
        .expose_secret()
        .replace("https://localhost:22443/auth/token", &detour);
    let store = Arc::new(Store::default());
    let grant = Grant::from_secret(&grant.into()).unwrap();
    let credentials = OAuthCredentials::new(net.clone(), config, grant, store.clone()).unwrap();
    credentials.credential().await.unwrap();
    credentials.invalidate().await;
    // The next request arrives, and the first byte of the answer does not.
    lag.inject(Fault::after_bytes(Side::Server, 0));
    credentials.credential().await.unwrap();
    assert_eq!((lag.fired(), store.0.lock().unwrap().len()), (1, 2));
    credentials.invalidate().await;
    credentials.credential().await.unwrap();
    tb.remove(&user);
}

#[tokio::test(flavor = "multi_thread")]
async fn at_stalwart_somebody_else_is_noticed() {
    let Some(tb) = Testbed::get() else { return };
    let world = world(&tb);
    let (user, other) = (
        tb.user_on(Server::Stalwart, "expected"),
        tb.user_on(Server::Stalwart, "other"),
    );
    let net = world.net().await;
    let found = discover(&net, &world, &user.name, &[]).await.unwrap();
    let config = find(&found.candidates, has_browser);
    let request = SignInRequest {
        email: &user.name,
        config,
        aliases: &[],
        confirmed: &[],
        clients: &[],
    };
    let flow = start(&net, &request).await.unwrap();
    let back = agree_at_stalwart(&net, &flow, &other).await;
    let (signed_in, _) = tokio::join!(flow.finish(), visit(&back));
    let e = signed_in.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid);
    assert!(e.detail.unwrap().contains(&other.name) && !e.message.contains('@'));
    for user in [user, other] {
        tb.remove(&user);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn dovecot_and_postfix_are_found_by_dns_or_by_their_usual_names() {
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user("discover");
    for with_records in [true, false] {
        let world = world(&tb);
        if with_records {
            world.srv("_imaps._tcp.full.test", 0, "imap.full.test", 993);
            world.srv("_imap._tcp.full.test", 10, "imap.full.test", 143);
            world.srv("_submission._tcp.full.test", 0, "smtp.full.test", 587);
            world.srv("_sieve._tcp.full.test", 0, "imap.full.test", 4190);
        }
        let net = world.net().await;
        let started = Instant::now();
        let found = discover(&net, &world, &user.name, &[]).await.unwrap();
        println!("SRV: {with_records}, found after {:?}", started.elapsed());
        let first = &found.candidates[0];
        assert!(first.unverified_hosts.is_empty(), "{first:?}");
        let server = incoming(&first.config);
        assert_eq!(
            (server.host.as_str(), server.port, server.tls),
            ("imap.full.test", 993, TlsMode::Implicit)
        );
        let Outgoing::Smtp { server } = &first.config.outgoing else {
            panic!("{first:?}")
        };
        assert_eq!(
            (server.host.as_str(), server.port),
            ("smtp.full.test", if with_records { 587 } else { 465 })
        );
        assert!(first.config.sieve.is_some());
        assert_eq!(
            attempt(&net, &user, &first.config, &password(&user))
                .await
                .unwrap(),
            first.config
        );
    }
    tb.remove(&user);
}

#[tokio::test(flavor = "multi_thread")]
async fn typed_settings_are_corrected_with_real_servers() {
    let Some(tb) = Testbed::get() else { return };
    let (world, user) = (world(&tb), tb.user("typed"));
    let net = world.net().await;
    let server = |host: &str, port, tls| ServerConfig {
        host: host.into(),
        port,
        tls,
        username: user.name.clone(),
        auth: AuthMethod::Auto,
    };
    let right = AccountConfig {
        incoming: Incoming::Imap {
            server: server("imap.full.test", 993, TlsMode::Implicit),
        },
        outgoing: Outgoing::Smtp {
            server: server("smtp.full.test", 465, TlsMode::Implicit),
        },
        sieve: Some(server("imap.full.test", 4190, TlsMode::StartTls)),
        sign_in: SignIn::Password,
    };
    // Ports and encryption were mixed up, as people do.
    for (imap, smtp) in [
        ((993, TlsMode::StartTls), (465, TlsMode::StartTls)),
        ((9993, TlsMode::Implicit), (25, TlsMode::Implicit)),
    ] {
        let typed = AccountConfig {
            incoming: Incoming::Imap {
                server: server("imap.full.test", imap.0, imap.1),
            },
            outgoing: Outgoing::Smtp {
                server: server("smtp.full.test", smtp.0, smtp.1),
            },
            ..right.clone()
        };
        let found = attempt(&net, &user, &typed, &password(&user))
            .await
            .unwrap();
        assert_eq!(found.incoming, right.incoming);
        assert_eq!(found.outgoing, right.outgoing);
    }
    // The real servers accept every mechanism; the one with a problem in its certificate is named.
    for auth in [
        AuthMethod::Plain,
        AuthMethod::Login,
        AuthMethod::CramMd5,
        AuthMethod::ScramSha1,
        AuthMethod::ScramSha256,
    ] {
        let mut config = right.clone();
        let Incoming::Imap { server } = &mut config.incoming else {
            unreachable!()
        };
        server.auth = auth;
        assert_eq!(
            attempt(&net, &user, &config, &password(&user))
                .await
                .unwrap(),
            config,
            "{auth:?}"
        );
    }
    let bad = tb.bad_tls();
    for (port, reason) in [
        (bad.self_signed, "self-signed"),
        (bad.expired, "expired"),
        (bad.wrong_host, "other name"),
    ] {
        world.real("imap.full.test", 993, port);
        let e = attempt(&net, &user, &right, &password(&user))
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Certificate, "{reason}: {e:?}");
        assert_eq!(e.certificate.unwrap().host, "imap.full.test");
    }
    tb.remove(&user);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_that_has_expired_is_replaced_and_dovecot_accepts_the_new_one() {
    let Some(tb) = Testbed::get() else { return };
    let (world, user) = (world(&tb), tb.user("expiry"));
    deliver(&tb, &user, "Before and after");
    let net = world.net().await;
    let provider = OAuthProvider::Custom {
        issuer: format!("https://localhost:{}", tb.oauth().https),
    };
    let server = |host: &str, port| ServerConfig {
        host: host.into(),
        port,
        tls: TlsMode::Implicit,
        username: user.name.clone(),
        auth: AuthMethod::Auto,
    };
    let config = AccountConfig {
        incoming: Incoming::Imap {
            server: server("imap.full.test", 993),
        },
        outgoing: Outgoing::Smtp {
            server: server("smtp.full.test", 465),
        },
        sieve: None,
        sign_in: SignIn::Oauth {
            provider: provider.clone(),
        },
    };
    let clients = [OAuthClient {
        provider,
        client_id: "postrider".into(),
        client_secret: None,
    }];
    // This service says nothing about the servers of others, so the user has to.
    let confirmed = ["imap.full.test", "smtp.full.test"].map(str::to_owned);
    let request = SignInRequest {
        email: &user.name,
        config: &config,
        aliases: &[],
        confirmed: &[],
        clients: &clients,
    };
    assert_eq!(
        start(&net, &request).await.unwrap_err().kind,
        ErrorKind::Permission
    );
    let flow = start(
        &net,
        &SignInRequest {
            confirmed: &confirmed,
            ..request
        },
    )
    .await
    .unwrap();
    // It agrees at once, and gives short-lived tokens if one asks for them.
    let page = net
        .http()
        .get(format!("{}&testbed_lifetime=4", flow.auth_url()))
        .send()
        .await
        .unwrap();
    let back = page.headers()["location"].to_str().unwrap().to_owned();
    let (signed_in, _) = tokio::join!(flow.finish(), visit(&back));
    let store = Arc::new(Store::default());
    let credentials = signed_in
        .unwrap()
        .into_credentials(net.clone(), &config, store.clone())
        .unwrap();
    let imap = incoming(&config);

    let first = credentials.credential().await.unwrap();
    assert_eq!(
        read_with_imap(&net, imap, &first).await.unwrap(),
        ["Before and after"]
    );
    attempt(&net, &user, &config, &first).await.unwrap();
    tokio::time::sleep(Duration::from_millis(5200)).await;
    assert_eq!(
        read_with_imap(&net, imap, &first).await,
        None,
        "Dovecot does not accept it any more"
    );
    let second = credentials.credential().await.unwrap();
    assert_eq!(
        read_with_imap(&net, imap, &second).await.unwrap(),
        ["Before and after"]
    );
    assert_eq!(store.0.lock().unwrap().len(), 1);
    assert!(revoke(&net, &credentials.grant()).await.unwrap());
    credentials.invalidate().await;
    assert_eq!(
        credentials.credential().await.unwrap_err().kind,
        ErrorKind::Auth
    );
    tb.remove(&user);
}
