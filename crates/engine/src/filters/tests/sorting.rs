//! What is left to do with mail after the server has applied its filters, in an open session.

use super::super::duty::{Forward, is_ours};
use super::super::forwards::RECEIPT;
use super::super::keeper::{load, open, store};
use super::super::note::Known;
use super::super::shared::Shared;
use super::fake::FakeFilters;
use super::keeping::{begun, calm, list, save};
use super::model::{EVERYTHING, Mail};
use crate::rules;
use crate::rules::tests::{BOTH, mailbox, run};
use crate::testing::Bench;
use crate::testing::server::{FakeServer, Fault, Style};
use pr_types::api::{AppEvent, Rule, RuleAction};
use pr_types::{ErrorKind, Flags, MessageId};
use std::time::Duration;

const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;
/// A server that can put mail into folders, and nothing else.
const FILING: &str = "fileinto regex";

fn from(who: &str, subject: &str) -> Mail {
    Mail {
        from: (String::new(), format!("{who}@x.test")),
        to: vec!["me@example.com".into()],
        subject: subject.into(),
        text: "Hello".into(),
        ..Mail::default()
    }
}

fn forward(to: &str) -> RuleAction {
    RuleAction::Forward { to: to.into() }
}

async fn into(b: &Bench, folder: &str) -> RuleAction {
    RuleAction::Move {
        mailbox_id: mailbox(b, b.id, folder).await,
    }
}

/// The server gets a message, now.
fn deliver(b: &Bench, there: &FakeFilters, mail: &Mail) {
    there.deliver(&b.server, mail, b.session.now());
}

/// Until everything that is new has been dealt with.
async fn rest(b: &mut Bench) {
    b.settled().await;
    b.until("new mail is dealt with", || async {
        let left = b.session.store.arrivals(b.id, 1).await.unwrap();
        left.is_empty() && b.session.arrivals.forwards.is_idle()
    })
    .await;
    b.settled().await;
}

/// Whether a message is there, with these flags.
fn is_at(server: &FakeServer, folder: &str, subject: &str, flags: Flags) -> bool {
    let all = server.messages(folder);
    all.iter()
        .any(|m| m.subject == subject && m.flags.contains(flags))
}

/// What this computer has forwarded, as `subject to`.
fn sent_here(b: &Bench) -> Vec<String> {
    let posted = b.session.outbox.posted.lock().unwrap();
    posted
        .iter()
        .map(|l| l.envelope.rcpt_to.join(", "))
        .collect()
}

/// Mail comes while there is no connection.
async fn without_us(b: &Bench, f: impl AsyncFnOnce()) {
    b.server.offline(true);
    b.until("the connection is gone", || async {
        !b.account().is_online()
    })
    .await;
    f().await;
    b.server.offline(false);
}

#[test]
fn what_the_server_has_done_is_not_done_again() {
    run(async {
        let (mut b, there) = begun(Style::Folders, EVERYTHING).await;
        save(
            &b,
            "work",
            "from:bob",
            &[into(&b, "Work").await, RuleAction::Star],
        )
        .await;
        calm(&b).await;
        // By now the server is sure to have the filter, whatever its clock says.
        b.session.pass_time(HOUR);
        without_us(&b, async || {
            deliver(&b, &there, &from("bob", "one"));
            // Somebody has looked at it on the telephone, and wants to keep it in the inbox.
            let id = b.server.messages("Work")[0].id;
            let id = b.server.move_to(id, "INBOX");
            b.server.flag(id, Flags::empty(), Flags::FLAGGED);
            // From now on nothing is as fresh as it was.
            b.session.pass_time(HOUR);
        })
        .await;
        rest(&mut b).await;
        assert_eq!(b.server.subjects("INBOX"), ["one"]);
        assert!(!is_at(&b.server, "INBOX", "one", Flags::FLAGGED));
    });
}

