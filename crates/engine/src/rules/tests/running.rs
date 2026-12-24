//! Filters that are applied to what is here already.

use super::super::{list, run as apply};
use super::{BOTH, mailbox, run, save};
use crate::testing::server::{FakeServer, Style, mail};
use crate::testing::{Bench, INBOX, last_month};
use pr_types::api::{AppEvent, RuleAction, RuleRef};
use pr_types::{Category, ErrorKind, Flags};
use std::time::{Duration, Instant};

const SHOP: &str = "Shop <news@shop.example>";
const ANN: &str = "Ann <ann@example.org>";

/// So many seconds after a moment some weeks ago.
fn then(seconds: i64) -> i64 {
    last_month(0) + seconds
}
/// The same more than a year ago. The texts of such messages are not kept here, and reading hundreds of them takes long.
fn long_ago(seconds: i64) -> i64 {
    then(seconds - 400 * 24 * 3600)
}

#[test]
fn everything_it_means_is_dealt_with_and_can_be_undone_at_once() {
    run(async {
        for style in BOTH {
            let server = FakeServer::new(style);
            for (n, mailbox) in ["INBOX", "INBOX", "Archive"].into_iter().enumerate() {
                server.deliver_at(
                    mailbox,
                    mail(SHOP, &format!("Offer {n}"), "Buy"),
                    then(n as i64),
                );
            }
            for (subject, mailbox) in [("Hello", "INBOX"), ("Trip", "Archive")] {
                server.deliver_at(mailbox, mail(ANN, subject, "Hi"), then(0));
            }
            let mut b = Bench::new(server).await;
            let work = mailbox(&b, b.id, "Work").await;
            let filter = save(
                &b,
                "from:shop",
                &[RuleAction::Move { mailbox_id: work }, RuleAction::MarkRead],
            )
            .await;
            let done = apply(&b.session, RuleRef { rule_id: filter.id })
                .await
                .unwrap();
            assert_eq!(done.count, 3, "{style:?}");
            b.settled().await;
            assert_eq!(b.inbox().await, ["Hello"]);
            let mut there = b.server.messages("Work");
            there.sort_by(|a, b| a.subject.cmp(&b.subject));
            assert_eq!(
                there.iter().map(|m| m.subject.as_str()).collect::<Vec<_>>(),
                ["Offer 0", "Offer 1", "Offer 2"]
            );
            assert!(there.iter().all(|m| m.flags.contains(Flags::SEEN)));

            b.undo(done.undo.expect("it can be undone")).await;
            b.settled().await;
            assert!(b.server.messages("Work").is_empty());
            assert_eq!(b.server.subjects("Archive").len(), 2);
            let mut inbox = b.inbox().await;
            inbox.sort();
            assert_eq!(inbox, ["Hello", "Offer 0", "Offer 1"]);
            assert!(
                b.server
                    .messages("INBOX")
                    .iter()
                    .all(|m| !m.flags.contains(Flags::SEEN))
            );

            // A second time, it does what is left to do.
            assert_eq!(
                apply(&b.session, RuleRef { rule_id: filter.id })
                    .await
                    .unwrap()
                    .count,
                3
            );
            assert_eq!(
                apply(&b.session, RuleRef { rule_id: filter.id })
                    .await
                    .unwrap()
                    .count,
                0
            );
        }
    });
}

#[test]
fn what_the_user_wrote_and_what_was_thrown_away_stays_where_it_is() {
    run(async {
        for style in BOTH {
            let server = FakeServer::new(style);
            for mailbox in ["INBOX", "Sent", "Drafts", "Trash", "Junk"] {
                server.deliver_at(mailbox, mail(ANN, &format!("In {mailbox}"), "Hi"), then(0));
            }
            let mut b = Bench::new(server).await;
            let filter = save(&b, "in:anywhere", &[RuleAction::Archive, RuleAction::Star]).await;
            assert_eq!(
                apply(&b.session, RuleRef { rule_id: filter.id })
                    .await
                    .unwrap()
                    .count,
                1
            );
            b.settled().await;
            assert_eq!(b.server.subjects("Archive"), ["In INBOX"]);
            for mailbox in ["Sent", "Drafts", "Trash", "Junk"] {
                let [m] = &b.server.messages(mailbox)[..] else {
                    panic!("{style:?}: {mailbox}")
                };
                assert!(!m.flags.contains(Flags::FLAGGED), "{style:?}: {mailbox}");
            }
        }
    });
}

#[test]
fn it_is_honest_about_messages_whose_text_is_not_here() {
    run(async {
        let server = FakeServer::new(Style::Folders);
        // Texts of old mail stay on the server.
        server.deliver_at(
            "INBOX",
            mail(ANN, "Old", "The marmalade is ready"),
            long_ago(0),
        );
        server.deliver_at(
            "INBOX",
            mail(ANN, "Older", "No news"),
            then(-401 * 24 * 3600),
        );
        let mut b = Bench::new(server).await;
        let filter = save(&b, "marmalade", &[RuleAction::Star]).await;
        let e = apply(&b.session, RuleRef { rule_id: filter.id })
            .await
            .unwrap_err();
        assert!(
            e.kind == ErrorKind::Invalid && e.message.contains("2 messages"),
            "{e:?}"
        );
        let note = async || {
            list(&b.session).await.unwrap()[0]
                .server_note
                .clone()
                .unwrap()
        };
        assert!(
            note().await.contains("2 messages were left out"),
            "{}",
            note().await
        );

        // As soon as something can be done, that counts, and the rest is in the remark.
        b.server.deliver_at(
            "INBOX",
            mail(ANN, "Marmalade", "Look inside"),
            then(-402 * 24 * 3600),
        );
        b.settled().await;
        assert_eq!(
            apply(&b.session, RuleRef { rule_id: filter.id })
                .await
                .unwrap()
                .count,
            1
        );
        assert!(
            list(&b.session).await.unwrap()[0]
                .server_note
                .as_deref()
                .unwrap()
                .contains("2 messages")
        );
        // A filter that was changed is another one.
        save_again(&b, "from:ann").await;
        assert!(
            !list(&b.session).await.unwrap()[0]
                .server_note
                .as_deref()
                .unwrap()
                .contains("left out")
        );
    });
}

