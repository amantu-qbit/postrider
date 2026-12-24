//! Servers for filters that are away, do not answer, or refuse something.

use super::keeping::{begun, calm, list, note, save};
use super::model::EVERYTHING;
use crate::rules;
use crate::rules::tests::run;
use crate::testing::Bench;
use crate::testing::server::{Fault, Style};
use pr_types::ErrorKind;
use pr_types::api::{Rule, RuleAction, SyncPhase};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;

/// Until the last attempt has failed so often.
async fn failed(b: &Bench, times: u32) {
    b.until("the attempts fail", || async {
        let note = b.session.filters.note(b.id);
        note.and_then(|n| n.failure.as_ref().map(|f| f.times))
            .unwrap_or_default()
            >= times
    })
    .await;
}

#[test]
fn without_a_connection_filters_go_on_here_and_the_list_says_so() {
    run(async {
        let (mut b, there) = begun(Style::Folders, EVERYTHING).await;
        there.world().offline = Some(ErrorKind::Network);
        save(&b, "one", "from:bob", &[RuleAction::Star]).await;
        failed(&b, 1).await;
        let (on_server, text) = note(&b).await;
        assert!(!on_server);
        assert_eq!(
            text,
            "This change is not on the server yet. The server for filters cannot be reached at the \
             moment. It works while Postrider is running."
        );
        // Nobody is worried about the account.
        b.settled().await;
        let status = b.account().status();
        assert_eq!((status.state, status.error), (SyncPhase::Idle, None));
        // The first attempts follow soon, the others do not.
        let tried = there.world().looks;
        b.session.pass_time(61);
        failed(&b, 2).await;
        b.session.pass_time(61);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(there.world().looks, tried + 1);
        b.session.pass_time(4 * 60);
        failed(&b, 3).await;
        assert_eq!(there.world().looks, tried + 2);

        there.world().offline = None;
        b.session.pass_time(HOUR);
        calm(&b).await;
        b.until("it is there", || async { there.names() == ["one"] })
            .await;
        calm(&b).await;
        assert_eq!(note(&b).await, (true, String::new()));
    });
}

/// It goes on sending mail to the address that was there before.
#[test]
fn a_filter_that_was_changed_without_a_connection_goes_on_there_as_it_was() {
    run(async {
        let (b, there) = begun(Style::Folders, EVERYTHING).await;
        let to = |to: &str| [RuleAction::Forward { to: to.into() }];
        let old = save(&b, "one", "from:bob", &to("wrong@x.test")).await;
        calm(&b).await;
        assert_eq!(note(&b).await, (true, String::new()));
        there.world().offline = Some(ErrorKind::Network);
        let new = Rule {
            actions: to("right@x.test").into(),
            ..old
        };
        rules::save(&b.session, new).await.unwrap();
        failed(&b, 1).await;
        let (on_server, text) = note(&b).await;
        assert!(
            !on_server && text.contains("applies this filter as it was before"),
            "{text}"
        );
    });
}

#[test]
fn a_wrong_password_is_not_tried_again_and_again() {
    run(async {
        let (mut b, there) = begun(Style::Folders, EVERYTHING).await;
        there.world().offline = Some(ErrorKind::Auth);
        save(&b, "one", "from:bob", &[RuleAction::Star]).await;
        failed(&b, 1).await;
        let tried = there.world().looks;
        let (on_server, text) = note(&b).await;
        assert!(
            !on_server && text.contains("does not accept the password"),
            "{text}"
        );
        assert!(b.account().is_online());
        save(&b, "two", "from:bob", &[RuleAction::Star]).await;
        b.session.pass_time(HOUR / 2);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(there.world().looks, tried);
        b.session.pass_time(HOUR / 2);
        failed(&b, 2).await;
        assert_eq!(there.world().looks, tried + 1);

        // Perhaps the user has entered another one.
        there.world().offline = None;
        b.restart().await;
        b.settled().await;
        calm(&b).await;
        assert_eq!(there.names(), ["one", "two"]);
        assert!(list(&b).await.iter().all(|r| r.on_server));
    });
}

