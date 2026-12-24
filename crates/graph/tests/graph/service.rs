//! Folders, labels, search, automatic replies, addresses, the sign-in and the limits.

use crate::client::*;
use bytes::Bytes;
use pr_graph::mock::{Fault, GraphServer, SearchDates, Trouble};
use pr_types::*;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn find<'a>(list: &'a [RemoteMailbox], path: &[&str]) -> Option<&'a RemoteMailbox> {
    list.iter().find(|m| m.path == path)
}

#[tokio::test]
async fn folders_in_any_language() {
    for no_folder_class in [false, true] {
        let (server, client) = inbox_with(3).await;
        server.quirks(|q| (q.no_folder_class, q.list_page) = (no_folder_class, 7));
        let m = &client.mailbox;
        m.set_read(&m.messages("inbox")[0].id, true);
        for (folder, name) in [
            ("inbox", "Posteingang"),
            ("drafts", "Entw\u{fc}rfe"),
            ("sentitems", "Gesendet"),
            ("deleteditems", "Gel\u{f6}scht"),
            ("junkemail", "Junk"),
        ] {
            m.rename_folder(folder, name);
        }
        // Somebody's own folder that is called like one of the others.
        m.add_folder("msgfolderroot", "Inbox");
        let deep = (0..12).fold("msgfolderroot".to_owned(), |above, n| {
            m.add_folder(&above, &format!("Level {n}"))
        });
        for n in 0..30 {
            m.add_folder("inbox", &format!("Project {n}"));
        }
        for (name, hidden, search, class) in [
            ("Hidden", true, false, "IPF.Note"),
            ("Search", false, true, "IPF.Note"),
            ("Contacts", false, false, "IPF.Contact"),
            ("Outlook", false, false, "IPF.Note.OutlookHomepage"),
        ] {
            m.add_folder("msgfolderroot", name);
            m.disguise_folder(name, hidden, search, class);
        }
        client.list().await.unwrap();
        let list = client.mailboxes();
        let role = |path: &[&str]| find(&list, path).unwrap().role;
        assert_eq!(role(&["Posteingang"]), Some(MailboxRole::Inbox));
        assert_eq!(role(&["Entw\u{fc}rfe"]), Some(MailboxRole::Drafts));
        assert_eq!(role(&["Gesendet"]), Some(MailboxRole::Sent));
        assert_eq!(role(&["Gel\u{f6}scht"]), Some(MailboxRole::Trash));
        assert_eq!(role(&["Junk"]), Some(MailboxRole::Junk));
        assert_eq!(role(&["Archive"]), Some(MailboxRole::Archive));
        assert_eq!(role(&["Inbox"]), None);
        for name in [
            "Hidden",
            "Search",
            "Outbox",
            "Conversation History",
            "Sync Issues",
        ] {
            assert!(find(&list, &[name]).is_none(), "{name}");
        }
        assert_eq!(
            find(&list, &["Contacts"]).is_some(),
            no_folder_class,
            "nobody can tell without the class"
        );
        assert!(find(&list, &["Outlook"]).is_some());
        assert_eq!(
            list.iter()
                .find(|m| m.remote_id == deep)
                .unwrap()
                .path
                .len(),
            12
        );
        let inbox = find(&list, &["Posteingang"]).unwrap();
        assert_eq!((inbox.total, inbox.unread), (Some(3), Some(2)));
        assert!(!inbox.can_delete && !inbox.can_rename);
        let project = find(&list, &["Posteingang", "Project 29"]).unwrap();
        assert!(project.can_delete && project.can_rename);
        assert_eq!(project.parent.as_ref(), Some(&inbox.remote_id));

        let scopes = client.scopes();
        assert_eq!(scopes.len(), list.len());
        assert_eq!(
            scopes
                .iter()
                .filter(|s| s.rank == 0)
                .map(|s| &s.id)
                .collect::<Vec<_>>(),
            [&inbox.remote_id]
        );
        assert_lawful(&server);
    }
}

#[tokio::test]
async fn the_folders_take_as_many_round_trips_as_there_are_levels() {
    let (server, client) = inbox_with(0).await;
    for n in 0..60 {
        let id = client.mailbox.add_folder("msgfolderroot", &format!("A{n}"));
        client.mailbox.add_folder(&id, "B");
    }
    client.list().await.unwrap();
    server.requests();
    client.list().await.unwrap();
    let trips = server
        .requests()
        .iter()
        .filter(|r| !r.starts_with(' '))
        .count();
    assert!(trips <= 1 + 60usize.div_ceil(20), "{trips} requests");
    assert_lawful(&server);
}

