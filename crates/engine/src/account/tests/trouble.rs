//! Servers with something in them that ends the connection each time, or is refused each time. Everything
//! else has to go on, the user has to hear of it, and nobody may lock the account because we sign in too often.

use super::{BOTH, last_month, letter, run, with_letters};
use crate::testing::server::{Call, FakeServer, Fault, Poison, Style};
use crate::testing::{Bench, INBOX};
use pr_types::api::{Action, AppEvent, SyncPhase, Target};
use pr_types::*;
use std::time::Duration;

/// Mailboxes of the test server with their usual rank: before and behind this one there are others.
const BAD: &str = "Archive";

/// Watches how often we sign in from now on.
pub(super) struct Counter {
    sign_ins: usize,
    since: std::time::Instant,
}

impl Counter {
    pub(super) fn start(b: &Bench) -> Self {
        Self {
            sign_ins: b.server.sign_ins(),
            since: std::time::Instant::now(),
        }
    }
    /// Many at the beginning, while it is found out what is wrong, and then about one in a minute.
    pub(super) fn check(&self, b: &Bench) {
        let times = b.server.sign_ins() - self.sign_ins;
        // The clock of the tests runs 200 times faster.
        let minutes = self.since.elapsed().as_secs_f64() * 200.0 / 60.0;
        let allowed = 16.0 + 1.5 * minutes;
        println!("signed in {times} times in {minutes:.1} minutes");
        assert!(
            (times as f64) <= allowed,
            "signed in {times} times in {minutes:.1} minutes, at most {allowed:.0} are fine"
        );
    }
}

/// So many minutes of the engine's time.
pub(super) async fn minutes(n: u64) {
    tokio::time::sleep(Duration::from_secs(n * 60) / 200).await;
}

#[test]
fn a_change_that_cannot_be_sent_does_not_stop_new_mail() {
    run(async {
        for style in BOTH {
            for kind in [
                ErrorKind::Network,
                ErrorKind::Timeout,
                ErrorKind::RateLimited,
                ErrorKind::Storage,
            ] {
                let mut b = with_letters(style, 1).await;
                b.server
                    .poison(Poison::Change(b.server.message_id("Letter 1")), kind);
                let tries = b.server.count(Call::Apply);
                b.act(b.thread("Letter 1").await, Action::Star).await;
                b.until("it was tried", async || {
                    b.server.count(Call::Apply) > tries + 1
                })
                .await;
                b.server.deliver("INBOX", letter(2));
                b.until("new mail arrives all the same", async || {
                    b.inbox().await.len() == 2
                })
                .await;
                b.restart().await;
                b.server.deliver("INBOX", letter(3));
                b.until("also after a restart", async || b.inbox().await.len() == 3)
                    .await;
            }
        }
    });
}

#[test]
fn a_change_that_ends_the_connection_each_time_is_taken_back_and_the_others_go_out() {
    run(async {
        for style in BOTH {
            let mut b = with_letters(style, 3).await;
            b.server.poison(
                Poison::Change(b.server.message_id("Letter 1")),
                ErrorKind::Network,
            );
            let signed_in = Counter::start(&b);
            b.act(b.thread("Letter 1").await, Action::Star).await;
            b.act(b.thread("Letter 2").await, Action::Archive).await;
            assert!(b.row("Letter 1").await.unwrap().starred, "it shows at once");
            let error = b
                .event("the user hears of it", |e| match e {
                    AppEvent::ActionFailed {
                        action: Action::Star,
                        thread_ids,
                        error,
                        ..
                    } => {
                        assert_eq!(thread_ids.len(), 1);
                        Some(error.clone())
                    }
                    _ => None,
                })
                .await;
            assert!(!error.message.is_empty());
            assert!(
                !b.row("Letter 1").await.unwrap().starred,
                "{style:?}: the truth shows again"
            );
            b.settled().await;
            assert_eq!(b.server.subjects("Archive"), ["Letter 2"], "{style:?}");
            signed_in.check(&b);
        }
    });
}

