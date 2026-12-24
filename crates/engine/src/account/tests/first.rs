//! What somebody sees who has just added an account.

use super::*;

/// The syncs and backfills in the order in which the server has seen them, as "sync INBOX" and "backfill INBOX".
fn reads(b: &Bench) -> Vec<String> {
    let journal = b.server.journal();
    let of = |line: &str| {
        let what = line.split_once(" ms, ")?.1.trim_start();
        let words: Vec<&str> = what.split(' ').collect();
        match words.as_slice() {
            [_, "sync", scope, ..] => Some(format!("sync {scope}")),
            [_, "backfill", "of", scope, ..] => Some(format!("backfill {scope}")),
            _ => None,
        }
    };
    journal.lines().filter_map(of).collect()
}

#[test]
fn the_inbox_is_filled_before_the_other_mailboxes_begin() {
    run(async {
        // The first page is not even a screen full of conversations.
        let server = FakeServer::new(Style::Folders).with(|o| o.page = 20);
        for i in 1..=90 {
            server.deliver_at("INBOX", letter(i), last_month(i));
        }
        for i in 101..=130 {
            server.deliver_at("Work", letter(i), last_month(i));
        }
        let b = Bench::new(server).await;
        let reads = reads(&b);
        let work = reads.iter().position(|r| r == "sync Work").unwrap();
        let inbox = reads.iter().rposition(|r| r == "backfill INBOX").unwrap();
        assert!(inbox < work, "{reads:?}");
    });
}

#[test]
fn a_large_inbox_does_not_keep_the_other_mailboxes_waiting_until_it_is_complete() {
    run(async {
        // Small portions count for more than they bring, or this would take many hundred messages.
        let server = FakeServer::new(Style::Folders).with(|o| o.page = 10);
        for i in 1..=160 {
            server.deliver_at("INBOX", letter(i), last_month(i));
        }
        server.deliver("Work", letter(1000));
        let b = Bench::new(server).await;
        let reads = reads(&b);
        let work = reads.iter().position(|r| r == "sync Work").unwrap();
        let before = reads[..work]
            .iter()
            .filter(|r| *r == "backfill INBOX")
            .count();
        let all = reads.iter().filter(|r| *r == "backfill INBOX").count();
        assert_eq!((before, all), (10, 15), "{reads:?}");
    });
}

/// On Google everything is in one large mailbox, which is read by date. What somebody has left in the inbox can
/// be years behind.
#[test]
fn an_inbox_that_is_a_label_is_full_before_older_mail_comes() {
    run(async {
        let server = FakeServer::new(Style::Labels).with(|o| o.page = 10);
        for i in 1..=5 {
            server.deliver_at("Archive", letter(i), last_month(i));
        }
        for i in 11..=30 {
            server.deliver_at("INBOX", letter(i), last_month(i));
        }
        for i in 101..=160 {
            server.deliver_at("Work", letter(i), last_month(i));
        }
        let (first, second) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        server.fault(Call::Backfill, Fault::Hold(first.clone()));
        server.fault(Call::Backfill, Fault::Hold(second.clone()));
        let mut b = Bench::idle(server).await;
        b.session.begin().await.unwrap();
        b.until("the inbox is full", async || b.inbox().await.len() == 20)
            .await;
        let archive = b.role(MailboxRole::Archive);
        assert_eq!(
            b.subjects(archive.clone()).await,
            [""; 0],
            "nothing else has come so far"
        );

        // The same goes for a label that the user opens in the meantime.
        b.account().visit("Archive");
        first.notify_one();
        b.until("the label is full", async || {
            b.subjects(archive.clone()).await.len() == 5
        })
        .await;
        second.notify_one();
        b.settled().await;
        assert_eq!(b.server.count(Call::Search), 2, "once for each of them");
        assert_eq!(b.server.messages("Work").len(), 60);
    });
}

/// A server that does not find anything, or not in time, must not keep the older mail from coming.
#[test]
fn nothing_waits_for_long_until_the_screen_is_filled() {
    run(async {
        for fault in [
            Fault::Before(ErrorKind::Network),
            Fault::Hold(Arc::new(Notify::new())),
        ] {
            let server = FakeServer::new(Style::Labels).with(|o| o.page = 10);
            for i in 1..=30 {
                server.deliver_at("INBOX", letter(i), last_month(i));
            }
            server.fault(Call::Search, fault);
            let b = Bench::new(server).await;
            assert_eq!(
                (b.inbox().await.len(), b.server.count(Call::Search)),
                (30, 1)
            );
        }
    });
}
