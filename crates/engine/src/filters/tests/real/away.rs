//! Filters work while the computer is off, and nothing is done twice when it is on.

use super::{Real, SERVERS, arrived, config, deliver, deliver_report, jmap, mail, spots, testbed};
use crate::rules::tests::run;
use pr_testbed::{Server, Testbed, User};
use pr_types::api::RuleAction;
use pr_types::{AccountConfig, MessageId};

/// Whoever forwards a message says so.
const RECEIPT: &str = "$forwarded";

fn forward(to: &User) -> RuleAction {
    RuleAction::Forward {
        to: to.name.clone(),
    }
}

/// How somebody could have set up these accounts.
fn ways(tb: &Testbed, tag: &str) -> Vec<(User, AccountConfig)> {
    let mut all: Vec<_> = SERVERS
        .into_iter()
        .map(|server| {
            let user = tb.user_on(server, tag);
            let config = config(tb, &user);
            (user, config)
        })
        .collect();
    let user = tb.user_on(Server::Stalwart, tag);
    let config = jmap(tb, &user);
    all.push((user, config));
    all
}

#[test]
fn filters_work_while_the_computer_is_off() {
    let Some(tb) = testbed() else { return };
    run(async {
        for (me, config) in ways(&tb, "filters-off") {
            let friend = tb.user_on(me.server, "filters-friend");
            tb.imap(&me).create("Work");
            let mut computer = Real::with(&tb, &me, config).await;
            let work = computer.to_folder("Work").await;
            computer
                .save("work", "subject:one", &[work, RuleAction::Star])
                .await;
            let send = [RuleAction::MarkRead, forward(&friend)];
            computer.save("send", "subject:two", &send).await;
            computer
                .save("bin", "subject:three", &[RuleAction::Trash])
                .await;
            computer.agreed().await;
            for rule in computer.rules().await {
                assert!(rule.on_server && rule.server_note.is_none(), "{rule:?}");
            }
            computer.stop().await;

            let subjects = ["one", "two", "three", "one two", "other"];
            subjects.iter().for_each(|s| deliver(&tb, &me, s));
            let there = arrived(&tb, &me, &subjects);
            let at = |subject: &str| {
                let spots = &there[subject];
                assert_eq!(spots.len(), 1, "{there:?}");
                (
                    spots[0].0.as_str(),
                    spots[0].1.iter().map(String::as_str).collect::<Vec<_>>(),
                )
            };
            assert_eq!(at("one"), ("Work", vec!["\\Flagged"]));
            let sent = vec![RECEIPT, "\\Seen"];
            assert_eq!(at("two"), ("INBOX", sent.clone()));
            assert_eq!(
                at("one two"),
                ("Work", vec![RECEIPT, "\\Flagged", "\\Seen"])
            );
            assert_eq!(at("other"), ("INBOX", vec![]));
            assert!(
                ["Trash", "Deleted Items"].contains(&at("three").0),
                "{there:?}"
            );
            arrived(&tb, &friend, &["two", "one two"]);

            // Nothing is left to do for this computer.
            computer.start().await;
            computer.sync().await;
            assert_eq!(computer.forwarded().await, []);
            assert_eq!(spots(&tb, &me), there);
            let got = spots(&tb, &friend);
            assert_eq!(got.values().map(Vec::len).sum::<usize>(), 2, "{got:?}");
            computer.stop().await;
            [&me, &friend].iter().for_each(|user| tb.remove(user));
        }
    });
}

#[test]
fn a_computer_that_is_on_leaves_it_to_the_server() {
    let Some(tb) = testbed() else { return };
    run(async {
        for (me, config) in ways(&tb, "filters-on") {
            let friend = tb.user_on(me.server, "filters-friend");
            tb.imap(&me).create("Work");
            let mut computer = Real::with(&tb, &me, config).await;
            let work = computer.to_folder("Work").await;
            computer
                .save("work", "from:bob", &[work, forward(&friend)])
                .await;
            computer.agreed().await;
            let subjects: Vec<String> = (0..8).map(|n| format!("number {n}")).collect();
            let subjects: Vec<&str> = subjects.iter().map(String::as_str).collect();
            for subject in &subjects {
                deliver(&tb, &me, subject);
            }
            let got = arrived(&tb, &friend, &subjects);
            assert!(got.values().all(|s| s.len() == 1), "{got:?}");
            computer.sync().await;
            assert_eq!(computer.forwarded().await, []);
            let there = spots(&tb, &me);
            assert!(
                there.values().all(|s| s.len() == 1 && s[0].0 == "Work"),
                "{there:?}"
            );
            computer.stop().await;
            [&me, &friend].iter().for_each(|user| tb.remove(user));
        }
    });
}

