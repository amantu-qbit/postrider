//! An account against a server in memory: what happens on one side has to arrive at the other,
//! whatever goes wrong in between.

mod asking;
mod changes;
mod chaos;
mod first;
mod promises;
mod refusals;
mod texts;
mod trouble;
mod waking;

use crate::testing::server::{Call, FakeServer, Fault, Style, mail};
use crate::testing::{Bench, INBOX, in_time, last_month, one_of_several};
use pr_types::api::{Action, AppEvent, SyncPhase, Target, View};
use pr_types::*;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

const BOTH: [Style; 2] = [Style::Folders, Style::Labels];
const ANN: &str = "Ann Example <ann@example.org>";

fn letter(n: impl std::fmt::Display) -> bytes::Bytes {
    mail(
        ANN,
        &format!("Letter {n}"),
        &format!("This is the text of {n}."),
    )
}

fn now() -> Timestamp {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

fn run(f: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(f);
}

/// An attempt says how long it took.
async fn quick(limit: Duration, attempt: impl AsyncFnMut() -> Duration) {
    let took = one_of_several(attempt, |took| *took < limit).await;
    println!("it took {took:?}");
}

/// With this many messages in the inbox: "Letter 1" is the oldest.
async fn with_letters(style: Style, n: u32) -> Bench {
    let server = FakeServer::new(style);
    for i in 1..=n {
        server.deliver_at("INBOX", letter(i), last_month(i));
    }
    Bench::new(server).await
}

#[test]
fn new_mail_appears_by_itself() {
    run(async {
        for style in BOTH {
            let mut b = with_letters(style, 1).await;
            assert_eq!(b.inbox().await, ["Letter 1"]);
            let start = Instant::now();
            b.server.deliver("INBOX", letter(2));
            while b.inbox().await != ["Letter 2", "Letter 1"] {
                b.event("the list has changed", |e| {
                    matches!(e, AppEvent::ThreadsChanged { .. }).then_some(())
                })
                .await;
            }
            println!(
                "{style:?}: a new message was there after {:?}",
                start.elapsed()
            );
            b.settled().await;
            let row = async || b.row("Letter 2").await.unwrap();
            b.until("its text is there", async || {
                row().await.snippet == "This is the text of 2."
            })
            .await;
            assert_eq!(row().await.unread_count, 1);
        }
    });
}

#[test]
fn what_other_devices_do_shows_here() {
    run(async {
        for style in BOTH {
            let mut b = with_letters(style, 3).await;
            let ids: Vec<u32> = b.server.messages("INBOX").iter().map(|m| m.id).collect();
            let before = b.row("Letter 2").await.unwrap();
            b.server.flag(ids[0], Flags::SEEN, Flags::empty());
            b.server.flag(ids[1], Flags::FLAGGED, Flags::empty());
            b.server.delete(ids[2]);
            b.settled().await;
            assert_eq!(b.inbox().await, ["Letter 2", "Letter 1"], "{style:?}");
            assert_eq!(b.row("Letter 1").await.unwrap().unread_count, 0);
            assert!(b.row("Letter 2").await.unwrap().starred);
            b.server.move_to(ids[1], "Work");
            b.settled().await;
            assert_eq!(b.inbox().await, ["Letter 1"]);
            // It is the same conversation as before, so whoever has it open keeps it.
            let after = b.row("Letter 2").await.unwrap();
            assert_eq!((after.id, after.starred), (before.id, true), "{style:?}");
        }
    });
}

#[test]
fn what_the_user_does_reaches_the_server_once() {
    run(async {
        for style in BOTH {
            for fault in [
                None,
                Some(Fault::Before(ErrorKind::Network)),
                Some(Fault::After(ErrorKind::Network)),
            ] {
                let mut b = with_letters(style, 5).await;
                let trouble = |b: &Bench| {
                    if let Some(f) = &fault {
                        b.server.fault(Call::Apply, f.clone());
                    }
                };
                trouble(&b);
                b.act(b.thread("Letter 1").await, Action::MarkRead).await;
                b.act(b.thread("Letter 1").await, Action::Star).await;
                assert_eq!(
                    b.row("Letter 1").await.unwrap().unread_count,
                    0,
                    "it shows at once"
                );
                b.settled().await;
                trouble(&b);
                b.act(b.thread("Letter 2").await, Action::Archive).await;
                assert!(!b.inbox().await.contains(&"Letter 2".into()));
                b.settled().await;
                trouble(&b);
                let undo = b
                    .act(b.thread("Letter 3").await, Action::Trash)
                    .await
                    .unwrap();
                b.settled().await;
                assert_eq!(
                    b.server.subjects("Trash"),
                    ["Letter 3"],
                    "{style:?} {fault:?}"
                );
                trouble(&b);
                b.undo(undo).await;
                b.settled().await;
                trouble(&b);
                b.act(b.thread("Letter 4").await, Action::Junk).await;
                b.settled().await;

                let subject = |m: crate::testing::server::Seen| (m.subject, m.flags);
                let inbox: Vec<_> = b
                    .server
                    .messages("INBOX")
                    .into_iter()
                    .map(subject)
                    .collect();
                let mut names: Vec<_> = inbox.iter().map(|(s, _)| s.as_str()).collect();
                names.sort_unstable();
                assert_eq!(
                    names,
                    ["Letter 1", "Letter 3", "Letter 5"],
                    "{style:?} {fault:?}"
                );
                assert!(
                    inbox
                        .iter()
                        .any(|(s, f)| s == "Letter 1" && f.contains(Flags::SEEN | Flags::FLAGGED))
                );
                assert_eq!(b.server.subjects("Archive"), ["Letter 2"]);
                assert_eq!(b.server.subjects("Junk"), ["Letter 4"]);
                assert_eq!(b.server.subjects("Trash"), [""; 0]);
                let mut here = b.inbox().await;
                here.sort();
                assert_eq!(here, ["Letter 1", "Letter 3", "Letter 5"]);
            }
        }
    });
}

#[test]
fn everything_works_without_a_connection_and_is_caught_up() {
    run(async {
        for style in BOTH {
            let mut b = with_letters(style, 3).await;
            b.server.offline(true);
            b.until("the status says offline", async || {
                matches!(b.account().status().state, SyncPhase::Offline)
            })
            .await;
            b.act(b.thread("Letter 1").await, Action::Archive).await;
            b.act(b.thread("Letter 2").await, Action::Star).await;
            b.server.deliver("INBOX", letter(4));
            assert_eq!(b.inbox().await, ["Letter 3", "Letter 2"]);
            assert_eq!(b.server.subjects("Archive"), [""; 0]);
            b.restart().await;
            assert_eq!(
                b.inbox().await,
                ["Letter 3", "Letter 2"],
                "also after a restart"
            );
            b.server.offline(false);
            b.settled().await;
            assert_eq!(b.server.subjects("Archive"), ["Letter 1"], "{style:?}");
            assert_eq!(b.inbox().await, ["Letter 4", "Letter 3", "Letter 2"]);
            assert_eq!(b.account().status().state, SyncPhase::Idle);
        }
    });
}

#[test]
fn a_server_that_forgets_is_read_again_without_losing_rows() {
    run(async {
        for style in BOTH {
            let mut b = with_letters(style, 3).await;
            let before = b.row("Letter 2").await.unwrap();
            b.server
                .fault(Call::Sync, Fault::Before(ErrorKind::StateExpired));
            b.server.deliver("INBOX", letter(4));
            b.account().sync_now();
            b.settled().await;
            assert_eq!(
                b.inbox().await,
                ["Letter 4", "Letter 3", "Letter 2", "Letter 1"],
                "{style:?}"
            );
            assert_eq!(b.row("Letter 2").await.unwrap().id, before.id);
            if style == Style::Folders {
                b.server.renumber("INBOX");
                b.settled().await;
                assert_eq!(b.inbox().await.len(), 4);
                assert_eq!(b.row("Letter 2").await.unwrap().id, before.id, "renumbered");
                // The new numbers work.
                b.act(b.thread("Letter 2").await, Action::Archive).await;
                b.settled().await;
                assert_eq!(b.server.subjects("Archive"), ["Letter 2"]);
            }
        }
    });
}

#[test]
fn older_mail_arrives_while_life_goes_on() {
    run(async {
        for style in BOTH {
            let server = FakeServer::new(style);
            let start = 7 * 24 * 3600;
            for i in 1..=300 {
                server.deliver_at("INBOX", letter(i), now() - start + i * 60);
            }
            let mut b = Bench::idle(server).await;
            b.session.begin().await.unwrap();
            b.until("the first page", async || b.list(INBOX).await.len() >= 50)
                .await;
            b.server.deliver("INBOX", letter("now"));
            b.until("new mail is not kept waiting", async || {
                b.inbox().await.first().is_some_and(|s| s == "Letter now")
            })
            .await;
            b.act(b.thread("Letter 300").await, Action::Archive).await;
            b.settled().await;
            assert_eq!(
                b.session.store.list(INBOX, 0, 1).await.unwrap().total,
                300,
                "{style:?}"
            );
            assert_eq!(b.server.subjects("Archive"), ["Letter 300"]);
            assert_eq!(
                b.session
                    .store
                    .missing_bodies(b.id, i64::MIN, 10)
                    .await
                    .unwrap()
                    .len(),
                0,
                "all texts are here"
            );
        }
    });
}

#[test]
fn mailboxes_follow_the_server() {
    run(async {
        for style in BOTH {
            let mut b = with_letters(style, 1).await;
            b.server.create("Plans");
            b.server.deliver("Plans", letter("p"));
            b.settled().await;
            let all = View::All {
                account_id: Some(b.id),
            };
            assert!(
                b.subjects(all.clone()).await.contains(&"Letter p".into()),
                "{style:?}"
            );
            b.server.drop_mailbox("Plans");
            b.settled().await;
            assert!(
                !b.subjects(all).await.contains(&"Letter p".into()),
                "{style:?}"
            );
        }
    });
}

/// Sync can bring a mailbox before any list does. What happens in there counts all the same.
#[test]
fn nothing_is_lost_while_the_mailboxes_cannot_be_listed() {
    run(async {
        for style in BOTH {
            let server = FakeServer::new(style);
            let no_list = |s: &FakeServer| {
                (0..2).for_each(|_| s.fault(Call::List, Fault::Before(ErrorKind::Internal)))
            };
            let first = server.deliver("Junk", letter(1));
            no_list(&server);
            let mut b = Bench::idle(server).await;
            b.session.begin().await.unwrap();
            b.until("the first is here", async || {
                b.row("Letter 1").await.is_some()
            })
            .await;
            b.server.delete(first);
            b.until("the first is gone", async || {
                b.row("Letter 1").await.is_none()
            })
            .await;

            no_list(&b.server);
            b.server.create("New");
            let second = b.server.deliver("New", letter(2));
            b.until("the second is here", async || {
                b.row("Letter 2").await.is_some()
            })
            .await;
            b.server.delete(second);
            b.until("the second is gone", async || {
                b.row("Letter 2").await.is_none()
            })
            .await;
            b.settled().await;
        }
    });
}

#[test]
fn a_server_without_push_is_asked() {
    run(async {
        for style in BOTH {
            let server = FakeServer::new(style).with(|o| o.push = false);
            let mut b = Bench::new(server).await;
            b.server.deliver("INBOX", letter(1));
            b.settled().await;
            assert_eq!(b.inbox().await, ["Letter 1"]);
            let row = b.row("Letter 1").await.unwrap();
            assert_eq!(row.unread_count, 1, "{style:?}");
        }
    });
}

#[test]
fn nothing_is_asked_for_nothing() {
    run(async {
        for style in BOTH {
            // Mailboxes without push would be asked every minute.
            let server = FakeServer::new(style).with(|o| o.poll = Duration::from_secs(3600));
            server.deliver("INBOX", letter(1));
            let b = Bench::new(server).await;
            let all = [
                Call::Verify,
                Call::List,
                Call::Changed,
                Call::Sync,
                Call::Backfill,
                Call::Watch,
                Call::Fetch,
            ];
            let calls = || all.map(|c| b.server.count(c));
            b.until("it is idle", async || {
                b.account().status().state == SyncPhase::Idle
            })
            .await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            let before = calls();
            // Three minutes at the speed of this test.
            tokio::time::sleep(Duration::from_millis(900)).await;
            assert_eq!(calls(), before, "{style:?}");
        }
    });
}

#[test]
fn a_refused_password_is_not_tried_again_and_again() {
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
        let tries = || {
            b.server.count(Call::Verify) + b.server.count(Call::Sync) + b.server.count(Call::Watch)
        };
        let before = tries();
        // Too many wrong passwords, and servers lock an account.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            tries() - before <= 2,
            "{} attempts in what would be 100 s",
            tries() - before
        );
        b.server.heal();
        b.account().sync_now();
        b.until("it goes on at once", async || b.inbox().await.len() == 2)
            .await;
    });
}

