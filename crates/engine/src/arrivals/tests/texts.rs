//! Filters that ask for words in the text of a message, which has to be fetched first.

use super::super::step::PATIENCE;
use super::*;
use crate::testing::server::{Call, Fault};
use pr_types::Flags;
use pr_types::api::{Rule, RuleAction};
use tokio::sync::Notify;

/// The filter for "marmalade" moves to Work, and the one after it is for everybody.
async fn with_marmalade(style: Style) -> Bench {
    let b = Bench::new(FakeServer::new(style)).await;
    let work = mailbox(&b, b.id, "Work").await;
    save(&b, "marmalade", &[RuleAction::Move { mailbox_id: work }]).await;
    save(
        &b,
        "in:anywhere",
        &[
            RuleAction::Star,
            RuleAction::Forward {
                to: "bob@example.org".into(),
            },
        ],
    )
    .await;
    b
}

fn starred(server: &FakeServer, mailbox: &str) -> Vec<String> {
    server
        .messages(mailbox)
        .into_iter()
        .filter(|m| m.flags.contains(Flags::FLAGGED))
        .map(|m| m.subject)
        .collect()
}

#[test]
fn a_filter_gets_the_text_it_asks_for() {
    run(async {
        for style in BOTH {
            let mut b = with_marmalade(style).await;
            let mut ears = Ears::new(&b);
            let account = b.account();
            overnight(&b, &account, &b.server, || {
                b.server
                    .deliver("INBOX", mail(ANN, "Breakfast", "There is marmalade"));
                b.server
                    .deliver("INBOX", mail(ANN, "Lunch", "There is soup"));
            })
            .await;
            rest(&mut b).await;
            assert_eq!(
                (starred(&b.server, "Work"), starred(&b.server, "INBOX")),
                (vec!["Breakfast".into()], vec!["Lunch".into()])
            );
            assert_eq!(ears.subjects().await, ["Lunch"], "{style:?}");
        }
    });
}

#[test]
fn a_message_waits_for_its_text_while_the_others_go_on() {
    run(async {
        for style in BOTH {
            for trouble in [
                ErrorKind::Network,
                ErrorKind::Timeout,
                ErrorKind::RateLimited,
            ] {
                let mut b = with_marmalade(style).await;
                let mut ears = Ears::new(&b);
                for _ in 0..3 {
                    b.server.fault(Call::Fetch, Fault::Before(trouble));
                }
                let account = b.account();
                overnight(&b, &account, &b.server, || {
                    b.server
                        .deliver("INBOX", mail(ANN, "Breakfast", "There is marmalade"));
                    b.server
                        .deliver("INBOX", mail(ANN, "Marmalade", "In the subject"));
                    b.server
                        .deliver("INBOX", mail(ANN, "Lunch", "There is soup"));
                })
                .await;
                // This one can be judged at once.
                b.until("one is moved", || async {
                    b.server.subjects("Work") == ["Marmalade"]
                })
                .await;
                rest(&mut b).await;
                let mut work = starred(&b.server, "Work");
                work.sort();
                assert_eq!(work, ["Breakfast", "Marmalade"], "{style:?}, {trouble:?}");
                assert_eq!(
                    starred(&b.server, "INBOX"),
                    ["Lunch"],
                    "{style:?}, {trouble:?}"
                );
                assert_eq!(ears.subjects().await, ["Lunch"], "{style:?}, {trouble:?}");
                b.until("all are forwarded", || async {
                    posted(&b).await.len() == 3
                })
                .await;
            }
        }
    });
}

#[test]
fn a_server_with_one_connection_is_waited_for_once() {
    run(async {
        let mut b = with_marmalade(Style::Folders).await;
        let desk = b.session.arrivals.desk(b.id);
        for n in 1..=3 {
            let is_free = Arc::new(Notify::new());
            b.server.fault(Call::Fetch, Fault::Hold(is_free.clone()));
            b.server.deliver(
                "INBOX",
                mail(ANN, &format!("Breakfast {n}"), "There is marmalade"),
            );
            b.until("it waits for its text", || async {
                !desk.lock().waiting.is_empty()
            })
            .await;
            // The connection is free when the sync is over.
            drop(b.account().turn().await);
            is_free.notify_one();
            b.until("the filter has decided", || async {
                starred(&b.server, "Work").len() == n
            })
            .await;
        }
        assert_eq!(b.session.arrivals.trouble.count(At::Asked), 1);
        rest(&mut b).await;
    });
}

