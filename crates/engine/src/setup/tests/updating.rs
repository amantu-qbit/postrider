use super::*;
use crate::arrivals;

#[tokio::test]
async fn name_colour_and_place_need_no_server() {
    let (mut d, account) = desk_with_account().await;
    let ben = add(&d.session, request("ben@example.org", "right"))
        .await
        .unwrap();
    d.internet.forget_seen();
    for host in ["imap.example.org", "smtp.example.org"] {
        d.internet
            .change(host, |m| m.trouble = Trouble::Fails(ErrorKind::Network));
    }
    let req = UpdateAccountReq {
        name: Some("Work".into()),
        color: Some("#8E4FB0".into()),
        position: Some(1),
        // The page sends everything it has, also what is as before.
        config: Some(account.config.clone()),
        ..change(account.id)
    };
    let changed = update(&d.session, req).await.unwrap();
    assert_eq!(
        (
            changed.name.as_str(),
            changed.color.as_str(),
            changed.position
        ),
        ("Work", "#8e4fb0", 1)
    );
    assert_eq!(
        d.accounts().await.iter().map(|a| a.id).collect::<Vec<_>>(),
        [ben.id, account.id]
    );
    assert_eq!(d.internet.world().seen, []);
    assert_eq!(
        d.said()
            .await
            .iter()
            .filter(|e| **e == AppEvent::AccountsChanged)
            .count(),
        2
    );

    let nameless = update(
        &d.session,
        UpdateAccountReq {
            name: Some(" ".into()),
            ..change(account.id)
        },
    )
    .await
    .unwrap();
    assert_eq!(nameless.name, "anna@example.org");
    let e = update(
        &d.session,
        UpdateAccountReq {
            color: Some("blue".into()),
            ..change(account.id)
        },
    )
    .await;
    assert_eq!(e.unwrap_err().kind, ErrorKind::Invalid);
    let e = update(
        &d.session,
        UpdateAccountReq {
            name: Some("X".into()),
            ..change(AccountId(99))
        },
    )
    .await;
    assert_eq!(e.unwrap_err().kind, ErrorKind::NotFound);
}

#[tokio::test]
async fn an_account_that_is_off_keeps_its_mail_and_connects_to_nobody() {
    let (mut d, account) = desk_with_account().await;
    let id = account.id;
    let off = update(
        &d.session,
        UpdateAccountReq {
            enabled: Some(false),
            ..change(id)
        },
    )
    .await
    .unwrap();
    assert!(!off.enabled);
    d.until("everything is closed", async || {
        d.internet.world().open == 0
    })
    .await;
    let held = d
        .session
        .store
        .list(
            api::View::All {
                account_id: Some(id),
            },
            0,
            10,
        )
        .await
        .unwrap();
    assert_eq!(held.items.len(), 1);
    assert_eq!(
        d.session
            .account(id)
            .unwrap()
            .link
            .provider
            .verify()
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Network
    );
    d.restart().await;
    assert_eq!(d.internet.world().seen, [], "not even after a restart");

    // A new password can be tried and stored, and the account stays off.
    let req = UpdateAccountReq {
        password: Some("wrong".into()),
        ..change(id)
    };
    assert_eq!(
        update(&d.session, req).await.unwrap_err().kind,
        ErrorKind::Auth
    );
    for host in ["imap.example.org", "smtp.example.org"] {
        d.internet.change(host, |m| m.password = "new".into());
    }
    assert!(
        !update(
            &d.session,
            UpdateAccountReq {
                password: Some("new".into()),
                ..change(id)
            }
        )
        .await
        .unwrap()
        .enabled
    );
    d.until("everything is closed", async || {
        d.internet.world().open == 0
    })
    .await;

    d.internet.change("imap.example.org", |m| {
        m.mail
            .deliver("INBOX", mail("friend@example.net", "Again", "?"));
    });
    assert!(
        update(
            &d.session,
            UpdateAccountReq {
                enabled: Some(true),
                ..change(id)
            }
        )
        .await
        .unwrap()
        .enabled
    );
    d.until_inbox(&["Again", "Hello"]).await;
}

