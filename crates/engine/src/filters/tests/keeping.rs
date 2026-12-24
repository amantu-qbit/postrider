//! The task that keeps both sides equal, in an open session: when it talks to the server, and what the user
//! sees of it.

use super::fake::FakeFilters;
use super::model::EVERYTHING;
use crate::rules;
use crate::rules::tests::{mailbox, rule, run};
use crate::testing::Bench;
use crate::testing::server::{FakeServer, Fault, Style};
use pr_types::api::{AppEvent, ReorderRulesReq, Rule, RuleAction, RuleRef};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

const DAY: i64 = 24 * 3600;

/// An account whose server applies filters. Nothing has begun.
pub async fn idle(style: Style, extensions: &str) -> (Bench, FakeFilters) {
    let b = Bench::idle(FakeServer::new(style)).await;
    let there = FakeFilters::new(extensions);
    b.with_filters(b.id, Arc::new(there.clone())).await;
    (b, there)
}

/// The same after the first look at the server.
pub async fn begun(style: Style, extensions: &str) -> (Bench, FakeFilters) {
    let (mut b, there) = idle(style, extensions).await;
    b.session.begin().await.unwrap();
    b.settled().await;
    calm(&b).await;
    (b, there)
}

/// Until there is nothing to tell the server, and nobody waits to hear from it.
pub async fn calm(b: &Bench) {
    b.until("both sides have been compared", || async {
        !b.session.filters.is_busy(b.id)
    })
    .await;
}

/// Save a filter as the page with the filters does.
pub async fn save(b: &Bench, name: &str, query: &str, actions: &[RuleAction]) -> Rule {
    let new = Rule {
        name: name.into(),
        ..rule(0, query, actions)
    };
    rules::save(&b.session, new).await.unwrap()
}

pub async fn list(b: &Bench) -> Vec<Rule> {
    rules::list(&b.session).await.unwrap()
}

fn names(rules: &[Rule]) -> Vec<&str> {
    rules.iter().map(|r| r.name.as_str()).collect()
}

/// What the list says about the only filter.
pub async fn note(b: &Bench) -> (bool, String) {
    let list = list(b).await;
    assert_eq!(list.len(), 1);
    (
        list[0].on_server,
        list[0].server_note.clone().unwrap_or_default(),
    )
}

/// A second computer with the same account.
async fn another(b: &Bench, there: &FakeFilters) -> Bench {
    let mut other = Bench::idle(b.server.clone()).await;
    other.with_filters(other.id, Arc::new(there.clone())).await;
    other.session.begin().await.unwrap();
    other.settled().await;
    calm(&other).await;
    other
}

/// The user opens the page after a while.
async fn open_page(b: &Bench) -> Vec<Rule> {
    b.session.pass_time(6 * 60);
    list(b).await;
    calm(b).await;
    list(b).await
}

#[test]
fn a_filter_works_on_the_server_a_moment_after_it_was_saved() {
    run(async {
        let (mut b, there) = begun(Style::Folders, EVERYTHING).await;
        assert_eq!(there.visits(), (1, 0));
        let gate = Arc::new(Notify::new());
        there.fault_write(Fault::Hold(gate.clone()));
        save(&b, "one", "from:bob", &[RuleAction::Star]).await;
        b.until("somebody writes", || async { there.visits().1 == 1 })
            .await;
        for name in ["two", "three", "four"] {
            save(&b, name, "from:bob", &[RuleAction::Star]).await;
        }
        gate.notify_one();
        calm(&b).await;
        assert_eq!(there.names(), ["one", "two", "three", "four"]);
        // Not once for each of them.
        assert_eq!(there.visits().1, 2);
        let all = list(&b).await;
        assert!(
            all.iter().all(|r| r.on_server && r.server_note.is_none()),
            "{all:?}"
        );

        rules::delete(&b.session, RuleRef { rule_id: all[1].id })
            .await
            .unwrap();
        let rule_ids = vec![all[3].id, all[0].id, all[2].id];
        rules::reorder(&b.session, ReorderRulesReq { rule_ids })
            .await
            .unwrap();
        rules::save(
            &b.session,
            Rule {
                enabled: false,
                ..all[0].clone()
            },
        )
        .await
        .unwrap();
        calm(&b).await;
        assert_eq!(there.names(), ["four", "-one", "three"]);
        // The page can hear that the list says something else now.
        b.event("the list has changed", |e| {
            matches!(e, AppEvent::SettingsChanged).then_some(())
        })
        .await;
    });
}

