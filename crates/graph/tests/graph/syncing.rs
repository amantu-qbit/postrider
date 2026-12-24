//! Whether the store has what the server has, and how soon.

use crate::client::*;
use pr_graph::mock::{Fault, Returns, Trouble};
use pr_types::*;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::Notify;

/// Requests over the network. What is inside of a batch does not count.
fn round_trips(requests: &[String]) -> usize {
    requests.iter().filter(|r| !r.starts_with(' ')).count()
}

#[tokio::test]
async fn the_first_screen_takes_one_round_trip() {
    let (server, client) = inbox_with(3000).await;
    client.list().await.unwrap();
    server.requests();
    let inbox = client.scope("inbox");
    assert_eq!(
        (
            inbox.rank,
            client.scopes().iter().filter(|s| s.rank == 0).count()
        ),
        (0, 1)
    );
    let report = client.sync_once(&inbox).await.unwrap();
    let requests = server.requests();
    assert_eq!(round_trips(&requests), 1, "{requests:#?}");
    let ids = client.ids("inbox");
    assert_eq!((ids.len(), report.added, report.more), (50, 50, false));
    let newest: Vec<String> = client
        .mailbox
        .messages("inbox")
        .into_iter()
        .take(50)
        .map(|m| m.id)
        .collect();
    assert_eq!(ids, newest);

    // New mail is seen while the service still names what has been there for long.
    let new = client.mailbox.deliver(mail(5000));
    client.sync(&inbox).await.unwrap();
    assert!(client.ids("inbox").contains(&new));
    client.settle().await.unwrap();
    client.assert_same();
    assert_eq!(client.ids("inbox").len(), 3001);

    // Nothing has happened: one request for all folders, and no message.
    server.requests();
    client.received.store(0, Ordering::Relaxed);
    assert!(client.poll().await.unwrap().is_empty());
    assert_eq!(round_trips(&server.requests()), 1);
    assert_eq!(client.received.load(Ordering::Relaxed), 0);
    assert_lawful(&server);
}

#[tokio::test]
async fn a_small_folder_is_complete_at_once() {
    let (server, client) = inbox_with(30).await;
    client.list().await.unwrap();
    server.requests();
    let inbox = client.scope("inbox");
    client.sync_once(&inbox).await.unwrap();
    let report = client.backfill_once(&inbox).await.unwrap();
    let requests = server.requests();
    assert!(round_trips(&requests) <= 3, "{requests:#?}");
    assert!(report.done || client.backfill_once(&inbox).await.unwrap().done);
    client.assert_same();
    assert_lawful(&server);
}

/// Two of these requests run side by side, so it takes two round trips.
#[tokio::test]
async fn fifty_folders_are_asked_in_three_requests() {
    let (server, client) = inbox_with(3).await;
    let folders: Vec<String> = (0..50)
        .map(|n| {
            client
                .mailbox
                .add_folder("msgfolderroot", &format!("Folder {n}"))
        })
        .collect();
    for (n, folder) in folders.iter().enumerate() {
        client.mailbox.store(folder, mail(n), NOON);
    }
    client.settle().await.unwrap();
    client.assert_same();
    assert!((50..=60).contains(&client.scopes().len()));

    server.requests();
    assert!(client.poll().await.unwrap().is_empty());
    assert_eq!(round_trips(&server.requests()), 3);

    // What came along with the answer is not asked for again, only the message itself.
    client.mailbox.store(&folders[7], mail(100), NOON + 5);
    client
        .mailbox
        .set_read(&client.mailbox.messages(&folders[40])[0].id, true);
    assert_eq!(client.poll().await.unwrap().len(), 2);
    assert_eq!(round_trips(&server.requests()), 5);
    client.assert_same();
    assert_lawful(&server);
}