async fn save_again(b: &Bench, query: &str) {
    let rule = b.session.store.rules().await.unwrap().remove(0);
    super::super::save(
        &b.session,
        pr_types::api::Rule {
            query: query.into(),
            ..rule
        },
    )
    .await
    .unwrap();
}

#[test]
fn nothing_is_forwarded_and_nobody_is_told() {
    run(async {
        let server = FakeServer::new(Style::Folders);
        server.deliver_at("INBOX", mail(SHOP, "Offer", "Buy"), then(0));
        let mut b = Bench::new(server).await;
        let forward = RuleAction::Forward {
            to: "bob@example.org".into(),
        };
        let filter = save(
            &b,
            "from:shop",
            &[forward.clone(), RuleAction::Quiet, RuleAction::Star],
        )
        .await;
        let mut ears = b.session.bus.subscribe();
        assert_eq!(
            apply(&b.session, RuleRef { rule_id: filter.id })
                .await
                .unwrap()
                .count,
            1
        );
        b.settled().await;
        assert!(b.row("Offer").await.unwrap().starred);
        assert!(b.session.outbox.posted.lock().unwrap().is_empty());
        while let Ok(Some(e)) = tokio::time::timeout(Duration::ZERO, ears.next()).await {
            assert!(!matches!(e, AppEvent::Notify { .. }));
        }
        // There is nothing else to it.
        let filter = save(&b, "from:shop", &[forward, RuleAction::NeverJunk]).await;
        assert_eq!(
            apply(&b.session, RuleRef { rule_id: filter.id })
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Invalid
        );
    });
}

#[test]
fn many_messages_in_two_accounts_are_one_step_to_undo() {
    run(async {
        let servers = [
            FakeServer::new(Style::Folders),
            FakeServer::new(Style::Labels),
        ];
        for server in &servers {
            for i in 0..700 {
                server.deliver_at(
                    "INBOX",
                    mail(SHOP, &format!("Offer {i}"), "Buy"),
                    long_ago(i),
                );
            }
        }
        let [first, second] = servers.map(|s| s.with(|o| o.page = 1000));
        let mut b = Bench::new(first).await;
        b.add_account("other@example.com", &second).await;
        let total = async |b: &Bench| b.session.store.list(INBOX, 0, 1).await.unwrap().total;
        b.until("the other account is here", || async {
            total(&b).await == 1400
        })
        .await;
        let social = RuleAction::SetCategory {
            category: Category::Social,
        };
        let filter = save(&b, "from:shop", &[RuleAction::Archive, social]).await;
        let start = Instant::now();
        let done = apply(&b.session, RuleRef { rule_id: filter.id })
            .await
            .unwrap();
        println!("1400 messages after {:?}", start.elapsed());
        assert_eq!((done.count, total(&b).await), (1400, 0));
        b.undo(done.undo.unwrap()).await;
        assert_eq!(total(&b).await, 1400);
        b.settled().await;
    });
}

#[test]
fn it_is_carried_out_completely_when_nobody_waits_and_when_two_do() {
    run(async {
        let server = FakeServer::new(Style::Labels).with(|o| o.page = 1000);
        for i in 0..300 {
            server.deliver_at(
                "INBOX",
                mail(SHOP, &format!("Offer {i}"), "Buy"),
                long_ago(i),
            );
        }
        let mut b = Bench::new(server).await;
        let filter = save(&b, "from:shop", &[RuleAction::Archive]).await;
        let session = b.session.clone();
        let again = || apply(&session, RuleRef { rule_id: filter.id });
        // The page is closed right away.
        let impatient = tokio::time::timeout(Duration::from_micros(200), again()).await;
        assert!(impatient.is_err());
        b.until("all are archived", || async { b.inbox().await.is_empty() })
            .await;
        b.settled().await;

        for m in b.server.messages("Archive") {
            b.server.move_to(m.id, "INBOX");
        }
        b.until("they are back", || async { b.inbox().await.len() == 200 })
            .await;
        b.settled().await;
        let (one, two) = tokio::join!(again(), again());
        assert!(b.inbox().await.is_empty());
        let (one, two) = (one.unwrap(), two.unwrap());
        // They share the work if both begin at the same moment.
        assert!(one.count + two.count >= 300, "{one:?}, {two:?}");
        for undo in [two.undo, one.undo].into_iter().flatten() {
            b.undo(undo).await;
        }
        b.settled().await;
        assert_eq!(b.server.messages("INBOX").len(), 300);
    });
}
