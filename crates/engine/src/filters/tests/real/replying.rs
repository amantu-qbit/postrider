//! Automatic replies that arrive, next to filters that go on working.

use super::{LIMIT, Real, SERVERS, arrived, client, config, jmap, send, send_with, testbed};
use crate::accounts::{save_identity, set_vacation, vacation};
use crate::rules::tests::run;
use pr_testbed::{Server, Testbed, User, wait_until};
use pr_types::api::{AccountRef, Identity, SetVacationReq};
use pr_types::{ErrorKind, IdentityId, Result, Vacation};
use std::time::Duration;

fn away(message: &str) -> Vacation {
    Vacation {
        enabled: true,
        subject: "Away".into(),
        message: message.into(),
        ..Vacation::default()
    }
}

async fn set(c: &Real, vacation: Vacation) -> Result<()> {
    let account_id = c.id;
    set_vacation(
        &c.session,
        SetVacationReq {
            account_id,
            vacation,
        },
    )
    .await
}

async fn get(c: &Real) -> Vacation {
    let account_id = c.id;
    vacation(&c.session, AccountRef { account_id })
        .await
        .unwrap()
}

/// How many replies somebody has got. Some servers encode their text.
fn replies(tb: &Testbed, user: &User) -> usize {
    let mut imap = tb.imap(user);
    let folders = imap.folders().into_iter();
    let folders = folders.filter(|f| !f.has_attribute("\\Noselect"));
    let mut n = 0;
    for folder in folders.collect::<Vec<_>>() {
        for uid in imap.uids(&folder.name) {
            let raw = String::from_utf8_lossy(&imap.raw(&folder.name, uid)).into_owned();
            n += usize::from(raw.contains("Subject: Away"));
        }
    }
    n
}

#[test]
fn replies_and_filters_work_at_the_same_time() {
    let Some(tb) = testbed() else { return };
    run(async {
        for way in 0..3 {
            let server = SERVERS[way.min(1)];
            let [me, friend, last] =
                ["reply-me", "reply-friend", "reply-last"].map(|t| tb.user_on(server, t));
            tb.imap(&me).create("Work");
            // The mail server replies itself if it can, and that is another server than the one for filters.
            let config = if way == 2 {
                jmap(&tb, &me)
            } else {
                config(&tb, &me)
            };
            let mut computer = Real::with(&tb, &me, config).await;
            let work = computer.to_folder("Work").await;
            computer
                .save("work", "subject:one OR subject:two", &[work])
                .await;
            computer.agreed().await;
            let account = computer.session.store.account(computer.id).await.unwrap();
            assert!(account.caps.vacation);
            assert_eq!(get(&computer).await, Vacation::default());

            let reply = away("I am in the mountains.");
            set(&computer, reply.clone()).await.unwrap();
            assert_eq!(get(&computer).await, reply, "{server:?} {way}");
            // Whoever sets a reply is about to leave, and does not wait for anything else.
            let scripts = client(&tb, &me).list().await.unwrap();
            assert!(
                scripts.iter().any(|s| s.active && s.name == "postrider"),
                "{server:?} {way}: {scripts:?}"
            );
            computer.look().await;
            let rule = computer.rules().await.remove(0);
            assert!(rule.on_server, "{server:?} {way}: {rule:?}");
            // Another filter does not take the reply away.
            computer
                .save("star", "subject:one", &[pr_types::api::RuleAction::Star])
                .await;
            computer.agreed().await;
            assert_eq!(get(&computer).await, reply, "{server:?} {way}");
            computer.stop().await;

            send(&tb, &friend, &me, "one");
            let there = arrived(&tb, &me, &["one"]);
            assert_eq!(there["one"][0].0, "Work", "{server:?} {way}");
            assert!(
                there["one"][0].1.contains("\\Flagged"),
                "{server:?} {way}: {there:?}"
            );
            wait_until(LIMIT, &format!("a reply, {server:?} {way}"), || {
                (replies(&tb, &friend) == 1).then_some(())
            });

            computer.start().await;
            let off = Vacation {
                enabled: false,
                ..reply
            };
            set(&computer, off).await.unwrap();
            assert!(!get(&computer).await.enabled);
            computer.look().await;
            computer.stop().await;
            send(&tb, &last, &me, "two");
            let there = arrived(&tb, &me, &["two"]);
            assert_eq!(there["two"][0].0, "Work", "{server:?} {way}");
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert_eq!(replies(&tb, &last), 0);
            [&me, &friend, &last]
                .iter()
                .for_each(|user| tb.remove(user));
        }
    });
}

#[test]
fn every_address_of_the_user_gets_replies() {
    let Some(tb) = testbed() else { return };
    run(async {
        for server in SERVERS {
            let me = tb.user_on(server, "reply-me");
            let mut computer = Real::new(&tb, &me).await;
            computer.look().await;
            set(&computer, away("Back on Monday.")).await.unwrap();
            let mine = computer.session.store.account(computer.id).await.unwrap();
            let new = Identity {
                id: IdentityId(0),
                email: "Anna.Other@Example.net".into(),
                is_default: false,
                ..mine.identities[0].clone()
            };
            save_identity(&computer.session, new).await.unwrap();
            let there = client(&tb, &me);
            let is_known = async || {
                let script = there.get("postrider").await.unwrap_or_default();
                script
                    .to_ascii_lowercase()
                    .contains("anna.other@example.net")
            };
            computer.until("the server knows it", is_known).await;
            computer.stop().await;
            tb.remove(&me);
        }
    });
}

