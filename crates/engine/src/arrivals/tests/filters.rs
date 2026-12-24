//! What filters do to new mail, on servers with folders and on those with labels.

use super::*;
use crate::rules::tests::rule;
use crate::testing::server::{Call, Fault};
use crate::testing::{INBOX, last_month};
use pr_types::api::{Action, Rule, RuleAction, Target};
use pr_types::{Category, Flags, MailboxId};

/// A server that is empty, and a filter for mail from the shop.
async fn with_filter(style: Style, actions: impl AsyncFnOnce(&Bench) -> Vec<RuleAction>) -> Bench {
    let b = Bench::new(FakeServer::new(style)).await;
    let actions = actions(&b).await;
    save(&b, "from:shop", &actions).await;
    b
}

fn move_to(mailbox_id: MailboxId) -> RuleAction {
    RuleAction::Move { mailbox_id }
}

/// Where a message with this subject is on the server, and its flags.
fn find(server: &FakeServer, subject: &str) -> (Vec<String>, Flags) {
    let mut found: Option<(Vec<String>, Flags)> = None;
    for mailbox in server.mailboxes() {
        for m in server
            .messages(&mailbox)
            .into_iter()
            .filter(|m| m.subject == subject)
        {
            found
                .get_or_insert((Vec::new(), m.flags))
                .0
                .push(mailbox.clone());
        }
    }
    found.unwrap_or_else(|| panic!("{subject} is nowhere"))
}

#[test]
fn a_message_goes_where_a_filter_wants_it_before_anybody_sees_it() {
    run(async {
        for style in BOTH {
            for place in ["Work", "Archive", "Trash", "Junk"] {
                let mut b = with_filter(style, async |b| {
                    vec![match place {
                        "Archive" => RuleAction::Archive,
                        "Trash" => RuleAction::Trash,
                        _ => move_to(mailbox(b, b.id, place).await),
                    }]
                })
                .await;
                let mut ears = Ears::new(&b);
                b.server.deliver("INBOX", mail(SHOP, "Offer", "Buy"));
                b.server.deliver("INBOX", mail(ANN, "Hello", "Hi"));
                // Whenever the interface looks, there is no offer.
                let mut inbox = Vec::new();
                while inbox.is_empty() {
                    b.event("the list has changed", |e| {
                        matches!(e, AppEvent::ThreadsChanged { .. }).then_some(())
                    })
                    .await;
                    inbox = b.inbox().await;
                    assert!(!inbox.contains(&"Offer".into()), "{style:?}, {place}");
                }
                rest(&mut b).await;
                assert_eq!(find(&b.server, "Offer").0, [place], "{style:?}");
                assert_eq!(find(&b.server, "Hello").0, ["INBOX"], "{style:?}, {place}");
                assert_eq!(ears.subjects().await, ["Hello"], "{style:?}, {place}");
            }
        }
    });
}

#[test]
fn what_filters_do_apart_from_moving() {
    run(async {
        for style in BOTH {
            let social = RuleAction::SetCategory {
                category: Category::Social,
            };
            let mut b = with_filter(style, async |_| {
                vec![
                    RuleAction::Star,
                    RuleAction::Important,
                    RuleAction::MarkRead,
                    social,
                ]
            })
            .await;
            if style == Style::Labels {
                save(
                    &b,
                    "from:shop",
                    &[RuleAction::AddLabel {
                        mailbox_id: mailbox(&b, b.id, "Work").await,
                    }],
                )
                .await;
            }
            b.server.deliver("INBOX", mail(SHOP, "Offer", "Buy"));
            b.server.deliver("INBOX", mail(ANN, "Hello", "Hi"));
            rest(&mut b).await;
            let offer = b.row("Offer").await.unwrap();
            assert_eq!(
                (
                    offer.starred,
                    offer.important,
                    offer.unread_count,
                    offer.category
                ),
                (true, true, 0, Category::Social)
            );
            let (places, flags) = find(&b.server, "Offer");
            assert!(
                flags.contains(Flags::SEEN | Flags::FLAGGED),
                "{style:?}: {flags:?}"
            );
            assert_eq!(
                places,
                if style == Style::Labels {
                    vec!["INBOX", "Work"]
                } else {
                    vec!["INBOX"]
                }
            );
            let hello = b.row("Hello").await.unwrap();
            assert_eq!(
                (
                    hello.starred,
                    hello.important,
                    hello.unread_count,
                    hello.category
                ),
                (false, false, 1, Category::Primary)
            );
        }
    });
}

