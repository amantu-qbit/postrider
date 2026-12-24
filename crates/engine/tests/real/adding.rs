use crate::desk::*;
use crate::tiny::{Authority, Tiny};
use pr_testbed::lag::Lag;
use pr_testbed::{Server, Testbed, User};
use pr_types::api::*;
use pr_types::*;
use std::time::{Duration, Instant};

/// Add an account, see the mail that is there, and the mail that comes.
async fn works(tb: &Testbed, user: &User, config: AccountConfig) {
    tb.deliver(user, &mail("Before"));
    let mut d = Desk::new(tb).await;
    let account = d.add(user, config.clone()).await.unwrap();
    assert_eq!((&account.config, account.enabled), (&config, true));
    assert_eq!(
        (account.name.as_str(), account.identities[0].name.as_str()),
        (user.name.as_str(), "Anna Example")
    );
    d.until_inbox(account.id, 1).await;
    d.until_idle(account.id).await;

    d.forget_events().await;
    let raw = mail("After");
    tokio::task::block_in_place(|| tb.deliver(user, &raw));
    if !account.caps.push {
        // As if the computer had been asleep.
        d.engine.wake();
    }
    let changed = |e: &AppEvent| matches!(e, AppEvent::ThreadsChanged { account_id, .. } if *account_id == account.id);
    d.event("news", |e| changed(e).then_some(())).await;
    d.until_inbox(account.id, 2).await;

    d.restart().await;
    d.until_idle(account.id).await;
    assert_eq!(d.inbox(account.id).await, 2);
    // The colour, the identities, what the server can do: all of it is as it was.
    let after = d.accounts().await.remove(0);
    assert_eq!(
        (after.color, after.identities, after.config),
        (account.color, account.identities, account.config)
    );
    d.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn imap_on_dovecot() {
    let Some(tb) = testbed() else { return };
    let user = tb.user("engine-imap");
    works(&tb, &user, imap(&tb, &user)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn imap_on_a_server_that_can_do_nothing_else() {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(Server::Minimal, "engine-minimal");
    works(&tb, &user, imap(&tb, &user)).await;
}

/// This server says nothing about its folders. Those that it makes for everybody have the usual names, and
/// one that another program has made in the language of the user takes nothing away from them.
#[tokio::test(flavor = "multi_thread")]
async fn folders_are_known_by_their_names_where_the_server_does_not_tell() {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(Server::Minimal, "engine-names");
    tokio::task::block_in_place(|| tb.imap(&user).create("INBOX.Archiv"));
    let d = Desk::new(&tb).await;
    let id = d.add(&user, imap(&tb, &user)).await.unwrap().id;
    d.until_idle(id).await;
    let all = d.state().await.mailboxes;
    let named = |role| {
        let mut all = all.iter().filter(|m| m.role == Some(role));
        let name = all.next().map(|m| m.name.as_str());
        assert!(all.next().is_none(), "there are two for {role:?}");
        name
    };
    use MailboxRole as R;
    assert_eq!(
        [R::Inbox, R::Sent, R::Drafts, R::Junk, R::Trash, R::Archive].map(named),
        ["INBOX", "Sent", "Drafts", "spam", "Trash", "Archive"].map(Some)
    );
    d.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn imap_on_stalwart() {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(Server::Stalwart, "engine-stalwart");
    works(&tb, &user, imap(&tb, &user)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn pop3_on_dovecot() {
    let Some(tb) = testbed() else { return };
    let user = tb.user("engine-pop");
    works(&tb, &user, pop3(&tb, &user)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn jmap_on_stalwart() {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(Server::Stalwart, "engine-jmap");
    works(&tb, &user, jmap(&tb, &user)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn starttls_works_and_a_server_without_it_is_refused() {
    let Some(tb) = testbed() else { return };
    let user = tb.user("engine-starttls");
    let config = |port| {
        let start_tls = |port| ServerConfig {
            tls: TlsMode::StartTls,
            ..server(tb.host(), port, &user.name)
        };
        let mut config = pop3(&tb, &user);
        config.outgoing = Outgoing::Smtp {
            server: start_tls(tb.postfix().submission),
        };
        config.incoming = match port {
            Some(port) => Incoming::Imap {
                server: start_tls(port),
            },
            None => Incoming::Pop3 {
                server: start_tls(tb.full().pop3),
                keep_days: None,
            },
        };
        config
    };
    let d = Desk::new(&tb).await;
    let e = d
        .add(&user, config(tb.full().imap_no_starttls))
        .await
        .unwrap_err();
    assert_eq!(
        (e.kind, e.server),
        (ErrorKind::TlsRequired, Some(ServerPart::Incoming))
    );
    d.add(&user, config(None)).await.unwrap();
}

/// The rest of what can be corrected is tried in `pr-discover`.
#[tokio::test(flavor = "multi_thread")]
async fn settings_that_are_almost_right_are_put_right() {
    let Some(tb) = testbed() else { return };
    let user = tb.user("engine-almost");
    let d = Desk::new(&tb).await;
    // Each port with the encryption of the other one.
    let there = |tls, port| ServerConfig {
        tls,
        ..server(tb.host(), port, &user.name)
    };
    let config = |incoming, outgoing| AccountConfig {
        incoming: Incoming::Imap {
            server: there(incoming, tb.full().imap),
        },
        outgoing: Outgoing::Smtp {
            server: there(outgoing, tb.postfix().submissions),
        },
        ..imap(&tb, &user)
    };
    let typed = config(TlsMode::Implicit, TlsMode::StartTls);
    let account = d.add(&user, typed).await.unwrap();
    assert_eq!(account.config, config(TlsMode::StartTls, TlsMode::Implicit));
    d.until_idle(account.id).await;

    // Only the name of the server.
    let user = tb.user_on(Server::Stalwart, "engine-almost");
    let right = jmap(&tb, &user);
    let Incoming::Jmap {
        session_url,
        username,
    } = &right.incoming
    else {
        panic!("{right:?}");
    };
    let typed = AccountConfig {
        incoming: Incoming::Jmap {
            session_url: session_url.replace("/jmap/session", ""),
            username: username.clone(),
        },
        ..right.clone()
    };
    assert_ne!(typed, right);
    let account = d.add(&user, typed).await.unwrap();
    assert_eq!(account.config, right);
    d.until_idle(account.id).await;

    // Something else answers there. `NotFound` would mean that a sign-in in the browser is gone.
    d.remove(account.id).await;
    let nothing = AccountConfig {
        incoming: Incoming::Jmap {
            session_url: session_url.replace("/jmap/session", "/nothing/here"),
            username: username.clone(),
        },
        ..right
    };
    let e = d.add(&user, nothing).await.unwrap_err();
    assert_eq!(
        (e.kind, e.server),
        (ErrorKind::Protocol, Some(ServerPart::Incoming)),
        "{}",
        e.message
    );
    d.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_password_is_found_on_the_side_where_it_is_wrong() {
    let Some(tb) = testbed() else { return };
    let (dovecot, stalwart) = (
        tb.user("engine-wrong"),
        tb.user_on(Server::Stalwart, "engine-wrong"),
    );
    let d = Desk::new(&tb).await;
    for (user, config) in [
        (&dovecot, imap(&tb, &dovecot)),
        (&dovecot, pop3(&tb, &dovecot)),
        (&stalwart, imap(&tb, &stalwart)),
        (&stalwart, jmap(&tb, &stalwart)),
    ] {
        let mut req = request(user, config.clone());
        req.password = Some("wrong".into());
        let e = d.engine.accounts_add(req).await.unwrap_err();
        assert_eq!(
            (e.kind, e.server),
            (ErrorKind::Auth, Some(ServerPart::Incoming)),
            "{config:?}"
        );
        assert!(!e.message.contains(&user.name), "{}", e.message);
    }
    let mut req = request(&dovecot, pop3(&tb, &dovecot));
    req.smtp_password = Some("wrong".into());
    let e = d.engine.accounts_add(req).await.unwrap_err();
    assert_eq!(
        (e.kind, e.server),
        (ErrorKind::Auth, Some(ServerPart::Outgoing))
    );
    assert!(d.accounts().await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_does_not_answer_is_named_in_time() {
    let Some(tb) = testbed() else { return };
    let user = tb.user("engine-silent");
    let line = Lag::to((tb.host(), tb.postfix().submissions));
    line.stall();
    let mut config = pop3(&tb, &user);
    config.outgoing = Outgoing::Smtp {
        server: server(tb.host(), line.port(), &user.name),
    };
    let d = Desk::new(&tb).await;
    let start = Instant::now();
    let e = d.add(&user, config).await.unwrap_err();
    assert_eq!(
        (e.kind, e.server),
        (ErrorKind::Timeout, Some(ServerPart::Outgoing))
    );
    assert!(
        start.elapsed() < Duration::from_secs(25),
        "{:?}",
        start.elapsed()
    );
    assert!(e.message.starts_with("Sending mail"), "{}", e.message);
}

#[tokio::test(flavor = "multi_thread")]
async fn giving_up_at_any_moment_leaves_an_account_that_works_or_none() {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(Server::Stalwart, "engine-cancel");
    tb.deliver(&user, &mail("Here"));
    let d = Desk::new(&tb).await;
    // How long it takes if nobody gives up.
    let start = Instant::now();
    let id = d.add(&user, jmap(&tb, &user)).await.unwrap().id;
    let whole = start.elapsed();
    d.remove(id).await;
    let (mut added, mut given_up) = (0, 0);
    for n in 0..30_u32 {
        let config = if n % 2 == 0 {
            jmap(&tb, &user)
        } else {
            pop3(&tb, &user)
        };
        let cancel = async {
            tokio::time::sleep(whole.mul_f64(f64::from(n * 7 % 30) / 25.0)).await;
            d.engine.accounts_cancel_setup(Empty {}).await.unwrap();
        };
        let (result, ()) = tokio::join!(d.add(&user, config), cancel);
        match result {
            Ok(account) => {
                added += 1;
                d.until_inbox(account.id, 1).await;
                d.remove(account.id).await;
            }
            Err(e) => {
                given_up += 1;
                assert_eq!(e.kind, ErrorKind::Cancelled, "{e:?}");
            }
        }
        let state = d.state().await;
        assert!(
            state.accounts.is_empty() && state.mailboxes.is_empty() && state.sync.is_empty(),
            "{state:?}"
        );
    }
    println!("{added} added, {given_up} given up, {whole:?} without");
}

/// Some servers store what SCRAM needs only when somebody changes the password.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_offers_scram_without_being_able_to_gets_one_other_attempt() {
    let ca = Authority::new();
    let tiny = Tiny::new(&ca.issue(), "right").await;
    let mut d = Desk::trusting(ca.pem, Vec::new()).await;
    let config = AccountConfig {
        incoming: Incoming::Pop3 {
            server: server("localhost", tiny.pop, "anna"),
            keep_days: None,
        },
        outgoing: Outgoing::Smtp {
            server: server("localhost", tiny.smtp, "anna"),
        },
        sieve: None,
        sign_in: SignIn::Password,
    };
    let add = async |d: &Desk, password: &str, change: fn(&mut ServerConfig)| {
        let mut config = config.clone();
        if let (Incoming::Pop3 { server: a, .. }, Outgoing::Smtp { server: b }) =
            (&mut config.incoming, &mut config.outgoing)
        {
            change(a);
            change(b);
        }
        tiny.seen();
        let result = d.engine.accounts_add(AddAccountReq {
            email: "anna@example.org".into(),
            name: String::new(),
            display_name: String::new(),
            color: None,
            config,
            password: Some(password.into()),
            smtp_password: None,
            oauth_flow: None,
        });
        let result = result.await;
        let mut seen = tiny.seen();
        seen.sort();
        (result, seen)
    };
    let (result, seen) = add(&d, "wrong", |_| {}).await;
    assert_eq!(result.unwrap_err().kind, ErrorKind::Auth);
    assert_eq!(
        seen,
        ["pop PLAIN", "pop SCRAM-SHA-256", "pop SCRAM-SHA-256"],
        "the password itself, the address as the name, and nothing at the other server"
    );
    // Whoever has chosen a method gets that one and no other.
    let (result, seen) = add(&d, "right", |s| s.auth = AuthMethod::ScramSha256).await;
    assert_eq!(result.unwrap_err().kind, ErrorKind::Auth);
    assert!(seen.iter().all(|s| s == "pop SCRAM-SHA-256"), "{seen:?}");

    let (result, _) = add(&d, "right", |_| {}).await;
    let account = result.unwrap();
    let methods = |a: &Account| match (&a.config.incoming, &a.config.outgoing) {
        (Incoming::Pop3 { server: a, .. }, Outgoing::Smtp { server: b }) => (a.auth, b.auth),
        other => panic!("{other:?}"),
    };
    assert_eq!(methods(&account), (AuthMethod::Plain, AuthMethod::Plain));
    d.until_idle(account.id).await;

    // Later it does not try anything by itself.
    d.restart().await;
    d.until_idle(account.id).await;
    tiny.seen();
    tiny.set_password("new");
    d.engine.wake();
    d.restart().await;
    assert_eq!(d.trouble(account.id).await.kind, ErrorKind::Auth);
    assert!(tiny.seen().iter().all(|s| s == "pop PLAIN"));
    d.update(UpdateAccountReq {
        password: Some("new".into()),
        ..change(account.id)
    })
    .await
    .unwrap();
    d.until_idle(account.id).await;
    d.engine.stop().await;
    d.until("nobody stays connected", async || tiny.open() == 0)
        .await;
}

/// Only what is in the table, for which nobody has to be asked. The rest is tried where nothing leaves the
/// computer, in `setup/tests` and in `pr-discover`.
#[tokio::test]
async fn a_provider_we_know_is_found_at_once() {
    let d = Desk::trusting(Authority::new().pem, Vec::new()).await;
    let discover = |email: &str| {
        d.engine.accounts_discover(DiscoverReq {
            email: email.into(),
        })
    };
    assert_eq!(
        discover(" anna@gmail.com").await.unwrap().provider,
        "Google"
    );
    assert_eq!(
        discover("nobody").await.unwrap_err().kind,
        ErrorKind::Invalid
    );
    let providers = d.engine.accounts_oauth_providers(Empty {}).await.unwrap();
    assert!(
        providers
            .iter()
            .any(|p| p.provider == OAuthProvider::Google)
    );
}
