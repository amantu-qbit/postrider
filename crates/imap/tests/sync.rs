//! Synchronisation, compared with what the server says itself.

mod common;

use common::{Setup, append, id_of, on_every_server};
use pr_testbed::{
    Server,
    generate::{Mailbox, Options},
};
use pr_types::MailProvider;

const NOW: i64 = 1_766_400_000;

/// The first call brings what fits on the screen, and the following ones the rest.
async fn first_screen_then_everything(s: Setup) {
    let folder = s.with_folder("Archive");
    append(&mut s.other(), &folder, 0..620);
    let client = s.client();
    let scope = client.scope(&folder).await;
    let report = client
        .provider
        .sync(&scope, &client.store.context(&scope.id))
        .await
        .unwrap();
    assert_eq!((report.added, report.more), (50, false));
    let rows = client.store.rows_in(&folder);
    let newest: Vec<_> = rows
        .values()
        .rev()
        .map(|r| r.message_id.clone().unwrap())
        .take(3)
        .collect();
    assert_eq!(newest, [id_of(619), id_of(618), id_of(617)]);

    assert_eq!(client.backfill(&folder).await, 570);
    client.compare(&mut s.other(), &[&folder]);
    // Nothing is fetched twice.
    assert_eq!(client.store.lock().created, 620);
    assert_eq!(client.backfill(&folder).await, 0);
    assert_eq!(client.sync(&folder).await, Default::default());
}

/// A realistic mailbox: many folders, all kinds of messages, broken ones among them.
async fn a_whole_account(s: Setup) {
    let mailbox = Mailbox::new(Options::new(7, NOW, 1200).owner(&s.user.name));
    let filled = s.testbed.fill(&s.user, &mailbox);
    let client = s.client();
    client.everything().await;
    client.compare(&mut s.other(), &[]);
    let rows = client.store.lock().rows.len();
    assert_eq!(rows, filled.mails.len());
    assert_eq!(client.changed().await, Vec::<String>::new());
}

on_every_server!(first_screen_then_everything, a_whole_account);

/// Every kind of change another program can make, in a folder of a few and in one of many messages.
async fn changes_made_elsewhere(s: Setup) {
    let (few, many) = (s.with_folder("Few"), s.with_folder("Many"));
    let mut other = s.other();
    let a = append(&mut other, &few, 0..60);
    let b = append(&mut other, &many, 100..800);
    let client = s.client();
    client.everything().await;
    client.compare(&mut other, &[]);

    // Flags, one of each kind.
    other.store(&many, &b[3..4], "+FLAGS", &["\\Flagged"]);
    other.store(&many, &b[300..301], "-FLAGS", &["\\Seen"]);
    other.store(
        &many,
        &b[650..651],
        "+FLAGS",
        &["$Forwarded", "Work", "$Label1"],
    );
    other.store(&few, &a[5..8], "FLAGS", &["\\Answered", "\\Draft"]);
    if s.server() == Server::Full {
        // Stalwart counts changes for the whole account, and the minimal server does not at all.
        assert_eq!(client.changed().await, [few.as_str(), &many]);
    }
    client.sync_all().await;
    client.compare(&mut other, &[]);
    assert_eq!(
        client.store.lock().labels.keys().collect::<Vec<_>>(),
        ["kw:$label1", "kw:work"]
    );

    // Keywords go away, and others come.
    other.store(&many, &b[650..651], "-FLAGS", &["$Forwarded", "Work"]);
    other.store(&many, &b[0..700], "+FLAGS", &["$Junk"]);
    client.sync_all().await;
    client.compare(&mut other, &[]);

    // Messages go, in the middle and at both ends.
    other.expunge(&many, &[b[0], b[200], b[201], b[203], b[699]]);
    other.expunge(&few, &a[..59]);
    client.sync_all().await;
    client.compare(&mut other, &[]);

    // Something goes and something comes, so that the number stays the same.
    other.expunge(&many, &b[400..403]);
    append(&mut other, &many, 1000..1003);
    client.sync_all().await;
    client.compare(&mut other, &[]);

    // A message marked as deleted is gone, until somebody takes the mark away.
    other.store(&many, &b[10..13], "+FLAGS", &["\\Deleted"]);
    client.sync_all().await;
    client.compare(&mut other, &[]);
    assert!(!client.store.rows_in(&many).contains_key(&b[11]));
    other.store(&many, &b[11..13], "-FLAGS", &["\\Deleted"]);
    client.sync_all().await;
    client.compare(&mut other, &[]);
    assert!(client.store.rows_in(&many).contains_key(&b[11]));

    // A move keeps the row, whichever folder is looked at first.
    let rows = |client: &common::Client, n| {
        client
            .store
            .find(&id_of(n))
            .into_iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>()
    };
    let before = (rows(&client, 150), rows(&client, 59));
    assert_eq!((before.0.len(), before.1.len()), (1, 1));
    other.move_to(&many, &b[50..51], &few);
    other.move_to(&few, &a[59..60], &many);
    other.copy_to(&many, &b[60..61], &few);
    client.sync_all().await;
    client.sync_all().await;
    client.compare(&mut other, &[]);
    assert_eq!((rows(&client, 150), rows(&client, 59)), before);
    assert_eq!(rows(&client, 160).len(), 2);
    client.catch_up().await;
    assert_eq!(client.changed().await, Vec::<String>::new());
}

