//! What becomes of a message when the server does not simply take it.

use super::*;
use crate::testing::server::mail;
use pr_types::{Error, MailboxRole};
use std::collections::BTreeMap;
use tokio::sync::Notify;

async fn offline(b: &Bench) {
    b.server.offline(true);
    b.until("the account knows that it is offline", || async {
        !b.account().is_online() && b.account().status().error.is_some()
    })
    .await;
}

#[test]
fn some_recipients_are_refused_and_the_others_have_it() {
    run(async {
        let mut b = hasty(FakeServer::new(Style::Folders)).await;
        let mut ears = Ears::of(&mut b);
        b.server.refuse(BOB);
        let id = sent(&b, &[ANN, BOB], "Lunch").await;
        let i = until(&b, id, OutboxState::Sent).await.unwrap();
        assert_eq!(i.rejected.len(), 1);
        assert_eq!(i.rejected[0].email, BOB);
        settled(&b).await;
        let said = ears.only().await;
        assert!(said.1.contains("Lunch"), "{said:?}");

        // Only to him. The user is told again, because they asked.
        send_now(&b.session, by(id)).await.unwrap();
        b.until("it was tried again", || async {
            b.server.count(Call::Submit) == 2
        })
        .await;
        // It has not failed: the others still have it.
        let again = until(&b, id, OutboxState::Sent).await.unwrap();
        assert_eq!(again.rejected.len(), 1);
        assert_eq!(again.rejected[0].email, BOB);
        assert_eq!(received(&b.server), [(ANN.to_owned(), "Lunch".to_owned())]);
        let said = ears.only().await;
        assert!(said.0.contains("did not reach everybody"), "{said:?}");

        settle(&b.session, by(id)).await.unwrap();
        at_rest(&b).await;
        assert_eq!(b.server.subjects("Sent"), ["Lunch"]);
        ears = Ears::anew(&mut b).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(ears.all().await.is_empty());
        assert_eq!(b.server.count(Call::Submit), 2);
    });
}

#[test]
fn a_refusal_is_told_once_and_the_user_decides() {
    run(async {
        let mut b = hasty(FakeServer::new(Style::Labels)).await;
        let mut ears = Ears::of(&mut b);
        b.server.refuse(ANN);
        let id = sent(&b, &[ANN], "Lunch").await;
        let i = until(&b, id, OutboxState::Failed).await.unwrap();
        assert_eq!(i.error.map(|e| e.kind), Some(ErrorKind::Permission));
        ears.only().await;
        ears = Ears::anew(&mut b).await;
        undo_period(&mut b, 0);
        // Others are not affected.
        sent(&b, &[BOB], "Dinner").await;
        b.until("the other is sent", || async {
            !b.server.submitted().is_empty()
        })
        .await;
        assert_eq!(ears.all().await, NOTHING, "the user knows");
        assert_eq!(b.server.count(Call::Submit), 2);

        let d = cancel(&b.session, by(id)).await.unwrap();
        assert_eq!((d.subject.as_str(), d.to), ("Lunch", people(&[ANN])));
        send(
            &b.session,
            request(Draft {
                to: people(&[BOB]),
                ..d_with(&b, d.id).await
            }),
        )
        .await
        .unwrap();
        at_rest(&b).await;
        assert_eq!(subjects(&b.server), ["Dinner", "Lunch"]);
    });
}

async fn d_with(b: &Bench, id: pr_types::DraftId) -> Draft {
    b.session.store.draft(id).await.unwrap()
}

#[test]
fn without_a_connection_messages_wait_and_nothing_is_tried() {
    run(async {
        for style in BOTH {
            let mut b = hasty(FakeServer::new(style)).await;
            offline(&b).await;
            let mut ids = Vec::new();
            for n in 0..5 {
                ids.push(sent(&b, &[ANN], &format!("n {n}")).await);
            }
            for id in &ids {
                let i = until(&b, *id, OutboxState::Waiting).await.unwrap();
                assert_eq!(i.error.unwrap().kind, ErrorKind::Network);
            }
            assert_eq!(b.server.count(Call::Submit), 0, "{style:?}");
            // As long as they wait, they can be taken back.
            cancel(&b.session, by(ids[2])).await.unwrap();
            b.restart().await;
            let mut ears = Ears::of(&mut b);
            undo_period(&mut b, 0);
            b.server.offline(false);
            at_rest(&b).await;
            assert_eq!(subjects(&b.server), ["n 0", "n 1", "n 3", "n 4"]);
            assert_eq!(ears.all().await, NOTHING, "nobody has to do anything");
        }
    });
}

