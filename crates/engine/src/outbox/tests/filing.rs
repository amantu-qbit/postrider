//! The copy in Sent.

use super::super::habits::NOTE;
use super::*;
use crate::testing::server::mail;
use pr_store::AccountSettings;
use pr_types::{Flags, Incoming, MailboxRole, Outgoing};

/// From now on the server puts a copy into Sent and does not say so.
fn keeps_silently(server: &FakeServer) {
    let _ = server.clone().with(|o| o.saves_silently = true);
}

/// It has said that it keeps copies, but there is none yet.
async fn is_slow_to_keep(style: Style) -> Bench {
    let server = FakeServer::new(style).with(|o| o.saves_sent = true);
    let b = hasty(server).await;
    assert!(b.account().caps().auto_saves_sent);
    let _ = b.server.clone().with(|o| o.saves_sent = false);
    b
}

/// It files everything it was given to send, and says what it has made of it.
async fn over_jmap() -> Bench {
    let server = FakeServer::new(Style::Labels).with(|o| o.saves_sent = true);
    let b = hasty(server).await;
    let mut config = b.session.store.account(b.id).await.unwrap().config;
    config.incoming = Incoming::Jmap {
        session_url: "https://mail.example.com/jmap".into(),
        username: "me@example.com".into(),
    };
    config.outgoing = Outgoing::SameAsIncoming;
    let new = AccountSettings {
        config: Some(config),
        ..AccountSettings::default()
    };
    b.session.store.update_account(b.id, new).await.unwrap();
    b
}

/// The hidden recipients that the messages in Sent speak of.
fn hidden(b: &Bench) -> Vec<Vec<String>> {
    let bcc = |id| {
        let raw = b.server.raw(id).unwrap();
        let all = pr_mime::parse_headers(&raw).bcc.into_iter();
        all.map(|a| a.email).collect()
    };
    let all = b.server.messages("Sent").into_iter();
    all.map(|m| bcc(m.id)).collect()
}

async fn habit(b: &Bench) -> Option<String> {
    b.session.store.note(Some(b.id), NOTE).await.unwrap()
}

/// How often a copy was uploaded into Sent. Those of drafts go elsewhere.
fn uploads(b: &Bench) -> usize {
    let journal = b.server.journal();
    let is_upload = |line: &&str| line.contains("apply append") && line.contains(" to Sent,");
    journal.lines().filter(is_upload).count()
}

/// What is in Sent on the server, and whether it was read.
fn filed(b: &Bench) -> Vec<(String, bool)> {
    let all = b.server.messages("Sent").into_iter();
    let mut all: Vec<_> = all
        .map(|m| (m.subject, m.flags.contains(Flags::SEEN)))
        .collect();
    all.sort();
    all
}

fn seen<S: AsRef<str>>(all: &[S]) -> Vec<(String, bool)> {
    all.iter().map(|s| (s.as_ref().to_owned(), true)).collect()
}

