//! Texts that are on their way.

use super::{ANN, BOTH, last_month, letter, quick, run, with_letters};
use crate::testing::server::{Call, FakeServer, Fault, Style, mail};
use crate::testing::{Bench, in_time};
use pr_types::api::{Action, SyncPhase};
use pr_types::*;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

#[test]
fn texts_that_are_gone_do_not_hold_up_what_the_user_does() {
    run(async {
        for style in BOTH {
            // One of them alone used to take 6 s, which are 30 ms here.
            quick(Duration::from_millis(400), async || {
                let b = with_letters(style, 1).await;
                b.server.offline(true);
                b.until("offline", async || {
                    matches!(b.account().status().state, SyncPhase::Offline)
                })
                .await;
                let ids: Vec<u32> = (2..=21)
                    .map(|n| b.server.deliver("INBOX", letter(n)))
                    .collect();
                let (fetches, go) = (b.server.count(Call::Fetch), Arc::new(Notify::new()));
                b.server.fault(Call::Fetch, Fault::Hold(go.clone()));
                b.server.offline(false);
                b.until("their texts are being fetched", async || {
                    b.server.count(Call::Fetch) > fetches
                })
                .await;
                for id in ids {
                    b.server.delete(id); // on the phone
                }
                go.notify_one();
                let start = Instant::now();
                b.act(b.thread("Letter 1").await, Action::Star).await;
                b.until("the star is on the server", async || {
                    b.server
                        .messages("INBOX")
                        .iter()
                        .any(|m| m.flags.contains(Flags::FLAGGED))
                })
                .await;
                start.elapsed()
            })
            .await;
        }
    });
}

#[test]
fn a_text_that_was_moved_meanwhile_is_fetched_from_there_soon() {
    run(async {
        for style in BOTH {
            let b = with_letters(style, 1).await;
            b.server.offline(true);
            b.until("offline", async || {
                matches!(b.account().status().state, SyncPhase::Offline)
            })
            .await;
            let id = b.server.deliver("INBOX", letter(2));
            let (fetches, go) = (b.server.count(Call::Fetch), Arc::new(Notify::new()));
            b.server.fault(Call::Fetch, Fault::Hold(go.clone()));
            b.server.offline(false);
            b.until("its text is being fetched", async || {
                b.server.count(Call::Fetch) > fetches
            })
            .await;
            b.server.move_to(id, "Work"); // on the phone
            go.notify_one();
            let start = Instant::now();
            // Not an hour later.
            b.until("the text is here", async || {
                b.row("Letter 2").await.is_some()
                    && b.session
                        .store
                        .missing_bodies(b.id, i64::MIN, 10)
                        .await
                        .unwrap()
                        .is_empty()
                    && b.inbox().await.len() == 1
            })
            .await;
            println!("{style:?}: the text was there after {:?}", start.elapsed());
        }
    });
}

/// Somebody opens a message while the connection for urgent things is broken and the other one is not.
#[test]
fn a_text_that_could_not_be_had_follows_at_once() {
    run(async {
        for style in BOTH {
            let b = with_letters(style, 0).await;
            // The worker is kept from fetching it by itself.
            let fetches = b.server.count(Call::Fetch);
            b.server
                .fault(Call::Fetch, Fault::Before(ErrorKind::Internal));
            b.server.deliver("INBOX", letter(1));
            b.until("the worker has tried", async || {
                b.server.count(Call::Fetch) > fetches
            })
            .await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            let id = b
                .session
                .store
                .messages_after(None, None, MessageId(0), 1)
                .await
                .unwrap()[0];
            assert!(!b.session.store.message(id).await.unwrap().body_ready);
            b.server
                .fault(Call::Fetch, Fault::Before(ErrorKind::Network));
            let e = b.account().text(&b.session, id).await.unwrap_err();
            assert_eq!(e.kind, ErrorKind::Network);
            let start = Instant::now();
            // Not only when the worker looks for texts the next time, which is an hour later.
            b.until("the text is here", async || {
                b.session.store.message(id).await.unwrap().body_ready
            })
            .await;
            println!("{style:?}: the text was there after {:?}", start.elapsed());
        }
    });
}