#[test]
fn whatever_breaks_before_the_message_is_there_it_arrives_once() {
    run(async {
        for style in BOTH {
            for kind in [
                ErrorKind::Network,
                ErrorKind::Timeout,
                ErrorKind::RateLimited,
                ErrorKind::Protocol,
                ErrorKind::Internal,
            ] {
                let mut b = hasty(FakeServer::new(style)).await;
                let mut ears = Ears::of(&mut b);
                fails(&b, Fault::Before(kind), 2);
                let id = sent(&b, &[ANN], "Lunch").await;
                b.until("it is sent", || async { b.server.submitted().len() == 1 })
                    .await;
                at_rest(&b).await;
                assert_eq!(subjects(&b.server), ["Lunch"], "{kind:?}");
                assert_eq!(b.server.count(Call::Submit), 3, "{kind:?}");
                assert_eq!(b.server.subjects("Sent"), ["Lunch"]);
                assert_eq!(item(&b, id).await, None);
                assert_eq!(ears.all().await, NOTHING, "{kind:?}");
            }
        }
    });
}

#[test]
fn a_doubt_is_never_resolved_by_sending_again() {
    run(async {
        let mut b = hasty(FakeServer::new(Style::Folders)).await;
        let mut ears = Ears::of(&mut b);
        fails(&b, Fault::After(ErrorKind::Uncertain), 1);
        let id = sent(&b, &[ANN], "Lunch").await;
        until(&b, id, OutboxState::Uncertain).await;
        // The next message is not affected.
        sent(&b, &[ANN], "Dinner").await;
        b.until("the next one is sent", || async {
            b.server.submitted().len() == 2
        })
        .await;
        // Nobody knows yet whether this server keeps copies, so it is looked for one first.
        let first = ears.next().await;
        assert!(first.1.contains("Lunch"), "{first:?}");
        assert!(ears.all().await.is_empty());
        b.account().wake();
        pass(&b, 72 * HOUR);
        ears = Ears::anew(&mut b).await;
        pass(&b, 72 * HOUR);
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(subjects(&b.server), ["Lunch", "Dinner"]);
        assert_eq!(state(&b, id).await, Some(OutboxState::Uncertain));
        assert_eq!(ears.all().await, NOTHING, "the user knows");
        // It cannot be taken back.
        let e = cancel(&b.session, by(id)).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Conflict);

        // It has arrived, says the user.
        settle(&b.session, by(id)).await.unwrap();
        at_rest(&b).await;
        let mut there = b.server.subjects("Sent");
        there.sort();
        assert_eq!(there, ["Dinner", "Lunch"]);
        assert_eq!(b.server.count(Call::Submit), 2);
    });
}

#[test]
fn the_user_may_send_again_what_is_in_doubt() {
    run(async {
        let b = hasty(FakeServer::new(Style::Folders)).await;
        // This time the server did not get it.
        fails(&b, Fault::Before(ErrorKind::Uncertain), 1);
        let id = sent(&b, &[ANN], "Lunch").await;
        until(&b, id, OutboxState::Uncertain).await;
        assert!(b.server.submitted().is_empty());
        // Nobody can have read it yet, so this click was meant for something else.
        let e = send_now(&b.session, by(id)).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Conflict);
        tokio::time::sleep(BLINK).await;
        send_now(&b.session, by(id)).await.unwrap();
        at_rest(&b).await;
        assert_eq!(subjects(&b.server), ["Lunch"]);
        assert_eq!(b.server.subjects("Sent"), ["Lunch"]);
    });
}

#[test]
fn the_copy_in_sent_proves_that_a_message_was_sent() {
    run(async {
        for style in BOTH {
            let mut b = hasty(FakeServer::new(style).with(|o| o.saves_sent = true)).await;
            let mut ears = Ears::of(&mut b);
            fails(&b, Fault::After(ErrorKind::Uncertain), 1);
            sent(&b, &[ANN], "Lunch").await;
            at_rest(&b).await;
            assert_eq!(subjects(&b.server), ["Lunch"], "{style:?}");
            assert_eq!(b.server.subjects("Sent"), ["Lunch"]);
            assert_eq!(ears.all().await, NOTHING, "there is nothing to do");
        }
    });
}

