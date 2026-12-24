//! Changes of the user that the server does not carry out, or cannot: they come to an end, and keep nothing else
//! waiting.

use super::trouble::minutes;
use super::{BOTH, last_month, letter, quick, run, with_letters};
use crate::testing::Bench;
use crate::testing::server::{Call, FakeServer, Fault, Poison, Style};
use pr_types::api::{Action, AppEvent};
use pr_types::*;
use std::cell::Cell;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// The user hears that this could not be done.
async fn refused(b: &mut Bench, action: Action) -> ErrorKind {
    let is_it = |e: &AppEvent| match e {
        AppEvent::ActionFailed {
            action: a, error, ..
        } if *a == action => Some(error.clone()),
        _ => None,
    };
    let error = b.event("the user hears of it", is_it).await;
    assert!(!error.message.is_empty());
    error.kind
}

fn is_starred(b: &Bench, subject: &str) -> bool {
    let all = b.server.messages("INBOX");
    all.iter()
        .any(|m| m.subject == subject && m.flags.contains(Flags::FLAGGED))
}

#[test]
fn what_the_server_puts_off_does_not_hold_up_later_changes() {
    run(async {
        for style in BOTH {
            for kind in [ErrorKind::RateLimited, ErrorKind::Internal] {
                let b = with_letters(style, 12).await;
                // It wants to be left alone for ten minutes. Here they are three seconds.
                let not_now =
                    Error::new(kind, "not now").with_retry_after(Duration::from_secs(600));
                b.server
                    .poison_with(Poison::Change(b.server.message_id("Letter 1")), not_now);
                let tries = b.server.count(Call::Apply);
                b.act(b.thread("Letter 1").await, Action::Star).await;
                // The first time everything waits, because nobody knows yet what it is about.
                b.until("it was tried again", async || {
                    b.server.count(Call::Apply) >= tries + 2
                })
                .await;
                let next = Cell::new(2);
                quick(Duration::from_millis(1500), async || {
                    let subject = format!("Letter {}", next.replace(next.get() + 1));
                    let start = Instant::now();
                    b.act(b.thread(&subject).await, Action::Star).await;
                    b.until("the next one has got through", async || {
                        is_starred(&b, &subject)
                    })
                    .await;
                    start.elapsed()
                })
                .await;
                assert!(!is_starred(&b, "Letter 1"), "{style:?}, {kind:?}");
            }
        }
    });
}

/// The server has given all messages in there new numbers, and breaks off when it is asked for the older ones.
/// So nobody can tell it which one is meant.
#[test]
fn what_is_done_to_mail_that_cannot_be_read_any_more_is_taken_back() {
    run(async {
        for kind in [ErrorKind::Network, ErrorKind::Internal] {
            let server = FakeServer::new(Style::Folders).with(|o| o.page = 5);
            for i in 1..=12 {
                server.deliver_at("INBOX", letter(i), last_month(i));
            }
            let mut b = Bench::new(server).await;
            b.server.poison(Poison::Older("INBOX".into()), kind);
            let tried = b.server.count(Call::Backfill);
            b.server.renumber("INBOX");
            b.account().sync_now();
            b.until("older mail was asked for", async || {
                b.server.count(Call::Backfill) > tried
            })
            .await;
            let start = Instant::now();
            b.act(b.thread("Letter 1").await, Action::Star).await;
            assert!(b.row("Letter 1").await.unwrap().starred, "it shows at once");
            assert_eq!(refused(&mut b, Action::Star).await, ErrorKind::Protocol);
            println!("{kind:?}: it was taken back after {:?}", start.elapsed());
            assert!(
                !b.row("Letter 1").await.unwrap().starred,
                "the truth shows again"
            );
            // What is new can be changed.
            b.act(b.thread("Letter 12").await, Action::Star).await;
            b.until("that works", async || is_starred(&b, "Letter 12"))
                .await;
            // By now it is known that there is no point in waiting.
            quick(Duration::from_millis(700), async || {
                let start = Instant::now();
                b.act(b.thread("Letter 1").await, Action::Archive).await;
                refused(&mut b, Action::Archive).await;
                start.elapsed()
            })
            .await;
            // It gets another chance at once when the user comes back, and what they do then waits for that.
            b.server.heal();
            b.account().wake();
            b.act(b.thread("Letter 1").await, Action::Star).await;
            b.until("it works again", async || is_starred(&b, "Letter 1"))
                .await;
        }
    });
}