#[test]
fn a_connection_that_is_lost_now_and_then_costs_no_change() {
    run(async {
        for style in BOTH {
            let mut b = with_letters(style, 2).await;
            // Lost each time, but there is always something in between that works.
            for n in 0..8 {
                b.server
                    .fault(Call::Apply, Fault::Before(ErrorKind::Network));
                let action = if n % 2 == 0 {
                    Action::Star
                } else {
                    Action::Unstar
                };
                b.act(b.thread("Letter 1").await, action).await;
                b.settled().await;
            }
            b.server
                .fault(Call::Apply, Fault::After(ErrorKind::Network));
            b.act(b.thread("Letter 2").await, Action::Archive).await;
            b.settled().await;
            assert_eq!(b.server.subjects("Archive"), ["Letter 2"], "{style:?}");
        }
    });
}

#[test]
fn a_mailbox_that_ends_the_connection_each_time_stops_nothing_else() {
    run(async {
        use ErrorKind::*;
        let ways: [fn(String) -> Poison; 2] = [Poison::Mailbox, Poison::Status];
        for (way, kind) in [
            (0, Network),
            (1, Network),
            (0, Timeout),
            (0, RateLimited),
            (0, Internal),
        ] {
            let mut b = with_letters(Style::Folders, 2).await;
            b.server.poison(ways[way](BAD.into()), kind);
            b.unreadable = vec![BAD.into()];
            let signed_in = Counter::start(&b);
            b.server.deliver(BAD, letter("out of reach"));
            for place in ["INBOX", "Work", "Trash", "Sent"] {
                b.server.deliver(place, letter(format!("in {place}")));
            }
            b.account().sync_now();
            b.settled().await;
            println!(
                "{kind:?}: everything else is here after {:?}",
                signed_in.since.elapsed()
            );
            for n in 0..5 {
                minutes(10).await;
                b.server.deliver("INBOX", letter(format!("later {n}")));
                b.server
                    .deliver("Work", letter(format!("later {n} at work")));
                b.act(
                    b.thread(&format!("Letter {}", 1 + n % 2)).await,
                    Action::Star,
                )
                .await;
                b.settled().await;
            }
            signed_in.check(&b);
            b.server.heal();
            b.unreadable.clear();
            b.account().sync_now();
            b.settled().await;
        }
    });
}

#[test]
fn a_refusal_that_looks_like_a_wrong_password_concerns_one_mailbox() {
    run(async {
        let mut b = with_letters(Style::Folders, 1).await;
        b.server
            .poison(Poison::Mailbox(BAD.into()), ErrorKind::Auth);
        b.unreadable = vec![BAD.into()];
        b.server.deliver(BAD, letter("out of reach"));
        b.account().sync_now();
        // First it has to be taken for what it says. When the password turns out to be right, the
        // others go on.
        b.until("the user is asked", async || {
            b.account()
                .status()
                .error
                .is_some_and(|e| e.kind == ErrorKind::Auth)
        })
        .await;
        b.server.deliver("INBOX", letter(2));
        b.settled().await;
        let signed_in = Counter::start(&b);
        for n in 3..6 {
            minutes(10).await;
            b.server.deliver("INBOX", letter(n));
            b.settled().await;
        }
        signed_in.check(&b);
    });
}

/// The two together once kept mail away for two hours: each lost connection was counted as a wrong password.
#[test]
fn a_refusal_after_a_long_time_offline_is_the_first_one() {
    run(async {
        let mut b = with_letters(Style::Folders, 1).await;
        b.server.offline(true);
        b.account().sync_now();
        let failures = b.server.count(Call::Verify) + 8;
        b.until("it has tried often", async || {
            b.server.count(Call::Verify) >= failures
        })
        .await;
        b.server.fault(Call::Verify, Fault::Before(ErrorKind::Auth));
        b.server.offline(false);
        b.server.deliver("INBOX", letter(2));
        b.until("the user is asked", async || {
            b.account()
                .status()
                .error
                .is_some_and(|e| e.kind == ErrorKind::Auth)
        })
        .await;
        let refused = std::time::Instant::now();
        b.settled().await;
        // An hour is 18 s here.
        assert!(
            refused.elapsed() < std::time::Duration::from_secs(6),
            "{:?}",
            refused.elapsed()
        );
    });
}