#[test]
fn a_filter_that_was_moved_is_on_the_server_only_once_it_has_its_new_place_there() {
    run(async {
        let (b, there) = begun(Style::Folders, EVERYTHING).await;
        for name in ["one", "two", "three"] {
            save(&b, name, "from:bob", &[RuleAction::Star]).await;
        }
        calm(&b).await;
        let all = list(&b).await;
        let gate = Arc::new(Notify::new());
        there.fault_write(Fault::Hold(gate.clone()));
        let rule_ids = vec![all[0].id, all[2].id, all[1].id];
        rules::reorder(&b.session, ReorderRulesReq { rule_ids })
            .await
            .unwrap();
        let there_now = async || {
            let list = list(&b).await;
            let each = list.into_iter().map(|r| (r.name, r.on_server));
            each.collect::<Vec<_>>()
        };
        let of = |one, three, two| {
            [("one", one), ("three", three), ("two", two)].map(|(n, on)| (n.to_owned(), on))
        };
        assert_eq!(there_now().await, of(true, false, false));
        gate.notify_one();
        calm(&b).await;
        assert_eq!(there_now().await, of(true, true, true));
    });
}

/// The server goes on with it until it has heard of that, and nobody says that it was over.
#[test]
fn a_filter_that_was_switched_off_is_on_the_server_until_that_lets_go_of_it() {
    run(async {
        let (b, there) = begun(Style::Folders, EVERYTHING).await;
        let rule = save(&b, "one", "from:bob", &[RuleAction::Star]).await;
        calm(&b).await;
        let switch = async |enabled: bool| {
            let rule = Rule {
                enabled,
                ..rule.clone()
            };
            rules::save(&b.session, rule).await.unwrap();
        };
        let gate = Arc::new(Notify::new());
        there.fault_write(Fault::Hold(gate.clone()));
        switch(false).await;
        let (is_there, why) = note(&b).await;
        assert!(
            is_there && why.contains("still applies it"),
            "{is_there} {why}"
        );
        gate.notify_one();
        calm(&b).await;
        assert_eq!(there.names(), ["-one"]);
        assert_eq!(note(&b).await, (false, String::new()));
        switch(true).await;
        calm(&b).await;
        assert_eq!(note(&b).await, (true, String::new()));
    });
}

#[test]
fn a_server_is_left_in_peace_if_there_is_nothing_to_say() {
    run(async {
        let (mut b, there) = begun(Style::Folders, EVERYTHING).await;
        save(&b, "one", "from:bob", &[RuleAction::Star]).await;
        calm(&b).await;
        let before = there.world().looks;
        for _ in 0..3 {
            b.restart().await;
            b.settled().await;
            calm(&b).await;
        }
        assert_eq!(there.world().looks, before);
        // Once a day somebody could have changed something.
        b.session.pass_time(DAY + 60);
        b.until("somebody looks", || async {
            there.world().looks == before + 1
        })
        .await;
        calm(&b).await;
        assert_eq!(there.world().writes, 1);
    });
}

#[test]
fn filters_of_another_computer_appear_when_the_page_is_opened() {
    run(async {
        let (mut a, there) = begun(Style::Folders, EVERYTHING).await;
        save(&a, "one", "from:bob", &[RuleAction::Star]).await;
        calm(&a).await;
        let b = another(&a, &there).await;
        assert_eq!(names(&list(&b).await), ["one"]);
        let work = RuleAction::Move {
            mailbox_id: mailbox(&b, b.id, "Work").await,
        };
        save(&b, "two", "from:ann", &[work]).await;
        calm(&b).await;
        assert_eq!(there.names(), ["one", "two"]);

        // It never waits for the server, and tells when there is something new.
        a.settled().await;
        a.session.pass_time(6 * 60);
        assert_eq!(names(&list(&a).await), ["one"]);
        a.event("the list has changed", |e| {
            matches!(e, AppEvent::SettingsChanged).then_some(())
        })
        .await;
        calm(&a).await;
        let all = list(&a).await;
        assert_eq!(names(&all), ["one", "two"]);
        let work = mailbox(&a, a.id, "Work").await;
        assert_eq!(all[1].actions, [RuleAction::Move { mailbox_id: work }]);
        assert!(all.iter().all(|r| r.on_server));
    });
}