#[tokio::test]
async fn what_other_clients_do_arrives() {
    let (server, client) = inbox_with(120).await;
    let m = &client.mailbox;
    m.add_folder("msgfolderroot", "Projects");
    client.settle().await.unwrap();
    client.assert_same();
    let id = |n: usize| client.ids("inbox")[n].clone();
    let (read, flagged, labelled, answered, forwarded, moved, deleted) =
        (id(0), id(3), id(5), id(60), id(61), id(70), id(80));
    m.set_read(&read, true);
    m.set_flagged(&flagged, true);
    m.set_categories(&labelled, &["Red category", "Brand new"]);
    m.set_last_verb(&answered, Some(103));
    m.set_last_verb(&forwarded, Some(104));
    m.move_to(&moved, "Projects");
    m.delete(&deleted);
    let new = m.deliver(mail(1000));
    let changed = client.poll().await.unwrap();
    assert_eq!(
        changed.len(),
        2,
        "the inbox and the folder with the message that was moved"
    );
    client.assert_same();
    assert!(client.row(&read).flags.contains(Flags::SEEN));
    assert!(client.row(&answered).flags.contains(Flags::ANSWERED));
    assert!(client.row(&labelled).at.contains("kw:Brand new"));
    assert!(client.row(&moved).at.contains(&m.folder("Projects")));
    assert!(client.row(&deleted).at.is_empty());
    assert!(client.ids("inbox").contains(&new));
    // And back again.
    m.set_read(&read, false);
    m.set_categories(&labelled, &[]);
    m.move_to(&moved, "inbox");
    client.poll().await.unwrap();
    client.assert_same();
    assert_lawful(&server);
}

#[tokio::test]
async fn added_changed_and_removed_between_two_looks() {
    let (server, client) = inbox_with(10).await;
    client.settle().await.unwrap();
    let m = &client.mailbox;
    let gone = m.deliver(mail(100));
    m.set_read(&gone, true);
    m.delete(&gone);
    let away = m.deliver(mail(101));
    m.set_flagged(&away, true);
    m.move_to(&away, "archive");
    let stays = m.deliver(mail(102));
    m.set_read(&stays, true);
    m.set_read(&stays, false);
    m.set_flagged(&stays, true);
    client.poll().await.unwrap();
    client.assert_same();
    assert!(!client.rows().contains_key(&gone));
    assert_lawful(&server);
}

#[tokio::test]
async fn whatever_the_feed_says_about_messages_that_return() {
    for returns in [
        Returns::Shown,
        Returns::Both,
        Returns::Silent,
        Returns::OnlyRemoval,
    ] {
        let (server, client) = inbox_with(20).await;
        server.quirks(|q| q.returns = returns);
        client.settle().await.unwrap();
        let ids = client.ids("inbox");
        for id in &ids[..5] {
            client.mailbox.move_to(id, "archive");
        }
        client.mailbox.set_read(&ids[2], true);
        for id in &ids[..5] {
            client.mailbox.move_to(id, "inbox");
        }
        client.poll().await.unwrap();
        client.assert_same();
        // With a look in between.
        client.mailbox.move_to(&ids[7], "archive");
        client.poll().await.unwrap();
        client.assert_same();
        client.mailbox.move_to(&ids[7], "inbox");
        client.poll().await.unwrap();
        if returns == Returns::Silent || returns == Returns::OnlyRemoval {
            // The other folder reports that it has left, and it is looked up where it is now.
            assert!(client.ids("inbox").contains(&ids[7]), "{returns:?}");
        }
        client.assert_same();
        assert_lawful(&server);
    }
}