#[tokio::test]
async fn labels_have_their_colours() {
    for no_categories in [false, true] {
        let (server, client) = inbox_with(3).await;
        server.quirks(|q| q.no_categories = no_categories);
        let m = &client.mailbox;
        let first = m.messages("inbox")[0].id.clone();
        m.set_categories(&first, &["Red category", "Nobody's, with \u{fc}"]);
        client.settle().await.unwrap();
        client.assert_same();
        let list = client.mailboxes();
        let label = |id: &str| list.iter().find(|m| m.remote_id == id).unwrap();
        let red = label("kw:Red category");
        assert_eq!(
            (red.kind, red.path.as_slice()),
            (MailboxKind::Label, &["Red category".to_owned()][..])
        );
        assert_eq!(red.color.is_some(), !no_categories);
        assert_eq!(label("kw:Nobody's, with \u{fc}").color, None);
        assert_lawful(&server);
    }
}

fn letter(from: &str, subject: &str, text: &str) -> Bytes {
    format!(
        "From: {from}\r\nTo: me@here.example\r\nCc: team@here.example\r\nSubject: {subject}\r\n\
         Date: Mon, 12 Nov 2018 10:01:02 +0000\r\nMIME-Version: 1.0\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\r\n{text}\r\n"
    )
    .into()
}

/// Searches, and returns the subjects of what was found, newest first.
async fn search(client: &Client, query: &RemoteQuery, limit: u32) -> Vec<String> {
    let found = client.graph.search(query, limit).await.unwrap();
    let all = client.graph.fetch_messages(&found).await.unwrap();
    assert_eq!(all.len(), found.len());
    assert!(all.is_sorted_by_key(|m| -m.received_at));
    all.iter().map(|m| headers(m).subject).collect()
}

#[tokio::test]
async fn searching() {
    const DAY: i64 = 24 * 3600;
    let (server, client) = inbox_with(0).await;
    let m = &client.mailbox;
    let work = m.add_folder("msgfolderroot", "Work");
    let list = |words: &[&str]| words.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    let old = m.store(
        "inbox",
        letter("Ann <ann@else.example>", "Pizza", "On Friday?"),
        NOON - 40 * DAY,
    );
    m.store(
        "Work",
        letter(
            "bob@else.example",
            "Budget",
            "pizza for the team, 100% \"free\"",
        ),
        NOON - 20 * DAY,
    );
    let new = m.store(
        "inbox",
        letter(
            "Ann <ann@else.example>",
            "Friday",
            "x".repeat(50_000).as_str(),
        ),
        NOON,
    );
    m.set_read(&old, true);
    m.set_flagged(&new, true);
    m.set_categories(&old, &["It's food"]);
    let all = RemoteQuery::default;
    for dates in [
        SearchDates::Understood,
        SearchDates::Refused,
        SearchDates::Nothing,
    ] {
        server.quirks(|q| q.search_dates = dates);
        for (query, expected) in [
            (all(), "Friday Budget Pizza"),
            (
                RemoteQuery {
                    text: list(&["pizza"]),
                    ..all()
                },
                "Budget Pizza",
            ),
            (
                RemoteQuery {
                    text: list(&["pizza", "friday"]),
                    ..all()
                },
                "Pizza",
            ),
            (
                RemoteQuery {
                    text: list(&["for the team"]),
                    ..all()
                },
                "Budget",
            ),
            (
                RemoteQuery {
                    text: list(&["the for team"]),
                    ..all()
                },
                "",
            ),
            (
                RemoteQuery {
                    text: list(&["OR", "\"", "a) (b", "from:bob@else.example"]),
                    ..all()
                },
                "",
            ),
            (
                RemoteQuery {
                    from: list(&["ann@else.example"]),
                    ..all()
                },
                "Friday Pizza",
            ),
            (
                RemoteQuery {
                    to: list(&["team@here.example"]),
                    subject: list(&["budget"]),
                    ..all()
                },
                "Budget",
            ),
            (
                RemoteQuery {
                    mailbox: Some(work.clone()),
                    text: list(&["pizza"]),
                    ..all()
                },
                "Budget",
            ),
            (
                RemoteQuery {
                    mailbox: Some(work.clone()),
                    ..all()
                },
                "Budget",
            ),
            (
                RemoteQuery {
                    mailbox: Some("kw:it's food".into()),
                    ..all()
                },
                "Pizza",
            ),
            (
                RemoteQuery {
                    mailbox: Some("kw:It's food".into()),
                    text: list(&["pizza"]),
                    ..all()
                },
                "Pizza",
            ),
            (
                RemoteQuery {
                    larger: Some(20_000),
                    ..all()
                },
                "Friday",
            ),
            (
                RemoteQuery {
                    smaller: Some(20_000),
                    ..all()
                },
                "Budget Pizza",
            ),
            (
                RemoteQuery {
                    unread: Some(true),
                    ..all()
                },
                "Friday Budget",
            ),
            (
                RemoteQuery {
                    unread: Some(false),
                    text: list(&["pizza"]),
                    ..all()
                },
                "Pizza",
            ),
            (
                RemoteQuery {
                    flagged: Some(true),
                    ..all()
                },
                "Friday",
            ),
            (
                RemoteQuery {
                    flagged: Some(false),
                    before: Some(NOON - 30 * DAY),
                    ..all()
                },
                "Pizza",
            ),
            (
                RemoteQuery {
                    since: Some(NOON - 20 * DAY),
                    before: Some(NOON),
                    ..all()
                },
                "Budget",
            ),
            (
                RemoteQuery {
                    text: list(&["pizza"]),
                    since: Some(NOON - 20 * DAY),
                    ..all()
                },
                "Budget",
            ),
            (
                RemoteQuery {
                    text: list(&["pizza"]),
                    before: Some(NOON - 20 * DAY),
                    ..all()
                },
                "Pizza",
            ),
            (
                RemoteQuery {
                    has_attachment: Some(true),
                    ..all()
                },
                "",
            ),
        ] {
            assert_eq!(
                search(&client, &query, 50).await.join(" "),
                expected,
                "{query:?} {dates:?}"
            );
        }
    }
    assert_lawful(&server);
}

