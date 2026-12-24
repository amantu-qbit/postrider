//! Settings that somebody typed.

mod common;

use common::{Certificate, Mail, Reply, Request, Speaks, Verdict, World};
use pr_discover::{Keys, try_settings};
use pr_types::{
    AccountConfig, AuthMethod, Credential, Error, ErrorKind, Incoming, Outgoing, Result,
    ServerConfig, ServerPart, SignIn, TlsMode,
};
use secrecy::SecretString;
use serde_json::json;
use std::time::{Duration, Instant};

const JO: &str = "jo@example.com";

fn server(host: &str, port: u16, tls: TlsMode) -> ServerConfig {
    ServerConfig {
        host: host.into(),
        port,
        tls,
        username: JO.into(),
        auth: AuthMethod::Auto,
    }
}

fn config(imap: ServerConfig, smtp: ServerConfig) -> AccountConfig {
    AccountConfig {
        incoming: Incoming::Imap { server: imap },
        outgoing: Outgoing::Smtp { server: smtp },
        sieve: None,
        sign_in: SignIn::Password,
    }
}

/// With the servers that [`World::mailbox`] has.
fn usual() -> AccountConfig {
    config(
        server("imap.example.com", 993, TlsMode::Implicit),
        server("smtp.example.com", 465, TlsMode::Implicit),
    )
}

fn password(text: &str) -> Credential {
    Credential::Password(SecretString::from(text))
}

async fn attempt(world: &World, config: &AccountConfig, key: &str) -> Result<AccountConfig> {
    let key = password(key);
    try_settings(
        &world.net().await,
        JO,
        config,
        Some(Keys {
            incoming: &key,
            outgoing: None,
        }),
    )
    .await
}

fn mailbox() -> World {
    let world = World::new();
    world.mailbox("imap.example.com", "smtp.example.com");
    world
}

/// The names and passwords that servers got to see.
fn sign_ins(world: &World) -> Vec<String> {
    let heard = world.heard();
    heard
        .iter()
        .filter(|h| h.line == "signs in")
        .map(|h| format!("{}: {}", h.host, h.rest))
        .collect()
}

fn imap(c: &AccountConfig) -> &ServerConfig {
    let Incoming::Imap { server } = &c.incoming else {
        panic!("{c:?}")
    };
    server
}

fn smtp(c: &AccountConfig) -> &ServerConfig {
    let Outgoing::Smtp { server } = &c.outgoing else {
        panic!("{c:?}")
    };
    server
}

#[tokio::test]
async fn settings_that_work_stay_as_they_are() {
    let world = mailbox();
    assert_eq!(attempt(&world, &usual(), "secret").await.unwrap(), usual());
    assert_eq!(
        sign_ins(&world),
        [
            "imap.example.com: jo@example.com secret",
            "smtp.example.com: jo@example.com secret"
        ]
    );
    // Without a password they are visited all the same.
    world.forget();
    assert_eq!(
        try_settings(&world.net().await, JO, &usual(), None)
            .await
            .unwrap(),
        usual()
    );
    assert!(!world.heard().is_empty() && sign_ins(&world).is_empty());
}

#[tokio::test]
async fn a_separate_password_for_sending_goes_only_there() {
    let world = mailbox();
    let other = Mail::new(Speaks::Smtp, "PLAIN").accepts(|_, p| match p {
        "other" => Verdict::Yes,
        _ => Verdict::No,
    });
    world.mail("smtp.example.com", 465, other);
    let (incoming, outgoing) = (password("secret"), password("other"));
    let keys = Keys {
        incoming: &incoming,
        outgoing: Some(&outgoing),
    };
    let net = world.net().await;
    try_settings(&net, JO, &usual(), Some(keys)).await.unwrap();
    assert_eq!(
        sign_ins(&world),
        [
            "imap.example.com: jo@example.com secret",
            "smtp.example.com: jo@example.com other"
        ]
    );
}

