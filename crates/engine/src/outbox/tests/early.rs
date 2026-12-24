//! "Send now" for a message that was to go out much later.

use super::super::early::take_back;
use super::*;
use pr_types::api::Identity;
use pr_types::{Flags, IdentityId};
use std::time::Instant;

/// An answer that is to go out in two days. The conversation is archived with it.
async fn planned_answer(b: &Bench) -> OutboxItem {
    b.server.deliver(
        "INBOX",
        crate::testing::server::mail("Ann <ann@example.org>", "Lunch?", "At one?"),
    );
    settled(b).await;
    let row = b.row("Lunch?").await.unwrap();
    let detail = b.session.store.thread(row.id).await.unwrap().detail;
    let mut d = draft(b, &[ANN], "Re: Lunch?").await;
    (d.kind, d.related, d.thread_id) =
        (DraftKind::Reply, Some(detail.messages[0].id), Some(row.id));
    let mut req = request(d);
    (req.send_at, req.archive) = (Some(b.session.now() + 48 * HOUR), true);
    let res = send(&b.session, req).await.unwrap();
    settled(b).await;
    assert!(b.inbox().await.is_empty());
    item(b, res.outbox_id).await.unwrap()
}

/// That answer went out just now, once, and everything has happened that was to happen with it.
async fn is_answered(b: &Bench) {
    until_submitted(b, 1).await;
    at_rest(b).await;
    let all = b.server.submitted();
    assert_eq!(all.len(), 1);
    let (date, now) = (
        pr_mime::parse_headers(&all[0].raw).date.unwrap(),
        b.session.now(),
    );
    assert!((now - 60..=now).contains(&date), "{date}, and it is {now}");
    assert!(b.inbox().await.is_empty(), "it stays archived");
    let answered = &b.server.messages("Archive")[0];
    assert!(answered.flags.contains(Flags::ANSWERED));
}

#[test]
fn a_scheduled_message_that_is_sent_early_does_not_come_from_the_future() {
    run(async {
        let b = hasty(FakeServer::new(Style::Labels)).await;
        let planned = planned_answer(&b).await;
        send_now(&b.session, by(planned.id)).await.unwrap();
        is_answered(&b).await;
    });
}

/// It is taken back for that, and made anew. The program may end between the two.
#[test]
fn a_message_that_is_sent_early_does_not_end_as_a_draft() {
    run(async {
        for style in BOTH {
            let mut b = hasty(FakeServer::new(style)).await;
            let planned = planned_answer(&b).await;
            let desk = b.session.outbox.desk.lock().await;
            let (_, draft) = take_back(&b.session, desk, planned).await.unwrap();
            settled(&b).await;
            assert!(!b.inbox().await.is_empty());
            b.restart().await;
            is_answered(&b).await;
            assert!(b.session.store.draft(draft.id).await.is_err());
            // And that is all.
            b.restart().await;
            settled(&b).await;
            assert_eq!(b.server.submitted().len(), 1, "{style:?}");
        }
    });
}

#[test]
fn a_message_that_cannot_be_sent_early_any_more_is_a_draft_and_the_user_knows() {
    run(async {
        let mut b = hasty(FakeServer::new(Style::Folders)).await;
        let planned = planned_answer(&b).await;
        let id = planned.id;
        let desk = b.session.outbox.desk.lock().await;
        let (_, draft) = take_back(&b.session, desk, planned).await.unwrap();
        // When the program comes back its sender is gone.
        let store = &b.session.store;
        let me = store.account(b.id).await.unwrap().identities[0].clone();
        let other = Identity {
            id: IdentityId(0),
            email: "other@example.com".into(),
            ..me.clone()
        };
        store.save_identity(other).await.unwrap();
        store.delete_identity(me.id).await.unwrap();
        b.restart().await;
        let (title, body) = Ears::of(&mut b).next().await;
        assert_eq!(title, "A message could not be sent");
        assert!(body.contains("Re: Lunch?"), "{body}");
        assert!(body.ends_with("is in Drafts now."), "{body}");
        let now = b.session.store.draft(draft.id).await.unwrap();
        assert_eq!(now.rev, draft.rev);

        // From here on it is a draft like any other.
        b.until("nobody goes on with it", || async {
            let plan = b.session.outbox.diary.planned(&b.session, id).await;
            plan.is_none()
        })
        .await;
        let mut ears = Ears::anew(&mut b).await;
        settled(&b).await;
        assert!(ears.all().await.is_empty());
        assert_eq!(b.server.count(Call::Submit), 0);
    });
}