#[test]
fn an_inbox_that_cannot_be_read_is_reported_and_the_rest_goes_on() {
    run(async {
        let mut b = with_letters(Style::Folders, 1).await;
        b.server
            .poison(Poison::Mailbox("INBOX".into()), ErrorKind::Network);
        let signed_in = Counter::start(&b);
        b.server.deliver("INBOX", letter(2));
        b.until("the user is told", async || {
            b.account().status().error.is_some()
        })
        .await;
        assert_eq!(b.account().status().state, SyncPhase::Offline);
        b.server.deliver("Work", letter("at work"));
        b.until("other mailboxes are read", async || {
            b.row("Letter at work").await.is_some()
        })
        .await;
        b.act(b.thread("Letter 1").await, Action::Star).await;
        b.until("changes go out", async || {
            b.server
                .messages("INBOX")
                .iter()
                .any(|m| m.flags.contains(Flags::FLAGGED))
        })
        .await;
        minutes(30).await;
        signed_in.check(&b);
        b.server.heal();
        b.account().sync_now();
        b.settled().await;
        assert_eq!(b.account().status().error, None);
    });
}

#[test]
fn older_mail_that_cannot_be_read_does_not_stop_new_mail_in_the_same_mailbox() {
    run(async {
        for kind in [ErrorKind::Network, ErrorKind::Internal] {
            let server = FakeServer::new(Style::Folders);
            for i in 1..=70 {
                server.deliver_at("INBOX", letter(i), last_month(i));
            }
            server.poison(Poison::Older("INBOX".into()), kind);
            let mut b = Bench::idle(server).await;
            b.session.begin().await.unwrap();
            b.until("the first page is here", async || {
                b.list(INBOX).await.len() == 50
            })
            .await;
            let tried = b.server.count(Call::Backfill);
            b.until("older mail was tried", async || {
                b.server.count(Call::Backfill) > tried
            })
            .await;
            let signed_in = Counter::start(&b);
            for i in 1..=5 {
                b.server.deliver("INBOX", letter(format!("new {i}")));
                b.until("new mail is here", async || {
                    b.inbox().await.first() == Some(&format!("Letter new {i}"))
                })
                .await;
                minutes(10).await;
            }
            assert_eq!(
                b.account().status().error,
                None,
                "{kind:?}: the inbox is up to date"
            );
            signed_in.check(&b);
            b.server.heal();
            b.account().sync_now();
            b.settled().await;
        }
    });
}

#[test]
fn a_text_that_ends_the_connection_each_time_is_left_out() {
    run(async {
        for style in BOTH {
            let server = FakeServer::new(style);
            for i in 1..=40 {
                server.deliver_at("INBOX", letter(i), last_month(i));
            }
            for i in [3, 17, 18] {
                server.poison(
                    Poison::Text(server.message_id(&format!("Letter {i}"))),
                    ErrorKind::Network,
                );
            }
            let signed_in = Counter::start(&Bench::idle(server.clone()).await);
            let b = Bench::idle(server).await;
            b.session.begin().await.unwrap();
            let missing = async || {
                b.session
                    .store
                    .missing_bodies(b.id, i64::MIN, 100)
                    .await
                    .unwrap()
                    .len()
            };
            b.until("all others are here", async || {
                b.inbox().await.len() == 40 && missing().await == 3
            })
            .await;
            println!(
                "{style:?}: all others are here after {:?}",
                signed_in.since.elapsed()
            );
            // What is new is not kept waiting by them.
            minutes(10).await;
            b.server.deliver("INBOX", letter("new"));
            b.until("a new one is here", async || {
                b.inbox().await.len() == 41 && missing().await == 3
            })
            .await;
            minutes(30).await;
            signed_in.check(&b);
        }
    });
}