#[tokio::test]
async fn port_and_encryption_are_made_to_fit() {
    use TlsMode::{Implicit, None, StartTls};
    let world = mailbox();
    world.mail(
        "imap.example.com",
        143,
        Mail::new(Speaks::Imap, "IMAP4rev1 AUTH=PLAIN").start_tls(),
    );
    world.mail(
        "smtp.example.com",
        587,
        Mail::new(Speaks::Smtp, "PLAIN").start_tls(),
    );
    let cases = [
        // The wrong kind of encryption for the port.
        (
            (993, StartTls),
            (587, Implicit),
            (993, Implicit),
            (587, StartTls),
        ),
        (
            (143, Implicit),
            (465, StartTls),
            (143, StartTls),
            (465, Implicit),
        ),
        // No encryption is not an option.
        ((143, None), (587, None), (143, StartTls), (587, StartTls)),
        // A port where nobody is.
        (
            (994, Implicit),
            (25, StartTls),
            (993, Implicit),
            (465, Implicit),
        ),
    ];
    for ((i, i_tls), (o, o_tls), incoming, outgoing) in cases {
        let entered = config(
            server("IMAP.example.com. ", i, i_tls),
            server("smtp.example.com", o, o_tls),
        );
        let found = attempt(&world, &entered, "secret").await.unwrap();
        assert_eq!(
            (imap(&found).port, imap(&found).tls),
            incoming,
            "{entered:?}"
        );
        assert_eq!(
            (smtp(&found).port, smtp(&found).tls),
            outgoing,
            "{entered:?}"
        );
        assert_eq!(imap(&found).host, "imap.example.com");
    }
}

#[tokio::test]
async fn a_port_that_swallows_everything_does_not_take_long() {
    let world = mailbox();
    world.silent("imap.example.com", 994);
    let mut entered = usual();
    entered.incoming = Incoming::Imap {
        server: server("imap.example.com", 994, TlsMode::Implicit),
    };
    let begin = Instant::now();
    let found = attempt(&world, &entered, "secret").await.unwrap();
    assert_eq!(imap(&found).port, 993);
    assert!(
        begin.elapsed() < Duration::from_secs(7),
        "{:?}",
        begin.elapsed()
    );
}

/// A server that wants another name than the address, for both protocols.
fn wants_name(name: &'static str) -> World {
    let world = World::new();
    let accepts = move |user: &str, password: &str| match (user == name, password) {
        (true, "secret") => Verdict::Yes,
        _ => Verdict::No,
    };
    world.mail(
        "imap.example.com",
        993,
        Mail::new(Speaks::Imap, "IMAP4rev1 AUTH=PLAIN").accepts(accepts),
    );
    world.mail(
        "smtp.example.com",
        465,
        Mail::new(Speaks::Smtp, "PLAIN").accepts(accepts),
    );
    world
}

#[tokio::test]
async fn the_other_form_of_the_user_name_is_found() {
    let world = wants_name("jo");
    let filters = Mail::new(Speaks::Sieve, "PLAIN").start_tls();
    world.mail("imap.example.com", 4190, filters);
    let mut entered = usual();
    entered.sieve = Some(server("imap.example.com", 4190, TlsMode::StartTls));
    let found = attempt(&world, &entered, "secret").await.unwrap();
    let names = [Some(imap(&found)), Some(smtp(&found)), found.sieve.as_ref()];
    assert_eq!(names.map(|s| s.unwrap().username.as_str()), ["jo"; 3]);
    // The server for sending did not have to refuse anything.
    assert_eq!(
        sign_ins(&world),
        [
            "imap.example.com: jo@example.com secret",
            "imap.example.com: jo secret",
            "smtp.example.com: jo secret",
        ]
    );
    let world = wants_name(JO);
    let mut entered = usual();
    let named = |s: ServerConfig| ServerConfig {
        username: "jo".into(),
        ..s
    };
    entered.incoming = Incoming::Imap {
        server: named(imap(&entered).clone()),
    };
    entered.outgoing = Outgoing::Smtp {
        server: named(smtp(&entered).clone()),
    };
    assert_eq!(attempt(&world, &entered, "secret").await.unwrap(), usual());
}

fn is(e: &Error, kind: ErrorKind, part: ServerPart) {
    assert_eq!((e.kind, e.server), (kind, Some(part)), "{e:?}");
    // The user sees it, and it must not repeat what the server said, nor the address.
    assert!(
        !e.message.is_empty() && !e.message.contains(JO),
        "{}",
        e.message
    );
}

#[tokio::test]
async fn a_wrong_password_is_tried_twice_and_only_at_the_first_server() {
    let world = mailbox();
    is(
        &attempt(&world, &usual(), "wrong").await.unwrap_err(),
        ErrorKind::Auth,
        ServerPart::Incoming,
    );
    assert_eq!(
        sign_ins(&world),
        [
            "imap.example.com: jo@example.com wrong",
            "imap.example.com: jo wrong"
        ]
    );
    // A name of another kind was entered on purpose.
    world.forget();
    let mut entered = usual();
    let server = ServerConfig {
        username: "customer-4711".into(),
        ..imap(&entered).clone()
    };
    entered.incoming = Incoming::Imap { server };
    is(
        &attempt(&world, &entered, "wrong").await.unwrap_err(),
        ErrorKind::Auth,
        ServerPart::Incoming,
    );
    assert_eq!(sign_ins(&world).len(), 1);
}

