//! When the user is told of new mail, and when not.

use super::super::telling::STALLED;
use super::super::{News, announce};
use super::*;
use crate::notify::{Headline, send_failed, snoozes_ended};
use crate::testing::INBOX;
use pr_store::Woken;
use pr_types::api::{
    Action, NotificationMode, OutboxItem, OutboxState, RuleAction, Settings, Target,
};
use pr_types::{Address, Flags, MessageHeaders, OutboxId, SyncScope, ThreadId, Timestamp};
use std::time::Instant;

fn set(b: &Bench, change: impl FnOnce(&mut Settings)) {
    let mut settings = (*b.session.settings()).clone();
    change(&mut settings);
    b.session.set_settings(settings);
}

#[test]
fn a_new_message_is_announced_once() {
    run(async {
        for style in BOTH {
            let mut b = Bench::new(FakeServer::new(style)).await;
            let mut ears = Ears::new(&b);
            let sound = matches!(style, Style::Folders);
            set(&b, |s| s.notification_sound = sound);
            b.server
                .deliver("INBOX", mail(ANN, "Trip", "Where to?\r\n\r\nTo the sea"));
            rest(&mut b).await;
            let note = Note {
                kind: NotifyKind::NewMail,
                account_id: b.id,
                title: "Ann Example".into(),
                body: "Trip\nWhere to? To the sea".into(),
                more: 0,
                sound,
            };
            let heard = ears.heard().await;
            // The beginning of the text is there if the server sends it along.
            assert!(
                heard == [note.clone()]
                    || heard
                        == [Note {
                            body: "Trip".into(),
                            ..note
                        }],
                "{style:?}: {heard:?}"
            );
            // Whatever happens to it later is no news.
            let id = b.server.messages("INBOX")[0].id;
            b.server.flag(id, Flags::FLAGGED, Flags::empty());
            b.settled().await;
            b.server.flag(id, Flags::SEEN, Flags::empty());
            b.settled().await;
            b.server.flag(id, Flags::empty(), Flags::SEEN);
            rest(&mut b).await;
            assert_eq!(ears.heard().await, []);
        }
    });
}

/// Whoever writes down notifications gets nothing that was encrypted.
#[test]
fn an_encrypted_message_is_announced_as_that() {
    run(async {
        for style in BOTH {
            let mut b = Bench::new(FakeServer::new(style)).await;
            let mut ears = Ears::new(&b);
            for (subject, said) in [("[...]", "Encrypted message"), ("Tuesday", "Tuesday")] {
                let head = format!(
                    "From: {ANN}\r\nTo: me@example.com\r\nSubject: {subject}\r\nMIME-Version: 1.0\r\n\
                     Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=b\r\n\r\n"
                );
                let parts = "--b\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n\
                             --b\r\nContent-Type: application/octet-stream\r\n\r\n\
                             -----BEGIN PGP MESSAGE-----\r\n\r\nAAAA\r\n-----END PGP MESSAGE-----\r\n--b--\r\n";
                b.server.deliver("INBOX", format!("{head}{parts}"));
                rest(&mut b).await;
                let heard = ears.heard().await;
                let [note] = &heard[..] else {
                    panic!("{style:?}: {heard:?}")
                };
                assert_eq!(
                    (note.title.as_str(), note.body.as_str()),
                    ("Ann Example", said),
                    "{style:?}"
                );
            }
        }
    });
}

#[test]
fn a_mailing_list_overnight_is_one_notification() {
    run(async {
        for style in BOTH {
            let mut b = Bench::new(FakeServer::new(style)).await;
            let mut ears = Ears::new(&b);
            let (account, now) = (b.account(), b.session.now());
            overnight(&b, &account, &b.server, || {
                for n in 0..300 {
                    // The newest one is somewhere in the middle.
                    let at = now - 3600 + if n == 123 { 3599 } else { n };
                    b.server
                        .deliver_at("INBOX", mail(ANN, &format!("Letter {n}"), "Hi"), at);
                }
            })
            .await;
            rest(&mut b).await;
            let heard = ears.heard().await;
            let [note] = &heard[..] else {
                panic!("{style:?}: {heard:?}")
            };
            assert!(
                note.more == 299 && note.body.starts_with("Letter 123"),
                "{style:?}: {note:?}"
            );
        }
    });
}

/// A headline without a message.
fn headline(at: Timestamp) -> News {
    let from = Address::new(Some("Ann"), "ann@example.org");
    let headers = MessageHeaders {
        from: vec![from],
        subject: format!("Letter {at}"),
        ..MessageHeaders::default()
    };
    let headline = Headline::new(ThreadId(1), at, &headers);
    News {
        newest: Some(headline),
        count: 1,
    }
}

fn scope(id: &str) -> SyncScope {
    SyncScope {
        id: id.into(),
        mailboxes: vec![id.into()],
        rank: 0,
        poll: None,
    }
}