#[tokio::test]
async fn a_new_password_is_stored_only_if_it_works() {
    let (mut d, account) = desk_with_account().await;
    let id = account.id;
    let wrong = UpdateAccountReq {
        password: Some("wrong".into()),
        name: Some("Not now".into()),
        ..change(id)
    };
    let e = update(&d.session, wrong).await.unwrap_err();
    assert_eq!(
        (e.kind, e.server),
        (ErrorKind::Auth, Some(ServerPart::Incoming))
    );
    assert_eq!(d.accounts().await, std::slice::from_ref(&account));
    assert_eq!(d.secret(id, "password").await.as_deref(), Some("right"));
    assert!(!d.said().await.contains(&AppEvent::AccountsChanged));
    d.internet.change("imap.example.org", |m| {
        m.mail
            .deliver("INBOX", mail("friend@example.net", "Still there", "?"));
    });
    d.until_inbox(&["Hello", "Still there"]).await;

    // The provider has another one now.
    for host in ["imap.example.org", "smtp.example.org"] {
        d.internet.change(host, |m| m.password = "new".into());
    }
    d.internet.forget_seen();
    update(
        &d.session,
        UpdateAccountReq {
            password: Some("new".into()),
            ..change(id)
        },
    )
    .await
    .unwrap();
    assert_eq!(d.secret(id, "password").await.as_deref(), Some("new"));
    d.until_idle(id).await;
    assert_eq!(
        d.internet.seen("imap.example.org:993"),
        ["new"],
        "the account goes on with the connection of the check"
    );
    assert_eq!(
        d.inbox().await,
        ["Hello", "Still there"],
        "nothing is downloaded again"
    );
    d.restart().await;
    d.until_idle(id).await;
}

#[tokio::test]
async fn only_what_has_just_been_typed_is_corrected() {
    let (d, account) = desk_with_account().await;
    let id = account.id;
    d.internet.world().typed.clear();
    d.internet
        .change("smtp.example.org", |m| m.password = "special".into());
    let own = UpdateAccountReq {
        smtp_password: Some(api::SmtpPassword::Own {
            password: "special".into(),
        }),
        ..change(id)
    };
    let account = update(&d.session, own).await.unwrap();
    let typed = d.internet.world().typed.remove(0);
    assert_eq!(
        (typed.config.incoming, typed.config.outgoing),
        (Incoming::Graph, account.config.outgoing.clone()),
        "the other side is left alone"
    );
    assert_eq!(typed.incoming, "special", "and its password at home");

    // Another way to sign in, with the password that is stored: as it was typed, or not at all.
    let mut config = account.config.clone();
    if let Incoming::Imap { server } = &mut config.incoming {
        server.auth = AuthMethod::Plain;
    }
    let req = UpdateAccountReq {
        config: Some(config.clone()),
        ..change(id)
    };
    assert_eq!(update(&d.session, req).await.unwrap().config, config);
    assert_eq!(d.internet.world().typed, []);

    // Somebody writes the name in another way, and it turns out to be the old one.
    let shown = async |d: &Desk| d.session.store.list(INBOX, 0, 200).await.unwrap().items;
    let before = shown(&d).await;
    d.internet.world().correct = Some(|config| {
        if let Incoming::Imap { server } = &mut config.incoming {
            server.username = "anna@example.org".into();
        }
    });
    let mut other = config.clone();
    if let Incoming::Imap { server } = &mut other.incoming {
        server.username = "customer 17".into();
    }
    let req = UpdateAccountReq {
        config: Some(other),
        password: Some("right".into()),
        ..change(id)
    };
    assert_eq!(update(&d.session, req).await.unwrap().config, config);
    let ids = |all: Vec<api::ThreadRow>| all.into_iter().map(|t| t.id).collect::<Vec<_>>();
    assert_eq!(
        ids(shown(&d).await),
        ids(before),
        "so it is still the same mailbox"
    );
    assert_eq!(d.inbox().await, ["Hello"]);
}