#[test]
fn a_drop_box_is_emptied_although_it_keeps_one_message() {
    run(async {
        let server = FakeServer::drop_box();
        let ids: Vec<u32> = (1..=5)
            .map(|n| server.deliver_at("INBOX", letter(n), last_month(n)))
            .collect();
        server.keep(ids[1]);
        let mut b = Bench::drop_box(server, Some(14)).await;
        b.session.begin().await.unwrap();
        // The files, and also what is in them: whatever is fetched again has its two weeks from then on.
        let are_here = async || {
            b.session
                .store
                .discardable(b.id, b.session.now(), 10)
                .await
                .unwrap()
                .len()
                == 5
                && b.session
                    .store
                    .missing_bodies(b.id, i64::MIN, 10)
                    .await
                    .unwrap()
                    .is_empty()
        };
        b.until("all are here", are_here).await;
        // They were written a month ago. But from now on other devices have two weeks to fetch them, too.
        b.restart().await;
        let lists = b.server.count(Call::List);
        b.until("it is connected again", async || {
            b.server.count(Call::List) > lists
        })
        .await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(b.server.messages("INBOX").len(), 5);
        b.restart_after(15).await;
        b.until("all have been deleted there but one", async || {
            b.server.subjects("INBOX") == ["Letter 2"]
        })
        .await;
        assert_eq!(b.inbox().await.len(), 5, "and all are here");
        // Nobody insists.
        let tries = b.server.count(Call::Apply);
        tokio::time::sleep(Duration::from_secs(4 * 3600) / 200 / 20).await;
        assert!(b.server.count(Call::Apply) <= tries + 1);
        for n in 6..8 {
            b.server.deliver_at("INBOX", letter(n), last_month(n));
        }
        b.account().sync_now();
        b.until("the new ones are here", async || b.inbox().await.len() == 7)
            .await;
    });
}

/// With a single connection the texts cannot come before the sync is over that waits for them.
#[test]
fn nobody_waits_for_ever_for_texts_while_a_sync_has_the_only_connection() {
    run(async {
        let server = FakeServer::new(Style::Folders).with(|o| o.one_line = true);
        server.deliver("INBOX", letter(1));
        server.fault(Call::Fetch, Fault::Before(ErrorKind::Internal));
        let b = Bench::new(server).await;
        let ids = b
            .session
            .store
            .messages_after(None, None, MessageId(0), 1)
            .await
            .unwrap();
        assert!(!b.session.store.message(ids[0]).await.unwrap().body_ready);
        // The worker does not get in our way: it waits for the turn.
        let account = b.account();
        let turn = account.turn().await;
        let go = Arc::new(Notify::new());
        b.server.fault(Call::Sync, Fault::Hold(go.clone()));
        let syncing = {
            let (server, scopes) = (
                b.server.clone(),
                b.server.scopes(&b.server.list_mailboxes().await.unwrap()),
            );
            tokio::spawn(async move { server.sync(&scopes[0], &Silent).await })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        let start = Instant::now();
        let waiting = account.texts_within_turn(&b.session, &ids);
        let failed = in_time("it gives up", waiting).await;
        println!("it gave up after {:?}: {failed:?}", start.elapsed());
        assert!(
            matches!(failed.as_slice(), [(id, e)] if *id == ids[0] && e.kind == ErrorKind::Timeout)
        );
        drop(turn);
        go.notify_one();
        syncing.await.unwrap().unwrap();
        b.until("then it comes", async || {
            b.session.store.message(ids[0]).await.unwrap().body_ready
        })
        .await;
    });
}

/// A sync that is not interested in what it brings.
struct Silent;

#[async_trait::async_trait]
impl SyncContext for Silent {
    fn state(&self) -> Option<SyncState> {
        None
    }
    async fn commit(&self, _: SyncBatch) -> Result<()> {
        Ok(())
    }
    async fn known_uids(&self, _: &str, _: u32) -> Result<UidSet> {
        Ok(UidSet::new())
    }
    async fn known_ids(&self) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    fn oldest_wanted(&self) -> Option<Timestamp> {
        None
    }
    fn progress(&self, _: u64, _: Option<u64>) {}
    fn is_cancelled(&self) -> bool {
        false
    }
}

#[test]
fn large_messages_that_are_needed_whole_come_one_by_one() {
    run(async {
        // Signed, so that every byte counts.
        let signed = |n: u32| {
            let body = "x".repeat(600 << 10);
            let raw = mail(ANN, &format!("Signed {n}"), &body);
            String::from_utf8(raw.to_vec())
                .unwrap()
                .replace("text/plain; charset=utf-8", "application/pkcs7-mime")
        };
        let server = FakeServer::new(Style::Folders);
        for n in 1..=5 {
            server.deliver("INBOX", signed(n));
        }
        let b = Bench::idle(server).await;
        b.session.begin().await.unwrap();
        b.until("all are here", async || {
            b.inbox().await.len() == 5
                && b.session
                    .store
                    .missing_bodies(b.id, i64::MIN, 10)
                    .await
                    .unwrap()
                    .is_empty()
        })
        .await;
        assert!(
            b.server.count(Call::Fetch) >= 5,
            "{} requests",
            b.server.count(Call::Fetch)
        );
    });
}

#[test]
fn a_server_that_could_not_read_a_message_does_not_describe_it() {
    use super::super::intake::is_readable;
    // What Dovecot makes of a letter in ISO-8859-8-I. Its row said so for ever.
    let lost = "\u{fffd} \u{fffd}, \u{fffd} \u{fffd} \u{fffd} \u{fffd} 19:30. \u{fffd} \u{fffd}: \u{fffd} 12, \u{fffd} 3.";
    assert!(!is_readable(lost));
    for preview in [
        "",
        "19:30",
        "See you at the caf\u{fffd} tonight",
        "ארוחת ערב ביום שישי",
    ] {
        assert!(is_readable(preview), "{preview}");
    }
}