#[test]
fn a_sync_in_several_steps_is_announced_at_its_end() {
    run(async {
        let b = Bench::new(FakeServer::new(Style::Folders)).await;
        let (s, a, inbox) = (&b.session, b.account(), scope("INBOX"));
        let desk = s.arrivals.desk(b.id);
        let mut ears = Ears::new(&b);
        // An archive that is being downloaded in the background brings nothing new and does not matter.
        announce(s, &a, &scope("Archive"), News::default(), true).await;
        for at in 1..=3 {
            desk.lock().syncing = true;
            announce(s, &a, &inbox, headline(at), true).await;
            assert_eq!(ears.heard().await, []);
        }
        desk.lock().syncing = true;
        announce(s, &a, &inbox, News::default(), false).await;
        let heard = ears.heard().await;
        assert_eq!(
            heard
                .iter()
                .map(|n| (n.body.as_str(), n.more))
                .collect::<Vec<_>>(),
            [("Letter 3", 2)]
        );

        // If the end does not come, the user hears of it anyway, but not of every single one.
        let start = Instant::now();
        desk.lock().syncing = true;
        announce(s, &a, &inbox, headline(4), true).await;
        desk.lock().syncing = true;
        announce(s, &a, &inbox, headline(5), true).await;
        b.until("the user is told", || async { desk.lock().news.count == 0 })
            .await;
        assert!(start.elapsed() >= s.pace(STALLED), "{:?}", start.elapsed());
        assert_eq!(ears.subjects().await, ["Letter 5"]);
        // Nor does anything else hang on it: the next sync of another mailbox is announced at its end.
        desk.lock().unfinished.clear();
        announce(s, &a, &scope("Work"), headline(6), false).await;
        assert_eq!(ears.subjects().await, ["Letter 6"]);
    });
}

#[test]
fn only_mail_that_waits_for_the_user_is_worth_a_notification() {
    run(async {
        for style in BOTH {
            let mut b = Bench::new(FakeServer::new(style)).await;
            save(&b, "subject:quiet", &[RuleAction::Quiet]).await;
            save(&b, "subject:done", &[RuleAction::MarkRead]).await;
            save(&b, "subject:away", &[RuleAction::Archive]).await;
            let mut ears = Ears::new(&b);
            let account = b.account();
            overnight(&b, &account, &b.server, || {
                for subject in ["Quiet", "Done", "Away"] {
                    b.server.deliver("INBOX", mail(ANN, subject, "Hi"));
                }
                // Read on the telephone, and written by the user.
                let read = b.server.deliver("INBOX", mail(ANN, "Read", "Hi"));
                b.server.flag(read, Flags::SEEN, Flags::empty());
                b.server
                    .deliver("INBOX", mail("Me <ME@example.com>", "To myself", "Hi"));
                b.server
                    .deliver("Work", mail(ANN, "Sorted by the server", "Hi"));
            })
            .await;
            rest(&mut b).await;
            assert_eq!(ears.heard().await, [], "{style:?}");
            assert_eq!(b.inbox().await.len(), 4, "{style:?}");
        }
    });
}

#[test]
fn the_settings_say_what_is_announced() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        let list = |subject: &str| {
            let raw = String::from_utf8(mail(SHOP, subject, "Buy").to_vec()).unwrap();
            raw.replacen("To:", "List-Id: <list.shop.example>\r\nList-Unsubscribe: <https://shop.example/u>\r\nPrecedence: bulk\r\nTo:", 1)
        };
        let mut ears = Ears::new(&b);
        let mut n = 0;
        for (mode, tabs, expected) in [
            (NotificationMode::All, true, vec!["list", "person"]),
            (NotificationMode::Primary, true, vec!["person"]),
            (NotificationMode::Primary, false, vec!["list", "person"]),
            (NotificationMode::Off, false, vec![]),
        ] {
            set(&b, |s| (s.notifications, s.category_tabs) = (mode, tabs));
            n += 1;
            let mut heard = Vec::new();
            for (kind, raw) in [
                ("list", list(&format!("Offer {n}")).into()),
                ("person", mail(ANN, &format!("Hi {n}"), "Hi")),
            ] {
                b.server.deliver("INBOX", raw);
                rest(&mut b).await;
                heard.extend(ears.heard().await.iter().map(|_| kind));
            }
            assert_eq!(heard, expected, "{mode:?}, tabs: {tabs}");
        }
        assert_ne!(
            b.row("Offer 1").await.unwrap().category,
            pr_types::Category::Primary
        );

        // A filter can say in which tab a message belongs, and then that counts.
        set(&b, |s| {
            (s.notifications, s.category_tabs) = (NotificationMode::Primary, true)
        });
        save(
            &b,
            "from:shop",
            &[RuleAction::SetCategory {
                category: pr_types::Category::Primary,
            }],
        )
        .await;
        b.server.deliver("INBOX", list("Last offer"));
        rest(&mut b).await;
        assert_eq!(ears.subjects().await, ["Last offer"]);

        // The user has the last word about a conversation.
        let id = b.row("Last offer").await.unwrap().id;
        let (ids, category) = (vec![id], pr_types::Category::Promotions);
        let choice = Action::SetCategory {
            category,
            always: false,
        };
        b.act(Target::Threads { ids, view: None }, choice).await;
        b.settled().await;
        let first = b.server.messages("INBOX").pop().unwrap();
        let first = first.message_id.unwrap();
        let answer = format!("In-Reply-To: <{}>\r\nTo:", first.trim_matches(['<', '>']));
        let raw = list("Re: Last offer").replacen("To:", &answer, 1);
        b.server.deliver("INBOX", raw);
        rest(&mut b).await;
        let all = b.list(INBOX).await;
        let offer = all.iter().find(|t| t.id == id).unwrap();
        assert_eq!((offer.message_count, offer.category), (2, category));
        assert_eq!(ears.heard().await, []);
    });
}