#[test]
fn a_wrong_password_stops_everything_until_it_is_right() {
    run(async {
        let mut b = hasty(FakeServer::new(Style::Folders)).await;
        let mut ears = Ears::of(&mut b);
        undo_period(&mut b, 50);
        fails(&b, Fault::Before(ErrorKind::Auth), 1);
        for _ in 0..50 {
            b.server.fault(Call::Ready, Fault::Before(ErrorKind::Auth));
        }
        let mut ids = Vec::new();
        for n in 0..6 {
            ids.push(sent(&b, &[ANN], &format!("n {n}")).await);
        }
        // All of them are due when the first is refused.
        pass(&b, 60);
        for id in &ids {
            let i = until(&b, *id, OutboxState::Waiting).await.unwrap();
            assert_eq!(i.error.unwrap().kind, ErrorKind::Auth);
        }
        // An hour, for us.
        tokio::time::sleep(Duration::from_secs(3600) / 200 / 10).await;
        let asked = b.server.count(Call::Submit) + b.server.count(Call::Ready);
        assert!(asked <= 4, "asked {asked} times");
        // It is one problem.
        ears.only().await;
        // The user signs in again.
        b.server.heal();
        let row = b.session.store.account(b.id).await.unwrap();
        b.session.start_account(row).await.unwrap();
        b.session.send(AppEvent::AccountsChanged);
        at_rest(&b).await;
        let mut got = subjects(&b.server);
        got.sort();
        assert_eq!(got, ["n 0", "n 1", "n 2", "n 3", "n 4", "n 5"]);
    });
}

#[test]
fn a_certificate_that_is_accepted_lets_the_mail_go_out() {
    run(async {
        // Or nobody does anything, because somebody else has answered in the network of a hotel.
        for is_accepted in [true, false] {
            let mut b = hasty(FakeServer::new(Style::Labels)).await;
            let mut ears = Ears::of(&mut b);
            fails(&b, Fault::Before(ErrorKind::Certificate), 1);
            for _ in 0..3 {
                b.server
                    .fault(Call::Ready, Fault::Before(ErrorKind::Certificate));
            }
            let id = sent(&b, &[ANN], "Lunch").await;
            until(&b, id, OutboxState::Waiting).await;
            ears.only().await;
            if is_accepted {
                b.server.heal();
                b.session.send(AppEvent::AccountsChanged);
            }
            at_rest(&b).await;
            assert_eq!(subjects(&b.server), ["Lunch"]);
            assert_eq!(ears.all().await, NOTHING);
        }
    });
}

#[test]
fn one_message_that_the_server_cannot_stand_does_not_stop_the_others() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Folders)).await;
        // The first is turned away for now, and that says nothing about the next.
        fails(&b, Fault::Before(ErrorKind::RateLimited), 1);
        sent(&b, &[ANN], "first").await;
        sent(&b, &[ANN], "second").await;
        // Both are due at the same moment.
        pass(&b, 12);
        until_submitted(&b, 1).await;
        assert_eq!(subjects(&b.server)[0], "second");
        pass(&b, 2 * HOUR);
        at_rest(&b).await;
        assert_eq!(subjects(&b.server), ["second", "first"]);
    });
}

#[test]
fn what_nobody_understands_is_tried_a_few_times() {
    run(async {
        let mut b = hasty(FakeServer::new(Style::Folders)).await;
        let mut ears = Ears::of(&mut b);
        fails(&b, Fault::Before(ErrorKind::Protocol), 100);
        let id = sent(&b, &[ANN], "Lunch").await;
        b.until("it is given up", || async {
            // Longer than any distance.
            pass(&b, 2 * HOUR);
            state(&b, id).await == Some(OutboxState::Failed)
        })
        .await;
        let tried = b.server.count(Call::Submit);
        assert!((3..=6).contains(&tried), "{tried}");
        ears.only().await;
    });
}

#[test]
fn a_message_that_does_not_get_through_is_given_up_after_two_days() {
    run(async {
        for style in BOTH {
            let mut b = hasty(FakeServer::new(style)).await;
            let mut ears = Ears::of(&mut b);
            fails(&b, Fault::Before(ErrorKind::Network), 10_000);
            for _ in 0..10_000 {
                b.server
                    .fault(Call::Ready, Fault::Before(ErrorKind::Timeout));
            }
            let id = sent(&b, &[ANN], "Lunch").await;
            let mut hours = 0;
            while state(&b, id).await != Some(OutboxState::Failed) {
                assert!(hours < 60, "it is still {:?}", item(&b, id).await);
                hours += 1;
                pass(&b, HOUR);
                tokio::time::sleep(Duration::from_millis(40)).await;
                if hours < 47 {
                    assert_eq!(ears.all().await, NOTHING, "after {hours} hours");
                }
            }
            assert!(hours >= 48, "{hours}");
            let i = item(&b, id).await.unwrap();
            assert!(i.error.unwrap().message.contains("two days"));
            ears.only().await;

            // The user can begin anew.
            b.server.heal();
            send_now(&b.session, by(id)).await.unwrap();
            at_rest(&b).await;
            assert_eq!(subjects(&b.server), ["Lunch"]);
        }
    });
}