#[tokio::test]
async fn many_results() {
    let (server, client) = inbox_with(700).await;
    server.quirks(|q| q.list_page = 40);
    let words = |w: &str| RemoteQuery {
        text: vec![w.into()],
        ..RemoteQuery::default()
    };
    assert_eq!(search(&client, &words("message"), 100).await.len(), 100);
    let newest = search(&client, &words("message"), 3).await;
    assert_eq!(newest, ["Message 699", "Message 698", "Message 697"]);
    assert_eq!(
        search(&client, &RemoteQuery::default(), 100).await[99],
        "Message 600"
    );
    assert!(
        client
            .graph
            .search(&words("message"), 0)
            .await
            .unwrap()
            .is_empty()
    );
    // Those that disappear between the search and the look at them are left out.
    let mut found = client.graph.search(&words("message"), 3).await.unwrap();
    client
        .mailbox
        .delete(&client.mailbox.messages("inbox")[1].id);
    found.push(found[0].clone());
    assert_eq!(client.graph.fetch_messages(&found).await.unwrap().len(), 3);
    assert_lawful(&server);
}

#[tokio::test]
async fn automatic_replies() {
    let (server, client) = inbox_with(0).await;
    let m = &client.mailbox;
    let g = &client.graph;
    assert_eq!(g.vacation().await.unwrap(), Vacation::default());
    // Set in Outlook, with its names for time zones.
    let formatted =
        "<html><body><p>I am <b>away</b> &amp; back soon.</p><p>Yours</p></body></html>";
    m.set_automatic_replies(json!({
        "status": "scheduled", "externalAudience": "contactsOnly",
        "internalReplyMessage": formatted, "externalReplyMessage": "<p>Not here</p>",
        "scheduledStartDateTime": {"dateTime": "2026-07-01T08:00:00.0000000", "timeZone": "W. Europe Standard Time"},
        "scheduledEndDateTime": {"dateTime": "2026-12-24T08:00:00.0000000", "timeZone": "Pacific Standard Time"},
    }));
    let mut v = g.vacation().await.unwrap();
    assert!(v.enabled && v.contacts_only);
    assert_eq!(
        (v.from, v.until),
        (Some(1_782_885_600), Some(1_798_128_000))
    );
    assert!(
        v.message.starts_with("I am")
            && v.message.contains("away & back soon.")
            && !v.message.contains('<')
    );

    // Only the end changes, and the texts keep their form.
    v.until = Some(1_798_128_000 + 3600);
    g.set_vacation(&v).await.unwrap();
    let after = m.automatic_replies();
    assert_eq!(
        (
            &after["internalReplyMessage"],
            &after["externalReplyMessage"]
        ),
        (&json!(formatted), &json!("<p>Not here</p>"))
    );
    assert_eq!(g.vacation().await.unwrap(), v);
    server.requests();
    g.set_vacation(&v).await.unwrap();
    assert_eq!(
        server.requests().len(),
        1,
        "nothing to change, nothing written"
    );

    v = Vacation {
        message: "Line 1\n\n<b> & \"x\"  y".into(),
        contacts_only: false,
        from: None,
        until: None,
        ..v
    };
    g.set_vacation(&v).await.unwrap();
    assert_eq!(g.vacation().await.unwrap(), v);
    let after = m.automatic_replies();
    assert_eq!(
        (&after["status"], &after["externalAudience"]),
        (&json!("alwaysEnabled"), &json!("all"))
    );
    assert!(
        !after["externalReplyMessage"]
            .as_str()
            .unwrap()
            .contains("<b>")
    );
    v.enabled = false;
    g.set_vacation(&v).await.unwrap();
    assert_eq!(m.automatic_replies()["status"], "disabled");
    assert_eq!(g.vacation().await.unwrap(), v);
    let wrong = Vacation {
        enabled: true,
        from: Some(NOON),
        until: Some(NOON - 1),
        ..v
    };
    assert_eq!(
        g.set_vacation(&wrong).await.unwrap_err().kind,
        ErrorKind::Invalid
    );
    assert_lawful(&server);
}

