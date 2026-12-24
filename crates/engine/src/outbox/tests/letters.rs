//! Letters that the program writes itself.

use super::*;
use bytes::Bytes;
use pr_types::MailboxRole;
use tokio::sync::Notify;

fn letter(b: &Bench, n: impl std::fmt::Display, keep: bool) -> Letter {
    let raw = format!(
        "From: Me <me@example.com>\r\nTo: <{ANN}>\r\nSubject: Letter {n}\r\n\
         Date: Mon, 14 Dec 2026 10:00:00 +0000\r\nMessage-ID: <letter-{n}@example.com>\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\r\nThis is letter {n}.\r\n"
    );
    Letter {
        account_id: b.id,
        envelope: to(&[ANN]),
        message: Arc::new(Bytes::from(raw)),
        keep,
        related: None,
    }
}

/// Nothing ever answers it.
fn to(all: &[&str]) -> Envelope {
    Envelope {
        mail_from: String::new(),
        rcpt_to: all.iter().map(|a| (*a).to_owned()).collect(),
        require_tls: false,
    }
}

#[test]
fn a_letter_goes_out_at_once_and_is_kept_only_if_it_should_be() {
    run(async {
        for style in BOTH {
            let b = Bench::new(FakeServer::new(style)).await;
            post(&b.session, letter(&b, 1, false)).await.unwrap();
            post(&b.session, letter(&b, 2, true)).await.unwrap();
            at_rest(&b).await;
            let all = b.server.submitted();
            let mut got = subjects(&b.server);
            got.sort();
            assert_eq!(got, ["Letter 1", "Letter 2"]);
            assert!(all.iter().all(|s| s.envelope.mail_from.is_empty()));
            let original = letter(&b, 1, false).message;
            assert!(all.iter().any(|s| s.raw.len() as u64 == original.len()));
            assert_eq!(b.server.subjects("Sent"), ["Letter 2"], "{style:?}");
            assert_eq!(b.subjects(b.role(MailboxRole::Sent)).await, ["Letter 2"]);
            let row = b.row("Letter 2").await.unwrap();
            assert_eq!(row.snippet, "This is letter 2.");
            assert_eq!(b.row("Letter 1").await, None);
        }
    });
}

#[test]
fn a_letter_is_safe_as_soon_as_it_is_posted() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        for n in 0..12u64 {
            post(&b.session, letter(&b, n, n % 2 == 0)).await.unwrap();
            // The program ends in the middle of whatever follows.
            tokio::time::sleep(Duration::from_micros(n * 700)).await;
            b.restart().await;
        }
        at_rest(&b).await;
        let mut got = subjects(&b.server);
        got.sort();
        let mut expected: Vec<String> = (0..12).map(|n| format!("Letter {n}")).collect();
        expected.sort();
        assert_eq!(got, expected);
    });
}

#[test]
fn the_same_letter_goes_out_once_however_often_it_is_posted() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Labels)).await;
        // At the same time, while it waits, while it is sent, afterwards, and after a restart.
        let gate = Arc::new(Notify::new());
        b.server.fault(Call::Submit, Fault::Hold(gate.clone()));
        let (one, other) = tokio::join!(
            post(&b.session, letter(&b, 1, false)),
            post(&b.session, letter(&b, 1, false))
        );
        one.unwrap();
        other.unwrap();
        b.until("it is being sent", || async {
            b.server.count(Call::Submit) == 1
        })
        .await;
        post(&b.session, letter(&b, 1, false)).await.unwrap();
        gate.notify_one();
        b.until("it is sent", || async { b.server.submitted().len() == 1 })
            .await;
        for _ in 0..5 {
            post(&b.session, letter(&b, 1, false)).await.unwrap();
            tokio::time::sleep(Duration::from_millis(3)).await;
        }
        b.restart().await;
        post(&b.session, letter(&b, 1, false)).await.unwrap();
        post(&b.session, letter(&b, 2, false)).await.unwrap();
        b.server.offline(true);
        b.until("it is offline", || async { !b.account().is_online() })
            .await;
        post(&b.session, letter(&b, 3, false)).await.unwrap();
        b.restart().await;
        // It waits in the outbox.
        post(&b.session, letter(&b, 3, false)).await.unwrap();
        b.server.offline(false);
        at_rest(&b).await;
        let mut got = subjects(&b.server);
        got.sort();
        assert_eq!(got, ["Letter 1", "Letter 2", "Letter 3"]);
    });
}

#[test]
fn a_server_that_insists_on_a_return_address_gets_one() {
    run(async {
        for kind in [ErrorKind::Invalid, ErrorKind::Permission] {
            let b = Bench::new(FakeServer::new(Style::Labels)).await;
            b.server.fault(Call::Submit, Fault::Before(kind));
            post(&b.session, letter(&b, 1, false)).await.unwrap();
            at_rest(&b).await;
            let all = b.server.submitted();
            let from: Vec<&str> = all.iter().map(|s| s.envelope.mail_from.as_str()).collect();
            assert_eq!(from, ["me@example.com"], "{kind:?}");
            assert_eq!(b.row("Letter 1").await, None, "nothing is left of it");
        }
        // This is about somebody else, and would be the same with an address.
        let b = Bench::new(FakeServer::new(Style::Labels)).await;
        b.server
            .fault(Call::Submit, Fault::Before(ErrorKind::NotFound));
        post(&b.session, letter(&b, 1, false)).await.unwrap();
        b.until("it has failed", || async {
            let all = list(&b.session).await.unwrap();
            all.iter().any(|i| i.state == OutboxState::Failed)
        })
        .await;
        assert_eq!(b.server.count(Call::Submit), 1);
        assert_eq!(b.server.submitted().len(), 0);
    });
}

#[test]
fn a_letter_that_would_betray_somebody_is_not_sent() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Folders)).await;
        let raw = |head: &str| -> Arc<dyn MessageSource> {
            Arc::new(Bytes::from(format!("{head}Subject: x\r\n\r\ny")))
        };
        let good = letter(&b, 1, false);
        let hidden = Letter {
            message: raw("Message-ID: <a@b>\r\nBcc: boss@example.org\r\n"),
            ..good.clone()
        };
        assert_eq!(
            post(&b.session, hidden).await.unwrap_err().kind,
            ErrorKind::Internal
        );
        let nameless = Letter {
            message: raw(""),
            ..good.clone()
        };
        assert_eq!(
            post(&b.session, nameless).await.unwrap_err().kind,
            ErrorKind::Internal
        );
        let nobody = Letter {
            envelope: to(&[]),
            ..good
        };
        assert_eq!(
            post(&b.session, nobody).await.unwrap_err().kind,
            ErrorKind::Invalid
        );
        assert!(list(&b.session).await.unwrap().is_empty());
    });
}

#[test]
fn a_letter_can_be_taken_back_and_does_not_come_again() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Folders)).await;
        b.server.offline(true);
        b.until("it is offline", || async { !b.account().is_online() })
            .await;
        post(&b.session, letter(&b, 1, false)).await.unwrap();
        let all = list(&b.session).await.unwrap();
        assert_eq!(all.len(), 1);
        let d = cancel(&b.session, by(all[0].id)).await.unwrap();
        assert_eq!((d.subject.as_str(), d.to), ("Letter 1", people(&[ANN])));
        // A rule comes to the same message again after a crash.
        post(&b.session, letter(&b, 1, false)).await.unwrap();
        b.server.offline(false);
        at_rest(&b).await;
        assert!(b.server.submitted().is_empty());
    });
}
