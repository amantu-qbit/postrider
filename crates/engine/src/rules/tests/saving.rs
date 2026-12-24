//! Which filters are accepted, and what the user hears about them.

use super::super::{delete, list, reorder, save as save_rule};
use super::{BOTH, mailbox, rule, run, save};
use crate::testing::Bench;
use crate::testing::server::{FakeServer, Style};
use pr_types::api::{Identity, ReorderRulesReq, Rule, RuleAction, RuleRef};
use pr_types::{AccountId, Category, ErrorKind, IdentityId, MailboxId};

const OPEN: &str = "It works while Postrider is running.";

fn to(mailbox_id: MailboxId) -> RuleAction {
    RuleAction::Move { mailbox_id }
}
fn label(mailbox_id: MailboxId) -> RuleAction {
    RuleAction::AddLabel { mailbox_id }
}
fn forward(to: &str) -> RuleAction {
    RuleAction::Forward { to: to.into() }
}

/// What the user is told instead.
async fn refused(b: &Bench, rule: Rule) -> String {
    let before = b.session.store.rules().await.unwrap();
    let e = save_rule(&b.session, rule.clone())
        .await
        .expect_err(&format!("{rule:?}"));
    assert!(
        matches!(e.kind, ErrorKind::Invalid | ErrorKind::NotFound),
        "{rule:?}: {e:?}"
    );
    assert_eq!(b.session.store.rules().await.unwrap(), before);
    e.message
}

#[test]
fn a_filter_gets_a_name_and_a_remark_when_it_is_saved() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Folders)).await;
        let saved = save(&b, "  from:shop  ", &[RuleAction::Star, RuleAction::Star]).await;
        assert_eq!(
            (saved.name.as_str(), saved.query.as_str()),
            ("from:shop", "from:shop")
        );
        assert_eq!(saved.actions, [RuleAction::Star]);
        assert_eq!(
            (saved.on_server, saved.server_note.as_deref()),
            (false, Some(OPEN))
        );
        assert_eq!(
            list(&b.session).await.unwrap(),
            std::slice::from_ref(&saved)
        );

        // The remark is ours, whatever the interface sends back with a change.
        let named = Rule {
            name: "Shops".into(),
            on_server: true,
            server_note: Some("Yes".into()),
            ..saved.clone()
        };
        let changed = save_rule(&b.session, named).await.unwrap();
        assert_eq!(
            changed,
            Rule {
                name: "Shops".into(),
                ..saved
            }
        );
        assert_eq!(list(&b.session).await.unwrap(), [changed]);
    });
}

#[test]
fn a_filter_that_would_do_something_else_than_meant_is_refused() {
    run(async {
        for style in BOTH {
            let b = Bench::new(FakeServer::new(style)).await;
            let star = [RuleAction::Star];
            for (query, why) in [
                ("", "in:anywhere"),
                ("  \n ", "in:anywhere"),
                ("from:a after:gibberish", "after:"),
            ] {
                let message = refused(&b, rule(0, query, &star)).await;
                assert!(message.contains(why), "{query:?}: {message}");
            }
            let long = "a ".repeat(6000);
            for (query, actions) in [
                ("from:a", vec![]),
                (long.as_str(), star.to_vec()),
                ("from:a", vec![to(MailboxId(9999))]),
                ("from:a", vec![label(MailboxId(9999))]),
                ("from:a", vec![to(mailbox(&b, b.id, "Sent").await)]),
                ("from:a", vec![to(mailbox(&b, b.id, "Drafts").await)]),
                (
                    "from:a",
                    vec![
                        to(mailbox(&b, b.id, "Work").await),
                        to(mailbox(&b, b.id, "INBOX").await),
                    ],
                ),
                (
                    "from:a",
                    vec![to(mailbox(&b, b.id, "Work").await), RuleAction::Trash],
                ),
                (
                    "from:a",
                    vec![to(mailbox(&b, b.id, "Junk").await), RuleAction::NeverJunk],
                ),
                (
                    "from:a",
                    vec![
                        RuleAction::SetCategory {
                            category: Category::Social,
                        },
                        RuleAction::SetCategory {
                            category: Category::Forums,
                        },
                    ],
                ),
            ] {
                refused(&b, rule(0, query, &actions)).await;
            }
            refused(
                &b,
                Rule {
                    account_id: Some(AccountId(77)),
                    ..rule(0, "from:a", &star)
                },
            )
            .await;
            // The same things one at a time are fine, and so is all mail if the user says so.
            save(&b, "in:anywhere", &[RuleAction::MarkRead]).await;
            save(
                &b,
                "from:a",
                &[
                    to(mailbox(&b, b.id, "Work").await),
                    RuleAction::Archive,
                    RuleAction::Star,
                ],
            )
            .await;
        }
    });
}

#[test]
fn a_label_is_only_offered_where_a_message_can_have_one() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Labels)).await;
        save(&b, "from:a", &[label(mailbox(&b, b.id, "Work").await)]).await;
        let b = Bench::new(FakeServer::new(Style::Folders)).await;
        let message = refused(
            &b,
            rule(0, "from:a", &[label(mailbox(&b, b.id, "Work").await)]),
        )
        .await;
        assert!(message.contains("move it there"), "{message}");
    });
}

