//! Taking a message back: whoever is told that it was not sent can rely on it.

use super::*;
use crate::testing::server::mail;
use pr_types::{Flags, MailboxRole};
use std::sync::atomic::{AtomicBool, Ordering};

#[test]
fn a_message_that_was_taken_back_is_a_draft_again_and_nothing_has_happened() {
    run(async {
        for style in BOTH {
            let mut b = Bench::new(FakeServer::new(style)).await;
            let mut ears = Ears::of(&mut b);
            b.server
                .deliver("INBOX", mail("Ann <ann@example.org>", "Lunch?", "At one?"));
            settled(&b).await;
            let row = b.row("Lunch?").await.unwrap();
            let detail = b.session.store.thread(row.id).await.unwrap().detail;
            let mut d = draft(&b, &[ANN], "Re: Lunch?").await;
            (d.kind, d.related) = (DraftKind::Reply, Some(detail.messages[0].id));
            d.thread_id = Some(row.id);
            (d.cc, d.bcc) = (people(&[BOB]), people(&["boss@example.org"]));
            d.high_priority = true;
            let before = d.clone();
            let mut req = request(d);
            req.archive = true;
            let res = send(&b.session, req).await.unwrap();
            assert!(b.inbox().await.is_empty());
            settled(&b).await;
            assert_eq!(b.server.subjects("Archive"), ["Lunch?"], "{style:?}");

            pass(&b, 9);
            let d = cancel(&b.session, by(res.outbox_id)).await.unwrap();
            assert_eq!(
                (
                    &d.to,
                    &d.cc,
                    &d.bcc,
                    &d.subject,
                    &d.html,
                    d.kind,
                    d.related,
                    d.thread_id
                ),
                (
                    &before.to,
                    &before.cc,
                    &before.bcc,
                    &before.subject,
                    &before.html,
                    before.kind,
                    before.related,
                    before.thread_id
                )
            );
            assert!(d.high_priority);
            assert_eq!((d.id, d.account_id), (before.id, b.id));
            assert_eq!(b.session.store.draft(d.id).await.unwrap(), d);
            assert_eq!(b.inbox().await, ["Lunch?"], "at once");
            pass(&b, 30);
            tokio::time::sleep(Duration::from_millis(100)).await;
            settled(&b).await;
            assert_eq!(b.server.subjects("INBOX"), ["Lunch?"]);
            assert_eq!(b.server.count(Call::Submit), 0);
            let flags = b.server.messages("INBOX")[0].flags;
            assert!(!flags.contains(Flags::ANSWERED));
            assert!(b.subjects(b.role(MailboxRole::Sent)).await.is_empty());
            assert!(list(&b.session).await.unwrap().is_empty());
            assert!(ears.all().await.is_empty());

            // It can be sent after all.
            send(&b.session, request(d)).await.unwrap();
            pass(&b, 12);
            at_rest(&b).await;
            assert_eq!(b.server.submitted().len(), 1);
            assert!(
                b.server.messages("INBOX")[0]
                    .flags
                    .contains(Flags::ANSWERED)
            );
        }
    });
}

#[test]
fn in_the_moment_the_period_ends_either_the_user_wins_or_the_server() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Labels)).await;
        let (mut taken_back, mut too_late) = (Vec::new(), Vec::new());
        for round in 0..15u64 {
            let mut all = Vec::new();
            for n in 0..10 {
                let subject = format!("n {round:02} {n}");
                all.push((sent(&b, &[ANN], &subject).await, subject));
            }
            // They go out one after the other from now on.
            pass(&b, 12);
            let mut cancels = tokio::task::JoinSet::new();
            for (n, (id, subject)) in all.into_iter().enumerate() {
                let s = b.session.clone();
                cancels.spawn(async move {
                    tokio::time::sleep(Duration::from_micros(round * 200 + n as u64 * 500)).await;
                    (cancel(&s, by(id)).await, subject)
                });
            }
            while let Some(answer) = cancels.join_next().await {
                match answer.unwrap() {
                    (Ok(d), subject) => {
                        assert_eq!(d.subject, subject);
                        taken_back.push(subject);
                    }
                    (Err(e), subject) => {
                        assert_eq!(e.kind, ErrorKind::Conflict, "{e}");
                        too_late.push(subject);
                    }
                }
            }
        }
        println!("{} were taken back", taken_back.len());
        at_rest(&b).await;
        let mut got = subjects(&b.server);
        got.sort();
        too_late.sort();
        assert_eq!(got, too_late);
        assert!(
            !too_late.is_empty() && !taken_back.is_empty(),
            "this proves nothing"
        );
    });
}