#[test]
fn a_week_without_any_connection_gives_nothing_up() {
    run(async {
        let b = hasty(FakeServer::new(Style::Folders)).await;
        offline(&b).await;
        let id = sent(&b, &[ANN], "Lunch").await;
        for _ in 0..7 {
            pass(&b, 24 * HOUR);
            tokio::time::sleep(Duration::from_millis(60)).await;
            // Looking whether it can go makes it leave for a moment.
            until(&b, id, OutboxState::Waiting).await;
        }
        b.server.offline(false);
        at_rest(&b).await;
        assert_eq!(subjects(&b.server), ["Lunch"]);
    });
}

#[test]
fn a_slow_server_holds_up_only_its_own_account() {
    run(async {
        let b = hasty(FakeServer::new(Style::Folders)).await;
        let others: Vec<FakeServer> = (0..9).map(|_| FakeServer::new(Style::Labels)).collect();
        let mut accounts = Vec::new();
        for (n, server) in others.iter().enumerate() {
            accounts.push(joined(&b, &format!("me{n}@example.net"), server).await);
        }
        let gate = Arc::new(Notify::new());
        fails(&b, Fault::Hold(gate.clone()), 1);
        let slow = sent(&b, &[ANN], "slow").await;
        let next = sent(&b, &[ANN], "next").await;
        until(&b, slow, OutboxState::Sending).await;
        for (n, account) in accounts.iter().enumerate() {
            for m in 0..3 {
                let d = draft_from(&b.session, *account, &[BOB], &format!("{n} {m}")).await;
                send(&b.session, request(d)).await.unwrap();
            }
        }
        b.until("all others are sent", || async {
            others.iter().all(|s| s.submitted().len() == 3)
        })
        .await;
        for (n, server) in others.iter().enumerate() {
            // In the order in which they were written.
            assert_eq!(subjects(server), [0, 1, 2].map(|m| format!("{n} {m}")));
        }
        assert_eq!(b.server.count(Call::Submit), 1, "one at a time");
        // After the last byte it is too late, whatever the server says.
        let e = cancel(&b.session, by(slow)).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Conflict);
        cancel(&b.session, by(next)).await.unwrap();
        gate.notify_one();
        at_rest(&b).await;
        assert_eq!(subjects(&b.server), ["slow"]);
    });
}

#[test]
fn two_hundred_messages_go_out_once_each() {
    run(async {
        for style in BOTH {
            let b = hasty(FakeServer::new(style)).await;
            offline(&b).await;
            let start = std::time::Instant::now();
            let mut expected = Vec::new();
            for n in 0..200 {
                let subject = format!("n {n:03}");
                sent(&b, &[ANN], &subject).await;
                expected.push(subject);
            }
            println!(
                "{style:?}: 200 messages written after {:?}",
                start.elapsed()
            );
            b.server.offline(false);
            let start = std::time::Instant::now();
            until_submitted(&b, 200).await;
            println!("{style:?}: and sent {:?} later", start.elapsed());
            at_rest(&b).await;
            println!("{style:?}: and filed {:?} later", start.elapsed());
            let mut got = subjects(&b.server);
            got.sort();
            assert_eq!(got, expected);
            let mut filed = b.server.subjects("Sent");
            filed.sort();
            assert_eq!(filed, expected);
        }
    });
}

#[test]
fn a_mistake_in_a_submitter_is_a_doubt_and_does_not_block_the_account() {
    run(async {
        let b = hasty(FakeServer::new(Style::Folders)).await;
        fails(&b, Fault::Panic, 1);
        let bad = sent(&b, &[ANN], "bad").await;
        sent(&b, &[ANN], "good").await;
        until(&b, bad, OutboxState::Uncertain).await;
        b.until("the other is sent", || async {
            b.server.submitted().len() == 1
        })
        .await;
        settle(&b.session, by(bad)).await.unwrap();
        at_rest(&b).await;
        assert_eq!(subjects(&b.server), ["good"]);
    });
}

#[test]
fn errors_are_told_in_words_that_name_nobody() {
    run(async {
        let b = hasty(FakeServer::new(Style::Folders)).await;
        b.server
            .deliver("INBOX", mail("Ann <ann@example.org>", "x", "y"));
        settled(&b).await;
        let mut seen: BTreeMap<String, Error> = BTreeMap::new();
        for id in [OutboxId(1), OutboxId(-4), OutboxId(i64::MAX)] {
            for e in [
                cancel(&b.session, by(id)).await.map(drop),
                send_now(&b.session, by(id)).await,
                settle(&b.session, by(id)).await,
            ] {
                let e = e.unwrap_err();
                assert_eq!(e.kind, ErrorKind::NotFound, "{e}");
                seen.insert(e.message.clone(), e);
            }
        }
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert!(b.subjects(b.role(MailboxRole::Sent)).await.is_empty());
    });
}