/// Whoever has set up a reply in the webmail sees it here, and it stays the webmail's.
#[test]
fn a_reply_of_another_program_is_shown() {
    let Some(tb) = testbed() else { return };
    run(async {
        for server in SERVERS {
            let me = tb.user_on(server, "reply-other");
            let there = client(&tb, &me);
            let script = "### Nextcloud Mail: Vacation Responder ### DON'T EDIT ###\r\n\
                require \"vacation\";\r\nvacation :days 4 :subject \"Gone\" \"I am at the sea\";\r\n";
            there.put("nextcloud", script).await.unwrap();
            there.activate(Some("nextcloud")).await.unwrap();
            let mut computer = Real::new(&tb, &me).await;
            computer.agreed().await;
            let shown = get(&computer).await;
            assert_eq!(
                (
                    shown.enabled,
                    shown.subject.as_str(),
                    shown.message.as_str()
                ),
                (true, "Gone", "I am at the sea")
            );
            let error = set(&computer, away("Mine.")).await.unwrap_err();
            assert_eq!(error.kind, ErrorKind::Conflict);
            assert!(error.message.contains("Nextcloud"), "{}", error.message);
            assert_eq!(there.get("nextcloud").await.unwrap(), script);
            let account = computer.session.account(computer.id).unwrap();
            assert!(account.status().error.is_none());
            computer.stop().await;
            tb.remove(&me);
        }
    });
}

/// The computer at work reads mail over IMAP and has the reply in our script. The one at home speaks JMAP, for
/// which this server has a reply of another kind.
#[test]
fn a_reply_that_was_set_over_another_protocol_is_seen_and_ends_when_it_is_switched_off() {
    let Some(tb) = testbed() else { return };
    run(async {
        let [me, friend] = ["reply-me", "reply-friend"].map(|t| tb.user_on(Server::Stalwart, t));
        let mut work = Real::new(&tb, &me).await;
        work.look().await;
        let reply = away("I am in the mountains.");
        set(&work, reply.clone()).await.unwrap();
        work.stop().await;

        let mut home = Real::with(&tb, &me, jmap(&tb, &me)).await;
        home.look().await;
        assert_eq!(get(&home).await, reply);
        let off = Vacation {
            enabled: false,
            ..reply.clone()
        };
        set(&home, off).await.unwrap();
        assert!(!get(&home).await.enabled);
        send(&tb, &friend, &me, "one");
        arrived(&tb, &me, &["one"]);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(replies(&tb, &friend), 0);

        // Another one is the only one.
        set(&home, away("Back on Monday.")).await.unwrap();
        assert_eq!(get(&home).await.message, "Back on Monday.");
        send(&tb, &friend, &me, "two");
        arrived(&tb, &me, &["two"]);
        wait_until(LIMIT, "a reply", || {
            (replies(&tb, &friend) == 1).then_some(())
        });
        home.stop().await;
        [&me, &friend].iter().for_each(|user| tb.remove(user));
    });
}

/// Or two programs answer each other, or everybody on a list hears that somebody is away.
#[test]
fn neither_lists_nor_programs_nor_the_user_get_replies() {
    let Some(tb) = testbed() else { return };
    run(async {
        for way in 0..3 {
            let server = SERVERS[way.min(1)];
            let [me, list, person] =
                ["reply-me", "reply-list", "reply-person"].map(|t| tb.user_on(server, t));
            let config = if way == 2 {
                jmap(&tb, &me)
            } else {
                config(&tb, &me)
            };
            let mut computer = Real::with(&tb, &me, config).await;
            computer.look().await;
            set(&computer, away("Back on Monday.")).await.unwrap();
            computer.look().await;
            computer.stop().await;
            send_with(&tb, &list, &me, "one", "List-Id: <all.example.net>\r\n");
            send_with(&tb, &list, &me, "two", "Auto-Submitted: auto-replied\r\n");
            send(&tb, &me, &me, "three");
            arrived(&tb, &me, &["one", "two", "three"]);
            // Whoever comes last has got a reply, so the others would have one as well.
            send(&tb, &person, &me, "four");
            wait_until(LIMIT, &format!("a reply, {server:?} {way}"), || {
                (replies(&tb, &person) == 1).then_some(())
            });
            assert_eq!(replies(&tb, &list), 0, "{server:?} {way}");
            assert_eq!(replies(&tb, &me), 0, "{server:?} {way}");
            [&me, &list, &person]
                .iter()
                .for_each(|user| tb.remove(user));
        }
    });
}

/// The testbed's smallest server has nothing of the kind.
#[test]
fn an_account_without_replies_says_who_could_help() {
    let Some(tb) = testbed() else { return };
    run(async {
        let me = tb.user_on(Server::Minimal, "reply-none");
        let mut computer = Real::new(&tb, &me).await;
        let account = computer.session.store.account(computer.id).await.unwrap();
        assert!(!account.caps.vacation);
        let error = set(&computer, away("Mine.")).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Unsupported);
        assert!(error.message.contains("website"), "{}", error.message);
        computer.stop().await;
        tb.remove(&me);
    });
}