/// Without changes nothing is written, and hardly anything read.
async fn nothing_new(s: Setup) {
    let folder = s.with_folder("Quiet");
    append(&mut s.other(), &folder, 0..400);
    let client = s.client();
    client.everything().await;
    let commits = client.store.lock().commits;
    assert_eq!(client.changed().await, Vec::<String>::new());
    let report = client.sync(&folder).await;
    assert_eq!((report.added, report.updated, report.removed), (0, 0, 0));
    if s.server() != Server::Minimal {
        // There the time of the last comparison is noted.
        assert_eq!(client.store.lock().commits, commits);
    }
}

/// More new mail than is asked for in advance, between two calls.
async fn a_flood_of_new_mail(s: Setup) {
    let mut other = s.other();
    append(&mut other, "INBOX", 0..30);
    let client = s.client();
    client.everything().await;
    append(&mut other, "INBOX", 100..1700);
    client.sync("INBOX").await;
    client.compare(&mut other, &["INBOX"]);
    assert_eq!(client.store.lock().created, 1630);
    assert!(client.store.lock().largest_batch <= 510);
    // The same with a server that has counted in the meantime.
    append(&mut other, "INBOX", 2000..2700);
    assert!(client.catch_up().await.contains(&"INBOX".to_owned()));
    client.compare(&mut other, &["INBOX"]);
}

/// A folder is deleted and made again under the same name, with some of the same messages.
async fn a_folder_starts_over(s: Setup) {
    let folder = s.with_folder("Again");
    let mut other = s.other();
    append(&mut other, &folder, 0..150);
    let client = s.client();
    client.everything().await;
    let before = client.store.find(&id_of(140))[0].0;

    other.delete(&folder);
    other.create(&folder);
    append(&mut other, &folder, 200..205);
    append(&mut other, &folder, 90..150);
    client.catch_up().await;
    client.backfill(&folder).await;
    client.compare(&mut other, &[&folder]);
    // The row is the same as before.
    assert_eq!(
        client
            .store
            .find(&id_of(140))
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>(),
        [before]
    );

    // Once more, and this time it is noticed by the backfill.
    append(&mut other, &folder, 300..800);
    client.store.reset(&folder);
    client.sync(&folder).await;
    other.delete(&folder);
    other.create(&folder);
    append(&mut other, &folder, 1000..1300);
    client.trim().await;
    client.backfill(&folder).await;
    client.compare(&mut other, &[&folder]);
}