#[test]
fn any_call_may_fail_in_any_way() {
    run(async {
        use ErrorKind::*;
        let calls = [
            Call::Verify,
            Call::List,
            Call::Changed,
            Call::Sync,
            Call::Backfill,
            Call::Watch,
            Call::Fetch,
            Call::Apply,
        ];
        for style in BOTH {
            for kind in [
                Network,
                RateLimited,
                StateExpired,
                Internal,
                Invalid,
                Unsupported,
            ] {
                for lost in [false, true] {
                    let mut b = with_letters(style, 60).await;
                    for c in calls {
                        let fault = if lost {
                            Fault::After(kind)
                        } else {
                            Fault::Before(kind)
                        };
                        b.server.fault(c, fault);
                    }
                    b.server.deliver("INBOX", letter("x"));
                    b.server.create("New");
                    b.act(b.thread("Letter 60").await, Action::Star).await;
                    b.account().wake();
                    b.settled().await;
                    assert_eq!(b.inbox().await.len(), 61, "{style:?} {kind:?} {lost}");
                }
            }
        }
    });
}

#[test]
fn it_can_stop_at_any_moment() {
    run(async {
        for style in BOTH {
            // With a single scope there is nothing to ask once the server has announced a change.
            let calls = [Call::Sync, Call::Apply, Call::Fetch, Call::Changed];
            for call in calls
                .into_iter()
                .filter(|c| style == Style::Folders || *c != Call::Changed)
            {
                let mut b = with_letters(style, 2).await;
                let gate = Arc::new(Notify::new());
                let count = b.server.count(call);
                b.server.fault(call, Fault::Hold(gate.clone()));
                b.server.deliver("INBOX", letter(3));
                b.act(b.thread("Letter 1").await, Action::Archive).await;
                b.account().sync_now();
                b.until("it stands still", async || b.server.count(call) > count)
                    .await;
                in_time("the end", b.restart()).await;
                b.server.heal();
                b.settled().await;
                assert_eq!(
                    b.server.subjects("Archive"),
                    ["Letter 1"],
                    "{style:?} {call:?}"
                );
                assert_eq!(b.inbox().await, ["Letter 3", "Letter 2"]);
            }
        }
    });
}