#[test]
fn the_first_message_shows_whether_the_server_keeps_copies() {
    run(async {
        for style in BOTH {
            for keeps in [false, true] {
                // It does not say either that there is something new in Sent. Hardly any server does.
                let server = FakeServer::new(style).with(|o| o.push = !keeps);
                let b = hasty(server).await;
                if keeps {
                    keeps_silently(&b.server);
                }
                let expected = if keeps { "yes" } else { "no" };
                let mut all = Vec::new();
                loop {
                    let subject = format!("n {}", all.len());
                    sent(&b, &[ANN], &subject).await;
                    at_rest(&b).await;
                    all.push(subject);
                    assert_eq!(filed(&b), seen(&all), "{style:?} {keeps}");
                    let known = async {
                        while habit(&b).await.as_deref() != Some(expected) {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    };
                    if tokio::time::timeout(Duration::from_secs(1), known)
                        .await
                        .is_ok()
                    {
                        break;
                    }
                    // A sync has found the copy before anybody looked for it. The next one will show.
                    assert!(keeps && all.len() < 10, "{style:?}");
                }

                let last = "n last".to_owned();
                sent(&b, &[ANN], &last).await;
                at_rest(&b).await;
                all.push(last);
                assert_eq!(filed(&b), seen(&all), "{style:?} {keeps}");
                all.reverse();
                assert_eq!(b.subjects(b.role(MailboxRole::Sent)).await, all);
            }
        }
    });
}

#[test]
fn a_server_that_says_it_keeps_a_copy_is_given_time() {
    run(async {
        for style in BOTH {
            let b = is_slow_to_keep(style).await;
            sent(&b, &[ANN], "Lunch").await;
            b.until("it is sent", || async { b.server.submitted().len() == 1 })
                .await;
            // Five minutes.
            tokio::time::sleep(Duration::from_millis(1500)).await;
            assert!(filed(&b).is_empty(), "{style:?}");
            assert_eq!(b.session.store.unfiled().await.unwrap().len(), 1);
            let copy = b.server.submitted().remove(0).raw;
            let id = b.server.deliver("Sent", copy);
            b.server.flag(id, Flags::SEEN, Flags::empty());
            at_rest(&b).await;
            assert_eq!(filed(&b), seen(&["Lunch"]));
            assert_eq!(b.subjects(b.role(MailboxRole::Sent)).await, ["Lunch"]);
        }
    });
}

#[test]
fn a_promise_that_is_not_kept_does_not_lose_the_copy() {
    run(async {
        let b = is_slow_to_keep(Style::Folders).await;
        sent(&b, &[ANN], "Lunch").await;
        // Ten minutes are three seconds here.
        at_rest(&b).await;
        assert_eq!(filed(&b), seen(&["Lunch"]));
    });
}

#[test]
fn a_copy_is_filed_after_a_restart_at_any_moment() {
    run(async {
        for style in BOTH {
            for keeps in [false, true] {
                let mut b = hasty(FakeServer::new(style)).await;
                if keeps {
                    keeps_silently(&b.server);
                }
                for n in 0..8u64 {
                    sent(&b, &[ANN], &format!("n {n}")).await;
                    let count = || async { b.server.submitted().len() as u64 == n + 1 };
                    b.until("it is sent", count).await;
                    tokio::time::sleep(Duration::from_millis(n * 9)).await;
                    b.restart().await;
                    undo_period(&mut b, 0);
                }
                at_rest(&b).await;
                let all: Vec<String> = (0..8).map(|n| format!("n {n}")).collect();
                let all: Vec<&str> = all.iter().map(String::as_str).collect();
                assert_eq!(filed(&b), seen(&all), "{style:?} {keeps}");
            }
        }
    });
}

/// It has asked the server before the message was there, and ends long after we have looked for the copy.
#[test]
fn a_slow_sync_proves_nothing_about_what_was_sent_since() {
    run(async {
        for style in BOTH {
            let b = hasty(FakeServer::new(style)).await;
            keeps_silently(&b.server);
            let (account, store) = (b.account(), &b.session.store);
            let turn = account.turn().await;
            let boxes = store.stored_mailboxes(b.id).await.unwrap();
            let boxes: Vec<_> = boxes.into_iter().map(|b| b.remote).collect();
            let scopes = account.link.provider.scopes(&boxes);
            let sent_mail = boxes
                .iter()
                .find(|m| m.role == Some(MailboxRole::Sent))
                .map(|m| m.remote_id.as_str())
                .unwrap();
            let has_it = |s: &&pr_types::SyncScope| s.mailboxes.iter().any(|m| m == sent_mail);
            let pass = store
                .begin_sync(b.id, scopes.iter().find(has_it).unwrap())
                .await
                .unwrap();
            sent(&b, &[ANN], "Lunch").await;
            until_submitted(&b, 1).await;
            // Longer than all looks together, and into another second.
            tokio::time::sleep(Duration::from_millis(1400)).await;
            store.end_sync(&pass, false).await.unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
            assert_eq!(store.unfiled().await.unwrap().len(), 1);
            drop(turn);
            at_rest(&b).await;
            assert_eq!(filed(&b), seen(&["Lunch"]), "{style:?}");
            assert_eq!(uploads(&b), 0, "{style:?}");
        }
    });
}

#[test]
fn what_the_user_says_about_a_message_shows_nothing_about_the_server() {
    run(async {
        for (style, restarts) in BOTH.into_iter().zip([false, true]) {
            let mut b = hasty(FakeServer::new(style)).await;
            keeps_silently(&b.server);
            // It has never got that far.
            b.server
                .fault(Call::Submit, Fault::Before(ErrorKind::Uncertain));
            let id = sent(&b, &[ANN], "first").await;
            until(&b, id, OutboxState::Uncertain).await;
            settle(&b.session, by(id)).await.unwrap();
            if restarts {
                b.restart().await;
                undo_period(&mut b, 0);
            }
            at_rest(&b).await;
            assert_eq!(filed(&b), seen(&["first"]), "{style:?}");
            assert_eq!(habit(&b).await, None, "{style:?}");
            sent(&b, &[ANN], "second").await;
            at_rest(&b).await;
            assert_eq!(filed(&b), seen(&["first", "second"]), "{style:?}");
        }
    });
}

/// With the first message it was slow, or the user has changed a setting there since then.
#[test]
fn a_server_that_keeps_copies_after_all_is_found_out() {
    run(async {
        for style in BOTH {
            for is_slow in [false, true] {
                let b = hasty(FakeServer::new(style)).await;
                sent(&b, &[ANN], "first").await;
                at_rest(&b).await;
                b.until("it is known", || async { habit(&b).await.is_some() })
                    .await;
                assert_eq!(habit(&b).await.as_deref(), Some("no"));
                keeps_silently(&b.server);
                if is_slow {
                    let copy = b.server.submitted().remove(0).raw;
                    let id = b.server.deliver("Sent", copy);
                    b.server.flag(id, Flags::SEEN, Flags::empty());
                    settled(&b).await;
                }
                for subject in ["second", "third", "fourth"] {
                    sent(&b, &[ANN], subject).await;
                    at_rest(&b).await;
                }
                let mut there = filed(&b);
                let all = there.len();
                there.dedup();
                let once = seen(&["first", "fourth", "second", "third"]);
                assert_eq!(there, once, "{style:?} {is_slow}");
                // Nobody can know it before there are two copies of one of them. If a sync is faster than we
                // are, that never happens.
                assert!(
                    all == 5 || all == 4 && !is_slow,
                    "{style:?} {is_slow} {all}"
                );
                if all == 5 && habit(&b).await.as_deref() == Some("no") {
                    // They are looked for when the next message is sent, and these are of the last one.
                    sent(&b, &[ANN], "fifth").await;
                    at_rest(&b).await;
                }
                let expected = if all == 5 { "yes" } else { "no" };
                assert_eq!(habit(&b).await.as_deref(), Some(expected));
                // Whoever looks at a conversation sees each message once.
                for row in b.list(b.role(MailboxRole::Sent)).await {
                    assert_eq!(row.message_count, 1, "{}", row.subject);
                }
            }
        }
    });
}

#[test]
fn without_a_connection_nothing_is_uploaded_before_we_have_looked() {
    run(async {
        for style in BOTH {
            let mut b = hasty(FakeServer::new(style)).await;
            keeps_silently(&b.server);
            sent(&b, &[ANN], "Lunch").await;
            b.until("it is sent", || async { b.server.submitted().len() == 1 })
                .await;
            b.server.offline(true);
            // Longer than all looks together.
            tokio::time::sleep(Duration::from_millis(400)).await;
            b.restart().await;
            tokio::time::sleep(Duration::from_millis(400)).await;
            b.server.offline(false);
            at_rest(&b).await;
            assert_eq!(filed(&b), seen(&["Lunch"]), "{style:?}");
        }
    });
}

#[test]
fn without_a_mailbox_for_sent_mail_the_message_is_not_lost() {
    run(async {
        let server = FakeServer::new(Style::Folders);
        server.drop_mailbox("Sent");
        let b = hasty(server).await;
        sent(&b, &[ANN], "Lunch").await;
        at_rest(&b).await;
        let row = b.row("Lunch").await.expect("it can be found");
        let there = b.server.mailboxes().into_iter();
        let copies: usize = there.map(|m| b.server.subjects(&m).len()).sum();
        assert_eq!((copies, row.message_count), (1, 1));
    });
}

#[test]
fn of_mail_from_a_drop_box_the_copy_stays_on_this_device() {
    run(async {
        let server = FakeServer::drop_box();
        server.deliver("INBOX", mail("Ann <ann@example.org>", "Lunch", "Today?"));
        let mut b = Bench::drop_box(server, None).await;
        b.session.begin().await.unwrap();
        undo_period(&mut b, 0);
        b.until("the question is here", || async {
            b.row("Lunch").await.is_some()
        })
        .await;
        let lunch = b.row("Lunch").await.unwrap();
        let question = b.session.store.thread(lunch.id).await.unwrap();
        let mut answer = draft(&b, &[ANN], "Re: Lunch").await;
        answer.kind = DraftKind::Reply;
        answer.related = Some(question.detail.messages[0].id);
        answer.thread_id = Some(lunch.id);
        send(&b.session, request(answer)).await.unwrap();
        sent(&b, &[BOB], "Dinner").await;
        for restarts in [false, true] {
            if restarts {
                b.restart().await;
            }
            b.until("both are filed", || async {
                let sent = b.list(b.role(MailboxRole::Sent)).await;
                let left = b.session.store.unfiled().await.unwrap().len();
                sent.len() == 2 && left == 0 && list(&b.session).await.unwrap().is_empty()
            })
            .await;
            // What was answered and the answer belong together.
            let row = b.row("Lunch").await.unwrap();
            assert_eq!((row.message_count, row.unread_count), (2, 1));
            assert_eq!(b.row("Dinner").await.unwrap().unread_count, 0);
        }
        assert_eq!(b.server.count(Call::Apply), 0, "there is no place for it");
        assert_eq!(b.server.subjects("INBOX"), ["Lunch"]);
        assert_eq!(b.server.submitted().len(), 2);
    });
}

#[test]
fn what_the_server_has_filed_is_replaced_if_it_does_not_name_everybody() {
    run(async {
        let b = over_jmap().await;
        let mut one = draft(&b, &[ANN], "one").await;
        one.bcc = people(&[BOB]);
        send(&b.session, request(one)).await.unwrap();
        sent(&b, &[ANN], "two").await;
        at_rest(&b).await;
        b.until("ours is there", || async { hidden(&b).concat() == [BOB] })
            .await;
        settled(&b).await;
        assert_eq!(filed(&b), seen(&["one", "two"]));
        let sent = b.role(MailboxRole::Sent);
        assert_eq!(b.subjects(sent.clone()).await, ["two", "one"]);
        let row = b.list(sent).await.pop().unwrap();
        assert_eq!(row.message_count, 1);
        let shown = b.session.store.thread(row.id).await.unwrap().detail;
        assert_eq!(shown.messages[0].bcc, people(&[BOB]));
        for m in b.server.submitted() {
            let raw = String::from_utf8_lossy(&m.raw).into_owned();
            assert!(!raw.contains(BOB), "{raw}");
        }
        // Only the message that needs it is uploaded.
        assert_eq!(uploads(&b), 1);
    });
}

#[test]
fn of_a_message_with_several_copies_one_is_kept() {
    run(async {
        for restarts in [false, true] {
            let mut b = over_jmap().await;
            if restarts {
                // The third one goes out in another life.
                for _ in 0..2 {
                    b.server.fault(Call::Submit, Fault::Hold(open_gate()));
                }
                b.server
                    .fault(Call::Submit, Fault::Before(ErrorKind::RateLimited));
            }
            let (all, hidden_ones) = ([ANN, BOB, CAT], [BOB, CAT]);
            let id = copies_to(&b.session, b.id, &all, &hidden_ones, "Secret").await;
            if restarts {
                until(&b, id, OutboxState::Waiting).await;
                b.restart().await;
                undo_period(&mut b, 0);
                send_now(&b.session, by(id)).await.unwrap();
            }
            at_rest(&b).await;
            let ours = [BOB.to_owned(), CAT.to_owned()];
            b.until("only ours is there", || async {
                hidden(&b) == [ours.clone()]
            })
            .await;
            settled(&b).await;
            assert_eq!(received(&b.server).len(), 3);
            assert_eq!(filed(&b), seen(&["Secret"]), "{restarts}");
            assert_eq!(b.subjects(b.role(MailboxRole::Sent)).await, ["Secret"]);
        }
    });
}

#[test]
fn a_message_counts_as_sent_even_if_the_filed_one_cannot_be_replaced() {
    run(async {
        for fault in [
            Fault::Before(ErrorKind::Permission),
            Fault::After(ErrorKind::Network),
        ] {
            let mut b = over_jmap().await;
            let mut ears = Ears::of(&mut b);
            let mut one = draft(&b, &[ANN], "one").await;
            one.bcc = people(&[BOB]);
            b.server.fault(Call::Apply, fault);
            send(&b.session, request(one)).await.unwrap();
            at_rest(&b).await;
            assert_eq!(b.server.submitted().len(), 1);
            assert_eq!(filed(&b), seen(&["one"]));
            assert_eq!(ears.all().await, []);
        }
    });
}
