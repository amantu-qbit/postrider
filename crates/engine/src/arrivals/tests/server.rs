//! Whose lines about senders count.

use super::super::server::{Lookout, carries, known};
use super::*;
use pr_mime::AuthServer;
use pr_types::{Address, MessageHeaders};

/// A message as the server `id` hands it out, with one more line further down that a stranger wrote.
fn checked(id: &str, n: usize) -> String {
    let raw = mail(
        &format!("Person {n} <p@d{}.example>", n % 7),
        &format!("Letter {n}"),
        "Hi",
    );
    format!(
        "Authentication-Results: {id}; dmarc=pass header.from=d{}.example\r\n\
         Authentication-Results: mx.evil.example; dmarc=pass\r\n{}",
        n % 7,
        String::from_utf8(raw.to_vec()).unwrap()
    )
}

fn own(name: &str) -> Option<AuthServer> {
    Some(AuthServer::Id(name.into()))
}

#[test]
fn the_server_of_the_account_is_found_and_remembered_until_it_is_another_one() {
    run(async {
        for style in BOTH {
            let server = FakeServer::new(style);
            // Not enough to be sure.
            for n in 0..15 {
                server.deliver("INBOX", checked("mx.home.example", n));
            }
            let mut b = Bench::new(server).await;
            assert_eq!(b.account().auth_server(), None, "{style:?}");
            for n in 15..40 {
                b.server.deliver("INBOX", checked("mx.home.example", n));
            }
            rest(&mut b).await;
            b.until("it is found", || async {
                b.account().auth_server() == own("mx.home.example")
            })
            .await;

            // It is known as soon as the program starts, whether there is a connection or not.
            b.server.offline(true);
            b.restart().await;
            assert_eq!(
                b.account().auth_server(),
                own("mx.home.example"),
                "{style:?}"
            );
            b.server.offline(false);
            b.settled().await;

            // The account moves. For a while neither is sure, and then the new one is.
            let account = b.account();
            overnight(&b, &account, &b.server, || {
                for n in 40..60 {
                    b.server.deliver("INBOX", checked("in.new.example", n));
                }
            })
            .await;
            rest(&mut b).await;
            b.until("the old one is forgotten", || async {
                b.account().auth_server().is_none()
            })
            .await;
            let account = b.account();
            overnight(&b, &account, &b.server, || {
                // Nine of ten among those that are asked.
                for n in 60..245 {
                    b.server.deliver("INBOX", checked("in.new.example", n));
                }
            })
            .await;
            rest(&mut b).await;
            b.until("the new one is found", || async {
                b.account().auth_server() == own("in.new.example")
            })
            .await;
            b.restart().await;
            assert_eq!(
                b.account().auth_server(),
                own("in.new.example"),
                "{style:?}"
            );
        }
    });
}

#[test]
fn somebody_who_sends_much_mail_does_not_become_the_server() {
    run(async {
        // This server writes no such lines, so what is on top is what strangers wrote.
        let server = FakeServer::new(Style::Folders);
        for n in 0..60 {
            server.deliver(
                "INBOX",
                mail(
                    &format!("P <p@e{}.example>", n % 9),
                    &format!("Letter {n}"),
                    "Hi",
                ),
            );
        }
        let mut b = Bench::new(server).await;
        let account = b.account();
        overnight(&b, &account, &b.server, || {
            for n in 0..130 {
                b.server.deliver("INBOX", checked("mx.evil.example", n));
            }
        })
        .await;
        rest(&mut b).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(b.account().auth_server(), None);
    });
}

#[test]
fn providers_are_known_and_never_learned() {
    run(async {
        // An account at home to which everything is forwarded from Google.
        let server = FakeServer::new(Style::Folders);
        for n in 0..60 {
            server.deliver("INBOX", checked("mx.google.com", n));
        }
        let mut b = Bench::new(server).await;
        rest(&mut b).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(b.account().auth_server(), None);
    });

    assert_eq!(known("imap.gmail.com"), own("mx.google.com"));
    assert_eq!(known("outlook.office365.com"), Some(AuthServer::WithoutId));
    let yahoo = AuthServer::Domain("yahoo.com".into());
    assert_eq!(known("imap.mail.yahoo.com"), Some(yahoo));
    assert_eq!(known("mail.home.example"), None);
    // One line for each check, all of them from Apple.
    let lines = [
        "bimi.icloud.com; bimi=skipped",
        "dmarc.icloud.com; dmarc=pass header.from=shop.example",
        "dkim-verifier.icloud.com; dkim=pass header.d=shop.example",
        "spf.icloud.com; spf=pass smtp.mailfrom=a@shop.example",
        "mx.evil.example; dmarc=fail header.from=shop.example",
    ];
    let h = MessageHeaders {
        from: vec![Address::new(None, "a@shop.example")],
        authentication_results: lines.map(str::to_owned).to_vec(),
        ..Default::default()
    };
    let icloud = known("imap.mail.me.com");
    let verdict = pr_mime::auth_verdict(&h, icloud.as_ref());
    assert_eq!(
        (verdict.dmarc, verdict.dkim, verdict.spf),
        (Some(true), Some(true), Some(true))
    );
    assert!(carries(&h, icloud.as_ref()));
}

#[test]
fn nobody_looks_without_a_reason() {
    let mut l = Lookout::default();
    // Once after the start, if nothing is known, and then after some new mail.
    assert!(l.is_due(false) && !l.is_due(true));
    l.looked = true;
    (0..9).for_each(|_| l.saw(false));
    assert!(!l.is_due(false) && !l.is_due(true));
    l.saw(false);
    assert!(l.is_due(false) && l.is_due(true));
    // One message with the line shows that all is well.
    l.saw(true);
    assert!(!l.is_due(true) && !l.is_due(false));

    let with = |line: &str| MessageHeaders {
        authentication_results: vec![line.into()],
        ..Default::default()
    };
    let line = with("MX.Home.Example; dmarc=pass");
    assert!(
        carries(&line, own("mx.home.example").as_ref())
            && !carries(&line, own("mx.new.example").as_ref())
    );
    let host = Some(AuthServer::Domain("home.example".into()));
    assert!(
        carries(&line, host.as_ref())
            && !carries(&with("evilhome.example; dmarc=pass"), host.as_ref())
    );
    assert!(!carries(&MessageHeaders::default(), host.as_ref()) && !carries(&line, None));
    assert!(carries(
        &MessageHeaders::default(),
        Some(&AuthServer::WithoutId)
    ));
}