#[tokio::test]
async fn at_a_known_provider_only_the_right_form_of_the_name_is_tried() {
    let world = World::new();
    world.mail(
        "imap.gmail.com",
        993,
        Mail::new(Speaks::Imap, "IMAP4rev1 AUTH=PLAIN").accepts(|user, password| {
            match (user, password) {
                (JO, "secret") => Verdict::Yes,
                _ => Verdict::No,
            }
        }),
    );
    world.mail("smtp.gmail.com", 465, Mail::new(Speaks::Smtp, "PLAIN"));
    let mut entered = config(
        server("imap.gmail.com", 993, TlsMode::Implicit),
        server("smtp.gmail.com", 465, TlsMode::Implicit),
    );
    attempt(&world, &entered, "wrong").await.unwrap_err();
    assert_eq!(sign_ins(&world), ["imap.gmail.com: jo@example.com wrong"]);
    // Whoever forgot half of it is helped.
    let right = entered.clone();
    let half = ServerConfig {
        username: "jo".into(),
        ..imap(&entered).clone()
    };
    entered.incoming = Incoming::Imap { server: half };
    assert_eq!(attempt(&world, &entered, "secret").await.unwrap(), right);
}

#[tokio::test]
async fn the_error_says_which_server_it_was() {
    let world = mailbox();
    let refuses = Mail::new(Speaks::Smtp, "PLAIN").accepts(|_, _| Verdict::No);
    world.mail("smtp.example.com", 465, refuses);
    is(
        &attempt(&world, &usual(), "secret").await.unwrap_err(),
        ErrorKind::Auth,
        ServerPart::Outgoing,
    );
    let world = mailbox();
    let mut entered = usual();
    entered.sieve = Some(server("imap.example.com", 4190, TlsMode::StartTls));
    is(
        &attempt(&world, &entered, "secret").await.unwrap_err(),
        ErrorKind::Network,
        ServerPart::Filters,
    );
    assert!(sign_ins(&world).is_empty());
}

#[tokio::test]
async fn a_busy_server_is_not_a_wrong_password() {
    let world = World::new();
    let busy = Mail::new(Speaks::Imap, "IMAP4rev1 AUTH=PLAIN").accepts(|_, _| Verdict::Busy);
    world.mail("imap.example.com", 993, busy).mail(
        "smtp.example.com",
        465,
        Mail::new(Speaks::Smtp, "PLAIN"),
    );
    is(
        &attempt(&world, &usual(), "secret").await.unwrap_err(),
        ErrorKind::Network,
        ServerPart::Incoming,
    );
    assert_eq!(sign_ins(&world).len(), 1);
}

#[tokio::test]
async fn a_server_that_offers_more_than_it_can_do_gets_the_password_itself() {
    let world = mailbox();
    // It refuses SCRAM like everything it does not know.
    world.mail(
        "imap.example.com",
        993,
        Mail::new(Speaks::Imap, "IMAP4rev1 AUTH=SCRAM-SHA-256 AUTH=PLAIN"),
    );
    let found = attempt(&world, &usual(), "secret").await.unwrap();
    assert_eq!(
        (imap(&found).auth, smtp(&found).auth),
        (AuthMethod::Plain, AuthMethod::Auto)
    );
}

#[tokio::test]
async fn a_bad_certificate_is_its_own_kind_of_error() {
    for bad in [
        Certificate::SelfSigned,
        Certificate::Expired,
        Certificate::For("other.test".into()),
    ] {
        // Also if it is on another port than the one entered.
        for entered in [993, 994] {
            let world = mailbox();
            world.mail(
                "imap.example.com",
                993,
                Mail::new(Speaks::Imap, "IMAP4rev1 AUTH=PLAIN"),
            );
            world.with_certificate(bad.clone());
            let mut config = usual();
            config.incoming = Incoming::Imap {
                server: server("imap.example.com", entered, TlsMode::Implicit),
            };
            let e = attempt(&world, &config, "secret").await.unwrap_err();
            is(&e, ErrorKind::Certificate, ServerPart::Incoming);
            let problem = e.certificate.unwrap();
            assert_eq!(
                (problem.host.as_str(), problem.port),
                ("imap.example.com", 993)
            );
            assert!(sign_ins(&world).is_empty());
        }
    }
    // The user is asked at once, and not after a look at all other ports.
    let world = mailbox();
    world
        .mail("imap.example.com", 993, Mail::new(Speaks::Imap, ""))
        .with_certificate(Certificate::SelfSigned)
        .silent("imap.example.com", 143);
    let begin = Instant::now();
    let e = attempt(&world, &usual(), "secret").await.unwrap_err();
    is(&e, ErrorKind::Certificate, ServerPart::Incoming);
    assert!(begin.elapsed() < Duration::from_secs(4));
}