#[tokio::test]
async fn a_stored_password_never_goes_to_a_server_it_was_not_entered_for() {
    let (d, account) = desk_with_account().await;
    d.internet.world().typed.clear();
    let other = FakeServer::new(Style::Folders);
    for (host, port) in [
        ("imap.example.org", 1993),
        ("elsewhere.example", 993),
        ("elsewhere.example", 465),
    ] {
        d.internet.add(host, port, "right", &other);
    }
    let incoming = |server| AccountConfig {
        incoming: Incoming::Imap { server },
        ..account.config.clone()
    };
    let anna = "anna@example.org";
    let start_tls = ServerConfig {
        tls: TlsMode::StartTls,
        ..server("imap.example.org", 993, anna)
    };
    let filters = AccountConfig {
        sieve: Some(server("elsewhere.example", 4190, anna)),
        ..account.config.clone()
    };
    for (config, side) in [
        (
            incoming(server("imap.example.org", 1993, anna)),
            ServerPart::Incoming,
        ),
        (
            incoming(server("elsewhere.example", 993, anna)),
            ServerPart::Incoming,
        ),
        (
            incoming(server("imap.example.org", 993, "ben@example.org")),
            ServerPart::Incoming,
        ),
        (incoming(start_tls), ServerPart::Incoming),
        (
            with_smtp_at(&account.config, server("elsewhere.example", 465, anna)),
            ServerPart::Outgoing,
        ),
        (filters, ServerPart::Filters),
    ] {
        let e = update(
            &d.session,
            UpdateAccountReq {
                config: Some(config),
                ..change(account.id)
            },
        )
        .await
        .unwrap_err();
        assert_eq!((e.kind, e.server), (ErrorKind::Auth, Some(side)));
    }
    assert_eq!(d.internet.world().seen, []);
    assert_eq!(d.internet.world().typed, []);
    // The same server, spelled in another way, is the same server.
    let same = UpdateAccountReq {
        config: Some(incoming(server("IMAP.example.org.", 993, anna))),
        ..change(account.id)
    };
    assert_eq!(
        update(&d.session, same).await.unwrap().config,
        account.config
    );
    assert_eq!(d.accounts().await, [account]);
}

#[tokio::test]
async fn the_password_for_outgoing_mail_can_become_one_of_its_own_and_back() {
    let (d, account) = desk_with_account().await;
    let id = account.id;
    d.internet
        .change("smtp.example.org", |m| m.password = "special".into());
    let own = |p: &str| UpdateAccountReq {
        smtp_password: Some(api::SmtpPassword::Own { password: p.into() }),
        ..change(id)
    };
    let e = update(&d.session, own("wrong")).await.unwrap_err();
    assert_eq!(
        (e.kind, e.server),
        (ErrorKind::Auth, Some(ServerPart::Outgoing))
    );
    assert!(
        update(&d.session, own("special"))
            .await
            .unwrap()
            .own_smtp_password
    );
    assert_eq!(
        d.secret(id, "smtp_password").await.as_deref(),
        Some("special")
    );
    d.until_idle(id).await;
    assert_eq!(
        d.internet.seen("imap.example.org:993").len(),
        1,
        "that side was not tried, but started again"
    );

    // The one for incoming mail has been entered for this server at the beginning, but not since.
    let same = UpdateAccountReq {
        smtp_password: Some(api::SmtpPassword::SameAsIncoming),
        ..change(id)
    };
    let e = update(&d.session, same.clone()).await.unwrap_err();
    assert_eq!(
        (e.kind, e.server),
        (ErrorKind::Auth, Some(ServerPart::Outgoing))
    );
    d.internet
        .change("smtp.example.org", |m| m.password = "right".into());
    let same = UpdateAccountReq {
        password: Some("right".into()),
        ..same
    };
    assert!(!update(&d.session, same).await.unwrap().own_smtp_password);
    assert_eq!(d.secret(id, "smtp_password").await, None);
    assert_eq!(
        d.internet.seen("smtp.example.org:465"),
        ["wrong", "special", "right"]
    );
}