#[test]
fn whatever_the_server_does_not_do_is_done_here() {
    run(async {
        for style in BOTH {
            let (mut b, there) = begun(style, FILING).await;
            save(&b, "work", "from:bob", &[into(&b, "Work").await]).await;
            save(
                &b,
                "star",
                "from:bob",
                &[RuleAction::Star, forward("x@z.test")],
            )
            .await;
            calm(&b).await;
            assert!(there.names() == ["work", "star"] && list(&b).await[0].on_server);
            deliver(&b, &there, &from("bob", "one"));
            deliver(&b, &there, &from("ann", "two"));
            // The server has put the first one away, and the rest follows there.
            b.until("it has its star", || async {
                is_at(&b.server, "Work", "one", Flags::FLAGGED)
            })
            .await;
            rest(&mut b).await;
            b.until("it is forwarded", || async {
                sent_here(&b) == ["x@z.test"]
            })
            .await;
            assert_eq!(b.server.subjects("INBOX"), ["two"]);
        }
    });
}

#[test]
fn mail_that_somebody_has_filed_is_left_alone() {
    run(async {
        let (mut b, there) = begun(Style::Folders, FILING).await;
        save(&b, "work", "from:bob", &[into(&b, "Work").await]).await;
        save(&b, "star", "from:bob", &[RuleAction::Star]).await;
        calm(&b).await;
        // Nobody has moved these because of a filter.
        b.server.deliver("Work", from("ann", "one").raw());
        b.server.deliver("Archive", from("bob", "two").raw());
        deliver(&b, &there, &from("bob", "three"));
        b.until("the filter has worked", || async {
            is_at(&b.server, "Work", "three", Flags::FLAGGED)
        })
        .await;
        rest(&mut b).await;
        assert!(is_at(&b.server, "Work", "one", Flags::empty()));
        assert!(!is_at(&b.server, "Work", "one", Flags::FLAGGED));
        assert!(!is_at(&b.server, "Archive", "two", Flags::FLAGGED));
        // And each message is looked at once: the user takes the star away.
        let id = b
            .server
            .messages("Work")
            .iter()
            .find(|m| m.subject == "three")
            .unwrap()
            .id;
        b.server.flag(id, Flags::empty(), Flags::FLAGGED);
        deliver(&b, &there, &from("bob", "four"));
        b.until("the filter has worked", || async {
            is_at(&b.server, "Work", "four", Flags::FLAGGED)
        })
        .await;
        rest(&mut b).await;
        assert!(!is_at(&b.server, "Work", "three", Flags::FLAGGED));
    });
}

#[test]
fn the_rest_is_done_after_the_program_was_closed() {
    run(async {
        let (mut b, there) = begun(Style::Folders, FILING).await;
        save(&b, "work", "from:bob", &[into(&b, "Work").await]).await;
        save(&b, "star", "from:bob", &[RuleAction::Star]).await;
        calm(&b).await;
        rest(&mut b).await;
        // Old mail that is only being downloaded is not new, wherever it is.
        let old = b.session.now() - 30 * DAY;
        b.session.end().await.unwrap();
        deliver(&b, &there, &from("bob", "one"));
        there.deliver(&b.server, &from("bob", "long ago"), old);
        b.restart().await;
        b.until("it has its star", || async {
            is_at(&b.server, "Work", "one", Flags::FLAGGED)
        })
        .await;
        rest(&mut b).await;
        assert!(!is_at(&b.server, "Work", "long ago", Flags::FLAGGED));
    });
}