#[test]
fn two_computers_that_write_at_the_same_time_lose_nothing() {
    run(async {
        let (a, there) = begun(Style::Folders, EVERYTHING).await;
        let b = another(&a, &there).await;
        for round in 0..5 {
            let (on_a, on_b) = (format!("a{round}"), format!("b{round}"));
            tokio::join!(
                save(&a, &on_a, "from:bob", &[RuleAction::Star]),
                save(&b, &on_b, "from:ann", &[RuleAction::Star])
            );
        }
        calm(&a).await;
        calm(&b).await;
        // Whoever was second looks again after a minute.
        let (of_a, of_b) = (open_page(&a).await, open_page(&b).await);
        let of_a = if of_a.len() == 10 {
            of_a
        } else {
            open_page(&a).await
        };
        assert_eq!(of_a.len(), 10, "{:?}", names(&of_a));
        assert_eq!(names(&of_a), names(&of_b));
        assert_eq!(names(&of_a), there.names());
    });
}

#[test]
fn a_script_that_was_switched_off_is_switched_on_again() {
    run(async {
        let (b, there) = begun(Style::Folders, EVERYTHING).await;
        save(&b, "one", "from:bob", &[RuleAction::Star]).await;
        calm(&b).await;
        // The user has chosen another one in the webmail.
        there.world().is_off = true;
        open_page(&b).await;
        calm(&b).await;
        assert!(!there.world().is_off);
        assert_eq!(note(&b).await, (true, String::new()));
    });
}

#[test]
fn filters_for_several_accounts_go_to_each_of_their_servers() {
    run(async {
        let (b, first) = begun(Style::Folders, EVERYTHING).await;
        let server = FakeServer::new(Style::Folders);
        let other = b.add_account("other@example.com", &server).await;
        let second = FakeFilters::new("fileinto regex");
        b.with_filters(other, Arc::new(second.clone())).await;
        b.session.stop_account(other).await;
        b.session
            .start_account(b.session.store.account(other).await.unwrap())
            .await
            .unwrap();
        b.until("the other one has mailboxes", || async {
            !b.session
                .store
                .stored_mailboxes(other)
                .await
                .unwrap()
                .is_empty()
        })
        .await;
        // One of them cannot set flags.
        save(&b, "star", "from:bob", &[RuleAction::Star]).await;
        let work = [
            mailbox(&b, b.id, "Work").await,
            mailbox(&b, other, "Work").await,
        ];
        let into_work = work.map(|mailbox_id| RuleAction::Move { mailbox_id });
        save(&b, "work", "subject:work", &into_work).await;
        calm(&b).await;
        b.until("the other one, too", || async {
            !b.session.filters.is_busy(other)
        })
        .await;
        assert_eq!(first.names(), ["star", "work"]);
        assert_eq!(second.names(), ["star", "work"]);
        let all = list(&b).await;
        let text = all[0].server_note.clone().unwrap_or_default();
        assert!(!all[0].on_server);
        assert!(
            text.contains("me@example.com: It runs on the server."),
            "{text}"
        );
        assert!(text.contains("other@example.com: "), "{text}");
        assert!(
            all[1].on_server && all[1].server_note.is_none(),
            "{:?}",
            all[1]
        );
    });
}

#[test]
fn a_folder_that_a_filter_needs_is_looked_for() {
    run(async {
        let (a, there) = begun(Style::Folders, EVERYTHING).await;
        a.server.create("Later");
        a.account().mailboxes_changed();
        a.until("the folder is here", || async {
            let all = a.session.store.stored_mailboxes(a.id).await.unwrap();
            all.iter().any(|m| m.remote.remote_id == "Later")
        })
        .await;
        let later = RuleAction::Move {
            mailbox_id: mailbox(&a, a.id, "Later").await,
        };
        save(&a, "one", "from:bob", &[later]).await;
        calm(&a).await;

        // The other computer sees the filter before the folder.
        a.session.end().await.unwrap();
        let mut b = Bench::idle(a.server.clone()).await;
        b.with_filters(b.id, Arc::new(there.clone())).await;
        a.server.drop_mailbox("Later");
        b.session.begin().await.unwrap();
        b.settled().await;
        calm(&b).await;
        assert!(list(&b).await.is_empty());
        a.server.create("Later");
        b.session.pass_time(DAY + 60);
        b.until("the filter is here", || async {
            names(&list(&b).await) == ["one"]
        })
        .await;
    });
}

#[test]
fn an_account_that_is_removed_leaves_its_filters_there() {
    run(async {
        let (b, there) = begun(Style::Folders, EVERYTHING).await;
        save(&b, "one", "from:bob", &[RuleAction::Star]).await;
        calm(&b).await;
        let account = b.account();
        b.session.stop_account(b.id).await;
        b.session.store.remove_account(b.id).await.unwrap();
        drop(account);
        tokio::time::sleep(Duration::from_millis(200)).await;
        // Other computers may use them.
        assert_eq!(there.names(), ["one"]);
    });
}