#[tokio::test]
async fn another_server_is_another_mailbox_and_another_port_is_not() {
    let (mut d, account) = desk_with_account().await;
    let id = account.id;
    let mail_here = d.internet.world_mail("imap.example.org");
    d.internet
        .add("imap.example.org", 1993, "right", &mail_here);
    let elsewhere = FakeServer::new(Style::Folders);
    elsewhere.deliver("INBOX", mail("friend@example.net", "New home", "Moved?"));
    d.internet.add("imap.new.example", 993, "right", &elsewhere);
    let config = |server| {
        Some(AccountConfig {
            incoming: Incoming::Imap { server },
            ..account.config.clone()
        })
    };
    let before = d.session.store.stored_mailboxes(id).await.unwrap();
    // What the engine learns from the mail that comes in.
    let store = &d.session.store;
    let whose = Some("id mx.example.org");
    let notes = [
        ("auth_server", whose),
        // And from the mail that goes out.
        ("outbox keeps copies", Some("yes")),
        ("outbox largest message", Some("1000")),
    ];
    for (name, value) in notes {
        store.set_note(Some(id), name, value).await.unwrap();
    }

    let port = config(server("imap.example.org", 1993, "anna@example.org"));
    let req = UpdateAccountReq {
        config: port,
        password: Some("right".into()),
        ..change(id)
    };
    update(&d.session, req).await.unwrap();
    d.until_idle(id).await;
    assert_eq!(d.inbox().await, ["Hello"]);
    let scopes = d.session.store.scopes(id).await.unwrap();
    assert!(
        scopes.iter().all(|s| s.state.is_some()),
        "it goes on where it was"
    );
    for (name, value) in notes {
        let known = d.session.store.note(Some(id), name).await.unwrap();
        assert_eq!(known.as_deref(), value, "{name}");
    }

    let moved = config(server("imap.new.example", 993, "anna@example.org"));
    let req = UpdateAccountReq {
        config: moved.clone(),
        password: Some("right".into()),
        ..change(id)
    };
    let changed = update(&d.session, req).await.unwrap();
    assert_eq!(Some(changed.config), moved);
    d.until_inbox(&["New home"]).await;
    d.until_idle(id).await;
    let after = d.session.store.stored_mailboxes(id).await.unwrap();
    assert_eq!(
        before.iter().map(|m| m.id).max(),
        after.iter().map(|m| m.id).max(),
        "mailboxes stay what they were"
    );
    let known = arrivals::learned_server(&d.session, id).await.unwrap();
    assert_eq!(known, None, "a stranger could use this name now");
    for (name, _) in notes {
        let known = d.session.store.note(Some(id), name).await.unwrap();
        assert_eq!(known, None, "{name}");
    }
    assert!(d.said().await.contains(&AppEvent::MailboxesChanged));
    d.restart().await;
    d.until_idle(id).await;
    assert_eq!(d.inbox().await, ["New home"]);

    // Nor can it become one that is there already.
    let ben = add(&d.session, request("ben@example.org", "right"))
        .await
        .unwrap();
    let req = UpdateAccountReq {
        config: Some(ben.config),
        password: Some("right".into()),
        ..change(id)
    };
    assert_eq!(
        update(&d.session, req).await.unwrap_err().kind,
        ErrorKind::Conflict
    );
}

#[tokio::test]
async fn two_changes_at_once_do_not_become_a_mixture() {
    let (d, account) = desk_with_account().await;
    for host in ["imap.example.org", "smtp.example.org"] {
        d.internet
            .change(host, |m| m.delay = Duration::from_millis(3));
    }
    let mail_here = d.internet.world_mail("imap.example.org");
    d.internet.add("smtp.example.org", 587, "right", &mail_here);
    d.internet
        .add("smtp.example.org", 2525, "right", &mail_here);
    let to = |port| UpdateAccountReq {
        config: Some(with_smtp_at(
            &account.config,
            server("smtp.example.org", port, "anna@example.org"),
        )),
        password: Some("right".into()),
        ..change(account.id)
    };
    let local = UpdateAccountReq {
        name: Some("Work".into()),
        ..change(account.id)
    };
    let (a, b, c) = tokio::join!(
        update(&d.session, to(587)),
        update(&d.session, to(2525)),
        update(&d.session, local)
    );
    c.unwrap();
    let (won, lost) = match (a, b) {
        (Ok(a), Err(e)) | (Err(e), Ok(a)) => (a, e),
        (a, b) => panic!("{a:?} {b:?}"),
    };
    assert_eq!(lost.kind, ErrorKind::Conflict);
    let now = d.accounts().await.remove(0);
    assert_eq!((now.config, now.name.as_str()), (won.config, "Work"));
    d.until_idle(account.id).await;
}
