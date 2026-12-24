//! After the computer was asleep, or with another network, connections look alive and are not: whatever
//! waits for an answer waits in vain.

use super::{BOTH, last_month, letter, quick, run, with_letters};
use crate::testing::server::{Call, FakeServer, Fault, Style};
use crate::testing::{Bench, INBOX, in_time};
use pr_types::api::{Action, SyncPhase};
use pr_types::*;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// Its answer never comes.
fn lost(server: &FakeServer, call: Call) {
    server.fault(call, Fault::Hold(Arc::new(Notify::new())));
}

#[test]
fn waking_up_ends_the_wait_for_an_answer_that_was_lost() {
    run(async {
        for style in BOTH {
            for call in [
                Call::Sync,
                Call::Apply,
                Call::List,
                Call::Fetch,
                Call::Changed,
            ] {
                if style == Style::Labels && call == Call::Changed {
                    // With a single scope there is nothing to ask once the server has announced a change.
                    continue;
                }
                let mut b = with_letters(style, 2).await;
                let n = b.server.count(call);
                lost(&b.server, call);
                b.server.deliver("INBOX", letter(3));
                b.act(b.thread("Letter 1").await, Action::Star).await;
                b.account().sync_now();
                b.until("the server is asked", async || b.server.count(call) > n)
                    .await;
                let start = Instant::now();
                b.account().wake();
                b.settled().await;
                assert_eq!(b.inbox().await.len(), 3, "{style:?} {call:?}");
                assert!(b.row("Letter 1").await.unwrap().starred);
                b.until("all texts are here", async || {
                    b.session
                        .store
                        .missing_bodies(b.id, i64::MIN, 10)
                        .await
                        .unwrap()
                        .is_empty()
                })
                .await;
                println!("{style:?} {call:?}: it went on after {:?}", start.elapsed());
            }
        }
    });
}

#[test]
fn waking_up_ends_the_wait_during_the_first_import() {
    run(async {
        for call in [
            Call::Verify,
            Call::List,
            Call::Sync,
            Call::Backfill,
            Call::Fetch,
        ] {
            let server = FakeServer::new(Style::Folders);
            for i in 1..=120 {
                server.deliver_at("INBOX", letter(i), last_month(i));
            }
            lost(&server, call);
            let mut b = Bench::idle(server).await;
            b.session.begin().await.unwrap();
            b.until("the server is asked", async || b.server.count(call) > 0)
                .await;
            tokio::time::sleep(Duration::from_millis(20)).await;
            b.account().wake();
            b.settled().await;
            assert_eq!(
                b.session.store.list(INBOX, 0, 1).await.unwrap().total,
                120,
                "{call:?}"
            );
        }
    });
}

/// Somebody opens a message, closes the lid, and opens it again.
#[test]
fn a_text_that_somebody_waits_for_comes_after_waking_up() {
    run(async {
        for style in BOTH {
            let b = with_letters(style, 0).await;
            lost(&b.server, Call::Fetch);
            let n = b.server.count(Call::Fetch);
            b.server.deliver("INBOX", letter(1));
            b.until("its text is on its way", async || {
                b.server.count(Call::Fetch) > n
            })
            .await;
            let id = b
                .session
                .store
                .messages_after(None, None, MessageId(0), 1)
                .await
                .unwrap()[0];
            let (session, account) = (b.session.clone(), b.account());
            // It joins the download that is under way already, or begins one of its own.
            let waiting = tokio::spawn(async move { account.text(&session, id).await });
            tokio::time::sleep(Duration::from_millis(20)).await;
            b.account().wake();
            let _ = in_time("somebody hears of it", waiting).await;
            b.until("the text is here", async || {
                b.session.store.message(id).await.unwrap().body_ready
            })
            .await;
        }
    });
}

#[test]
fn an_answer_that_was_lost_is_no_trouble_of_the_mailbox() {
    run(async {
        let mut b = with_letters(Style::Folders, 1).await;
        for n in 2..8 {
            let syncs = b.server.count(Call::Sync);
            lost(&b.server, Call::Sync);
            b.server.deliver("INBOX", letter(n));
            b.until("a sync is under way", async || {
                b.server.count(Call::Sync) > syncs
            })
            .await;
            b.account().wake();
            b.settled().await;
        }
        assert_eq!(b.inbox().await.len(), 7);
    });
}

#[test]
fn after_waking_up_the_next_attempts_follow_quickly() {
    run(async {
        // Three attempts in vain take 1 + 2 + 4 s. Otherwise it would be five minutes, which are 1.5 s here.
        quick(Duration::from_millis(1000), async || {
            let mut b = with_letters(Style::Folders, 1).await;
            b.server.offline(true);
            // By then the pauses are minutes long.
            let tries = b.server.count(Call::Verify);
            b.until("it has tried for long", async || {
                b.server.count(Call::Verify) >= tries + 10
            })
            .await;
            // The network is there, but not all of it: DNS and VPN come a little later.
            (0..3).for_each(|_| {
                b.server
                    .fault(Call::Verify, Fault::Before(ErrorKind::Network))
            });
            b.server.offline(false);
            b.server.deliver("INBOX", letter(2));
            let start = Instant::now();
            b.account().wake();
            b.settled().await;
            start.elapsed()
        })
        .await;
    });
}

#[test]
fn waking_up_is_no_reason_to_try_a_wrong_password_more_often() {
    run(async {
        let b = with_letters(Style::Folders, 1).await;
        for _ in 0..1000 {
            for c in [Call::Verify, Call::Changed, Call::Sync, Call::Watch] {
                b.server.fault(c, Fault::Before(ErrorKind::Auth));
            }
        }
        b.server.deliver("INBOX", letter(2));
        b.until("the user is asked", async || {
            b.account()
                .status()
                .error
                .is_some_and(|e| e.kind == ErrorKind::Auth)
        })
        .await;
        let before = b.server.sign_ins();
        b.account().wake();
        // Eight minutes.
        tokio::time::sleep(Duration::from_millis(2400)).await;
        let times = b.server.sign_ins() - before;
        assert!(times <= 2, "signed in {times} times after waking up");
        assert_eq!(b.account().status().state, SyncPhase::Error);
    });
}

#[test]
fn a_server_that_says_it_cannot_listen_is_tried_again() {
    run(async {
        let mut b = with_letters(Style::Folders, 1).await;
        // A proxy at a customer's keeps announcements back.
        b.server
            .fault(Call::Watch, Fault::Before(ErrorKind::Unsupported));
        let watches = b.server.count(Call::Watch);
        b.account().wake();
        b.until("it does not listen", async || {
            b.server.count(Call::Watch) > watches
        })
        .await;
        b.settled().await;
        // At home again.
        let watches = b.server.count(Call::Watch);
        b.account().wake();
        b.until("it listens again", async || {
            b.server.count(Call::Watch) > watches
        })
        .await;
    });
}
