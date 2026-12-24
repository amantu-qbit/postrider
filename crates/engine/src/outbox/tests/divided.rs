//! Messages of which several copies go out, one after the other, and each of them has a fate of its own.

use super::super::answers::OTHERS;
use super::super::filing::look_for;
use super::*;
use std::time::Instant;

/// With encryption, every hidden recipient gets a copy that names nobody else.
#[test]
fn each_copy_of_a_message_has_a_fate_of_its_own() {
    run(async {
        let mut b = hasty(FakeServer::new(Style::Folders)).await;
        let mut ears = Ears::of(&mut b);
        let everybody = [ANN, BOB, CAT, "dan@example.org"];
        b.server.refuse(BOB);
        // The first is fine, the second is refused, the third is in doubt, the fourth is fine.
        for fault in [
            Fault::Hold(open_gate()),
            Fault::Hold(open_gate()),
            Fault::After(ErrorKind::Uncertain),
        ] {
            b.server.fault(Call::Submit, fault);
        }
        let id = copies_to(&b.session, b.id, &everybody, &[], "Secret").await;
        until(&b, id, OutboxState::Uncertain).await;
        // Not only when the doubt is over: whoever settles that settles this as well.
        assert_eq!(ears.next().await.0, "A message did not reach everybody");
        assert_eq!(ears.next().await.0, "A message may not have been sent");
        b.until("all others are done", || async {
            b.server.count(Call::Submit) == 4
        })
        .await;
        assert_eq!(ears.all().await, NOTHING, "the user knows it all");
        let got = received(&b.server).into_iter().map(|(who, _)| who);
        assert_eq!(got.collect::<Vec<_>>(), [ANN, CAT, "dan@example.org"]);

        // Nobody gets it again but the one in doubt and the one who was refused.
        tokio::time::sleep(BLINK).await;
        send_now(&b.session, by(id)).await.unwrap();
        b.until("both were tried", || async {
            b.server.count(Call::Submit) == 6
        })
        .await;
        let i = until(&b, id, OutboxState::Sent).await.unwrap();
        assert_eq!(i.rejected.len(), 1);
        assert_eq!(i.rejected[0].email, BOB);
        let got = received(&b.server).into_iter().map(|(who, _)| who);
        assert_eq!(got.collect::<Vec<_>>(), [ANN, CAT, CAT, "dan@example.org"]);
        let e = cancel(&b.session, by(id)).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Conflict, "some have it");
        settle(&b.session, by(id)).await.unwrap();
        at_rest(&b).await;
        assert_eq!(b.server.subjects("Sent"), ["Secret"]);
    });
}

/// Copies go out one after the other, and when one is refused nobody knows yet what becomes of the others.
#[test]
fn a_message_that_somebody_has_did_not_fail() {
    run(async {
        for style in BOTH {
            let mut b = hasty(FakeServer::new(style)).await;
            let mut ears = Ears::of(&mut b);
            b.server.refuse(BOB);
            let began = Instant::now();
            let first = copies_to(&b.session, b.id, &[BOB, ANN], &[], "first").await;
            let i = until(&b, first, OutboxState::Sent).await.unwrap();
            let is_busy = began.elapsed() > b.session.pace(OTHERS);
            let refused: Vec<_> = i.rejected.iter().map(|r| r.email.as_str()).collect();
            assert_eq!(refused, [BOB]);
            assert_eq!(b.server.count(Call::Submit), 2, "nobody is asked twice");
            let mut said = ears.next().await.0;
            if is_busy && said == "A message could not be sent" {
                // On this computer the other copy took longer than anybody waits for it.
                said = ears.next().await.0;
            }
            assert_eq!(said, "A message did not reach everybody");
            // Longer than anybody waits before they say more.
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(ears.all().await, NOTHING);

            // The program ends when one of them has it, and remembers that.
            fails(&b, Fault::Hold(open_gate()), 1);
            fails(&b, Fault::Before(ErrorKind::Auth), 1);
            let second = copies_to(&b.session, b.id, &[ANN, BOB], &[], "second").await;
            until(&b, second, OutboxState::Waiting).await;
            b.restart().await;
            let i = until(&b, second, OutboxState::Sent).await.unwrap();
            assert_eq!(i.rejected.len(), 1);
            let i = item(&b, first).await.unwrap();
            assert_eq!((i.state, i.rejected.len()), (OutboxState::Sent, 1));
            let got = received(&b.server);
            let got: Vec<_> = got.iter().map(|(w, s)| (w.as_str(), s.as_str())).collect();
            assert_eq!(got, [(ANN, "first"), (ANN, "second")]);
        }
    });
}

