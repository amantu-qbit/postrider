//! Real mail, and how it reaches the interface.

use crate::desk::*;
use pr_testbed::Server;
use pr_types::api::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_message_that_arrives_is_an_event_with_its_conversation() {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(Server::Stalwart, "engine-arrives");
    let mut d = Desk::new(&tb).await;
    let id = d.add(&user, jmap(&tb, &user)).await.unwrap().id;
    d.until_idle(id).await;
    for n in 1..=3 {
        d.forget_events().await;
        let raw = mail(&format!("News {n}"));
        tokio::task::block_in_place(|| tb.deliver(&user, &raw));
        let threads = d.event("the new conversation", |e| match e {
            AppEvent::ThreadsChanged {
                account_id,
                thread_ids,
                ..
            } if *account_id == id => Some(thread_ids.clone()),
            _ => None,
        });
        assert!(threads.await.is_none_or(|t| !t.is_empty()));
        d.until_inbox(id, n).await;
    }
    d.engine.stop().await;
}

/// Every mailbox is read by itself. Whoever waits for their mail wants to know how much of all of it is here.
#[tokio::test(flavor = "multi_thread")]
async fn the_progress_of_an_account_with_much_mail_never_starts_over() {
    let Some(tb) = testbed() else { return };
    const EACH: usize = 600;
    for server in [Server::Full, Server::Minimal] {
        let user = tb.user_on(server, "engine-progress");
        let letters: Vec<_> = (0..EACH).map(|n| mail(&format!("Letter {n}"))).collect();
        let all: Vec<(&[u8], &[&str], i64)> = letters
            .iter()
            .map(|l| (l.as_slice(), &[][..], 1_700_000_000))
            .collect();
        tokio::task::block_in_place(|| {
            let mut imap = tb.imap(&user);
            imap.append_all("INBOX", &all);
            for name in ["Travel", "Work"] {
                let folder = match server {
                    Server::Minimal => format!("INBOX.{name}"),
                    _ => name.to_owned(),
                };
                imap.create(&folder);
                imap.append_all(&folder, &all);
            }
        });
        let mut d = Desk::new(&tb).await;
        let id = d.add(&user, imap(&tb, &user)).await.unwrap().id;
        let mut seen = Vec::new();
        d.event("everything is here", |e| {
            let AppEvent::Sync { status } = e else {
                return None;
            };
            if status.account_id == id {
                seen.push((status.state, status.done.zip(status.total)));
            }
            (status.state == SyncPhase::Idle).then_some(())
        })
        .await;
        let told: Vec<_> = seen.iter().filter_map(|(_, progress)| *progress).collect();
        assert!(!told.is_empty(), "{server:?}: {seen:?}");
        assert!(
            told.is_sorted_by_key(|(done, _)| *done),
            "{server:?}: {told:?}"
        );
        // Nothing else is shown in between.
        let first = seen.iter().position(|(_, p)| p.is_some()).unwrap();
        let last = seen.iter().rposition(|(_, p)| p.is_some()).unwrap();
        assert_eq!(last - first + 1, told.len(), "{server:?}: {seen:?}");
        let there = 3 * EACH as u64;
        assert!(
            told.iter().all(|(_, total)| *total <= there),
            "{server:?}: {told:?}"
        );
        if server == Server::Full {
            // It says so with the list of mailboxes.
            assert!(told.iter().all(|(_, total)| *total == there), "{told:?}");
        }
        d.engine.stop().await;
    }
}
