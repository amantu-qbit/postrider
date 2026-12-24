//! One message, one server or one answer that makes trouble does not keep the rest from going out.

use super::super::limits;
use super::*;
use crate::testing::server::FakeServer;

/// The server where Cat has her mailbox wants to see everybody again after five minutes, and says so each
/// time. That is about her and not about us.
#[test]
fn a_recipient_who_is_put_off_does_not_keep_others_waiting() {
    run(async {
        let b = hasty(FakeServer::new(Style::Folders)).await;
        b.server.put_off(CAT, Duration::from_secs(300));
        let slow = sent(&b, &[CAT], "to Cat").await;
        until(&b, slow, OutboxState::Waiting).await;
        for n in 0..3 {
            sent(&b, &[ANN], &format!("to Ann {n}")).await;
        }
        // Five minutes are 1.5 s here, so this is long before anybody may come back.
        let start = std::time::Instant::now();
        until_submitted(&b, 3).await;
        println!("the others went out after {:?}", start.elapsed());
        assert_eq!(state(&b, slow).await, Some(OutboxState::Waiting));
        assert!(
            b.server.count(Call::Submit) <= 4,
            "Cat's server was asked again too early"
        );
        assert_eq!(b.server.count(Call::Ready), 0, "nobody had to ask");
    });
}

/// The program runs for weeks, and in that time the account moves or its provider becomes more generous.
#[test]
fn nobody_is_sent_away_because_of_what_a_server_has_said_before() {
    run(async {
        let small = FakeServer::new(Style::Folders).with(|o| o.max_size = 1000);
        let b = hasty(small).await;
        let check = || limits::check(&b.session, b.id, 5000);
        let account = b.account();
        let caps = account.link.submitter.verify().await.unwrap();
        limits::learn(&b.session, &account, &caps).await;
        assert_eq!(check().await.unwrap_err().kind, ErrorKind::Quota);
        let _ = b.server.clone().with(|o| o.max_size = 50_000);
        check().await.unwrap();
        let _ = b.server.clone().with(|o| o.max_size = 1000);
        let asked = b.server.count(Call::Ready);
        check().await.unwrap();
        assert_eq!(b.server.count(Call::Ready), asked, "not for every message");
        // With other settings nothing of that counts.
        let row = b.session.store.account(b.id).await.unwrap();
        b.session.start_account(row).await.unwrap();
        limits::forget(&b.session, b.id).await.unwrap();
        limits::learn(&b.session, &account, &caps).await;
        assert!(b.session.outbox.limits.seen(&b.account()).is_none());
    });
}

/// Mail of an account that is switched off is looked at whenever something changes. What the user takes back in
/// that moment is gone, and does not come back into the list.
#[test]
fn what_was_taken_back_from_an_account_that_is_off_does_not_appear_again() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        for round in 0..12u64 {
            let mut ids = Vec::new();
            for n in 0..8 {
                ids.push(sent(&b, &[ANN], &format!("n {round} {n}")).await);
            }
            accounts::switch(&b, false).await;
            pass(&b, 20);
            until(&b, ids[7], OutboxState::Waiting).await;
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let restless = tokio::spawn({
                let (s, stop) = (b.session.clone(), stop.clone());
                async move {
                    while !stop.load(std::sync::atomic::Ordering::SeqCst) {
                        s.send(AppEvent::AccountsChanged);
                        tokio::time::sleep(Duration::from_micros(200)).await;
                    }
                }
            });
            for id in &ids {
                tokio::time::sleep(Duration::from_micros(round * 150)).await;
                cancel(&b.session, by(*id)).await.unwrap();
            }
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            restless.await.unwrap();
            let mut last = std::collections::HashMap::new();
            while let Ok(Some(e)) =
                tokio::time::timeout(Duration::from_millis(150), b.events.next()).await
            {
                if let AppEvent::Outbox { item } = e {
                    last.insert(item.id, item.state);
                }
            }
            for id in ids {
                assert_eq!(last[&id], OutboxState::Cancelled, "round {round}");
            }
            accounts::switch(&b, true).await;
        }
    });
}

/// Somebody has filled the disk while a message was on its way, and makes room again after a while. Until the
/// answer is stored nobody can do anything with the message, so that is done as soon as it is possible.
#[test]
fn an_answer_is_stored_as_soon_as_there_is_room_again() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Folders)).await;
        let tries = std::sync::atomic::AtomicUsize::new(0);
        let id = sent(&b, &[ANN], "Lunch").await;
        b.session.stop_account(b.id).await;
        let next = b
            .session
            .store
            .next_sending(b.session.now() + 60, Vec::new());
        let pr_store::NextSending::Now(sending) = next.await.unwrap() else {
            panic!("it is due")
        };
        let write = || {
            let n = tries.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let error = Error::network("The server is away");
            let sending = sending.clone();
            let s = b.session.clone();
            async move {
                match n < 12 {
                    true => Err(Error::storage("The disk is full")),
                    false => s.store.sending_failed(&sending, &error, Some(1)).await,
                }
            }
        };
        let stored = super::super::answers::persist(&b.session, None, write).await;
        assert_eq!(
            stored.map(|s| (s.item.id, s.item.state)),
            Some((id, OutboxState::Waiting))
        );
    });
}

/// A server that accepts the connection and then says nothing is one that cannot be reached.
#[test]
fn a_server_that_never_answers_is_asked_again() {
    run(async {
        let b = hasty(FakeServer::new(Style::Folders)).await;
        fails(&b, Fault::Before(ErrorKind::Network), 1);
        // Nobody ever opens this one.
        b.server
            .fault(Call::Ready, Fault::Hold(Arc::new(Notify::new())));
        sent(&b, &[ANN], "Lunch").await;
        until_submitted(&b, 1).await;
    });
}

/// Somebody has pasted the whole club into the line. Whether that many are allowed is for the server to say.
#[test]
fn thousands_of_recipients_are_no_mistake_in_the_program() {
    run(async {
        let b = hasty(FakeServer::new(Style::Folders)).await;
        let club: Vec<String> = (0..9000)
            .map(|n| format!("member.number.{n}@club.example.org"))
            .collect();
        let club: Vec<&str> = club.iter().map(String::as_str).collect();
        sent(&b, &club, "Summer party").await;
        until_submitted(&b, 1).await;
        assert_eq!(b.server.submitted()[0].envelope.rcpt_to.len(), club.len());
    });
}
