//! How often a server that does not say when there is new mail is asked for it, and what follows from its
//! answer.

use super::{letter, quick, run, with_letters};
use crate::testing::Bench;
use crate::testing::server::{Call, FakeServer, Fault, Style};
use pr_types::api::View;
use pr_types::{ErrorKind, MailboxKind, RemoteOp};
use std::time::{Duration, Instant};

/// It never says that there is something new.
fn silent() -> FakeServer {
    FakeServer::new(Style::Folders).with(|o| (o.push, o.poll) = (false, Duration::from_secs(3600)))
}

/// When the server has been asked the next time.
async fn asked(b: &Bench) -> Instant {
    let n = b.server.count(Call::Changed);
    b.until("it is asked", async || b.server.count(Call::Changed) > n)
        .await;
    Instant::now()
}

#[test]
fn while_somebody_is_there_a_silent_server_is_asked_every_few_seconds() {
    run(async {
        // Many drop boxes count how often we sign in, and the third one has said that it is too much.
        let (drop_box, busy) = (FakeServer::drop_box(), silent());
        let b = Bench::new(silent()).await;
        b.add_account("box@example.com", &drop_box).await;
        busy.fault(Call::Changed, Fault::Before(ErrorKind::RateLimited));
        b.add_account("busy@example.com", &busy).await;
        let here = || b.session.accounts().iter().for_each(|a| a.attended());
        let count = || [&b.server, &drop_box, &busy].map(|s| s.count(Call::Changed));
        b.until("all of them have been asked", async || {
            here();
            count().iter().all(|n| *n > 1)
        })
        .await;
        let before = count();
        b.until("the first one is asked again and again", async || {
            here();
            count()[0] >= before[0] + 20
        })
        .await;
        let times: Vec<_> = count()
            .iter()
            .zip(before)
            .map(|(now, before)| now - before)
            .collect();
        // Every two minutes instead of three times in one.
        assert!(times[1..].iter().all(|n| (1..=10).contains(n)), "{times:?}");
    });
}

/// Whoever has another mailbox open waits for what arrives there.
#[test]
fn the_mailbox_on_the_screen_is_asked_as_often_as_the_inbox() {
    run(async {
        let b = Bench::new(silent()).await;
        let work = b.session.store.stored_mailboxes(b.id).await.unwrap();
        let work = View::Mailbox {
            mailbox_id: work
                .iter()
                .find(|m| m.remote.remote_id == "Work")
                .unwrap()
                .id,
        };
        let mut there = 0;
        // Otherwise it is asked every five minutes, so these would take 6 s and more.
        quick(Duration::from_secs(3), async || {
            b.account().visit("Work");
            let start = Instant::now();
            for _ in 0..5 {
                there += 1;
                b.server.deliver("Work", letter(there));
                b.until("it is in the list", async || {
                    b.account().attended();
                    b.list(work.clone()).await.len() == there
                })
                .await;
            }
            start.elapsed()
        })
        .await;
    });
}

/// To sign in for each question would be 720 times a day, and some servers count that.
#[test]
fn a_silent_server_is_asked_again_and_again_on_the_same_connection() {
    run(async {
        let b = Bench::new(silent()).await;
        // What was opened for the first sync is given back once.
        b.until("nobody is connected", async || !b.server.is_connected())
            .await;
        let count = || (b.server.sign_ins(), b.server.count(Call::List));
        let (signed_in, lists) = count();
        for _ in 0..6 {
            asked(&b).await;
        }
        // The list of mailboxes is more than a question, and may be due by now.
        let (signed_in, lists) = (count().0 - signed_in, count().1 - lists);
        assert!(
            (1..=1 + lists).contains(&signed_in),
            "signed in {signed_in} times, {lists} lists"
        );
    });
}

/// Whoever reads mail opens connections for it, and has the server asked every few seconds meanwhile.
#[test]
fn what_a_request_has_opened_is_given_back_whatever_is_asked_meanwhile() {
    run(async {
        let b = Bench::new(silent()).await;
        for _ in 0..2 {
            let before = b.server.given_back();
            b.account().heard(None);
            b.until("it is given back", async || {
                b.account().attended();
                b.server.given_back() > before
            })
            .await;
        }
    });
}

#[test]
fn a_connection_that_is_not_needed_soon_is_given_back() {
    run(async {
        // This one says when there is something new.
        let b = Bench::new(
            FakeServer::new(Style::Folders).with(|o| o.poll = Duration::from_secs(3600)),
        )
        .await;
        let nobody_is_connected = async || !b.server.is_connected();
        b.until("the worker gives its own back", nobody_is_connected)
            .await;
        let account = b.account();
        let turn = account.turn().await;
        let new = RemoteOp::CreateMailbox {
            name: "New".into(),
            parent: None,
            kind: MailboxKind::Folder,
        };
        account.apply(&turn, new).await.unwrap();
        drop(turn);
        assert!(b.server.is_connected());
        b.until("and the one that a request has opened", nobody_is_connected)
            .await;

        // As long as we are signed in, nobody else gets into a drop box.
        let b = Bench::new(FakeServer::drop_box()).await;
        for _ in 0..2 {
            asked(&b).await;
            b.until("it is given back after each question", async || {
                !b.server.is_connected()
            })
            .await;
        }
    });
}

#[test]
fn whoever_comes_back_does_not_wait_until_it_is_time_to_ask() {
    run(async {
        let b = Bench::new(silent()).await;
        quick(Duration::from_millis(400), async || {
            b.until("nobody is there", async || !b.account().is_attended())
                .await;
            // So the next time would be two minutes later. That is 600 ms.
            let last = asked(&b).await;
            tokio::time::sleep(Duration::from_millis(150)).await;
            b.account().attended();
            asked(&b).await - last
        })
        .await;
    });
}

/// It may be in another mailbox by now, and only once all of them have been asked it is certain that it is not.
#[test]
fn what_was_deleted_elsewhere_does_not_stay_on_the_disk() {
    run(async {
        let b = with_letters(Style::Folders, 2).await;
        b.server.delete(b.server.messages("INBOX")[0].id); // on the phone
        b.until("it is out of the list", async || b.inbox().await.len() == 1)
            .await;
        // An hour later no mailbox has changed since, so none is synced but the inbox, which the button always does.
        b.session.pass_time(3600);
        b.session.store.advance_clock(3600);
        let syncs = b.server.count(Call::Sync);
        b.account().sync_now();
        b.until("it is not on the disk", async || {
            while b.session.store.tidy(Duration::ZERO).await.unwrap() {}
            b.session.store.statistics().await.unwrap().messages == 1
        })
        .await;
        assert_eq!(b.server.count(Call::Sync), syncs + 1);
    });
}