#[test]
fn filters_apply_in_their_order_until_one_says_stop() {
    run(async {
        for style in BOTH {
            let mut b = Bench::new(FakeServer::new(style)).await;
            let work = mailbox(&b, b.id, "Work").await;
            let add = async |rule: Rule| crate::rules::save(&b.session, rule).await.unwrap().id;
            let first = add(rule(0, "from:shop", &[RuleAction::Archive])).await;
            let second = add(Rule {
                stop: true,
                ..rule(0, "subject:offer", &[move_to(work)])
            })
            .await;
            let third = add(rule(
                0,
                "in:anywhere",
                &[RuleAction::Star, RuleAction::Trash],
            ))
            .await;
            b.server.deliver("INBOX", mail(SHOP, "Offer 1", "Buy"));
            b.server.deliver("INBOX", mail(SHOP, "News 1", "Read"));
            rest(&mut b).await;
            // Archived by the first, moved by the second, and the third was not asked.
            assert_eq!(
                find(&b.server, "Offer 1"),
                (vec!["Work".into()], Flags::empty()),
                "{style:?}"
            );
            assert_eq!(
                find(&b.server, "News 1"),
                (vec!["Trash".into()], Flags::FLAGGED),
                "{style:?}"
            );

            // In another order, the same filters mean something else.
            let order = pr_types::api::ReorderRulesReq {
                rule_ids: vec![third, second, first],
            };
            crate::rules::reorder(&b.session, order).await.unwrap();
            b.server.deliver("INBOX", mail(SHOP, "Offer 2", "Buy"));
            rest(&mut b).await;
            assert_eq!(
                find(&b.server, "Offer 2"),
                (vec!["Trash".into()], Flags::FLAGGED),
                "{style:?}"
            );
        }
    });
}

#[test]
fn filters_that_are_off_or_not_understood_or_for_somebody_else_are_left_out() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        let server = FakeServer::new(Style::Labels);
        let other = second_account(&b, &server).await;
        let store = &b.session.store;
        for bad in [
            Rule {
                enabled: false,
                ..rule(0, "from:shop", &[RuleAction::Trash])
            },
            Rule {
                account_id: Some(other),
                ..rule(0, "from:shop", &[RuleAction::Star])
            },
            // From an older version, or damaged.
            rule(0, "after:gibberish", &[RuleAction::Trash]),
            rule(0, "", &[RuleAction::Trash]),
            // Its folder was deleted, but the rest can be done.
            rule(
                0,
                "from:shop",
                &[move_to(MailboxId(9999)), RuleAction::Important],
            ),
        ] {
            store.save_rule(bad).await.unwrap();
        }
        b.server.deliver("INBOX", mail(SHOP, "Offer", "Buy"));
        server.deliver("INBOX", mail(SHOP, "Offer", "Buy"));
        rest(&mut b).await;
        assert_eq!(
            find(&b.server, "Offer"),
            (vec!["INBOX".into()], Flags::empty())
        );
        b.until("the other account is done", || async {
            find(&server, "Offer").1 == Flags::FLAGGED
        })
        .await;
        assert!(b.row("Offer").await.unwrap().important);
    });
}

#[test]
fn mail_that_was_there_before_is_not_new() {
    run(async {
        for style in BOTH {
            let server = FakeServer::new(style).with(|o| o.page = 10);
            for n in 0..35 {
                server.deliver("INBOX", mail(SHOP, &format!("Offer {n}"), "Buy"));
            }
            let mut b = Bench::idle(server).await;
            save(&b, "from:shop", &[RuleAction::Trash]).await;
            let mut ears = Ears::new(&b);
            b.session.begin().await.unwrap();
            b.settled().await;
            assert_eq!(b.server.messages("INBOX").len(), 35, "{style:?}");

            // Nor what another device puts back into the inbox, or a server that starts from scratch.
            b.server
                .deliver_at("Archive", mail(SHOP, "Old offer", "Buy"), last_month(0));
            b.settled().await;
            let old = b.server.messages("Archive")[0].id;
            b.server.move_to(old, "INBOX");
            b.settled().await;
            if style == Style::Folders {
                b.server.renumber("INBOX");
                b.settled().await;
            }
            assert_eq!(b.server.messages("INBOX").len(), 36, "{style:?}");
            assert!(b.server.messages("Trash").is_empty(), "{style:?}");
            assert_eq!(ears.heard().await, [], "{style:?}");
        }
    });
}