#[test]
fn an_answer_that_was_lost_does_no_harm() {
    run(async {
        let (b, there) = begun(Style::Folders, EVERYTHING).await;
        there.fault_write(Fault::After(ErrorKind::Network));
        save(&b, "one", "from:bob", &[RuleAction::Star]).await;
        failed(&b, 1).await;
        assert_eq!(there.names(), ["one"]);
        b.session.pass_time(HOUR);
        calm(&b).await;
        assert!(b.session.filters.note(b.id).unwrap().failure.is_none());
        assert_eq!(note(&b).await, (true, String::new()));
        assert_eq!(there.names(), ["one"]);
    });
}

#[test]
fn a_connection_that_comes_back_is_used_at_once() {
    run(async {
        let (b, there) = begun(Style::Folders, EVERYTHING).await;
        b.server.offline(true);
        b.until("the connection is gone", || async {
            !b.account().is_online()
        })
        .await;
        let tried = there.world().looks;
        save(&b, "one", "from:bob", &[RuleAction::Star]).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        // Nobody tries as long as there is no network.
        assert_eq!(there.world().looks, tried);
        b.server.offline(false);
        b.until("it is there", || async { there.names() == ["one"] })
            .await;
    });
}

#[test]
fn the_last_change_reaches_the_server_before_the_program_ends() {
    run(async {
        let (mut b, there) = begun(Style::Folders, EVERYTHING).await;
        save(&b, "one", "from:bob", &[RuleAction::Star]).await;
        b.session.end().await.unwrap();
        assert_eq!(there.names(), ["one"]);
        b.restart().await;
        calm(&b).await;
        // Nobody has to look again to know it.
        assert_eq!(note(&b).await, (true, String::new()));
    });
}

#[test]
fn a_server_that_does_not_answer_does_not_keep_the_program_from_ending() {
    run(async {
        let (mut b, there) = begun(Style::Folders, EVERYTHING).await;
        let gate = Arc::new(Notify::new());
        there.fault_write(Fault::Hold(gate.clone()));
        save(&b, "one", "from:bob", &[RuleAction::Star]).await;
        b.until("somebody writes", || async { there.world().writes == 1 })
            .await;
        let start = Instant::now();
        b.session.end().await.unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(6),
            "{:?}",
            start.elapsed()
        );
        assert!(there.names().is_empty());
        b.restart().await;
        calm(&b).await;
        assert_eq!(there.names(), ["one"]);
    });
}

#[test]
fn whoever_only_looks_is_not_waited_for_at_the_end() {
    run(async {
        let (b, there) = begun(Style::Folders, EVERYTHING).await;
        there.fault_look(Fault::Hold(Arc::new(Notify::new())));
        b.session.pass_time(DAY + 60);
        b.until("somebody looks", || async { there.world().looks == 2 })
            .await;
        let start = Instant::now();
        b.session.end().await.unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "{:?}",
            start.elapsed()
        );
    });
}

#[test]
fn a_server_that_changes_all_the_time_is_given_a_rest() {
    run(async {
        let (b, there) = begun(Style::Folders, EVERYTHING).await;
        // Something that is never what we have written.
        there.world().refuses = Some(|_| true);
        for _ in 0..30 {
            there.fault_write(Fault::Before(ErrorKind::Conflict));
        }
        save(&b, "one", "from:bob", &[RuleAction::Star]).await;
        failed(&b, 1).await;
        let (_, text) = note(&b).await;
        assert!(
            text.contains("Another computer is changing the filters there."),
            "{text}"
        );
        assert!(there.world().writes <= 10);
    });
}

#[test]
fn a_server_that_refuses_a_script_is_quoted() {
    run(async {
        let (b, there) = begun(Style::Folders, EVERYTHING).await;
        there.fault_write(Fault::Before(ErrorKind::Permission));
        save(&b, "one", "from:bob", &[RuleAction::Star]).await;
        failed(&b, 1).await;
        let (on_server, text) = note(&b).await;
        assert!(
            !on_server && text.contains("The fake server was told to fail."),
            "{text}"
        );
        // Another change may help, and then it is tried again after a minute.
        let written = there.world().writes;
        save(&b, "two", "from:bob", &[RuleAction::Star]).await;
        b.session.pass_time(61);
        b.until("it is there", || async { there.names() == ["one", "two"] })
            .await;
        assert_eq!(there.world().writes, written + 1);
    });
}