#[test]
fn one_account_does_not_wait_for_another() {
    run(async {
        let mut b = with_letters(Style::Folders, 1).await;
        let other = FakeServer::new(Style::Labels);
        other.offline(true);
        b.add_account("other@example.com", &other).await;
        b.server.deliver("INBOX", letter(2));
        b.settled().await;
        assert_eq!(b.inbox().await, ["Letter 2", "Letter 1"]);
        other.deliver("INBOX", letter("from the other"));
        other.offline(false);
        b.until("both are in one inbox", async || b.inbox().await.len() == 3)
            .await;
    });
}

#[test]
fn a_change_follows_a_message_that_was_moved_elsewhere() {
    run(async {
        for style in BOTH {
            let mut b = with_letters(style, 1).await;
            let id = b.server.messages("INBOX")[0].id;
            b.server.offline(true);
            b.until("offline", async || {
                matches!(b.account().status().state, SyncPhase::Offline)
            })
            .await;
            b.act(b.thread("Letter 1").await, Action::Star).await;
            b.server.move_to(id, "Work");
            b.server.offline(false);
            b.settled().await;
            assert!(
                b.server.messages("Work")[0].flags.contains(Flags::FLAGGED),
                "{style:?}"
            );
        }
    });
}

/// No sync looks there, and this server does not say which number a message has got.
#[test]
fn a_message_can_come_back_from_a_mailbox_that_is_not_kept_here() {
    run(async {
        let server = FakeServer::new(Style::Folders).with(|o| o.silent_moves = true);
        for i in 1..=2 {
            server.deliver_at("INBOX", letter(i), last_month(i));
        }
        let b = Bench::new(server).await;
        let work = b.stop_keeping("Work").await;
        // Somebody else puts things there, too.
        for i in 3..=5 {
            b.server.deliver("Work", letter(i));
        }
        let id = b.row("Letter 1").await.unwrap().id;
        let seen_in = |view| Target::Threads {
            ids: vec![id],
            view: Some(view),
        };
        b.act(seen_in(INBOX), Action::Move { mailbox_id: work })
            .await;
        b.until("it has left", async || {
            b.server.messages("INBOX").len() == 1
        })
        .await;
        b.act(
            seen_in(View::Mailbox { mailbox_id: work }),
            Action::MoveToInbox,
        )
        .await;
        b.until("it is back", async || b.server.messages("INBOX").len() == 2)
            .await;
        assert_eq!(b.inbox().await, ["Letter 2", "Letter 1"]);
        assert_eq!(b.server.messages("Work").len(), 3);
    });
}

#[test]
fn a_renumbered_mailbox_is_read_to_its_end_at_once() {
    run(async {
        // More than a page of the test server.
        let b = with_letters(Style::Folders, 120).await;
        let (lists, fills) = (b.server.count(Call::List), b.server.count(Call::Backfill));
        b.server.renumber("INBOX");
        b.server.deliver("INBOX", letter(121));
        b.until("older mail is read again", async || {
            b.server.count(Call::Backfill) > fills
        })
        .await;
        assert_eq!(
            b.server.count(Call::List),
            lists,
            "not only after the next list"
        );
    });
}
