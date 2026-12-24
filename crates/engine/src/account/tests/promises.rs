//! What a provider may rely on, and what the engine has to be prepared for.

use super::{BOTH, letter, run, with_letters};
use crate::account::intake;
use crate::search::servers::newest_in;
use crate::testing::Bench;
use crate::testing::server::{Call, FakeServer, Fault, Style};
use pr_types::ErrorKind::*;
use pr_types::api::{AppEvent, NotifyKind};
use pr_types::{MailProvider, MailboxRole, RemoteOp, RemoteQuery};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

/// From the moment a provider has listed the mailboxes it calls them by the names in that list.
#[test]
fn nothing_is_read_before_a_new_list_has_been_taken_over() {
    run(async {
        for style in BOTH {
            let mut b = with_letters(style, 1).await;
            let go = Arc::new(Notify::new());
            b.server.fault(Call::List, Fault::Hold(go.clone()));
            let (lists, syncs) = (b.server.count(Call::List), b.server.count(Call::Sync));
            b.account().mailboxes_changed();
            b.until("the mailboxes are being listed", async || {
                b.server.count(Call::List) > lists
            })
            .await;
            // Somebody opens a message that was moved elsewhere, so a mailbox has to be read again.
            let (session, account) = (b.session.clone(), b.account());
            let scope = account.scopes.borrow()[0].clone();
            let reading =
                tokio::spawn(async move { intake::sync(&session, &account, &scope).await });
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(b.server.count(Call::Sync), syncs, "{style:?}");
            go.notify_one();
            reading.await.unwrap().unwrap();
            // The server has kept an eye on it, too.
            b.settled().await;
        }
    });
}

/// It may allow too few connections, and that turns out when we want to listen. Then the provider wants to
/// be asked more often.
#[test]
fn where_nobody_can_listen_other_intervals_count_at_once() {
    run(async {
        for style in BOTH {
            let server = FakeServer::new(style).with(|o| o.poll = Duration::from_secs(3600));
            let mut b = Bench::new(server).await;
            let account = b.account();
            // That of the inbox is the first.
            let intervals = || {
                let mut all: Vec<_> = account
                    .scopes
                    .borrow()
                    .iter()
                    .map(|s| (s.rank, s.poll))
                    .collect();
                all.sort();
                all.into_iter().map(|(_, poll)| poll).collect::<Vec<_>>()
            };
            let before = intervals();
            assert_eq!(before[0], None, "the inbox does not have to be asked");
            b.server.fault(Call::Watch, Fault::Before(Unsupported));
            let watches = b.server.count(Call::Watch);
            b.account().wake();
            b.until("the provider was asked for others", async || {
                intervals() != before
            })
            .await;
            assert!(
                intervals()
                    .iter()
                    .all(|d| d.is_some_and(|d| d <= Duration::from_secs(300)))
            );
            b.settled().await;
            // Five minutes are 1.5 s. The hour from before would be too long for this test.
            b.server.deliver("Work", letter("at work"));
            b.until("it is found", async || {
                b.row("Letter at work").await.is_some()
            })
            .await;
            assert_eq!(
                b.server.count(Call::Watch),
                watches + 1,
                "that is no reason to try it again"
            );

            // The other device that needed the connections is gone.
            b.account().wake();
            b.until("it listens, and has said so", async || {
                intervals() == before
            })
            .await;
            b.settled().await;
        }
    });
}

/// A label that another device has made up. No list has mentioned it, and no sync looks there.
#[test]
fn a_label_that_turns_up_in_a_search_is_looked_up_soon() {
    run(async {
        let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
        b.stop_keeping("Work").await;
        let account = b.account();
        let is_covered = || account.scopes.borrow().iter().any(|s| s.id == "Work");
        b.until("nobody looks there", async || !is_covered()).await;
        b.settled().await;
        let id = b.server.deliver("Work", letter("at work"));
        let refs = b
            .server
            .search(
                &RemoteQuery {
                    mailbox: Some("Work".into()),
                    ..Default::default()
                },
                1,
            )
            .await;
        let label = RemoteOp::SetLabels {
            refs: refs.unwrap(),
            add: vec!["kw:later".into()],
            remove: Vec::new(),
        };
        b.server.apply(label, false).await.unwrap();
        assert_eq!(b.server.messages("Work")[0].keywords, ["later"], "{id}");
        let lists = b.server.count(Call::List);
        newest_in(&b.session, &account, "Work".into(), 10)
            .await
            .unwrap();
        let known = b.session.store.stored_mailboxes(b.id).await.unwrap();
        assert!(
            known.iter().any(|m| m.remote.remote_id == "kw:later"),
            "{known:?}"
        );
        b.until("the list was asked for", async || {
            b.server.count(Call::List) > lists
        })
        .await;
    });
}

/// What a sync has found comes piece by piece, and the state that covers it at the end. When the
/// connection is lost before that, all of it comes again.
#[test]
fn what_is_handed_over_again_is_there_once_and_new_once() {
    run(async {
        let nothing = || {
            let go = Arc::new(Notify::new());
            go.notify_one();
            Fault::Hold(go)
        };
        for style in BOTH {
            let server = FakeServer::new(style).with(|o| o.piecemeal = true);
            server.deliver("INBOX", letter("old"));
            let mut b = Bench::new(server).await;
            let mut ears = b.session.bus.subscribe();
            b.server.offline(true);
            for n in 1..=8 {
                b.server.deliver("INBOX", letter(n));
            }
            // First it comes as far as the first piece, then as far as the second, and so on.
            for (pieces, kind) in [Network, Internal, Timeout].into_iter().enumerate() {
                (0..pieces).for_each(|_| b.server.fault(Call::Rest, nothing()));
                b.server.fault(Call::Rest, Fault::Before(kind));
            }
            let syncs = b.server.count(Call::Sync);
            b.server.offline(false);
            b.account().wake();
            // After the third time all the mail is there, but not yet the state that covers it.
            b.until("it has been tried again", async || {
                b.server.count(Call::Sync) >= syncs + 4
            })
            .await;
            b.settled().await;
            assert_eq!(b.inbox().await.len(), 9, "{style:?}");
            let mailboxes = b.session.store.mailboxes().await.unwrap();
            let inbox = mailboxes
                .iter()
                .find(|m| m.role == Some(MailboxRole::Inbox))
                .unwrap();
            assert_eq!((inbox.total, inbox.unread), (9, 9), "{style:?}");
            let mut told = 0;
            while told < 8 {
                let e = tokio::time::timeout(Duration::from_secs(20), ears.next()).await;
                match e.expect("not all of them are announced") {
                    Some(AppEvent::Notify {
                        kind: NotifyKind::NewMail,
                        more,
                        ..
                    }) => told += 1 + more,
                    e => assert!(e.is_some()),
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            while let Ok(e) = tokio::time::timeout(Duration::ZERO, ears.next()).await {
                assert!(
                    !matches!(e, Some(AppEvent::Notify { .. })),
                    "{style:?}: {e:?}"
                );
            }
            assert_eq!(told, 8);
        }
    });
}