/// Only mail of the last days is wanted, then more, then all of it.
async fn a_limit_that_moves(s: Setup) {
    let folder = s.with_folder("Limit");
    let mut other = s.other();
    // One message a minute, and one with an old date among the new ones.
    let uids = append(&mut other, &folder, 0..5000);
    let raw = other.raw(&folder, uids[3]);
    other.append(&folder, &raw, &[], Some(1_600_000_000));
    let client = s.client();
    let received = |n: i64| 1_766_000_000 + n * 60;
    let mut created = 0;
    for (oldest, there) in [
        (Some(received(4000)), 1000),
        (Some(received(2000)), 3000),
        (None, 5001),
    ] {
        client.store.lock().oldest = oldest;
        client.sync(&folder).await;
        client.backfill(&folder).await;
        let rows = client.store.rows_in(&folder);
        assert_eq!(rows.len(), there);
        assert!(
            rows.values()
                .all(|r| oldest.is_none_or(|o| r.received_at >= o))
        );
        // Changes to what is not here do no harm.
        other.store(&folder, &uids[10..20], "+FLAGS", &["\\Flagged"]);
        client.sync(&folder).await;
        assert_eq!(client.store.rows_in(&folder).len(), there);
        assert!(client.store.lock().created >= created);
        created = client.store.lock().created;
    }
    client.compare(&mut other, &[&folder]);
    assert_eq!(client.store.lock().created, 5001, "nothing is made twice");
}

/// The program ends in the middle again and again.
async fn interrupted_at_every_commit(s: Setup) {
    let folder = s.with_folder("Interrupted");
    let mut other = s.other();
    let uids = append(&mut other, &folder, 0..900);
    let mut client = s.client();
    let scope = client.scope(&folder).await;
    for round in 0..40 {
        let commits = client.store.lock().commits;
        client.store.lock().fail_after = Some(commits + round % 4);
        let failed =
            client.try_sync(&scope).await.is_err() || client.try_backfill(&scope).await.is_err();
        client.store.lock().fail_after = None;
        match round {
            3 => other.expunge(&folder, &uids[300..310]),
            7 => other.store(&folder, &uids[600..700], "-FLAGS", &["\\Seen"]),
            11 => drop(append(&mut other, &folder, 1000..1700)),
            15 => other.expunge(&folder, &uids[890..895]),
            _ => {}
        }
        if round % 5 == 0 {
            client.restart();
        }
        if !failed && round > 20 {
            break;
        }
    }
    client.everything().await;
    client.compare(&mut other, &[&folder]);
    // Ten of them were gone early, perhaps before anybody had seen them.
    assert!(
        (1590..=1600).contains(&client.store.lock().created),
        "nothing is made twice"
    );
}

/// Changes while the older messages are still being fetched.
async fn changes_during_backfill(s: Setup) {
    let folder = s.with_folder("During");
    let mut other = s.other();
    let uids = append(&mut other, &folder, 0..2500);
    let client = s.client();
    let scope = client.scope(&folder).await;
    client.sync(&folder).await;
    for round in 0..1000 {
        match round {
            // Below what is there already, and above.
            0 => other.expunge(&folder, &[uids[5], uids[700], uids[2400]]),
            1 => other.store(
                &folder,
                &[uids[6], uids[701], uids[2401]],
                "+FLAGS",
                &["\\Flagged"],
            ),
            2 => other.store(
                &folder,
                &[uids[7], uids[702], uids[2402], uids[2499]],
                "+FLAGS",
                &["\\Deleted"],
            ),
            3 => {
                other.store(
                    &folder,
                    &[uids[7], uids[702], uids[2402], uids[2499]],
                    "-FLAGS",
                    &["\\Deleted"],
                );
                append(&mut other, &folder, 3000..3020);
            }
            4 => {
                client.sync(&folder).await;
            }
            _ => {}
        }
        if client
            .provider
            .backfill(&scope, &client.store.context(&scope.id))
            .await
            .unwrap()
            .done
        {
            break;
        }
    }
    client.sync(&folder).await;
    client.compare(&mut other, &[&folder]);
}

on_every_server!(
    changes_made_elsewhere,
    nothing_new,
    a_flood_of_new_mail,
    a_folder_starts_over,
    a_limit_that_moves,
    interrupted_at_every_commit,
    changes_during_backfill,
);