#[tokio::test]
async fn a_feed_with_every_oddity_that_is_allowed() {
    let (server, client) = inbox_with(700).await;
    server.quirks(|q| {
        q.delta_page = 37;
        q.list_page = 60;
        q.empty_pages = true;
        q.duplicates = true;
        q.shuffled = true;
        q.partial_updates = true;
        q.replays = true;
    });
    client.settle().await.unwrap();
    client.assert_same();
    let m = &client.mailbox;
    for (n, id) in client.ids("inbox").iter().enumerate() {
        match n % 7 {
            0 => m.set_read(id, true),
            1 => m.set_flagged(id, true),
            2 => m.delete(id),
            3 => m.move_to(id, "archive"),
            _ => {}
        }
    }
    for n in 0..80 {
        m.deliver(mail(2000 + n));
    }
    client.poll().await.unwrap();
    client.assert_same();
    assert_lawful(&server);
}

/// The link for changes comes after everything that was there has been named, so what happens until
/// then to messages that were already read has to be found in another way.
#[tokio::test]
async fn changes_while_the_folder_is_read_for_the_first_time() {
    let (server, client) = inbox_with(4000).await;
    server.quirks(|q| q.delta_page = 150);
    server.latency(Duration::from_millis(30));
    client.list().await.unwrap();
    let inbox = client.scope("inbox");
    client.sync(&inbox).await.unwrap();
    let m = &client.mailbox;
    let mut round = 0;
    while !client.is_complete(&inbox) {
        let ids = client.ids("inbox");
        let pick = |k: usize| &ids[(round * 131 + k * 37) % ids.len()];
        m.set_read(pick(0), true);
        m.set_flagged(pick(1), true);
        m.delete(pick(2));
        m.move_to(pick(3), "archive");
        m.set_categories(pick(4), &["Blue category"]);
        m.deliver(mail(10_000 + round));
        client.backfill_once(&inbox).await.unwrap();
        if round % 2 == 0 {
            client.sync(&inbox).await.unwrap();
        }
        round += 1;
        assert!(round < 200);
    }
    assert!(round > 1, "it was read in {round} steps");
    client.settle().await.unwrap();
    client.poll().await.unwrap();
    client.assert_same();
    assert_lawful(&server);
}

#[tokio::test]
async fn an_interruption_of_days_in_the_middle_of_the_first_time() {
    let (server, client) = inbox_with(6000).await;
    server.quirks(|q| q.delta_page = 100);
    client.list().await.unwrap();
    let inbox = client.scope("inbox");
    client.sync(&inbox).await.unwrap();
    while client.ids("inbox").len() < 400 {
        client.backfill_once(&inbox).await.unwrap();
    }
    assert!(!client.is_complete(&inbox));
    let before = client.ids("inbox");
    // The computer is off. Meanwhile there is new mail, some is read elsewhere, and links expire.
    let m = client.mailbox.clone();
    let new: Vec<String> = (0..180).map(|n| m.deliver(mail(20_000 + n))).collect();
    for id in &before[10..400] {
        m.set_read(id, true);
    }
    m.delete(&before[7]);
    m.expire_links();
    server.advance(3 * 24 * 3600);
    let client = client.restarted(&server);
    client.list().await.unwrap();
    client.sync(&inbox).await.unwrap();
    // The first screen is there at once. On a fast computer the feed was open already, and as its links have expired,
    // everything is read again. The rest of the new mail comes with the next step then.
    let is_there = |id: &String| client.ids("inbox").contains(id);
    assert!(new[180 - 50..].iter().all(is_there));
    if !new.iter().all(is_there) {
        client.backfill_once(&inbox).await.unwrap();
        assert!(new.iter().all(is_there), "new mail comes first");
    }
    client.settle().await.unwrap();
    client.assert_same();
    assert_eq!(client.ids("inbox").len(), 6000 + 180 - 1);
    assert_lawful(&server);
}

#[tokio::test]
async fn an_expired_link_costs_time_and_no_mail() {
    let (server, client) = inbox_with(900).await;
    client.settle().await.unwrap();
    let m = &client.mailbox;
    let ids = client.ids("inbox");
    m.delete(&ids[4]);
    m.delete(&ids[700]);
    m.set_read(&ids[600], true);
    m.move_to(&ids[500], "archive");
    let new = m.deliver(mail(9000));
    m.expire_links();
    client.poll().await.unwrap();
    assert!(client.ids("inbox").contains(&new));
    // Nothing disappears only because the feed starts anew.
    assert!(client.ids("inbox").len() >= 898);
    client.settle().await.unwrap();
    client.assert_same();
    assert_lawful(&server);
}

