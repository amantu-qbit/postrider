use super::*;
use pr_types::api::SyncStatus;

#[tokio::test]
async fn an_account_is_there_with_its_mail_after_one_sign_in_on_each_side() {
    let mut d = Desk::new().await;
    d.internet.change("imap.example.org", |m| {
        m.addresses = vec![
            Address::new(Some("Sales"), "sales@example.org"),
            Address::new(None, "anna@example.org"),
        ];
    });
    let account = add(&d.session, request(" anna@example.org ", "right"))
        .await
        .unwrap();
    assert_eq!(
        (account.email.as_str(), account.name.as_str()),
        ("anna@example.org", "anna@example.org")
    );
    assert_eq!(account.color, "#2f7d5b");
    let identity = |i: &api::Identity| (i.name.clone(), i.email.clone(), i.is_default);
    assert_eq!(
        account.identities.iter().map(identity).collect::<Vec<_>>(),
        [
            ("Anna Example".into(), "anna@example.org".into(), true),
            ("Sales".into(), "sales@example.org".into(), false),
        ]
    );
    assert!(
        account.caps.server_search,
        "what the server can do is known already"
    );

    d.until_inbox(&["Hello"]).await;
    assert_eq!(
        d.internet.seen("imap.example.org:993"),
        ["right"],
        "the account goes on with the same connection"
    );
    assert_eq!(d.internet.seen("smtp.example.org:465"), ["right"]);
    let said = d.said().await;
    assert!(
        said.contains(&AppEvent::AccountsChanged) && said.contains(&AppEvent::MailboxesChanged)
    );
    assert!(
        !said.contains(&AppEvent::SettingsChanged),
        "nobody has touched the settings"
    );
    assert_eq!(
        d.session.store.settings().await.unwrap(),
        Settings::default()
    );

    d.restart().await;
    d.until_idle(account.id).await;
    assert_eq!(d.accounts().await, [account]);
    assert_eq!(d.internet.seen("imap.example.org:993").len(), 2);
}

#[tokio::test]
async fn what_the_user_has_chosen_is_stored() {
    let d = Desk::new().await;
    d.internet
        .change("smtp.example.org", |m| m.password = "other".into());
    let mut req = request("anna@example.org", "right");
    (req.name, req.color, req.smtp_password) =
        ("Work".into(), Some("#123ABC".into()), Some("other".into()));
    let account = add(&d.session, req).await.unwrap();
    assert_eq!(
        (account.name.as_str(), account.color.as_str()),
        ("Work", "#123abc")
    );
    assert!(account.own_smtp_password);
    assert_eq!(
        d.secret(account.id, "password").await.as_deref(),
        Some("right")
    );
    assert_eq!(
        d.secret(account.id, "smtp_password").await.as_deref(),
        Some("other")
    );
    assert_eq!(d.internet.seen("smtp.example.org:465"), ["other"]);
}

#[tokio::test]
async fn typed_settings_are_corrected_before_anything_is_stored() {
    let mut d = Desk::new().await;
    d.internet.world().correct = Some(|config| {
        *config = at_example_org("anna@example.org");
    });
    let typed = |user: &str| {
        let mut req = request("anna@example.org", "right");
        let start_tls = |host, port| ServerConfig {
            tls: TlsMode::StartTls,
            ..server(host, port, user)
        };
        req.config.incoming = Incoming::Imap {
            server: start_tls("imap.example.org", 143),
        };
        req.config = with_smtp_at(&req.config, start_tls("smtp.example.org", 587));
        req
    };
    let account = add(&d.session, typed("anna")).await.unwrap();
    assert_eq!(account.config, at_example_org("anna@example.org"));
    d.until_inbox(&["Hello"]).await;
    let first = d.internet.world().typed.remove(0);
    assert_eq!(first.config, typed("anna").config);
    assert_eq!(
        (first.incoming.as_str(), first.outgoing.as_deref()),
        ("right", Some("right"))
    );

    // The same mailbox under a name that can be seen to be the same, and under one that turns out to be.
    d.internet.forget_seen();
    for (user, is_asked) in [("Anna", false), ("customer 17", true)] {
        let e = add(&d.session, typed(user)).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Conflict, "{user}");
        assert_eq!(!d.internet.world().seen.is_empty(), is_asked, "{user}");
    }
    d.restart().await;
    assert_eq!(d.accounts().await, [account]);
}

/// Whoever sends without signing in shows nobody a password, not even to find out whether it would do.
#[tokio::test]
async fn a_server_without_sign_in_gets_no_password() {
    let d = Desk::new().await;
    let mut req = request("anna@example.org", "right");
    req.config = with_smtp_at(&req.config, server("smtp.example.org", 465, ""));
    // The server in memory wants one, so this fails. What counts is what it was asked with.
    let _ = add(&d.session, req).await;
    let typed = d.internet.world().typed.remove(0);
    assert_eq!(
        (typed.config.outgoing, typed.outgoing),
        (Outgoing::SameAsIncoming, None)
    );
}