#[test]
fn mail_from_a_blocked_sender_goes_to_junk_without_a_word() {
    run(async {
        for style in BOTH {
            let mut b = Bench::new(FakeServer::new(style)).await;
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
            for sender in ["news@shop.example", "@spam.example"] {
                b.session.store.block_sender(sender, true).await.unwrap();
            }
            // Somebody whom the user wants to hear although the rest of the company is blocked.
            b.session
                .store
                .block_sender("ann@spam.example", false)
                .await
                .unwrap();
            let mut ears = Ears::new(&b);
            let account = b.account();
            overnight(&b, &account, &b.server, || {
                b.server
                    .deliver("INBOX", mail("Shop <NEWS@Shop.example>", "Offer", "Buy"));
                b.server
                    .deliver("INBOX", mail("X <x@spam.example>", "Spam", "Buy"));
                b.server
                    .deliver("INBOX", mail("Ann <ann@spam.example>", "Hello", "Hi"));
            })
            .await;
            rest(&mut b).await;
            for subject in ["Offer", "Spam"] {
                assert_eq!(
                    find(&b.server, subject),
                    (
                        vec!["Junk".into()],
                        Flags::JUNK & find(&b.server, subject).1
                    )
                );
            }
            let (mailboxes, flags) = find(&b.server, "Hello");
            // Once it is on its way to Bob, it has that mark as well.
            assert_eq!(
                (mailboxes, flags - Flags::FORWARDED),
                (vec!["INBOX".into()], Flags::FLAGGED)
            );
            assert_eq!(ears.subjects().await, ["Hello"], "{style:?}");
            assert_eq!(posted(&b).await.len(), 1);
        }
    });
}

#[test]
fn a_muted_conversation_stays_silent_but_filters_still_apply() {
    run(async {
        for style in BOTH {
            let mut b = Bench::new(FakeServer::new(style)).await;
            save(&b, "from:ann", &[RuleAction::Star]).await;
            let first = mail(ANN, "Trip", "Where to?");
            let id = String::from_utf8_lossy(&first)
                .split("Message-ID: ")
                .nth(1)
                .unwrap()
                .split("\r\n")
                .next()
                .unwrap()
                .to_owned();
            b.server.deliver("INBOX", first);
            rest(&mut b).await;
            let trip = b.thread("Trip").await;
            b.act(trip, Action::Mute).await;
            b.settled().await;
            let mut ears = Ears::new(&b);
            let answer = String::from_utf8(mail(ANN, "Re: Trip", "To the sea").to_vec()).unwrap();
            b.server.deliver(
                "INBOX",
                answer.replacen(
                    "To:",
                    &format!("In-Reply-To: {id}\r\nReferences: {id}\r\nTo:"),
                    1,
                ),
            );
            rest(&mut b).await;
            assert_eq!(b.inbox().await, [""; 0], "{style:?}");
            let (places, flags) = find(&b.server, "Re: Trip");
            assert_eq!(
                (places, flags),
                (vec!["Archive".into()], Flags::FLAGGED),
                "{style:?}"
            );
            assert_eq!(ears.heard().await, []);
        }
    });
}

#[test]
fn mail_in_junk_is_left_alone() {
    run(async {
        for style in BOTH {
            let mut b = Bench::new(FakeServer::new(style)).await;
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
            let mut ears = Ears::new(&b);
            b.server.deliver("Junk", mail(SHOP, "Offer", "Buy"));
            rest(&mut b).await;
            assert_eq!(
                find(&b.server, "Offer"),
                (vec!["Junk".into()], Flags::empty()),
                "{style:?}"
            );
            assert_eq!(ears.heard().await, []);
            assert!(posted(&b).await.is_empty());
        }
    });
}

#[test]
fn a_filter_brings_back_what_never_belongs_into_junk() {
    run(async {
        for style in BOTH {
            let mut b = with_filter(style, async |_| {
                vec![RuleAction::NeverJunk, RuleAction::Star]
            })
            .await;
            let mut ears = Ears::new(&b);
            b.server.deliver("Junk", mail(SHOP, "Offer", "Buy"));
            b.server
                .deliver("Junk", mail("X <x@spam.example>", "Spam", "Buy"));
            b.until("it is back", || async {
                find(&b.server, "Offer").0 == ["INBOX"]
            })
            .await;
            rest(&mut b).await;
            assert_eq!(find(&b.server, "Offer").0, ["INBOX"], "{style:?}");
            assert_eq!(find(&b.server, "Spam").0, ["Junk"], "{style:?}");
            assert_eq!(ears.subjects().await, ["Offer"]);
        }
    });
}