#[tokio::test]
async fn many_messages_of_one_second() {
    let (server, client) = inbox_with(0).await;
    let m = client.mailbox.clone();
    for n in 0..260 {
        // Three seconds, each with more messages than fit into a page.
        m.store("inbox", mail(n), NOON - (n / 90) as i64);
    }
    server.quirks(|q| {
        q.list_page = 40;
        q.delta_page = 60;
    });
    client.list().await.unwrap();
    let inbox = client.scope("inbox");
    client.sync(&inbox).await.unwrap();
    // Some disappear before the pages that show them, some after.
    let all: Vec<String> = m.messages("inbox").into_iter().map(|i| i.id).collect();
    m.delete(&all[10]);
    m.delete(&all[95]);
    m.delete(&all[200]);
    for _ in 0..3 {
        client.backfill_once(&inbox).await.unwrap();
        let ids = client.ids("inbox");
        m.delete(&ids[ids.len() - 1]);
        m.delete(&ids[20]);
    }
    client.settle().await.unwrap();
    client.poll().await.unwrap();
    client.assert_same();
    assert_lawful(&server);
}

#[tokio::test]
async fn a_list_that_ends_too_early_removes_nothing() {
    let (server, client) = inbox_with(400).await;
    client.settle().await.unwrap();
    client.mailbox.expire_links();
    // The folder looks empty for a while, but says that it has 400 messages.
    server.quirks(|q| q.empty_lists = true);
    let inbox = client.scope("inbox");
    for _ in 0..3 {
        let _ = client.sync(&inbox).await;
        let _ = client.backfill_once(&inbox).await;
    }
    assert_eq!(client.ids("inbox").len(), 400);
    server.quirks(|q| q.empty_lists = false);
    client.settle().await.unwrap();
    client.poll().await.unwrap();
    client.assert_same();
    assert_lawful(&server);
}

/// The folder never has as few things in it as there are messages. That must not keep those that were
/// deleted elsewhere on the screen for ever.
#[tokio::test]
async fn deleted_messages_among_many_deleted_appointments() {
    let (server, client) = inbox_with(0).await;
    let m = client.mailbox.clone();
    let ids: Vec<String> = (0..130)
        .map(|n| m.store("deleteditems", mail(n), NOON - 60 * n as i64))
        .collect();
    m.add_other_things("deleteditems", 2000);
    client.settle().await.unwrap();
    client.assert_same();
    m.expire_links();
    ids.iter().step_by(3).for_each(|id| m.delete(id));
    client.poll().await.unwrap();
    client.settle().await.unwrap();
    client.assert_same();
    assert_lawful(&server);
}

#[tokio::test]
async fn a_full_mailbox_still_shows_new_mail() {
    let (server, client) = inbox_with(300).await;
    client.settle().await.unwrap();
    let m = client.mailbox.clone();
    m.set_full(true);
    let new = m.deliver(mail(1000));
    m.set_read(&client.ids("inbox")[3], true);
    client.poll().await.unwrap();
    assert!(client.ids("inbox").contains(&new));
    client.assert_same();
    // While there is no feed, an older message changes, which nothing shows at first.
    let old = client.ids("inbox")[200].clone();
    m.set_read(&old, true);
    let new = m.deliver(mail(1001));
    client.poll().await.unwrap();
    assert!(client.ids("inbox").contains(&new));
    m.set_full(false);
    server.advance(3700);
    client.advance(3700);
    client.poll().await.unwrap();
    client.poll().await.unwrap();
    client.assert_same();
    assert_lawful(&server);

    // The same from the beginning.
    m.set_full(true);
    let client = Client::new(&server, &m);
    client.settle().await.unwrap();
    client.assert_same();
}

