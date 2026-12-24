//! What belongs to the account: what it can do, searching, space, the automatic reply, addresses.

use crate::support::front::{Front, Looks};
use crate::support::raw::Raw;
use crate::support::store::Store;
use crate::support::{catch_up, net, password, provider, user};
use pr_jmap::JmapProvider;
use pr_testbed::{Testbed, wait_until};
use pr_types::{
    Credential, ErrorKind, Flags, MailProvider, RemoteOp, RemoteQuery, RemoteRef, StaticCredential,
    Vacation,
};
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn signing_in() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jsign");
    let p = provider(&tb, &user);
    assert_eq!(p.security(), None);
    let caps = MailProvider::verify(&p).await.unwrap();
    assert!(
        caps.multi_mailbox
            && caps.keywords
            && caps.push
            && caps.server_search
            && caps.server_threads
    );
    assert!(
        caps.quota
            && caps.submission
            && caps.auto_saves_sent
            && caps.vacation
            && caps.create_mailboxes
    );
    assert!(
        !caps.drop_box && caps.features.contains(&"WebSocket".to_owned()),
        "{:?}",
        caps.features
    );
    assert!(p.security().unwrap().contains("TLS 1.3"));
    assert_eq!(p.identities().await.unwrap()[0].email, user.name);

    let url = tb.jmap().session_url.clone();
    let wrong = |c: Credential| {
        JmapProvider::new(
            net(&tb),
            url.clone(),
            user.name.clone(),
            Arc::new(StaticCredential(c)),
        )
    };
    for credential in [
        Credential::Password("wrong".into()),
        Credential::Bearer("wrong".into()),
    ] {
        let error = MailProvider::verify(&wrong(credential)).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Auth);
    }
    // Something else than JMAP lives at this address.
    let elsewhere = url.replace("/jmap/session", "/nothing/here");
    let p = JmapProvider::new(net(&tb), elsewhere, user.name.clone(), password(&user));
    assert_eq!(
        MailProvider::verify(&p).await.unwrap_err().kind,
        ErrorKind::Unsupported
    );
    // Without the testbed's own authority the certificate is not trusted.
    let strict = pr_net::NetContext::new(pr_net::NetOptions::default()).unwrap();
    let p = JmapProvider::new(strict, url, user.name.clone(), password(&user));
    assert_eq!(
        MailProvider::verify(&p).await.unwrap_err().kind,
        ErrorKind::Certificate
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn searching() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jsearch");
    let raw = Raw::new(&tb, &user).await;
    let inbox = raw.inbox().await;
    let work = raw.create_mailbox("Work", None).await;
    let mail = |n: usize, from: &str, header: &str, subject: &str, text: &str| -> Vec<u8> {
        format!(
            "From: {from}\r\nMessage-ID: <s{n}.{}@x>\r\nSubject: {subject}\r\n{header}MIME-Version: 1.0\r\n\
             Content-Type: text/plain; charset=utf-8\r\n\r\n{text}\r\n",
            user.name
        )
        .into_bytes()
    };
    let time = |n: i64| Some(1_700_000_000 + n);
    let attached = "From: Eve <eve@example.org>\r\nMessage-ID: <s9@x>\r\nSubject: with a file\r\nContent-Type: \
                    multipart/mixed; boundary=b\r\n\r\n--b\r\n\r\ntext\r\n--b\r\nContent-Type: application/pdf; \
                    name=plan.pdf\r\nContent-Disposition: attachment; filename=plan.pdf\r\n\r\nx\r\n--b--\r\n";
    let messages = [
        (
            mail(
                0,
                "Ann <ann@example.org>",
                "To: bob@example.com\r\n",
                "Quarterly report",
                "The numbers are good",
            ),
            time(0),
        ),
        (
            mail(
                1,
                "Bob <bob@example.com>",
                "To: x@y.example\r\nCc: carol@example.net\r\n",
                "Lunch",
                "At noon, numbers later",
            ),
            time(10),
        ),
        (
            mail(
                2,
                "Ann <ann@example.org>",
                "To: dan@example.com\r\n",
                "Report on lunch",
                &"long text ".repeat(500),
            ),
            time(20),
        ),
        (attached.as_bytes().to_vec(), time(30)),
    ];
    let ids = raw.import_all(&messages, &[&inbox], &[]).await;
    raw.update(
        &ids[0],
        json!({ "keywords/$seen": true, "keywords/project": true }),
    )
    .await;
    raw.update(
        &ids[1],
        json!({ "keywords/$flagged": true, (format!("mailboxIds/{work}")): true }),
    )
    .await;
    let p = provider(&tb, &user);
    let search = async |q: RemoteQuery, limit: u32| -> Vec<usize> {
        let found = p.search(&q, limit).await.unwrap();
        found
            .iter()
            .map(|r| {
                ids.iter()
                    .position(|id| *r == RemoteRef::Id(id.clone()))
                    .unwrap()
            })
            .collect()
    };
    let all = || RemoteQuery::default();
    let words = |w: &[&str]| w.iter().map(|w| (*w).to_owned()).collect::<Vec<_>>();
    // Texts are indexed a moment after they arrive.
    tokio::task::block_in_place(|| {
        wait_until(Duration::from_secs(10), "the index is complete", || {
            let q = RemoteQuery {
                text: words(&["numbers"]),
                ..all()
            };
            let found = tokio::runtime::Handle::current()
                .block_on(p.search(&q, 10))
                .unwrap();
            (found.len() == 2).then_some(())
        });
    });
    assert_eq!(search(all(), 10).await, [3, 2, 1, 0], "newest first");
    assert_eq!(search(all(), 2).await, [3, 2]);
    assert_eq!(search(all(), 0).await, [0usize; 0]);
    assert_eq!(
        search(
            RemoteQuery {
                text: words(&["report", "numbers"]),
                ..all()
            },
            10
        )
        .await,
        [0]
    );
    assert_eq!(
        search(
            RemoteQuery {
                text: words(&["numbers are"]),
                ..all()
            },
            10
        )
        .await,
        [0]
    );
    assert_eq!(
        search(
            RemoteQuery {
                subject: words(&["lunch"]),
                ..all()
            },
            10
        )
        .await,
        [2, 1]
    );
    assert_eq!(
        search(
            RemoteQuery {
                from: words(&["ann"]),
                ..all()
            },
            10
        )
        .await,
        [2, 0]
    );
    assert_eq!(
        search(
            RemoteQuery {
                to: words(&["carol"]),
                ..all()
            },
            10
        )
        .await,
        [1]
    );
    assert_eq!(
        search(
            RemoteQuery {
                unread: Some(false),
                ..all()
            },
            10
        )
        .await,
        [0]
    );
    assert_eq!(
        search(
            RemoteQuery {
                flagged: Some(true),
                ..all()
            },
            10
        )
        .await,
        [1]
    );
    assert_eq!(
        search(
            RemoteQuery {
                mailbox: Some(work.clone()),
                ..all()
            },
            10
        )
        .await,
        [1]
    );
    assert_eq!(
        search(
            RemoteQuery {
                mailbox: Some("kw:project".into()),
                ..all()
            },
            10
        )
        .await,
        [0]
    );
    assert_eq!(
        search(
            RemoteQuery {
                since: time(10),
                before: time(30),
                ..all()
            },
            10
        )
        .await,
        [2, 1]
    );
    assert_eq!(
        search(
            RemoteQuery {
                has_attachment: Some(true),
                ..all()
            },
            10
        )
        .await,
        [3]
    );
    assert_eq!(
        search(
            RemoteQuery {
                larger: Some(3000),
                ..all()
            },
            10
        )
        .await,
        [2]
    );
    assert_eq!(
        search(
            RemoteQuery {
                smaller: Some(3000),
                ..all()
            },
            10
        )
        .await,
        [3, 1, 0]
    );
    let mean = RemoteQuery {
        text: words(&["\" OR \\ ' (*", "it's"]),
        ..all()
    };
    assert_eq!(search(mean, 10).await, [0usize; 0]);

    // What the engine then asks for, about messages that are not on this device.
    let mut refs = p.search(&all(), 10).await.unwrap();
    refs.push(RemoteRef::Id("gone".into()));
    let messages = p.fetch_messages(&refs).await.unwrap();
    let store = Store::default();
    catch_up(&p, &store).await;
    assert_eq!(messages.len(), 4);
    for m in messages {
        let RemoteRef::Id(id) = &m.r#ref else {
            panic!()
        };
        let row = &store.lock().rows[id];
        assert_eq!(
            (m.size, m.received_at, m.parts.len()),
            (row.size, row.received_at, row.parts.len())
        );
        assert_eq!(
            m.mailboxes.iter().cloned().collect::<BTreeSet<_>>(),
            row.mailboxes
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_automatic_reply() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jvacation");
    let p = provider(&tb, &user);
    assert!(!p.vacation().await.unwrap().enabled);
    let on = Vacation {
        enabled: true,
        from: Some(1_800_000_000),
        until: Some(1_800_086_399),
        subject: "Away: \"Ä\"".into(),
        message: "I am away.\n\nBack <soon> & rested 🎉".into(),
        contacts_only: false,
    };
    p.set_vacation(&on).await.unwrap();
    assert_eq!(p.vacation().await.unwrap(), on);
    let raw = Raw::new(&tb, &user).await;
    let stored = raw
        .call("VacationResponse/get", json!({ "ids": ["singleton"] }))
        .await;
    let (from, to) = (&stored["list"][0]["fromDate"], &stored["list"][0]["toDate"]);
    assert_eq!(
        (from.as_str(), to.as_str()),
        (Some("2027-01-15T08:00:00Z"), Some("2027-01-16T08:00:00Z"))
    );
    // Somebody has written a formatted one in the meantime.
    let html = json!({ "update": { "singleton": { "textBody": null, "htmlBody": "<p>Gone&nbsp;<b>fishing</b></p>" } } });
    raw.call("VacationResponse/set", html).await;
    assert_eq!(p.vacation().await.unwrap().message, "Gone fishing");
    let off = Vacation {
        enabled: false,
        from: None,
        until: None,
        subject: String::new(),
        ..on.clone()
    };
    p.set_vacation(&off).await.unwrap();
    assert_eq!(p.vacation().await.unwrap(), off);
    let stored = raw
        .call("VacationResponse/get", json!({ "ids": ["singleton"] }))
        .await;
    assert!(stored["list"][0]["htmlBody"].is_null());
    let error = p
        .set_vacation(&Vacation {
            contacts_only: true,
            ..on
        })
        .await
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unsupported);
    assert_eq!(p.vacation().await.unwrap(), off, "nothing has changed");
}