#[test]
fn mail_is_only_forwarded_to_one_proper_address_of_somebody_else() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Folders)).await;
        let me = b
            .session
            .store
            .account(b.id)
            .await
            .unwrap()
            .identities
            .remove(0);
        let alias = Identity {
            id: IdentityId(0),
            email: "Alias@example.com".into(),
            is_default: false,
            ..me
        };
        b.session.store.save_identity(alias).await.unwrap();
        for address in [
            "",
            "ann",
            "ann@",
            "@example.org",
            "ann@example.org, bob@example.org",
            "ann@example.org;bob@example.org",
            "Ann <ann@example.org>",
            "ann @example.org",
            "ann@exam ple.org",
            "ann@example.org\r\nBcc: bob@example.org",
            "\u{202e}nna@example.org",
            "me@example.com",
            " ME@Example.COM",
            "alias@example.com",
        ] {
            refused(&b, rule(0, "from:a", &[forward(address)])).await;
        }
        let saved = save(&b, "from:a", &[forward(" ann@Example.org ")]).await;
        let [RuleAction::Forward { to }] = &saved.actions[..] else {
            panic!("{saved:?}")
        };
        assert!(
            to.eq_ignore_ascii_case("ann@example.org") && !to.contains(' '),
            "{to:?}"
        );

        // From one account into the other, but not around in circles.
        let other = b
            .add_account("other@example.com", &FakeServer::new(Style::Folders))
            .await;
        save_rule(
            &b.session,
            Rule {
                account_id: Some(b.id),
                ..rule(0, "from:a", &[forward("other@example.com")])
            },
        )
        .await
        .unwrap();
        for account_id in [None, Some(other)] {
            refused(
                &b,
                Rule {
                    account_id,
                    ..rule(0, "from:a", &[forward("other@example.com")])
                },
            )
            .await;
        }
    });
}

#[test]
fn a_filter_about_a_folder_that_is_gone_says_that_it_does_nothing() {
    run(async {
        for style in BOTH {
            let mut b = Bench::new(FakeServer::new(style)).await;
            save(&b, "from:a -label:Work", &[RuleAction::Star]).await;
            let note = async |b: &Bench| {
                let [rule] = &list(&b.session).await.unwrap()[..] else {
                    panic!("one filter")
                };
                rule.server_note.clone().unwrap_or_default()
            };
            assert_eq!(note(&b).await, OPEN);
            b.server.drop_mailbox("Work");
            b.settled().await;
            // Otherwise it would now star everything from a.
            let note = note(&b).await;
            let why = "It does nothing, because there is no label or folder “Work”.";
            assert!(note.starts_with(why), "{note}");
        }
    });
}

#[test]
fn a_filter_for_all_accounts_can_name_a_folder_of_each() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Folders)).await;
        let server = FakeServer::new(Style::Folders);
        let other = b.add_account("other@example.com", &server).await;
        b.until("the other account has folders", || async {
            b.session.store.stored_mailboxes(other).await.unwrap().len() == 7
        })
        .await;
        let both = [
            to(mailbox(&b, b.id, "Work").await),
            to(mailbox(&b, other, "Work").await),
        ];
        save(&b, "from:a", &both).await;
        // For one account, the folder of the other makes no sense.
        for account_id in [Some(b.id), Some(other)] {
            refused(
                &b,
                Rule {
                    account_id,
                    ..rule(0, "from:a", &both)
                },
            )
            .await;
        }
    });
}

#[test]
fn a_filter_whose_folder_is_gone_says_so_and_can_be_switched_off() {
    run(async {
        for style in BOTH {
            let mut b = Bench::new(FakeServer::new(style)).await;
            let work = mailbox(&b, b.id, "Work").await;
            let saved = save(&b, "from:a", &[to(work), RuleAction::Star]).await;
            save(&b, "from:b", &[to(work)]).await;
            b.server.drop_mailbox("Work");
            b.settled().await;
            let [listed, idle] = &list(&b.session).await.unwrap()[..] else {
                panic!("two filters")
            };
            let nothing = "It does nothing, because the folder or label it uses no longer exists.";
            assert_eq!(idle.server_note.as_deref(), Some(nothing));
            let note = listed.server_note.as_deref().unwrap();
            assert!(
                note.contains("no longer exists") && note.contains(OPEN),
                "{note}"
            );

            let off = Rule {
                enabled: false,
                ..listed.clone()
            };
            assert!(!save_rule(&b.session, off.clone()).await.unwrap().enabled);
            // But neither back on nor changed in another way.
            refused(
                &b,
                Rule {
                    enabled: true,
                    ..off.clone()
                },
            )
            .await;
            refused(
                &b,
                Rule {
                    query: "from:b".into(),
                    ..off
                },
            )
            .await;
            assert_eq!(b.session.store.rules().await.unwrap()[0].id, saved.id);
        }
    });
}

#[test]
fn filters_keep_the_order_the_user_gives_them() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Folders)).await;
        let mut ids = Vec::new();
        for query in ["from:a", "from:b", "from:c"] {
            ids.push(save(&b, query, &[RuleAction::Star]).await.id);
        }
        let queries = async || {
            list(&b.session)
                .await
                .unwrap()
                .into_iter()
                .map(|r| r.query)
                .collect::<Vec<_>>()
        };
        assert_eq!(queries().await, ["from:a", "from:b", "from:c"]);
        reorder(
            &b.session,
            ReorderRulesReq {
                rule_ids: vec![ids[2], ids[0], ids[1]],
            },
        )
        .await
        .unwrap();
        assert_eq!(queries().await, ["from:c", "from:a", "from:b"]);
        delete(&b.session, RuleRef { rule_id: ids[0] })
            .await
            .unwrap();
        assert_eq!(queries().await, ["from:c", "from:b"]);
        let gone = super::super::run(&b.session, RuleRef { rule_id: ids[0] })
            .await
            .unwrap_err();
        assert_eq!(gone.kind, ErrorKind::NotFound);
    });
}