#[test]
fn nothing_is_given_away_while_the_interface_is_locked_or_the_user_wants_it_so() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Labels)).await;
        let mut ears = Ears::new(&b);
        for shut in [true, false] {
            b.session.shut(shut);
            set(&b, |s| s.notification_content = shut);
            b.server
                .deliver("INBOX", mail(ANN, "Secret", "Do not tell"));
            rest(&mut b).await;
            let heard = ears.heard().await;
            let [note] = &heard[..] else {
                panic!("{heard:?}")
            };
            assert_eq!((note.title.as_str(), note.body.as_str()), ("New mail", ""));
        }
    });
}

#[test]
fn snoozed_conversations_come_back_with_one_notification_for_each_account() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        for n in 1..=3 {
            b.server
                .deliver("INBOX", mail(ANN, &format!("Letter {n}"), "Hi"));
        }
        rest(&mut b).await;
        let ids = b.list(INBOX).await.iter().map(|t| t.id).collect();
        let until = b.session.now() + 60;
        b.act(
            pr_types::api::Target::Threads {
                ids,
                view: Some(INBOX),
            },
            Action::Snooze { until },
        )
        .await;
        assert!(b.inbox().await.is_empty());
        let mut ears = Ears::new(&b);
        let (woken, changes) = b.session.store.wake(until).await.unwrap();
        b.session.tell(changes);
        assert_eq!(woken.len(), 3);
        let elsewhere = Woken {
            account_id: AccountId(9),
            from: Address::default(),
            ..woken[0].clone()
        };
        let all: Vec<Woken> = woken.into_iter().chain([elsewhere]).collect();
        snoozes_ended(&b.session, all.clone());
        let heard = ears.heard().await;
        let heard: Vec<_> = heard
            .iter()
            .map(|n| (n.kind, n.account_id, n.title.as_str(), n.more))
            .collect();
        assert_eq!(
            heard,
            [
                (NotifyKind::SnoozeEnded, b.id, "Ann Example", 2),
                (NotifyKind::SnoozeEnded, AccountId(9), "Snoozed mail", 0)
            ]
        );
        // Off is off.
        set(&b, |s| s.notifications = NotificationMode::Off);
        snoozes_ended(&b.session, all);
        assert_eq!(ears.heard().await, []);
    });
}

#[test]
fn in_quiet_hours_only_failed_sending_is_told_and_nothing_is_made_up_for() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        let mut ears = Ears::new(&b);
        // All day long, whatever the time is now.
        set(&b, |s| {
            (s.quiet_from, s.quiet_until) = (0, 24 * 60);
            s.notification_sound = true;
        });
        b.server.deliver("INBOX", mail(ANN, "Night", "Hi"));
        rest(&mut b).await;
        assert_eq!(ears.heard().await, []);

        let item = OutboxItem {
            id: OutboxId(1),
            account_id: b.id,
            thread_id: ThreadId(5),
            to: Vec::new(),
            subject: "Plans\r\nfor\u{202e} us".into(),
            state: OutboxState::Failed,
            send_at: 0,
            attempts: 3,
            error: Some(Error::invalid("The server does not accept it").into()),
            rejected: Vec::new(),
        };
        send_failed(&b.session, &item);
        set(&b, |s| s.notifications = NotificationMode::Off);
        let unclear = OutboxItem {
            state: OutboxState::Uncertain,
            error: None,
            ..item.clone()
        };
        send_failed(&b.session, &unclear);
        b.session.shut(true);
        send_failed(&b.session, &unclear);
        b.session.shut(false);
        let heard = ears.heard().await;
        assert!(heard.iter().all(|n| !n.sound), "{heard:?}");
        let heard: Vec<_> = heard
            .iter()
            .map(|n| (n.title.as_str(), n.body.as_str()))
            .collect();
        assert_eq!(
            heard,
            [
                (
                    "A message could not be sent",
                    "Plans for us\nThe server does not accept it"
                ),
                ("A message may not have been sent", "Plans for us"),
                ("A message could not be sent", ""),
            ]
        );

        // The next morning.
        set(&b, |s| {
            (s.quiet_from, s.quiet_until, s.notifications) = (0, 0, NotificationMode::All)
        });
        b.server.deliver("INBOX", mail(ANN, "Morning", "Hi"));
        rest(&mut b).await;
        let heard = ears.heard().await;
        assert!(
            heard.len() == 1
                && heard[0].body.starts_with("Morning")
                && heard[0].more == 0
                && heard[0].sound,
            "{heard:?}"
        );
    });
}
