//! Automatic replies that real servers send.

mod common;

use common::{SERVERS, client, folders, mail, rule, send};
use pr_sieve::{Action, AutoReply, Condition};
use pr_testbed::{Server, Testbed, User, wait_until};
use pr_types::{ErrorKind, Timestamp, Vacation};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const DAY: i64 = 86_400;

fn now() -> Timestamp {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    now.as_secs().try_into().unwrap()
}

fn away(subject: &str, message: &str) -> Vacation {
    Vacation {
        enabled: true,
        subject: subject.into(),
        message: message.into(),
        ..Vacation::default()
    }
}

/// Messages in the inbox, as text.
fn inbox(tb: &Testbed, user: &User) -> Vec<String> {
    let mut imap = tb.imap(user);
    let uids = imap.uids("INBOX");
    uids.into_iter()
        .map(|uid| String::from_utf8(imap.raw("INBOX", uid)).unwrap())
        .collect()
}

/// Sends a message from each of them to the user, and waits for a reply to the last one, who gets
/// one in any case. So everybody else has had the time as well.
fn write_to(tb: &Testbed, user: &User, from: &[&User], subject: &str, last: &User) {
    for (n, sender) in from.iter().chain([&last]).enumerate() {
        let id = format!("{n}.{}", subject.replace(' ', "."));
        send(
            tb,
            &sender.name,
            user,
            &mail(&id, &sender.name, &user.name, subject),
        );
    }
    wait_until(Duration::from_secs(20), "a reply", || {
        inbox(tb, last)
            .iter()
            .any(|m| m.contains("In-Reply-To"))
            .then_some(())
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_arrives_once() {
    let Some(tb) = Testbed::get() else { return };
    for server in SERVERS {
        let [user, friend, last] = ["away", "friend", "last"].map(|tag| tb.user_on(server, tag));
        let client = client(&tb, &user);
        assert_eq!(client.vacation().await.unwrap(), AutoReply::default());

        let text = "Grüße!\n\nI am \"away\" \\ until ${today}; #42.\n.\n..dots\nstop;\n";
        let vacation = away("Away: ${x} \"now\" è", text);
        let addresses = ["me@example.net".into(), user.name.clone()];
        let version = client.set_vacation(&vacation, &addresses).await.unwrap();
        let found = client.vacation().await.unwrap();
        assert_eq!((&found.vacation, found.set_with), (&vacation, None));
        assert_eq!(client.filters().await.unwrap().version, version);

        // One after the other. Stalwart notes down whom it has answered a moment later, so two messages in the same
        // millisecond can get a reply each.
        write_to(&tb, &user, &[], "a question", &friend);
        write_to(&tb, &user, &[&friend], "another question", &last);
        let replies = inbox(&tb, &friend);
        assert_eq!(replies.len(), 1, "{replies:#?}");
        let reply = &replies[0];
        let (header, body) = reply.split_once("\r\n\r\n").unwrap();
        assert!(header.contains(&user.name) && header.contains("\r\nSubject: Away: ${x} \"now\" "));
        assert!(
            header
                .to_ascii_lowercase()
                .contains("auto-submitted: auto-replied")
        );
        assert_eq!(body.trim_end(), text.trim_end().replace('\n', "\r\n"));

        // Rules may come and go.
        let rules = [rule(
            "1",
            Condition::subject("spam"),
            &[Action::Trash("Trash".into())],
        )];
        let installed = client.set_rules(&rules, version.as_deref()).await.unwrap();
        assert_eq!(client.vacation().await.unwrap().vacation, vacation);

        // Off, but not forgotten.
        let off = Vacation {
            enabled: false,
            ..vacation
        };
        client.set_vacation(&off, &addresses).await.unwrap();
        assert_eq!(client.vacation().await.unwrap().vacation, off);
        assert_ne!(client.filters().await.unwrap().version, installed.version);
        client.remove().await.unwrap();
        assert_eq!(client.vacation().await.unwrap(), AutoReply::default());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_when_it_should() {
    let Some(tb) = Testbed::get() else { return };
    for server in SERVERS {
        let user = tb.user_on(server, "dates");
        let mut imap = tb.imap(&user);
        if !imap.folders().iter().any(|f| f.name == "Trash") {
            imap.create("Trash");
        }
        let client = client(&tb, &user);
        let addresses = [user.name.clone()];
        let spam = [rule(
            "1",
            Condition::subject("spam"),
            &[Action::Trash("Trash".into())],
        )];
        client.set_rules(&spam, None).await.unwrap();
        let now = now();
        for (n, (from, until, subject, answers)) in [
            (None, Some(now + 60), "hello", true),
            (Some(now - 60), None, "hello", true),
            (Some(now - 3 * DAY), Some(now + 3 * DAY), "hello", true),
            (Some(now + 60), None, "hello", false),
            (None, Some(now - 60), "hello", false),
            (Some(now + DAY), Some(now + 3 * DAY), "hello", false),
            (Some(now - 3 * DAY), Some(now - DAY), "hello", false),
            (None, None, "this is spam", false),
        ]
        .into_iter()
        .enumerate()
        {
            let tag = format!("sender{n}");
            let sender = tb.user_on(server, &tag);
            let vacation = Vacation {
                from,
                until,
                ..away("", &format!("Number {n}"))
            };
            client.set_vacation(&vacation, &addresses).await.unwrap();
            send(
                &tb,
                &sender.name,
                &user,
                &mail(&tag, &sender.name, &user.name, subject),
            );
            if answers {
                wait_until(Duration::from_secs(20), &tag, || {
                    (!inbox(&tb, &sender).is_empty()).then_some(())
                });
            } else {
                // Somebody whose reply would come later than this one.
                let last = tb.user_on(server, "last");
                client
                    .set_vacation(&away("", "To the last one"), &addresses)
                    .await
                    .unwrap();
                write_to(&tb, &user, &[], &format!("last {n}"), &last);
                assert_eq!(inbox(&tb, &sender), [""; 0], "{vacation:?}");
            }
        }
        assert_eq!(folders(&tb, &user, 1)["sender7"], ["Trash"]);

        for (vacation, kind) in [
            (
                Vacation {
                    contacts_only: true,
                    ..away("", "x")
                },
                ErrorKind::Unsupported,
            ),
            (
                Vacation {
                    from: Some(5),
                    until: Some(5),
                    ..away("", "x")
                },
                ErrorKind::Invalid,
            ),
        ] {
            let error = client
                .set_vacation(&vacation, &addresses)
                .await
                .unwrap_err();
            assert_eq!(error.kind, kind);
        }
        let long = away("", &"A long story. ".repeat(500));
        match (server, client.set_vacation(&long, &addresses).await) {
            (Server::Stalwart, Err(e)) => {
                assert_eq!(e.kind, ErrorKind::Invalid);
                assert!(e.message.contains("too long"), "{e:?}");
            }
            (_, outcome) => assert!(outcome.is_ok(), "{outcome:?}"),
        }
    }
}

/// Another program has set a reply.
#[tokio::test(flavor = "multi_thread")]
async fn replies_of_others() {
    let Some(tb) = Testbed::get() else { return };
    for server in SERVERS {
        let [user, friend] = ["others", "friend"].map(|tag| tb.user_on(server, tag));
        tb.imap(&user).create("Bills");
        let client = client(&tb, &user);
        let theirs = format!(
            "require [\"date\",\"relational\",\"vacation\"];\r\n# rule:[Away]\r\n\
             if allof (currentdate :value \"ge\" \"date\" \"2026-01-01\")\r\n{{\r\n\
             \tvacation :days 7 :addresses [\"{}\"] :subject \"Holidays\" \"Not here.\";\r\n}}\r\n",
            user.name
        );
        client.put("webmail", &theirs).await.unwrap();
        client.activate(Some("webmail")).await.unwrap();

        let rules = [rule(
            "1",
            Condition::subject("invoice"),
            &[Action::File("Bills".into())],
        )];
        let installed = client.set_rules(&rules, None).await.unwrap();
        assert!(installed.outcomes[0].on_server);
        let found = client.vacation().await.unwrap();
        assert_eq!(found.set_with.as_deref(), Some("Roundcube"));
        assert_eq!(found.vacation.message, "Not here.");
        for vacation in [away("", "Me too"), Vacation::default()] {
            let error = client.set_vacation(&vacation, &[]).await.unwrap_err();
            assert_eq!(error.kind, ErrorKind::Conflict);
            assert!(error.message.contains("Roundcube"));
        }
        // They answer what we have put away as well.
        write_to(&tb, &user, &[], "an invoice", &friend);
        assert!(inbox(&tb, &friend)[0].contains("Not here."));
        assert_eq!(folders(&tb, &user, 1)["0.an.invoice"], ["Bills"]);

        // Somebody switches it off there. Now ours can be set.
        client
            .put("webmail", &theirs.replace("if allof", "if false # allof"))
            .await
            .unwrap();
        assert!(!client.filters().await.unwrap().outdated);
        let ours = away("", "From here");
        client
            .set_vacation(&ours, std::slice::from_ref(&user.name))
            .await
            .unwrap();
        assert!(!client.filters().await.unwrap().outdated);

        // And on again. Both together would be a mistake, so ours has to step back.
        client.put("webmail", &theirs).await.unwrap();
        let found = client.filters().await.unwrap();
        assert!(found.outdated);
        client
            .set_rules(&found.rules, found.version.as_deref())
            .await
            .unwrap();
        assert!(!client.filters().await.unwrap().outdated);
        assert!(
            !client
                .get("postrider")
                .await
                .unwrap()
                .contains("\r\n    vacation")
        );
        assert_eq!(
            client.vacation().await.unwrap().set_with.as_deref(),
            Some("Roundcube")
        );
        // It comes back when theirs is gone.
        client.put("webmail", "# nothing\r\n").await.unwrap();
        let found = client.filters().await.unwrap();
        assert!(found.outdated);
        client
            .set_rules(&found.rules, found.version.as_deref())
            .await
            .unwrap();
        let back = client.vacation().await.unwrap();
        assert_eq!((back.vacation, back.set_with), (ours, None));
    }
}