#[test]
fn it_still_waits_after_a_restart() {
    run(async {
        for style in BOTH {
            let mut b = with_marmalade(style).await;
            for _ in 0..200 {
                b.server
                    .fault(Call::Fetch, Fault::Before(ErrorKind::Timeout));
            }
            b.server
                .deliver("INBOX", mail(ANN, "Breakfast", "There is marmalade"));
            b.until("it is here", || async { b.inbox().await == ["Breakfast"] })
                .await;
            b.until("it waits", || async {
                !b.session.arrivals.desk(b.id).lock().waiting.is_empty()
            })
            .await;
            assert_eq!(starred(&b.server, "INBOX"), [""; 0]);
            b.server.heal();
            b.restart().await;
            rest(&mut b).await;
            assert_eq!(starred(&b.server, "Work"), ["Breakfast"], "{style:?}");
            b.until("it is forwarded", || async { posted(&b).await.len() == 1 })
                .await;
        }
    });
}

#[test]
fn a_text_that_never_comes_does_not_stop_the_other_filters() {
    run(async {
        for style in BOTH {
            // The server lists the message, but refuses to hand it out.
            let mut b = with_marmalade(style).await;
            let mut ears = Ears::new(&b);
            for _ in 0..20 {
                b.server
                    .fault(Call::Fetch, Fault::Before(ErrorKind::Protocol));
            }
            b.server
                .deliver("INBOX", mail(ANN, "Breakfast", "There is marmalade"));
            b.until("the other filter was asked", || async {
                starred(&b.server, "INBOX") == ["Breakfast"]
            })
            .await;
            b.server.heal();
            rest(&mut b).await;
            assert_eq!(b.server.subjects("Work"), [""; 0], "{style:?}");
            assert_eq!(ears.subjects().await, ["Breakfast"], "{style:?}");
        }
    });
}

#[test]
fn a_message_that_waits_does_not_hold_up_what_the_user_is_told() {
    run(async {
        let b = with_marmalade(Style::Folders).await;
        for _ in 0..5000 {
            b.server
                .fault(Call::Fetch, Fault::Before(ErrorKind::RateLimited));
        }
        let desk = b.session.arrivals.desk(b.id);
        for n in 1..=3 {
            b.server
                .deliver("INBOX", mail(ANN, &format!("Letter {n}"), "There is soup"));
            b.until("it waits", || async { desk.lock().waiting.len() == n })
                .await;
        }
        // Somebody works on them, but there is nothing that could be decided now.
        b.until("the rest is through", || async { !desk.lock().backlog })
            .await;
        assert!(desk.lock().busy);
    });
}

#[test]
fn nobody_waits_longer_than_half_a_day() {
    run(async {
        let mut b = with_marmalade(Style::Folders).await;
        for _ in 0..5000 {
            b.server
                .fault(Call::Fetch, Fault::Before(ErrorKind::RateLimited));
        }
        b.server
            .deliver("INBOX", mail(ANN, "Breakfast", "There is marmalade"));
        b.until("it waits", || async {
            !b.session.arrivals.desk(b.id).lock().waiting.is_empty()
        })
        .await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(starred(&b.server, "INBOX"), [""; 0]);
        b.session.pass_time(PATIENCE + 60);
        b.until("it was judged without its text", || async {
            starred(&b.server, "INBOX") == ["Breakfast"]
        })
        .await;
        b.server.heal();
        rest(&mut b).await;
        assert!(b.session.arrivals.desk(b.id).lock().without_text.is_empty());
    });
}

#[test]
fn many_texts_are_fetched_together_and_each_of_them_once() {
    run(async {
        for style in BOTH {
            let mut b = with_marmalade(style).await;
            let account = b.account();
            overnight(&b, &account, &b.server, || {
                for n in 0..230 {
                    let text = if n % 10 == 0 {
                        "There is marmalade"
                    } else {
                        "There is soup"
                    };
                    b.server
                        .deliver("INBOX", mail(ANN, &format!("Meal {n}"), text));
                }
            })
            .await;
            rest(&mut b).await;
            assert_eq!(
                (
                    starred(&b.server, "Work").len(),
                    starred(&b.server, "INBOX").len()
                ),
                (23, 207),
                "{style:?}"
            );
            // Five portions, and what the account itself fetched in the background.
            println!(
                "{style:?}: {} requests for 230 texts",
                b.server.count(Call::Fetch)
            );
            assert!(
                b.server.count(Call::Fetch) <= 20,
                "{style:?}: {}",
                b.server.count(Call::Fetch)
            );
        }
    });
}

#[test]
fn a_filter_that_says_stop_makes_the_text_superfluous() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        let stop = Rule {
            stop: true,
            ..crate::rules::tests::rule(0, "from:ann", &[RuleAction::Star])
        };
        crate::rules::save(&b.session, stop).await.unwrap();
        save(&b, "marmalade", &[RuleAction::Trash]).await;
        for _ in 0..200 {
            b.server
                .fault(Call::Fetch, Fault::Before(ErrorKind::Timeout));
        }
        b.server
            .deliver("INBOX", mail(ANN, "Breakfast", "There is marmalade"));
        b.until("it is dealt with", || async {
            starred(&b.server, "INBOX") == ["Breakfast"]
        })
        .await;
        assert!(b.session.arrivals.desk(b.id).lock().waiting.is_empty());
        b.server.heal();
        rest(&mut b).await;
    });
}