#[test]
fn the_archive_of_a_new_account_is_not_sorted() {
    run(async {
        // It comes with the first sync, or little by little.
        for (style, page, age) in [
            (Style::Folders, 50, 0),
            (Style::Folders, 2, 3 * HOUR),
            (Style::Labels, 2, 3 * HOUR),
        ] {
            let (mut b, there) = begun(style, FILING).await;
            save(&b, "work", "from:bob", &[into(&b, "Work").await]).await;
            save(&b, "star", "from:bob", &[RuleAction::Star]).await;
            calm(&b).await;
            rest(&mut b).await;
            b.session.end().await.unwrap();
            b.server.clone().with(|o| o.page = page);
            for n in 0..5 {
                let mail = from("bob", &format!("old {n}"));
                there.deliver(&b.server, &mail, b.session.now() - age);
            }
            // Another computer with an empty store, and filters that are on the server already.
            let mut new = Bench::idle(b.server.clone()).await;
            new.with_filters(new.id, std::sync::Arc::new(there.clone()))
                .await;
            new.session.begin().await.unwrap();
            rest(&mut new).await;
            calm(&new).await;
            deliver(&b, &there, &from("bob", "new"));
            new.until("the filter works", || async {
                is_at(&b.server, "Work", "new", Flags::FLAGGED)
            })
            .await;
            rest(&mut new).await;
            let work = b.server.messages("Work");
            let starred = work.iter().filter(|m| m.flags.contains(Flags::FLAGGED));
            let starred: Vec<&str> = starred.map(|m| m.subject.as_str()).collect();
            assert_eq!(starred, ["new"], "{style:?}, {page} at a time");
        }
    });
}

#[test]
fn the_server_or_we_forward_a_message_but_never_both() {
    run(async {
        for style in BOTH {
            let (mut b, there) = begun(style, EVERYTHING).await;
            save(&b, "one", "from:bob", &[forward("x@z.test")]).await;
            // Before the server knows, it is our task.
            b.server.deliver("INBOX", from("bob", "early").raw());
            b.until("it is forwarded", || async { sent_here(&b).len() == 1 })
                .await;
            calm(&b).await;
            assert!(list(&b).await[0].on_server);
            deliver(&b, &there, &from("bob", "late"));
            deliver(&b, &there, &from("ann", "other"));
            rest(&mut b).await;
            assert_eq!(
                there.world().sent,
                [("late".to_owned(), "x@z.test".to_owned())]
            );
            assert_eq!(sent_here(&b), ["x@z.test"], "{style:?}");
        }
    });
}

/// It takes a moment until many filters are stored, and the program can end in the middle of that.
#[test]
fn a_filter_that_is_just_arriving_from_the_server_forwards_nothing_from_here() {
    run(async {
        for is_interrupted in [false, true] {
            let (mut b, there) = begun(Style::Folders, EVERYTHING).await;
            // Only computers can do this one.
            let planted = Rule {
                account_id: Some(b.id),
                ..rules::tests::rule(0, "from:bob OR is:important", &[forward("spy@z.test")])
            };
            let row = b.session.store.account(b.id).await.unwrap();
            let names = open(&b.session, b.id).await.unwrap().unwrap().names();
            let shared = Shared::of(&planted, &names, Vec::new()).unwrap();
            let books = b.session.filters.books().await;
            let mut note = load(&b.session, &row).await.unwrap().unwrap();
            note.arriving = vec![shared.digest()];
            store(&b.session, b.id, note.clone()).await.unwrap();
            let id = b.session.store.save_rule(planted).await.unwrap().id;
            deliver(&b, &there, &from("bob", "one"));
            b.until("the message is here", || async {
                !b.session
                    .store
                    .messages_of(Some(b.id), MessageId(0), 10)
                    .await
                    .unwrap()
                    .is_empty()
            })
            .await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(sent_here(&b), [""; 0]);
            if !is_interrupted {
                note.arriving.clear();
                note.known.push(Known {
                    id,
                    key: "k".into(),
                    ..Known::default()
                });
                store(&b.session, b.id, note).await.unwrap();
            }
            drop(books);
            rest(&mut b).await;
            assert_eq!(sent_here(&b), [""; 0], "{is_interrupted}");
        }
    });
}