#[tokio::test]
async fn an_error_says_which_side_it_is_about_and_leaves_nothing_behind() {
    use ServerPart::{Incoming as In, Outgoing as Out};
    let mut d = Desk::new().await;
    let fails = async |d: &Desk, req: AddAccountReq| {
        let e = add(&d.session, req).await.unwrap_err();
        d.assert_untouched().await;
        (e.kind, e.server, e.message)
    };
    let (kind, server, message) = fails(&d, request("anna@example.org", "wrong")).await;
    assert_eq!((kind, server), (ErrorKind::Auth, Some(In)));
    assert!(
        !message.contains("Sending"),
        "one password, one error: {message}"
    );

    let mut req = request("anna@example.org", "right");
    req.smtp_password = Some("wrong".into());
    let (kind, server, message) = fails(&d, req).await;
    assert_eq!((kind, server), (ErrorKind::Auth, Some(Out)));
    assert!(message.starts_with("Sending mail"), "{message}");

    // Slow computers must not decide which of the two is found out first.
    d.internet.change("smtp.example.org", |m| {
        m.trouble = Trouble::Fails(ErrorKind::TlsRequired)
    });
    let (kind, server, message) = fails(&d, request("anna@example.org", "wrong")).await;
    assert_eq!((kind, server), (ErrorKind::Auth, Some(In)));
    assert!(
        message.contains("Sending mail does not work either"),
        "{message}"
    );

    d.internet
        .change("smtp.example.org", |m| m.trouble = Trouble::Hangs);
    let (kind, server, _) = fails(&d, request("anna@example.org", "right")).await;
    assert_eq!((kind, server), (ErrorKind::Timeout, Some(Out)));
    d.internet
        .change("imap.example.org", |m| m.trouble = Trouble::Hangs);
    let (kind, server, _) = fails(&d, request("anna@example.org", "right")).await;
    assert_eq!((kind, server), (ErrorKind::Timeout, Some(In)));
    assert_eq!(d.said().await, [], "there is nothing to tell");
}

#[tokio::test]
async fn what_makes_no_sense_or_is_dangerous_never_reaches_a_server() {
    let d = Desk::new().await;
    let kind = async |change: fn(&mut AddAccountReq)| {
        let mut req = request("anna@example.org", "right");
        change(&mut req);
        add(&d.session, req).await.unwrap_err().kind
    };
    assert_eq!(kind(|r| r.email = "anna".into()).await, ErrorKind::Invalid);
    assert_eq!(kind(|r| r.password = None).await, ErrorKind::Auth);
    assert_eq!(
        kind(|r| r.password = Some("".into())).await,
        ErrorKind::Auth
    );
    assert_eq!(
        kind(|r| r.color = Some("red".into())).await,
        ErrorKind::Invalid
    );
    assert_eq!(
        kind(|r| r.config.outgoing = Outgoing::SameAsIncoming).await,
        ErrorKind::Invalid
    );
    let unencrypted = |r: &mut AddAccountReq| {
        r.config.incoming = Incoming::Imap {
            server: ServerConfig {
                tls: TlsMode::None,
                ..server("imap.example.org", 993, "anna")
            },
        };
    };
    assert_eq!(kind(unencrypted).await, ErrorKind::TlsRequired);
    let in_the_browser = |r: &mut AddAccountReq| {
        r.config.sign_in = SignIn::Oauth {
            provider: OAuthProvider::Google,
        };
    };
    assert_eq!(kind(in_the_browser).await, ErrorKind::Auth);
    assert_eq!(
        kind(|r| {
            r.config.sign_in = SignIn::Oauth {
                provider: OAuthProvider::Google,
            };
            r.oauth_flow = Some("0123".into());
        })
        .await,
        ErrorKind::NotFound
    );
    assert_eq!(d.internet.world().seen, []);
    d.assert_untouched().await;
}

#[tokio::test]
async fn the_same_mailbox_is_there_only_once_also_if_somebody_clicks_twice() {
    let d = Desk::new().await;
    d.internet
        .change("imap.example.org", |m| m.delay = Duration::from_millis(5));
    let mut spelled = request("Anna@Example.org", "right");
    spelled.config.incoming = Incoming::Imap {
        server: server(" IMAP.example.ORG. ", 993, "ANNA@example.org"),
    };
    let (a, b) = tokio::join!(
        add(&d.session, request("anna@example.org", "right")),
        add(&d.session, spelled.clone())
    );
    let refused = match (a, b) {
        (Ok(_), Err(e)) | (Err(e), Ok(_)) => e,
        (a, b) => panic!("{a:?} {b:?}"),
    };
    assert_eq!(refused.kind, ErrorKind::Conflict);
    assert_eq!(d.accounts().await.len(), 1);

    d.internet.forget_seen();
    assert_eq!(
        add(&d.session, spelled).await.unwrap_err().kind,
        ErrorKind::Conflict
    );
    assert_eq!(d.internet.world().seen, [], "this needs no server");
    // Somebody else at the same provider is somebody else.
    let other = add(&d.session, request("ben@example.org", "right"))
        .await
        .unwrap();
    assert_eq!(other.color, "#1f8a8a", "colours are different");
}