#[tokio::test]
async fn a_wrong_name_a_closed_port_and_missing_encryption_are_told_apart() {
    let world = World::new();
    world.mail("smtp.example.com", 465, Mail::new(Speaks::Smtp, "PLAIN"));
    let e = attempt(&world, &usual(), "secret").await.unwrap_err();
    is(&e, ErrorKind::Network, ServerPart::Incoming);
    // The proxy says so. Without one, the message is about the address.
    assert!(
        e.message.contains("imap.example.com could not be reached"),
        "{}",
        e.message
    );
    world.mail("imap.example.com", 25, Mail::new(Speaks::Smtp, "PLAIN"));
    let e = attempt(&world, &usual(), "secret").await.unwrap_err();
    is(&e, ErrorKind::Network, ServerPart::Incoming);
    assert!(e.message.contains("993"), "{}", e.message);
    world.mail(
        "imap.example.com",
        143,
        Mail::new(Speaks::Imap, "IMAP4rev1").without_encryption(),
    );
    let entered = config(
        server("imap.example.com", 143, TlsMode::StartTls),
        smtp(&usual()).clone(),
    );
    is(
        &attempt(&world, &entered, "secret").await.unwrap_err(),
        ErrorKind::TlsRequired,
        ServerPart::Incoming,
    );
    // Somebody mixed up the two servers.
    let entered = config(
        server("smtp.example.com", 465, TlsMode::Implicit),
        smtp(&usual()).clone(),
    );
    is(
        &attempt(&world, &entered, "secret").await.unwrap_err(),
        ErrorKind::Protocol,
        ServerPart::Incoming,
    );
}

#[tokio::test]
async fn a_server_that_refuses_encryption_gets_no_password() {
    for (speaks, port, part) in [
        (Speaks::Imap, 143, ServerPart::Incoming),
        (Speaks::Pop3, 110, ServerPart::Incoming),
        (Speaks::Smtp, 587, ServerPart::Outgoing),
        (Speaks::Sieve, 4190, ServerPart::Filters),
    ] {
        let world = mailbox();
        let refuses = Mail::new(speaks, "PLAIN").without_encryption();
        world.mail("old.example.com", port, refuses);
        let old = server("old.example.com", port, TlsMode::StartTls);
        let mut entered = usual();
        match speaks {
            Speaks::Imap => entered.incoming = Incoming::Imap { server: old },
            Speaks::Pop3 => {
                entered.incoming = Incoming::Pop3 {
                    server: old,
                    keep_days: None,
                }
            }
            Speaks::Smtp => entered.outgoing = Outgoing::Smtp { server: old },
            Speaks::Sieve => entered.sieve = Some(old),
        }
        let e = attempt(&world, &entered, "secret").await.unwrap_err();
        is(&e, ErrorKind::TlsRequired, part);
        assert!(sign_ins(&world).is_empty(), "{speaks:?}");
    }
}

#[tokio::test]
async fn a_token_is_sent_as_a_token() {
    let world = World::new();
    world.mail(
        "imap.example.com",
        993,
        Mail::new(Speaks::Imap, "IMAP4rev1 AUTH=PLAIN AUTH=XOAUTH2"),
    );
    world.mail(
        "smtp.example.com",
        465,
        Mail::new(Speaks::Smtp, "PLAIN XOAUTH2"),
    );
    let net = world.net().await;
    let good = Credential::Bearer(SecretString::from("secret"));
    try_settings(
        &net,
        JO,
        &usual(),
        Some(Keys {
            incoming: &good,
            outgoing: None,
        }),
    )
    .await
    .unwrap();
    world.forget();
    let bad = Credential::Bearer(SecretString::from("expired"));
    let e = try_settings(
        &net,
        JO,
        &usual(),
        Some(Keys {
            incoming: &bad,
            outgoing: None,
        }),
    )
    .await
    .unwrap_err();
    is(&e, ErrorKind::Auth, ServerPart::Incoming);
    assert_eq!(
        sign_ins(&world),
        ["imap.example.com: jo@example.com expired"]
    );
}