#[tokio::test]
async fn the_addresses_of_the_user() {
    let (server, client) = inbox_with(0).await;
    client.mailbox.add_alias("info@here.example");
    let all = |list: Vec<Address>| list.into_iter().map(|a| a.email).collect::<Vec<_>>();
    assert_eq!(
        all(client.graph.identities().await.unwrap()),
        ["me@here.example", "info@here.example"]
    );
    server.quirks(|q| q.no_proxy_addresses = true);
    assert_eq!(
        all(client.graph.identities().await.unwrap()),
        ["me@here.example"]
    );
    server.fail(Fault::status("GET", "/me", 403, "Authorization_RequestDenied").times(2));
    assert!(client.graph.identities().await.unwrap().is_empty());
    assert_lawful(&server);
}

#[tokio::test]
async fn an_expired_token_is_renewed_once() {
    let (server, client) = inbox_with(60).await;
    client.settle().await.unwrap();
    client.mailbox.renew_token();
    let some: Vec<RemoteRef> = client.ids("inbox").into_iter().map(RemoteRef::Id).collect();
    // Several requests notice it at the same time.
    let all =
        futures_util::future::join_all((0..6).map(|_| client.graph.fetch_messages(&some))).await;
    assert!(all.iter().all(|r| r.as_ref().is_ok_and(|m| m.len() == 60)));
    assert_eq!(client.tokens.renewed.load(Ordering::Relaxed), 1);
    client.poll().await.unwrap();
    assert_eq!(client.tokens.renewed.load(Ordering::Relaxed), 1);

    // An account that was blocked: asked once more and then given up.
    server.requests();
    server.fail(
        Fault::status(
            "GET",
            "/me/mailFolders/inbox",
            401,
            "InvalidAuthenticationToken",
        )
        .times(9),
    );
    let e = MailProvider::verify(&client.graph).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Auth);
    assert_eq!(server.requests().len(), 2);
    assert_lawful(&server);
}

#[tokio::test]
async fn what_the_service_refuses() {
    let (server, client) = inbox_with(1).await;
    client.settle().await.unwrap();
    for (status, code, kind) in [
        (401, "InvalidAuthenticationToken", ErrorKind::Auth),
        (403, "ErrorAccessDenied", ErrorKind::Permission),
        (403, "Authorization_RequestDenied", ErrorKind::Permission),
        (404, "MailboxNotEnabledForRESTAPI", ErrorKind::Unsupported),
        (404, "ErrorItemNotFound", ErrorKind::NotFound),
        (403, "ErrorQuotaExceeded", ErrorKind::Quota),
        (507, "ErrorQuotaExceeded", ErrorKind::Quota),
        (500, "ErrorInternalServerError", ErrorKind::Network),
        (504, "", ErrorKind::Timeout),
    ] {
        server.fail(Fault::status("GET", "/me/mailFolders/inbox", status, code).times(3));
        let e = MailProvider::verify(&client.graph).await.unwrap_err();
        assert_eq!(e.kind, kind, "{status} {code}: {e:?}");
        assert!(
            !e.message.contains("on purpose"),
            "the words of the server are a detail: {e:?}"
        );
        while MailProvider::verify(&client.graph).await.is_err() {}
    }
    assert_lawful(&server);
}