#[test]
fn a_list_that_ends_the_connection_each_time_stops_nothing_else() {
    run(async {
        for call in [Call::List, Call::Changed] {
            let mut b = with_letters(Style::Folders, 1).await;
            (0..100_000).for_each(|_| b.server.fault(call, Fault::Before(ErrorKind::Network)));
            let signed_in = Counter::start(&b);
            b.account().sync_now();
            for n in 0..5 {
                b.server.deliver("INBOX", letter(format!("new {n}")));
                b.server.deliver("Work", letter(format!("work {n}")));
                b.settled().await;
                minutes(10).await;
            }
            println!("{call:?}");
            signed_in.check(&b);
        }
    });
}

#[test]
fn without_a_list_of_mailboxes_a_new_account_says_so() {
    run(async {
        let server = FakeServer::new(Style::Folders);
        server.deliver("INBOX", letter(1));
        (0..100_000).for_each(|_| server.fault(Call::List, Fault::Before(ErrorKind::Network)));
        let mut b = Bench::idle(server).await;
        b.session.begin().await.unwrap();
        b.until("the user is told", async || {
            b.account().status().error.is_some()
        })
        .await;
        b.server.heal();
        b.account().sync_now();
        b.settled().await;
        assert_eq!(b.inbox().await, ["Letter 1"]);
    });
}

/// The folder has another name by now. Only the list can tell.
#[test]
fn what_the_user_did_follows_a_mailbox_that_was_renamed_elsewhere() {
    run(async {
        let mut b = with_letters(Style::Folders, 2).await;
        b.server.deliver("Work", letter("at work"));
        b.settled().await;
        let work = b.session.store.stored_mailboxes(b.id).await.unwrap();
        let work = work
            .iter()
            .find(|m| m.remote.remote_id == "Work")
            .unwrap()
            .id;
        b.server.offline(true);
        b.until("offline", async || {
            b.account().status().state == SyncPhase::Offline
        })
        .await;
        b.act(
            b.thread("Letter 1").await,
            Action::Move { mailbox_id: work },
        )
        .await;
        let row = b.row("Letter at work").await.unwrap().id;
        b.act(
            Target::Threads {
                ids: vec![row],
                view: None,
            },
            Action::Star,
        )
        .await;
        b.server.rename_mailbox("Work", "Office");
        b.server.offline(false);
        b.settled().await;
        let there = b.server.messages("Office");
        let has = |subject: &str, flag| {
            there
                .iter()
                .any(|m| m.subject == subject && m.flags.contains(flag))
        };
        assert!(
            has("Letter 1", Flags::empty()) && has("Letter at work", Flags::FLAGGED),
            "{there:?}"
        );
        assert_eq!(
            b.session
                .store
                .stored_mailboxes(b.id)
                .await
                .unwrap()
                .iter()
                .filter(|m| m.id == work)
                .count(),
            1
        );
    });
}

#[test]
fn a_mailbox_that_is_not_found_is_looked_up_before_a_move_is_refused() {
    run(async {
        for style in BOTH {
            let b = with_letters(style, 1).await;
            let lists = b.server.count(Call::List);
            // At the fifth the store gives it up.
            (0..4).for_each(|_| {
                b.server
                    .fault(Call::Apply, Fault::Before(ErrorKind::NotFound))
            });
            let tries = b.server.count(Call::Apply);
            b.act(b.thread("Letter 1").await, Action::Archive).await;
            b.until("it was tried", async || b.server.count(Call::Apply) > tries)
                .await;
            b.until("the list was asked for", async || {
                b.server.count(Call::List) > lists
            })
            .await;
            assert!(
                b.server.count(Call::Apply) <= tries + 2,
                "{style:?}: not again and again before that"
            );
            b.until("it went through", async || {
                b.server.subjects("Archive") == ["Letter 1"]
            })
            .await;
        }
    });
}