#[test]
fn a_message_in_several_folders_is_one_message() {
    run(async {
        for style in BOTH {
            let mut b = with_filter(style, async |_| {
                vec![
                    RuleAction::Star,
                    RuleAction::Forward {
                        to: "bob@example.org".into(),
                    },
                ]
            })
            .await;
            let mut ears = Ears::new(&b);
            let raw = mail(SHOP, "Offer", "Buy");
            let account = b.account();
            overnight(&b, &account, &b.server, || {
                // Sorted into two folders by the server, and delivered twice.
                for mailbox in ["INBOX", "Work", "INBOX"] {
                    b.server.deliver(mailbox, raw.clone());
                }
            })
            .await;
            rest(&mut b).await;
            b.until("it is forwarded", || async { !posted(&b).await.is_empty() })
                .await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(posted(&b).await.len(), 1, "{style:?}");
            assert_eq!(ears.heard().await.len(), 1, "{style:?}");
            assert!(
                b.server
                    .messages("INBOX")
                    .iter()
                    .all(|m| m.flags.contains(Flags::FLAGGED)),
                "{style:?}"
            );
        }
    });
}

#[test]
fn two_accounts_get_mail_at_the_same_time() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        let server = FakeServer::new(Style::Labels);
        let other = second_account(&b, &server).await;
        // One filter for both, naming a folder of each, and one for the second alone.
        let both = [
            move_to(mailbox(&b, b.id, "Work").await),
            move_to(mailbox(&b, other, "Work").await),
        ];
        save(&b, "from:shop", &both).await;
        let own = Rule {
            account_id: Some(other),
            ..rule(0, "from:ann", &[RuleAction::Star])
        };
        crate::rules::save(&b.session, own).await.unwrap();
        let mut ears = Ears::new(&b);
        let (first, second) = (b.account(), b.session.account(other).unwrap());
        let fill = |server: &FakeServer| {
            for n in 0..40 {
                server.deliver("INBOX", mail(SHOP, &format!("Offer {n}"), "Buy"));
                server.deliver("INBOX", mail(ANN, &format!("Hello {n}"), "Hi"));
            }
        };
        tokio::join!(
            overnight(&b, &first, &b.server, || fill(&b.server)),
            overnight(&b, &second, &server, || fill(&server))
        );
        rest(&mut b).await;
        b.until("the other account is done", || async {
            b.session.store.queued_operations(None).await.unwrap() == 0
        })
        .await;
        for (s, flags) in [(&b.server, Flags::empty()), (&server, Flags::FLAGGED)] {
            assert_eq!(
                (s.messages("Work").len(), s.messages("INBOX").len()),
                (40, 40)
            );
            assert!(
                s.messages("INBOX")
                    .iter()
                    .all(|m| m.flags == flags && m.subject.starts_with("Hello"))
            );
        }
        let mut notes: Vec<_> = ears
            .heard()
            .await
            .into_iter()
            .map(|n| (n.account_id, n.more))
            .collect();
        notes.sort();
        assert_eq!(notes, [(b.id, 39), (other, 39)]);
        assert_eq!(b.session.store.list(INBOX, 0, 1).await.unwrap().total, 80);
    });
}

#[test]
fn what_the_user_does_in_the_meantime_counts() {
    run(async {
        for style in BOTH {
            let mut b = Bench::new(FakeServer::new(style)).await;
            let actions = [move_to(mailbox(&b, b.id, "Work").await), RuleAction::Star];
            save(&b, "marmalade", &actions).await;
            // The text does not come for now, so the filter has to wait.
            for _ in 0..5000 {
                b.server
                    .fault(Call::Fetch, Fault::Before(ErrorKind::RateLimited));
            }
            b.server
                .deliver("INBOX", mail(ANN, "Breakfast", "There is marmalade"));
            b.until("it is here", || async { b.inbox().await == ["Breakfast"] })
                .await;
            let id = b.row("Breakfast").await.unwrap().id;
            b.act(
                Target::Threads {
                    ids: vec![id],
                    view: Some(INBOX),
                },
                Action::Archive,
            )
            .await;
            assert!(find(&b.server, "Breakfast").1.is_empty());
            b.server.heal();
            rest(&mut b).await;
            b.until("the filter has seen the text", || async {
                find(&b.server, "Breakfast").1 == Flags::FLAGGED
            })
            .await;
            assert_eq!(find(&b.server, "Breakfast").0, ["Archive"], "{style:?}");
        }
    });
}