#[tokio::test]
async fn half_an_account_from_before_a_crash_is_removed_and_no_other() {
    let mut d = Desk::new().await;
    let whole = add(&d.session, request("anna@example.org", "right"))
        .await
        .unwrap();
    // What there is after the first writes.
    d.session
        .store
        .set_note(None, "account_before", Some(&whole.id.0.to_string()))
        .await
        .unwrap();
    let half = pr_store::NewAccount {
        email: "ben@example.org".into(),
        name: String::new(),
        display_name: String::new(),
        config: at_example_org("ben@example.org"),
        caps: ProviderCaps::default(),
    };
    d.session.store.add_account(half).await.unwrap();
    d.restart().await;
    assert_eq!(d.accounts().await, std::slice::from_ref(&whole));
    d.restart().await;
    assert_eq!(d.accounts().await, [whole], "and this happens once");
}

#[tokio::test]
async fn a_connection_that_went_the_old_way_is_not_used_after_the_proxy_was_changed() {
    let d = Desk::new().await;
    d.internet
        .change("smtp.example.org", |m| m.delay = Duration::from_millis(40));
    let (added, changed) = tokio::join!(
        add(&d.session, request("anna@example.org", "right")),
        async {
            d.until("one side is through", async || {
                !d.internet.seen("imap.example.org:993").is_empty()
            })
            .await;
            d.session.reconnect().await
        }
    );
    changed.unwrap();
    d.until_idle(added.unwrap().id).await;
    assert_eq!(d.internet.seen("imap.example.org:993").len(), 2);
}

#[tokio::test]
async fn a_drop_box_that_is_in_use_is_asked_again() {
    let d = Desk::new().await;
    let mut req = request("anna@example.org", "right");
    req.config.incoming = Incoming::Pop3 {
        server: server("imap.example.org", 993, "anna"),
        keep_days: Some(7),
    };
    d.internet
        .change("imap.example.org", |m| m.trouble = Trouble::Busy(3));
    let account = add(&d.session, req).await.unwrap();
    remove(
        &d.session,
        AccountRef {
            account_id: account.id,
        },
    )
    .await
    .unwrap();
    // Other servers mean something else with it.
    d.internet
        .change("imap.example.org", |m| m.trouble = Trouble::Busy(3));
    assert_eq!(
        add(&d.session, request("anna@example.org", "right"))
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Network
    );
}

#[tokio::test]
async fn an_account_that_cannot_work_says_why_and_does_not_disturb_the_others() {
    let mut d = Desk::new().await;
    let good = add(&d.session, request("anna@example.org", "right"))
        .await
        .unwrap();
    // Stored by hand, or by a version with other ideas.
    let mut config = at_example_org("ben@example.org");
    config.outgoing = Outgoing::SameAsIncoming;
    let caps = ProviderCaps::default();
    let new = pr_store::NewAccount {
        email: "ben@example.org".into(),
        name: String::new(),
        display_name: String::new(),
        config,
        caps,
    };
    let bad = d.session.store.add_account(new).await.unwrap();
    // This one has lost its password.
    let mut req = request("cleo@example.org", "right");
    req.name = "Lost".into();
    let lost = add(&d.session, req).await.unwrap();
    d.session
        .store
        .delete_secret(Some(lost.id), "password")
        .await
        .unwrap();

    d.restart().await;
    d.until_idle(good.id).await;
    let error = async |id| {
        let status = || -> SyncStatus { d.session.account(id).unwrap().status() };
        d.until("it says what is wrong", async || status().error.is_some())
            .await;
        status().error.unwrap()
    };
    assert_eq!(error(bad.id).await.kind, ErrorKind::Unsupported);
    let missing = error(lost.id).await;
    assert_eq!(missing.kind, ErrorKind::Auth);
    assert!(
        missing.message.contains("Enter it again"),
        "{}",
        missing.message
    );

    let repaired = update(
        &d.session,
        UpdateAccountReq {
            password: Some("right".into()),
            ..change(lost.id)
        },
    )
    .await;
    d.until_idle(repaired.unwrap().id).await;
}

#[tokio::test]
async fn the_end_does_not_wait_for_a_server_that_is_being_tried() {
    let d = Desk::new().await;
    d.internet
        .change("imap.example.org", |m| m.trouble = Trouble::Hangs);
    let s = d.session.clone();
    let adding = tokio::spawn(async move { add(&s, request("anna@example.org", "right")).await });
    d.until("it is being tried", async || {
        !d.internet.seen("smtp.example.org:465").is_empty()
    })
    .await;
    d.session.end().await.unwrap();
    assert_eq!(
        adding.await.unwrap().unwrap_err().kind,
        ErrorKind::Cancelled
    );
}