/// It has been moved into a mailbox that is not kept here, the server has not said where it is there, and somebody
/// else has deleted it since.
#[test]
fn what_does_not_turn_up_in_a_mailbox_that_is_not_kept_is_not_waited_for() {
    run(async {
        let mut b =
            Bench::new(FakeServer::new(Style::Folders).with(|o| o.silent_moves = true)).await;
        let work = b.stop_keeping("Work").await;
        let id = b.server.deliver("INBOX", letter(1));
        b.settled().await;
        let go = Arc::new(Notify::new());
        b.server.fault(Call::Search, Fault::Hold(go.clone()));
        let looks = b.server.count(Call::Search);
        let target = b.thread("Letter 1").await;
        b.act(target.clone(), Action::Move { mailbox_id: work })
            .await;
        b.until("it is looked for", async || {
            b.server.count(Call::Search) > looks
        })
        .await;
        b.act(target, Action::Star).await;
        b.server.delete(id);
        go.notify_one();
        let waiting = async || b.session.store.queued_operations(Some(b.id)).await.unwrap();
        b.until("nothing waits for it", async || waiting().await == 0)
            .await;
        let looks = b.server.count(Call::Search);
        minutes(15).await;
        assert_eq!(
            b.server.count(Call::Search),
            looks,
            "nobody looks for it any more"
        );
        b.settled().await;
    });
}

/// The same, but nobody can find out whether it is there.
#[test]
fn what_is_done_to_mail_in_a_mailbox_that_cannot_be_searched_is_taken_back() {
    run(async {
        let mut b =
            Bench::new(FakeServer::new(Style::Folders).with(|o| o.silent_moves = true)).await;
        let work = b.stop_keeping("Work").await;
        b.server.deliver("INBOX", letter(1));
        b.settled().await;
        (0..1000).for_each(|_| {
            b.server
                .fault(Call::Search, Fault::Before(ErrorKind::Internal))
        });
        let target = b.thread("Letter 1").await;
        b.act(target.clone(), Action::Move { mailbox_id: work })
            .await;
        b.until("it is there", async || {
            b.server.subjects("Work") == ["Letter 1"]
        })
        .await;
        b.act(target, Action::Star).await;
        refused(&mut b, Action::Star).await;
        assert_eq!(
            b.session.store.queued_operations(Some(b.id)).await.unwrap(),
            0
        );
        b.server.calm();
        b.settled().await;
    });
}

/// Two tasks have changed the same mailbox, and the one that was first is the last to say so. Its number would
/// stay beside the mailbox until something else changes.
#[test]
fn an_old_number_is_not_told_after_a_newer_one() {
    run(async {
        let mut b = with_letters(Style::Folders, 1).await;
        let letter = b.thread("Letter 1").await;
        let mut done = Vec::new();
        for action in [Action::MarkRead, Action::MarkUnread] {
            done.push(
                b.session
                    .store
                    .act(letter.clone(), action)
                    .await
                    .unwrap()
                    .changes,
            );
        }
        let number = |e: &AppEvent| match e {
            AppEvent::Counts { counts, .. } => counts.first().map(|c| c.unread),
            _ => None,
        };
        b.session.tell(done.pop().unwrap());
        b.event("one is not read", |e| number(e).filter(|n| *n == 1))
            .await;
        b.session.tell(done.pop().unwrap());
        // That the conversation looks different is told in front of the numbers.
        let is_told = |e: &AppEvent| matches!(e, AppEvent::ThreadsChanged { .. }).then_some(());
        b.event("the other task is heard as well", is_told).await;
        b.session.send(AppEvent::MailboxesChanged);
        let next = |e: &AppEvent| match e {
            AppEvent::MailboxesChanged => Some(None),
            _ => number(e).filter(|n| *n == 0).map(Some),
        };
        assert_eq!(b.event("what comes after that", next).await, None);
    });
}