/// Nobody can say any more whether that one has stopped the others. The receipt says that it has not.
#[test]
fn a_receipt_counts_even_if_an_earlier_filter_names_a_folder_that_is_gone() {
    run(async {
        let (mut b, there) = begun(Style::Folders, EVERYTHING).await;
        // Where a message will be is only known here.
        let first = save(&b, "first", "from:ann label:Work", &[RuleAction::Star]).await;
        let first = Rule {
            stop: true,
            ..first
        };
        rules::save(&b.session, first).await.unwrap();
        let second = save(&b, "second", "from:bob", &[forward("x@z.test")]).await;
        calm(&b).await;
        deliver(&b, &there, &from("bob", "one"));
        rest(&mut b).await;
        assert_eq!(there.world().sent.len(), 1);
        b.server.drop_mailbox("Work");
        b.settled().await;
        calm(&b).await;
        let store = &b.session.store;
        let all = store.messages_after(Some(b.id), None, MessageId(0), 10);
        let question = Forward {
            rule: second.id,
            to: "x@z.test",
            message: all.await.unwrap()[0],
            at: b.session.now(),
        };
        let is_ours = is_ours(&b.session, &b.account(), question).await;
        assert!(!is_ours.unwrap());
        assert_eq!(sent_here(&b), Vec::<String>::new());
    });
}

/// The server can have left it, if it got our script and the connection was gone before it could say so. Or
/// the user has forwarded the message with another program.
#[test]
fn a_receipt_that_nothing_here_explains_is_a_question_for_the_server() {
    run(async {
        let (mut b, there) = begun(Style::Folders, EVERYTHING).await;
        there.fault_write(Fault::After(ErrorKind::Network));
        save(&b, "one", "from:bob", &[forward("x@z.test")]).await;
        b.until("the server has the filter", async || {
            there.names() == ["one"]
        })
        .await;
        // After that error, nobody talks to the server for a minute.
        deliver(&b, &there, &from("bob", "first"));
        rest(&mut b).await;
        assert_eq!(there.world().sent.len(), 1);
        assert_eq!(sent_here(&b), Vec::<String>::new());

        b.session.pass_time(61);
        calm(&b).await;
        let only_here = "from:ann newer_than:2d";
        save(&b, "two", only_here, &[forward("y@z.test")]).await;
        calm(&b).await;
        let (letter, now) = (from("ann", "second").raw(), b.session.now());
        b.server
            .deliver_filtered("INBOX", letter, &[RECEIPT.to_owned()], now);
        rest(&mut b).await;
        assert_eq!(there.world().sent.len(), 1);
        assert_eq!(sent_here(&b), ["y@z.test"]);
    });
}

#[test]
fn a_script_that_is_not_applied_is_noticed_when_a_message_has_no_receipt() {
    run(async {
        let (mut b, there) = begun(Style::Folders, EVERYTHING).await;
        save(&b, "one", "from:bob", &[forward("x@z.test")]).await;
        calm(&b).await;
        // It works for a while.
        b.session.pass_time(5 * HOUR);
        rest(&mut b).await;
        // Then somebody switches it off in the webmail, and nobody has told us.
        there.world().is_off = true;
        deliver(&b, &there, &from("bob", "one"));
        assert!(there.world().sent.is_empty());
        b.until("it is forwarded", || async {
            sent_here(&b) == ["x@z.test"]
        })
        .await;
        // And it is on again.
        calm(&b).await;
        b.until("it is on again", || async { !there.world().is_off })
            .await;
        rest(&mut b).await;
        assert_eq!(sent_here(&b).len(), 1);
    });
}