#[test]
fn pressing_send_now_twice_sends_one_message() {
    run(async {
        for n in 0..10 {
            let b = hasty(FakeServer::new(BOTH[n % 2])).await;
            let id = planned_answer(&b).await.id;
            let s = b.session.clone();
            let again = async {
                tokio::time::sleep(Duration::from_millis(n as u64 / 2 * 3)).await;
                send_now(&s, by(id)).await
            };
            let (one, other) = tokio::join!(send_now(&b.session, by(id)), again);
            one.unwrap();
            // It may have a new number by then.
            if let Err(e) = other {
                assert_eq!(e.kind, ErrorKind::Conflict, "{e}");
            }
            at_rest(&b).await;
            is_answered(&b).await;
        }
    });
}

/// The same, whenever the power goes out, or somebody closes the program.
#[test]
fn a_message_that_is_sent_early_goes_out_once_or_stays_planned() {
    run(async {
        // How long it takes on this computer.
        let b = hasty(FakeServer::new(Style::Folders)).await;
        let id = planned_answer(&b).await.id;
        let start = Instant::now();
        send_now(&b.session, by(id)).await.unwrap();
        let whole = start.elapsed();

        let mut ends = [0; 3];
        let cuts = std::env::var("CUTS").map_or(24, |n| n.parse().unwrap());
        for n in 0..cuts {
            let server = FakeServer::new(BOTH[n as usize % 2]);
            let mut computer = Computer::new();
            let start = {
                let server = server.clone();
                computer.begin(async move {
                    let b = hasty(server).await;
                    let id = planned_answer(&b).await.id;
                    (b, id)
                })
            };
            let (mut b, id) = start.await.unwrap();
            let s = b.session.clone();
            computer.begin(async move { send_now(&s, by(id)).await });
            tokio::time::sleep(whole * (n % 24) / 20).await;
            if n % 4 < 2 {
                computer.cut().await;
            }

            let start = computer.begin(async move {
                b.restart().await;
                b
            });
            let b = start.await.unwrap();
            b.until("nobody has any plans", || async {
                let note = b.session.store.note(None, diary::NOTE).await.unwrap();
                !note.is_some_and(|n| n.contains("\"plan\""))
            })
            .await;
            let end = || async {
                let left = list(&b.session).await.unwrap().pop();
                match left {
                    None => Some(0),
                    Some(i) if i.id == id && i.state == OutboxState::Scheduled => Some(1),
                    // The connection was cut in the middle of it.
                    Some(i) if i.state == OutboxState::Uncertain => Some(2),
                    Some(_) => None,
                }
            };
            b.until("it is sent, or in doubt, or as it was", || async {
                end().await.is_some()
            })
            .await;
            settled(&b).await;
            let end = end().await.unwrap();
            ends[end] += 1;
            // It is archived, and nobody has to do anything.
            let inbox = b.inbox().await;
            let drafts = b.subjects(b.role(MailboxRole::Drafts)).await;
            let there = server.submitted().len();
            assert!(
                inbox.is_empty() && drafts.is_empty(),
                "{n}: {end}, {inbox:?}, {drafts:?}, sent {there} times\n{}",
                server.journal()
            );
            match end {
                0 => is_answered(&b).await,
                1 => assert_eq!(there, 0, "{n}"),
                _ => assert!(there < 2, "{n}"),
            }
        }
        println!("sent, planned, in doubt: {ends:?}, and the whole takes {whole:?}");
        assert!(ends[0] > 0);
    });
}