#[tokio::test]
async fn a_store_that_fails_gets_it_again() {
    let (server, client) = inbox_with(60).await;
    client.settle().await.unwrap();
    let m = &client.mailbox;
    let ids = client.ids("inbox");
    m.set_read(&ids[1], true);
    m.delete(&ids[2]);
    let new = m.deliver(mail(100));
    client.broken_commits.store(1, Ordering::Relaxed);
    assert_eq!(client.poll().await.unwrap_err().kind, ErrorKind::Storage);
    client.poll().await.unwrap();
    client.assert_same();
    assert!(client.ids("inbox").contains(&new));
    assert_lawful(&server);
}

#[tokio::test]
async fn calls_that_are_dropped_do_no_harm() {
    let (server, client) = inbox_with(1500).await;
    server.quirks(|q| q.delta_page = 200);
    server.latency(Duration::from_millis(3));
    let mut wait = 1;
    // Whatever has got done by then stays done.
    while tokio::time::timeout(Duration::from_millis(wait), client.settle())
        .await
        .is_err()
    {
        wait += 7;
        client.mailbox.deliver(mail(5000 + wait as usize));
    }
    client.poll().await.unwrap();
    client.assert_same();
    assert_lawful(&server);
}

/// A click in the message list, while the first sync is under way, does not wait for it.
#[tokio::test]
async fn background_work_does_not_block_the_user() {
    let (server, client) = inbox_with(200).await;
    client.settle().await.unwrap();
    let hold = Arc::new(Notify::new());
    server.fail(Fault::new("POST", "/$batch", Trouble::Hold(hold.clone())).times(2));
    let client = Arc::new(client);
    let held: Vec<_> = (0..6)
        .map(|_| {
            let client = client.clone();
            tokio::spawn(async move { client.poll().await })
        })
        .collect();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let first = RemoteRef::Id(client.ids("inbox")[0].clone());
    let mut raw = Vec::new();
    let fetch = client
        .graph
        .fetch_raw(&first, Priority::Interactive, &mut raw);
    tokio::time::timeout(Duration::from_secs(5), fetch)
        .await
        .expect("it does not wait")
        .unwrap();
    assert_eq!(raw, client.mailbox.messages("inbox")[0].raw);
    hold.notify_waiters();
    for task in held {
        task.await.unwrap().unwrap();
    }
    assert_lawful(&server);
}

#[tokio::test]
async fn folders_that_come_and_go() {
    let (server, client) = inbox_with(5).await;
    let m = client.mailbox.clone();
    let a = m.add_folder("msgfolderroot", "A");
    m.add_folder("A", "B");
    m.store("A/B", mail(50), NOON);
    client.settle().await.unwrap();
    client.assert_same();
    let b = client.scope("A/B");
    m.delete_folder("A/B");
    // The engine does not know yet that it is gone.
    assert_eq!(client.sync(&b).await.unwrap_err().kind, ErrorKind::NotFound);
    client.settle().await.unwrap();
    client.assert_same();
    assert!(!client.mailboxes().iter().any(|f| f.remote_id == b.id));
    assert!(client.mailboxes().iter().any(|f| f.remote_id == a));
    // A message goes to folders that nobody has listed yet. It is there at once, and so are they.
    let id = client.ids("inbox")[0].clone();
    m.add_folder("A", "C");
    let d = m.add_folder("A/C", "D");
    m.move_to(&id, "A/C/D");
    client.poll().await.unwrap();
    assert_eq!(
        client.row(&id).at.into_iter().collect::<Vec<_>>(),
        std::slice::from_ref(&d)
    );
    let all = client.mailboxes();
    assert_eq!(
        all.iter().find(|f| f.remote_id == d).unwrap().path,
        ["A", "C", "D"]
    );
    let client = client.restarted(&server);
    let id = client.ids("inbox")[0].clone();
    m.move_to(&id, "A");
    client.poll().await.unwrap();
    assert_eq!(client.row(&id).at.into_iter().collect::<Vec<_>>(), [a]);
    // Where nobody can see it, it is gone. The folders are not listed again for each of them.
    let hidden = m.add_folder("msgfolderroot", "Hidden");
    m.disguise_folder(&hidden, true, false, "IPF.Note");
    for _ in 0..2 {
        server.requests();
        let id = client.ids("inbox")[0].clone();
        m.move_to(&id, &hidden);
        client.poll().await.unwrap();
        assert!(client.row(&id).at.is_empty());
    }
    let lists = server
        .requests()
        .iter()
        .filter(|r| r.contains("GET /me/mailFolders?"))
        .count();
    assert_eq!(lists, 0);
    client.settle().await.unwrap();
    client.assert_same();
    assert_lawful(&server);
}