fn jmap(url: &str) -> AccountConfig {
    AccountConfig {
        incoming: Incoming::Jmap {
            session_url: url.into(),
            username: JO.into(),
        },
        outgoing: Outgoing::SameAsIncoming,
        sieve: None,
        sign_in: SignIn::Password,
    }
}

/// A JMAP server for "jo" with the password "secret".
fn jmap_server(r: &Request) -> Reply {
    match r.path.as_str() {
        "/.well-known/jmap" => Reply::redirect("/session"),
        "/session" => match r.headers.get("authorization").map(String::as_str) {
            // jo:secret
            Some("Basic am86c2VjcmV0" | "Bearer token") => Reply::json(
                200,
                json!({
                    "capabilities": { "urn:ietf:params:jmap:core": {} }, "accounts": {}, "apiUrl": "/api",
                }),
            ),
            _ => Reply::sign_in("Basic"),
        },
        "/page" => Reply::ok("<html>Welcome</html>"),
        "/elsewhere" => Reply::redirect("https://evil.test/session"),
        "/busy" => Reply::new(503, "").with("Retry-After", "30"),
        _ => Reply::not_found(),
    }
}

#[tokio::test]
async fn a_jmap_server_is_enough_to_find_the_session() {
    let world = World::new();
    world.web("mail.example.com", jmap_server);
    for entered in [
        "mail.example.com",
        "https://mail.example.com/",
        "https://mail.example.com/session",
    ] {
        let found = attempt(&world, &jmap(entered), "secret").await.unwrap();
        let Incoming::Jmap {
            session_url,
            username,
        } = found.incoming
        else {
            panic!()
        };
        assert_eq!(
            (session_url.as_str(), username.as_str()),
            ("https://mail.example.com/session", "jo")
        );
    }
    let token = Credential::Bearer(SecretString::from("token"));
    let keys = Keys {
        incoming: &token,
        outgoing: None,
    };
    let found = try_settings(
        &world.net().await,
        JO,
        &jmap("mail.example.com"),
        Some(keys),
    )
    .await
    .unwrap();
    assert_eq!(found, jmap("https://mail.example.com/session"));
}

#[tokio::test]
async fn jmap_errors_are_precise_and_the_password_stays_with_the_server() {
    let world = World::new();
    world
        .web("mail.example.com", jmap_server)
        .web("evil.test", jmap_server);
    for (path, kind) in [
        ("session", ErrorKind::Auth),
        ("page", ErrorKind::NotFound),
        ("nothing", ErrorKind::NotFound),
        ("elsewhere", ErrorKind::NotFound),
        ("busy", ErrorKind::RateLimited),
    ] {
        let e = attempt(
            &world,
            &jmap(&format!("https://mail.example.com/{path}")),
            "wrong",
        )
        .await
        .unwrap_err();
        is(&e, kind, ServerPart::Incoming);
        assert_eq!(
            e.message.contains("evil.test"),
            path == "elsewhere",
            "{}",
            e.message
        );
    }
    assert!(world.heard().iter().all(|h| h.host != "evil.test"));
    let e = attempt(&world, &jmap("nobody.example.com"), "secret")
        .await
        .unwrap_err();
    is(&e, ErrorKind::Network, ServerPart::Incoming);
}

#[tokio::test]
async fn an_exchange_server_is_recognised() {
    let world = World::new();
    world.web("owa.example.com", |r| match r.path.as_str() {
        "/EWS/Exchange.asmx" => Reply::sign_in("NTLM"),
        _ => Reply::not_found(),
    });
    let ews = |url: &str| AccountConfig {
        incoming: Incoming::Ews {
            url: url.into(),
            username: JO.into(),
        },
        outgoing: Outgoing::SameAsIncoming,
        sieve: None,
        sign_in: SignIn::Password,
    };
    let found = attempt(&world, &ews("owa.example.com"), "secret")
        .await
        .unwrap();
    assert_eq!(found, ews("https://owa.example.com/EWS/Exchange.asmx"));
    let e = attempt(&world, &ews("https://owa.example.com/other"), "secret")
        .await
        .unwrap_err();
    is(&e, ErrorKind::NotFound, ServerPart::Incoming);
}