#[test]
fn what_waits_for_the_connection_can_always_be_taken_back() {
    run(async {
        let b = hasty(FakeServer::new(Style::Folders)).await;
        // The sender looks at all of them again and again.
        for _ in 0..400 {
            b.server
                .fault(Call::Submit, Fault::Before(ErrorKind::Network));
        }
        for n in 0..60u64 {
            let id = sent(&b, &[ANN], &format!("n {n}")).await;
            tokio::time::sleep(Duration::from_micros(n % 20 * 500)).await;
            let mut tries = 0;
            // It may be on its way to the server at this moment, but that cannot last.
            while let Err(e) = cancel(&b.session, by(id)).await {
                assert_eq!(e.kind, ErrorKind::Conflict, "{e}");
                tries += 1;
                assert!(tries < 100, "{:?}", item(&b, id).await);
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        b.server.heal();
        at_rest(&b).await;
        assert!(b.server.submitted().is_empty());

        // Without a connection nobody ever tries, so it is never too late.
        b.server.offline(true);
        b.until("it is offline", || async { !b.account().is_online() })
            .await;
        // The first may find out.
        let first = sent(&b, &[ANN], "first").await;
        until(&b, first, OutboxState::Waiting).await;
        let stop = Arc::new(AtomicBool::new(false));
        let restless = tokio::spawn({
            let (s, stop) = (b.session.clone(), stop.clone());
            async move {
                while !stop.load(Ordering::SeqCst) {
                    s.outbox.bell.notify_one();
                    tokio::time::sleep(Duration::from_micros(300)).await;
                }
            }
        });
        for n in 0..60u64 {
            let id = sent(&b, &[ANN], &format!("m {n}")).await;
            tokio::time::sleep(Duration::from_micros(n % 20 * 300)).await;
            cancel(&b.session, by(id)).await.unwrap();
        }
        stop.store(true, Ordering::SeqCst);
        restless.await.unwrap();
        cancel(&b.session, by(first)).await.unwrap();
        b.server.offline(false);
        at_rest(&b).await;
        assert!(b.server.submitted().is_empty());
    });
}

#[test]
fn a_message_is_taken_back_once() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Folders)).await;
        for n in 0..20 {
            let id = sent(&b, &[ANN], &format!("n {n}")).await;
            let (one, other) = tokio::join!(cancel(&b.session, by(id)), cancel(&b.session, by(id)));
            let refused = match (one, other) {
                (Ok(_), Err(e)) | (Err(e), Ok(_)) => e,
                other => panic!("{other:?}"),
            };
            assert_eq!(refused.kind, ErrorKind::Conflict);
        }
    });
}

#[test]
fn a_request_to_take_something_back_is_seen_through() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Folders)).await;
        let mut dropped = 0;
        for n in 0..40u64 {
            let id = sent(&b, &[ANN], &format!("n {n}")).await;
            let patience = Duration::from_micros(n * 50);
            let gone = tokio::time::timeout(patience, cancel(&b.session, by(id))).await;
            dropped += u32::from(gone.is_err());
            // It has begun, so it ends.
            if n > 0 {
                b.until("it is taken back", || async {
                    item(&b, id).await.is_none()
                })
                .await;
            }
        }
        assert!(dropped > 0, "this proves nothing");
        pass(&b, 30);
        tokio::time::sleep(Duration::from_millis(100)).await;
        // The first request may have been dropped before it did anything.
        assert!(b.server.count(Call::Submit) <= 1);
    });
}

#[test]
fn sending_now_ends_the_time_for_second_thoughts() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Labels)).await;
        let id = sent(&b, &[ANN], "Lunch").await;
        send_now(&b.session, by(id)).await.unwrap();
        at_rest(&b).await;
        assert_eq!(subjects(&b.server), ["Lunch"]);
        let e = cancel(&b.session, by(id)).await.unwrap_err();
        assert!(
            matches!(e.kind, ErrorKind::Conflict | ErrorKind::NotFound),
            "{e}"
        );
        assert!(send_now(&b.session, by(id)).await.is_err());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(b.server.count(Call::Submit), 1);
    });
}

#[test]
fn a_clock_that_is_changed_neither_sends_too_early_nor_never() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Folders)).await;
        let id = sent(&b, &[ANN], "Lunch").await;
        // The user corrects a clock that was a year ahead.
        pass(&b, -365 * 24 * HOUR);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(b.server.count(Call::Submit), 0);
        assert_eq!(state(&b, id).await, Some(OutboxState::Scheduled));
        pass(&b, 12);
        at_rest(&b).await;
        assert_eq!(subjects(&b.server), ["Lunch"]);

        // The computer was asleep for a night.
        let id = sent(&b, &[ANN], "Dinner").await;
        pass(&b, 9 * HOUR);
        until(&b, id, None).await;
        at_rest(&b).await;
        assert_eq!(subjects(&b.server), ["Lunch", "Dinner"]);
    });
}