/// It came in and was put away before anybody looked, and nobody but the inbox tells of it.
#[tokio::test]
async fn a_message_that_nobody_has_seen_where_it_came_in() {
    let (server, client) = inbox_with(5).await;
    let m = client.mailbox.clone();
    let a = m.add_folder("msgfolderroot", "A");
    client.settle().await.unwrap();
    let broken = |folder: &str| {
        let feed = format!("{folder}/messages/delta");
        Fault::status("GET", &feed, 500, "ErrorInternalServerError").times(usize::MAX)
    };
    server.fail(broken(&a));
    let known = m.deliver(mail(50));
    m.set_categories(&known, &["Red category"]);
    m.move_to(&known, "A");
    // This folder is so new that nobody knows it either.
    let b = m.add_folder("A", "B");
    server.fail(broken(&b));
    let new = m.deliver(mail(51));
    m.move_to(&new, &b);
    client.sync(&client.scope("inbox")).await.unwrap();
    for (id, subject, at) in [
        (&known, "Message 50", vec![a.as_str(), "kw:Red category"]),
        (&new, "Message 51", vec![b.as_str()]),
    ] {
        let row = client.row(id);
        assert_eq!(row.at.iter().collect::<Vec<_>>(), at);
        assert_eq!(headers(&row.message).subject, subject);
        assert!(!row.message.parts.is_empty(), "all of it");
    }
    // What the inbox does not have is no reason to take it out of the other folder.
    client.advance(3600);
    m.set_read(&client.ids("inbox")[0], true);
    client.sync(&client.scope("inbox")).await.unwrap();
    assert!(client.ids(&a).contains(&known) && client.ids(&b).contains(&new));
    server.calm();
    client.settle().await.unwrap();
    client.assert_same();
    assert_lawful(&server);
}

/// Each of them costs a new pass over the folder, and that must not go on for ever.
#[tokio::test]
async fn links_that_expire_again_and_again() {
    let (server, client) = inbox_with(300).await;
    client.settle().await.unwrap();
    for n in 0..3 {
        client.mailbox.expire_links();
        client.mailbox.deliver(mail(1000 + n));
        client.poll().await.unwrap();
        client.settle().await.unwrap();
        client.assert_same();
    }
    // From now on it is done without.
    server.requests();
    client.mailbox.expire_links();
    for n in 0..5 {
        client.mailbox.deliver(mail(2000 + n));
        client.poll().await.unwrap();
        client.assert_same();
    }
    let requests = server.requests();
    let inbox = client.mailbox.folder("inbox");
    let feeds = requests
        .iter()
        .filter(|r| r.contains(&inbox) && r.contains("/delta"))
        .count();
    assert_eq!(feeds, 0, "{requests:#?}");
    // The list and the number of messages of each folder, and what is new.
    assert!(
        requests.len() <= 5 * (2 * client.scopes().len() + 1),
        "{} requests",
        requests.len()
    );
    assert_lawful(&server);
}