#[test]
fn other_clicks_do_not_use_up_the_attempts_of_a_change() {
    run(async {
        let mut b = with_letters(Style::Folders, 9).await;
        // The server is confused for a while.
        (0..3).for_each(|_| {
            b.server
                .fault(Call::Apply, Fault::Before(ErrorKind::Internal))
        });
        for n in 1..=9 {
            b.act(b.thread(&format!("Letter {n}")).await, Action::Star)
                .await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        b.settled().await;
        assert!(
            b.server
                .messages("INBOX")
                .iter()
                .all(|m| m.flags.contains(Flags::FLAGGED))
        );
    });
}

/// The mail in a mailbox that is to be deleted goes to the trash first, for example. Nobody would know what
/// a message about that means.
#[test]
fn what_nobody_has_clicked_on_is_taken_back_without_a_message() {
    run(async {
        let mut b = with_letters(Style::Folders, 1).await;
        b.server.move_to(b.server.messages("INBOX")[0].id, "Work");
        b.settled().await;
        let all = b.session.store.stored_mailboxes(b.id).await.unwrap();
        let work = all
            .iter()
            .find(|m| m.remote.remote_id == "Work")
            .unwrap()
            .id;
        b.server
            .fault(Call::Apply, Fault::Before(ErrorKind::Permission));
        let tries = b.server.count(Call::Apply);
        b.session
            .tell(b.session.store.vacate_mailbox(work).await.unwrap().1);
        b.account().operations_queued();
        b.until("it was refused", async || {
            b.server.count(Call::Apply) > tries
                && b.session.store.queued_operations(None).await.unwrap() == 0
        })
        .await;
        while let Ok(Some(e)) =
            tokio::time::timeout(Duration::from_millis(100), b.events.next()).await
        {
            assert!(!matches!(e, AppEvent::ActionFailed { .. }), "{e:?}");
        }
        b.settled().await;
        assert_eq!(b.server.subjects("Work"), ["Letter 1"]);
    });
}

/// A new password ends all connections at most providers. The mailboxes are asked again only much later, and
/// until then the user would read that everything is up to date.
#[test]
fn a_new_password_is_noticed_when_the_listener_is_cut_off() {
    run(async {
        for style in BOTH {
            let b = with_letters(style, 1).await;
            b.until("it listens", async || {
                b.account().is_listening() && b.account().status().state == SyncPhase::Idle
            })
            .await;
            let questions = || [Call::Changed, Call::Sync, Call::List].map(|c| b.server.count(c));
            let before = questions();
            let since = Counter::start(&b);
            for _ in 0..1000 {
                for c in [
                    Call::Verify,
                    Call::Changed,
                    Call::Sync,
                    Call::List,
                    Call::Watch,
                ] {
                    b.server.fault(c, Fault::Before(ErrorKind::Auth));
                }
            }
            b.server.offline(true);
            b.until("the listener is cut off", async || {
                !b.account().is_listening()
            })
            .await;
            b.server.offline(false);
            b.until("the user is asked", async || {
                b.account()
                    .status()
                    .error
                    .is_some_and(|e| e.kind == ErrorKind::Auth)
            })
            .await;
            assert_eq!(questions(), before, "it was found out by chance");
            since.check(&b);
        }
    });
}

/// Some servers want only one connection of each user, and end the second one.
#[test]
fn a_server_that_ends_only_the_listener_costs_a_question_each_time() {
    run(async {
        let mut b = with_letters(Style::Folders, 1).await;
        let since = Counter::start(&b);
        let [watches, checks] = [Call::Watch, Call::Verify].map(|c| b.server.count(c));
        (0..50).for_each(|_| {
            b.server
                .fault(Call::Watch, Fault::Before(ErrorKind::Network))
        });
        b.server.offline(true);
        b.until("the listener is cut off", async || {
            !b.account().is_listening()
        })
        .await;
        b.server.offline(false);
        b.until("it has tried often", async || {
            b.server.count(Call::Watch) >= watches + 6
        })
        .await;
        assert!(b.account().is_online());
        let [watches, checks] = [
            b.server.count(Call::Watch) - watches,
            b.server.count(Call::Verify) - checks,
        ];
        assert!(
            checks <= watches + 6,
            "asked {checks} times for {watches} listeners: {}",
            b.server.journal()
        );
        since.check(&b);
        b.server.deliver("INBOX", letter(2));
        b.until("new mail arrives all the same", async || {
            b.inbox().await.len() == 2
        })
        .await;
        b.settled().await;
    });
}