/// What no server knows is done as soon as somebody switches a computer on.
#[test]
fn the_rest_is_done_when_the_computer_is_on_again() {
    let Some(tb) = testbed() else { return };
    run(async {
        for (me, config) in ways(&tb, "filters-later") {
            let friend = tb.user_on(me.server, "filters-friend");
            tb.imap(&me).create("Work");
            let mut computer = Real::with(&tb, &me, config).await;
            let work = computer.to_folder("Work").await;
            computer.save("work", "subject:one", &[work]).await;
            // The server does not look for words in the names of files, so it only finds the first one.
            let either = "subject:two OR report";
            computer
                .save("send", either, &[RuleAction::Star, forward(&friend)])
                .await;
            computer.agreed().await;
            let rules = computer.rules().await;
            assert!(rules[0].on_server && !rules[1].on_server, "{rules:?}");
            let note = rules[1].server_note.clone().unwrap();
            assert!(
                note.ends_with("Postrider does the rest while it is running."),
                "{note}"
            );
            computer.stop().await;

            let subjects = ["one", "two", "other"];
            subjects.iter().for_each(|s| deliver(&tb, &me, s));
            let with_file = ["three", "one three"];
            with_file.iter().for_each(|s| deliver_report(&tb, &me, s));
            arrived(&tb, &me, &subjects);
            arrived(&tb, &me, &with_file);
            arrived(&tb, &friend, &["two"]);
            computer.start().await;
            computer.sync().await;
            let is_done = async || computer.forwarded().await.len() >= 2;
            computer.until("the rest is forwarded", is_done).await;
            computer.sync().await;
            let mut sent = computer.forwarded().await;
            sent.sort();
            let to = |subject: &str| (subject.to_owned(), friend.name.clone());
            assert_eq!(sent, [to("one three"), to("three")]);
            assert_eq!(spots(&tb, &friend).len(), 1);
            let there = spots(&tb, &me);
            for (subject, folder) in [
                ("one", "Work"),
                ("two", "INBOX"),
                ("three", "INBOX"),
                ("one three", "Work"),
            ] {
                let spot = &there[subject][0];
                assert_eq!(spot.0, folder, "{there:?}");
                assert_eq!(
                    spot.1.contains("\\Flagged"),
                    subject != "one",
                    "{subject}: {there:?}"
                );
            }
            computer.stop().await;
            [&me, &friend].iter().for_each(|user| tb.remove(user));
        }
    });
}

/// Labels are keywords on both servers, whatever they make of capital letters.
#[test]
fn a_label_that_the_server_has_given_is_there() {
    let Some(tb) = testbed() else { return };
    run(async {
        for server in SERVERS {
            let me = tb.user_on(server, "filters-label");
            let mut computer = Real::new(&tb, &me).await;
            let mailbox_id = computer.label("Urgent").await;
            let label = RuleAction::AddLabel { mailbox_id };
            computer.save("label", "subject:one", &[label]).await;
            computer.agreed().await;
            assert!(computer.rules().await[0].on_server);
            computer.stop().await;
            deliver(&tb, &me, "one");
            arrived(&tb, &me, &["one"]);
            computer.start().await;
            computer.sync().await;
            let store = &computer.session.store;
            let found = store
                .messages_after(Some(computer.id), Some(mailbox_id), MessageId(0), 10)
                .await;
            assert_eq!(found.unwrap().len(), 1, "{server:?}: {:?}", spots(&tb, &me));
            computer.stop().await;
            tb.remove(&me);
        }
    });
}

/// The testbed's smallest server has no filters at all.
#[test]
fn without_a_server_for_filters_everything_is_done_here() {
    let Some(tb) = testbed() else { return };
    run(async {
        let me = tb.user_on(Server::Minimal, "filters-none");
        let mut computer = Real::new(&tb, &me).await;
        let to = "friend@example.org".to_owned();
        let deeds = [RuleAction::Star, RuleAction::Forward { to }];
        computer.save("star", "subject:one", &deeds).await;
        let rule = computer.rules().await.remove(0);
        let note = rule.server_note.unwrap();
        assert!(!rule.on_server && note == "It works while Postrider is running.");
        for subject in ["one", "two"] {
            tb.deliver(&me, &mail("bob@x.test", &me, subject));
        }
        computer
            .until("it is forwarded", async || {
                !computer.forwarded().await.is_empty()
            })
            .await;
        computer.sync().await;
        assert_eq!(computer.forwarded().await.len(), 1);
        let there = spots(&tb, &me);
        assert!(there["one"][0].1.contains("\\Flagged"), "{there:?}");
        assert!(!there["two"][0].1.contains("\\Flagged"), "{there:?}");
        assert!(computer.note().await.is_none_or(|n| n.looked == 0));
        computer.stop().await;
        tb.remove(&me);
    });
}