#[test]
fn if_nobody_gets_any_of_the_copies_the_user_hears_that_once() {
    run(async {
        for restarts in [false, true] {
            let mut b = hasty(FakeServer::new(Style::Folders)).await;
            let mut ears = Ears::of(&mut b);
            b.server.refuse(ANN);
            b.server.refuse(BOB);
            let id = copies_to(&b.session, b.id, &[BOB, ANN], &[], "Lunch").await;
            b.until("both were tried", || async {
                b.server.count(Call::Submit) == 2
            })
            .await;
            until(&b, id, OutboxState::Failed).await;
            let mut said = Vec::new();
            if restarts {
                b.restart().await;
                // It may have been said just before the program ended.
                said = ears.all().await;
                ears = Ears::of(&mut b);
            }
            if said.is_empty() {
                said.push(ears.next().await);
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
            said.extend(ears.all().await);
            let titles: Vec<_> = said.iter().map(|(title, _)| title.as_str()).collect();
            assert_eq!(titles, ["A message could not be sent"]);
        }
    });
}

/// As long as one copy is being sent, that is all anybody can see of the message.
#[test]
fn a_doubt_is_told_even_if_it_was_hidden_when_the_search_for_the_message_ended() {
    run(async {
        for refused in [false, true] {
            // Where the server keeps copies it is worth while to look for them.
            let server = FakeServer::new(Style::Labels).with(|o| o.saves_sent = true);
            let mut b = hasty(server).await;
            let mut ears = Ears::of(&mut b);
            if refused {
                b.server.refuse(BOB);
            }
            let gate = Arc::new(Notify::new());
            fails(&b, Fault::Before(ErrorKind::Uncertain), 1);
            b.server.fault(Call::Submit, Fault::Hold(gate.clone()));
            let searches = &b.session.outbox.searches;
            let id = {
                let _nothing_goes_out = b.session.outbox.desk.lock().await;
                let id = copies_to(&b.session, b.id, &[ANN, BOB], &[], "Lunch").await;
                // Somebody looks for it until the second copy is on its way, however long that takes.
                searches.begin(id);
                id
            };
            b.until("the second is on its way", || async {
                b.server.count(Call::Submit) == 2
            })
            .await;
            look_for(&b.session, &item(&b, id).await.unwrap());
            assert!(!searches.end(id));
            b.until("nobody looks for the first any more", || async {
                !searches.are_on(id)
            })
            .await;
            assert_eq!(state(&b, id).await, Some(OutboxState::Sending));
            assert_eq!(ears.all().await, NOTHING, "nobody knows anything yet");
            gate.notify_one();
            let i = until(&b, id, OutboxState::Uncertain).await.unwrap();
            assert_eq!(i.rejected.len(), usize::from(refused));
            if refused {
                assert!(ears.next().await.0.contains("did not reach everybody"));
            }
            assert!(ears.next().await.0.contains("may not have been sent"));
            assert_eq!(ears.all().await, NOTHING, "it is said once");
        }
    });
}

/// Whoever settles the doubt would never hear of the others.
#[test]
fn who_was_refused_is_said_although_the_rest_is_in_doubt() {
    run(async {
        for (order, restarts) in [
            ([ANN, BOB], false),
            ([ANN, BOB], true),
            ([BOB, ANN], false),
            ([BOB, ANN], true),
        ] {
            let mut b = hasty(FakeServer::new(Style::Folders)).await;
            let mut ears = Ears::of(&mut b);
            b.server.refuse(BOB);
            if order[0] == BOB {
                fails(&b, Fault::Hold(open_gate()), 1);
            }
            fails(&b, Fault::Before(ErrorKind::Uncertain), 1);
            let id = copies_to(&b.session, b.id, &order, &[], "Lunch").await;
            b.until("both were tried", || async {
                item(&b, id).await.is_some_and(|i| !i.rejected.is_empty())
            })
            .await;
            let i = until(&b, id, OutboxState::Uncertain).await.unwrap();
            assert_eq!(i.rejected[0].email, BOB);
            let mut said = [ears.next().await.0, ears.next().await.0];
            said.sort();
            assert!(said[0].contains("did not reach everybody"), "{said:?}");
            assert!(said[1].contains("may not have been sent"), "{said:?}");
            if restarts {
                ears = Ears::anew(&mut b).await;
            }

            // The user knows that nobody has it. If all are refused now, it was sent to nobody.
            tokio::time::sleep(BLINK).await;
            b.server.refuse(ANN);
            send_now(&b.session, by(id)).await.unwrap();
            b.until("both were tried again", || async {
                b.server.count(Call::Submit) == 4
            })
            .await;
            let i = until(&b, id, OutboxState::Failed).await.unwrap();
            assert!(i.rejected.is_empty(), "{:?}", i.rejected);
            assert!(ears.next().await.0.contains("could not be sent"));
            assert!(b.server.submitted().is_empty());
            // The first attempt with Ann may have reached her after all.
            let e = cancel(&b.session, by(id)).await.unwrap_err();
            assert_eq!(e.kind, ErrorKind::Conflict);
            settle(&b.session, by(id)).await.unwrap();
            assert_eq!(item(&b, id).await, None);
        }
    });
}

/// The user says that a copy in doubt has arrived. Another one is refused afterwards.
#[test]
fn what_the_user_has_settled_does_not_fail_any_more() {
    run(async {
        for style in BOTH {
            let mut b = hasty(FakeServer::new(style)).await;
            let mut ears = Ears::of(&mut b);
            b.server.refuse(BOB);
            let gate = Arc::new(Notify::new());
            fails(&b, Fault::Before(ErrorKind::Uncertain), 1);
            fails(&b, Fault::Hold(gate.clone()), 1);
            let id = copies_to(&b.session, b.id, &[ANN, BOB], &[], "Lunch").await;
            b.until("the second is on its way", || async {
                b.server.count(Call::Submit) == 2
            })
            .await;
            settle(&b.session, by(id)).await.unwrap();
            assert_eq!(state(&b, id).await, Some(OutboxState::Sending));
            gate.notify_one();
            let i = until(&b, id, OutboxState::Sent).await.unwrap();
            assert_eq!(i.rejected.len(), 1);
            assert_eq!(i.rejected[0].email, BOB);
            b.until("the user knows it", || async {
                b.session.outbox.diary.has_arrived(&b.session, id).await
            })
            .await;
            // Longer than anybody waits before they say more.
            tokio::time::sleep(Duration::from_millis(300)).await;
            let said: Vec<_> = ears.all().await.into_iter().map(|(t, _)| t).collect();
            let is_failure = |t: &String| t.contains("could not be sent");
            assert!(!said.iter().any(is_failure), "{said:?}");
            assert_eq!(b.server.count(Call::Submit), 2);
        }
    });
}