/// Stalwart has no limit for the users of the testbed, and so there is nothing to show.
#[tokio::test(flavor = "multi_thread")]
async fn space() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jquota");
    let p = provider(&tb, &user);
    if let Some(quota) = p.quota().await.unwrap() {
        assert!(quota.limit > 0 && quota.used <= quota.limit, "{quota:?}");
    }
}

/// More mailboxes than the server describes in one answer, some of them deep down.
#[tokio::test(flavor = "multi_thread")]
async fn many_mailboxes() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jmanybox");
    let raw = Raw::new(&tb, &user).await;
    let mut parent = None;
    for n in 0..5 {
        parent = Some(
            raw.create_mailbox(&format!("Level {n}"), parent.as_deref())
                .await,
        );
    }
    // Stalwart does not want more of them than it describes at once.
    let create: serde_json::Map<_, _> = (0..190)
        .map(|n| (format!("m{n}"), json!({ "name": format!("Box {n}") })))
        .collect();
    let done = raw.call("Mailbox/set", json!({ "create": create })).await;
    assert_eq!(done["created"].as_object().unwrap().len(), 190);
    let session = |s: &mut serde_json::Value| {
        s["capabilities"]["urn:ietf:params:jmap:core"]["maxObjectsInGet"] = 40.into();
    };
    let front = Front::new(
        &tb,
        Looks {
            session: Box::new(session),
            ..Looks::default()
        },
    )
    .await;
    let p = JmapProvider::new(net(&tb), front.url(), user.name.clone(), password(&user));
    let all = p.list_mailboxes().await.unwrap();
    assert_eq!(all.len(), 5 + 5 + 190);
    assert_eq!(
        all.iter()
            .map(|m| &m.remote_id)
            .collect::<BTreeSet<_>>()
            .len(),
        all.len()
    );
    assert_eq!(all, provider(&tb, &user).list_mailboxes().await.unwrap());
    let deepest = all
        .iter()
        .find(|m| Some(&m.remote_id) == parent.as_ref())
        .unwrap();
    assert_eq!(
        deepest.path,
        ["Level 0", "Level 1", "Level 2", "Level 3", "Level 4"]
    );
    let last = all
        .iter()
        .find(|m| m.path == ["Box 189"])
        .unwrap()
        .remote_id
        .clone();
    let id = raw
        .import(&crate::support::mail("x", ""), &[&last], &[], None)
        .await;
    let store = Store::default();
    catch_up(&p, &store).await;
    assert_eq!(store.lock().rows[&id].mailboxes, BTreeSet::from([last]));
    let op = RemoteOp::SetFlags {
        refs: vec![RemoteRef::Id(id)],
        add: Flags::SEEN,
        remove: Flags::empty(),
    };
    p.apply(op, false).await.unwrap();
}