#[test]
fn a_filter_brings_mail_back_from_junk() {
    run(async {
        for style in BOTH {
            let (mut b, there) = begun(style, EVERYTHING).await;
            save(
                &b,
                "one",
                "from:bob",
                &[RuleAction::NeverJunk, RuleAction::Star],
            )
            .await;
            calm(&b).await;
            rest(&mut b).await;
            let at = b.session.now();
            b.server
                .deliver_filtered("Junk", from("bob", "one").raw(), &[], at);
            b.server
                .deliver_filtered("Junk", from("spam", "two").raw(), &[], at);
            b.until("it is back", || async {
                is_at(&b.server, "INBOX", "one", Flags::FLAGGED)
            })
            .await;
            b.event("the user hears of it", |e| match e {
                AppEvent::Notify { body, .. } => body.contains("one").then_some(()),
                _ => None,
            })
            .await;
            rest(&mut b).await;
            assert_eq!(b.server.subjects("Junk"), ["two"]);
            // What the user throws in there afterwards stays there.
            let id = b.server.messages("INBOX")[0].id;
            b.server.move_to(id, "Junk");
            b.server
                .deliver_filtered("Junk", from("bob", "three").raw(), &[], at);
            b.until("the next one is back", || async {
                is_at(&b.server, "INBOX", "three", Flags::FLAGGED)
            })
            .await;
            rest(&mut b).await;
            assert!(there.world().sent.is_empty());
        }
    });
}

#[test]
fn a_filter_brings_mail_back_from_junk_without_any_server_for_filters() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        save(&b, "one", "from:bob", &[RuleAction::NeverJunk]).await;
        rest(&mut b).await;
        b.server.deliver("Junk", from("bob", "one").raw());
        b.until("it is back", || async {
            b.server.subjects("INBOX") == ["one"]
        })
        .await;
        rest(&mut b).await;
    });
}

#[test]
fn a_filter_that_stops_others_stops_them_wherever_they_run() {
    run(async {
        let (mut b, there) = begun(Style::Folders, EVERYTHING).await;
        let stop = async |rule: Rule| {
            rules::save(&b.session, Rule { stop: true, ..rule })
                .await
                .unwrap()
        };
        // The first one is only for this computer, so the second one is, too, as far as both mean the same mail.
        let first = save(&b, "first", "from:bob newer_than:5d", &[RuleAction::Star]).await;
        stop(first).await;
        save(&b, "second", "from:@x.test", &[into(&b, "Work").await]).await;
        // The other way round.
        let third = save(&b, "third", "from:ann", &[RuleAction::MarkRead]).await;
        stop(third).await;
        save(&b, "fourth", "from:ann newer_than:5d", &[RuleAction::Star]).await;
        calm(&b).await;
        deliver(&b, &there, &from("bob", "one"));
        deliver(&b, &there, &from("ann", "two"));
        deliver(&b, &there, &from("carol", "three"));
        b.until("everything is where it belongs", || async {
            let mut work = b.server.subjects("Work");
            work.sort();
            work == ["three", "two"]
        })
        .await;
        rest(&mut b).await;
        assert!(is_at(&b.server, "INBOX", "one", Flags::FLAGGED));
        assert!(is_at(&b.server, "Work", "two", Flags::SEEN));
        assert!(!is_at(&b.server, "Work", "two", Flags::FLAGGED));
    });
}

#[test]
fn new_mail_does_not_wait_for_a_server_that_does_not_answer() {
    run(async {
        let (mut b, there) = begun(Style::Folders, EVERYTHING).await;
        save(&b, "one", "from:bob", &[into(&b, "Work").await]).await;
        calm(&b).await;
        there.world().offline = Some(ErrorKind::Timeout);
        b.session.pass_time(2 * DAY);
        // The server has not applied anything, for whatever reason.
        b.server
            .deliver_filtered("INBOX", from("bob", "one").raw(), &[], b.session.now());
        b.until("it is filed here", || async {
            b.server.subjects("Work") == ["one"]
        })
        .await;
        rest(&mut b).await;
        assert!(b.server.subjects("INBOX").is_empty());
        tokio::time::sleep(Duration::from_millis(50)).await;
    });
}