#[tokio::test]
async fn the_service_wants_us_to_slow_down() {
    let (server, client) = inbox_with(5).await;
    client.settle().await.unwrap();
    server.fail(Fault::throttled("GET", "/me/mailFolders/inbox", 1));
    let begun = Instant::now();
    // The pause is for the whole account.
    let verify = || MailProvider::verify(&client.graph);
    let (a, b) = tokio::join!(verify(), async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        client.graph.vacation().await
    });
    a.unwrap();
    b.unwrap();
    assert!(begun.elapsed() >= Duration::from_secs(1));

    server.fail(Fault::throttled("GET", "/me/mailFolders/inbox", 120));
    let begun = Instant::now();
    let e = verify().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::RateLimited);
    assert!(e.retry_after.is_some_and(|t| t > Duration::from_secs(100)));
    // Everybody is told at once, and nothing is sent in the meantime.
    server.requests();
    assert_eq!(
        client.graph.vacation().await.unwrap_err().kind,
        ErrorKind::RateLimited
    );
    assert!(server.requests().is_empty() && begun.elapsed() < Duration::from_secs(5));
    assert_lawful(&server);
}

#[tokio::test]
async fn never_more_than_four_requests_at_a_time() {
    let (server, client) = inbox_with(30).await;
    client.settle().await.unwrap();
    server.latency(Duration::from_millis(20));
    let ids = client.ids("inbox");
    let raw = |n: usize| {
        let id = RemoteRef::Id(ids[n].clone());
        let graph = &client.graph;
        let priority = if n.is_multiple_of(2) {
            Priority::Interactive
        } else {
            Priority::Background
        };
        async move { graph.fetch_raw(&id, priority, &mut Vec::new()).await }
    };
    let all = futures_util::future::join_all((0..30).map(raw)).await;
    assert!(all.iter().all(Result::is_ok));
    assert_lawful(&server);
}

#[tokio::test]
async fn what_it_can_do() {
    let (server, client) = inbox_with(0).await;
    let caps = MailProvider::verify(&client.graph).await.unwrap();
    assert!(
        caps.keywords
            && caps.submission
            && caps.auto_saves_sent
            && caps.vacation
            && !caps.push
            && !caps.multi_mailbox
    );
    assert!(caps.features.iter().any(|f| f.contains("push")));
    let (signals, _receiver) = tokio::sync::mpsc::channel(1);
    assert_eq!(
        client.graph.watch(&[], signals).await.unwrap_err().kind,
        ErrorKind::Unsupported
    );
    assert!(client.graph.quota().await.unwrap().is_none());
    assert!(client.graph.changed(&[]).await.unwrap().is_empty());
    assert!(client.graph.fetch_messages(&[]).await.unwrap().is_empty());
    client.graph.trim().await;
    client.graph.close().await;
    assert_lawful(&server);
}

#[tokio::test]
async fn a_token_never_leaves_for_another_place() {
    let server = GraphServer::start().await;
    let mailbox = server.user("me@here.example");
    let token = std::sync::Arc::new(StaticCredential(Credential::Bearer("x".to_owned().into())));
    for url in [
        "https://graph.microsoft.com/v1.0",
        "https://graph.microsoft.com.evil.example/v1.0",
        "http://192.0.2.1/v1.0",
        "http://localhost.evil.example/",
        "http://127.0.0.1@evil.example/",
        "ftp://127.0.0.1/",
    ] {
        let provider = pr_graph::GraphProvider::new(net(), token.clone());
        assert!(provider.with_base(url).is_err(), "{url}");
    }
    let client = Client::new(&server, &mailbox);
    client.list().await.unwrap();
    server.fail(Fault::new(
        "GET",
        "/me/mailFolders/inbox",
        Trouble::BreakBefore,
    ));
    MailProvider::verify(&client.graph).await.unwrap();
    assert_lawful(&server);
}
