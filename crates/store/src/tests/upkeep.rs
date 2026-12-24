//! What is done when nobody is looking, and what finds damage.

use super::*;
use crate::testing::keys;
use crate::{BodyText, Changes, Checkup, Content};

/// A store with a bit of everything.
async fn lived_in() -> Desk {
    let desk = Desk::new(Shape::Folders).await;
    let letters: Vec<Letter> = (1..=6)
        .map(|n| letter(n).reply_to(n / 2).unread())
        .collect();
    let ids = desk.put(&letters, &["Inbox"]).await;
    let body = BodyText {
        text: Some("Text".into()),
        ..Default::default()
    };
    desk.store
        .set_content(
            ids[0],
            Content {
                body,
                ..Content::default()
            },
        )
        .await
        .unwrap();
    desk.click(ids[1], "star").await;
    desk
}

#[test]
fn damage_is_found_and_put_right_where_that_is_possible() {
    // Each of these is something that a list or a counter would get wrong. The first ones can be worked
    // out from the messages.
    let cases = [
        "UPDATE thread SET unread = unread + 1 WHERE id = (SELECT min(id) FROM thread)",
        "UPDATE thread SET subject = 'x' WHERE id = (SELECT min(id) FROM thread)",
        "UPDATE thread_mailbox SET date = date + 1 WHERE thread_id = (SELECT min(id) FROM thread)",
        "DELETE FROM thread_mailbox WHERE thread_id = (SELECT min(id) FROM thread)",
        "UPDATE list_count SET total = total + 1 WHERE mailbox_id > 0 AND total > 0",
        "DELETE FROM list_count",
        "INSERT INTO thread(account_id, orphan, first_date, date) SELECT id, 0, 1, 1 FROM account",
        "UPDATE message SET thread_id = 999 WHERE id = (SELECT max(id) FROM message)",
        "DELETE FROM message WHERE id = (SELECT max(id) FROM message)",
        "DELETE FROM message_detail WHERE message_id = (SELECT max(id) FROM message)",
        "DELETE FROM body",
        "UPDATE message SET flags = flags | 1",
        "DELETE FROM op",
        "DELETE FROM thread WHERE id = (SELECT min(id) FROM thread)",
        "INSERT INTO file(name, size, durable, stored_at) VALUES('x', 1, 0, 0)",
        "INSERT INTO file_ref(owner, owner_id, part, file_id) VALUES(1, 1, 'raw', 99)",
    ];
    for (n, sql) in cases.into_iter().enumerate() {
        block_on(async {
            let mut desk = lived_in().await;
            assert_eq!(desk.store.verify().await.unwrap(), [""; 0]);
            let rows = async |desk: &Desk| {
                let view = desk.view("Inbox").await;
                let page = desk.store.list(view, 0, 100).await.unwrap();
                (
                    page.items,
                    page.total,
                    page.unread,
                    desk.store.tabs().await.unwrap(),
                )
            };
            let before = rows(&desk).await;
            desk.damage(sql).await;

            let (mut check, mut wrong, mut changes) =
                (Checkup::default(), Vec::new(), Changes::default());
            let mut mended = true;
            while let Some(found) = desk.store.verify_step(&mut check).await.unwrap() {
                wrong.extend(found.wrong);
                changes.merge(found.changes);
                mended &= found.mended;
            }
            assert!(!wrong.is_empty(), "{sql}");
            assert!(
                wrong
                    .iter()
                    .all(|w| !w.contains("Subject") && !w.contains("example")),
                "{wrong:?}"
            );
            let can_be_mended = n < 7;
            assert_eq!(mended, can_be_mended, "{sql}");
            if can_be_mended {
                assert!(!changes.is_empty(), "nobody is told about {sql}");
                assert_eq!(rows(&desk).await, before, "{sql}");
            }
            let left = desk.store.verify().await.unwrap();
            assert_eq!(left.is_empty(), can_be_mended, "{sql}: {left:?}");
            desk.store.close().await.unwrap();
            desk.store = open(&desk.dir).await;
            assert_eq!(desk.store.needs_check(), !can_be_mended, "{sql}");
        });
    }
}

#[test]
fn a_page_that_cannot_be_read_harms_only_what_is_on_it() {
    const PAGE: usize = 4096;
    block_on(async {
        let mut desk = lived_in().await;
        // Something that takes many pages, so that most of them are not needed for anything else.
        let letters: Vec<Letter> = (11..=20).map(letter).collect();
        for (n, id) in desk.put(&letters, &["Work"]).await.into_iter().enumerate() {
            let words = (0..3000).map(|i| {
                blake3::hash(&[n as u8, i as u8, (i / 256) as u8]).to_hex()[..12].to_owned()
            });
            let body = BodyText {
                text: Some(words.collect::<Vec<_>>().join(" ")),
                ..BodyText::default()
            };
            let content = Content {
                body,
                ..Content::default()
            };
            desk.store.set_content(id, content).await.unwrap();
        }
        let rows = async |desk: &Desk| {
            let mut out = Vec::new();
            // More often than there are connections that read.
            for view in ["Inbox", "Work", "Inbox", "Work"] {
                let view = desk.view(view).await;
                out.push(desk.store.list(view, 0, 100).await.unwrap().items);
            }
            out
        };
        let want = rows(&desk).await;
        desk.store.close().await.unwrap();
        let file = desk.dir.path().join("store/mail.db");
        let good = std::fs::read(&file).unwrap();
        let (mut harmless, mut checked) = (0, 0);
        for page in (0..good.len() / PAGE).step_by(3) {
            let mut bad = good.clone();
            bad[page * PAGE + 1000] ^= 1;
            std::fs::write(&file, &bad).unwrap();
            let path = desk.dir.path().join("store");
            // Without some of them nothing works, and that is noticed at the start.
            let Ok(store) = Store::open_with(path, keys(), false).await else {
                continue;
            };
            desk.store = store;
            let wrong = desk.store.verify().await.unwrap();
            checked += 1;
            if wrong.iter().all(|w| w.contains("body")) && !wrong.is_empty() {
                harmless += 1;
                assert_eq!(rows(&desk).await, want, "page {page}: {wrong:?}");
                desk.click(MessageId(2), "unread").await;
                desk.click(MessageId(2), "read").await;
            }
            desk.store.close().await.unwrap();
        }
        assert!(harmless > 5, "{harmless} of {checked}");
    });
}

#[test]
fn cleaning_up_ends_and_changes_nothing_that_shows() {
    block_on(async {
        let mut desk = lived_in().await;
        let undo = desk
            .click_in("Inbox", MessageId(1), "archive")
            .await
            .undo
            .unwrap();
        desk.store.close().await.unwrap();
        // As left behind by a crash, and what was never ours.
        let files = desk.dir.path().join("store/files");
        std::fs::write(files.join("0123456789abcdef0123456789abcdef"), b"orphan").unwrap();
        desk.store = open(&desk.dir).await;
        let lists = async |desk: &Desk| {
            let mut out = Vec::new();
            for view in [
                View::All { account_id: None },
                desk.view("Inbox").await,
                desk.view("Archive").await,
            ] {
                out.push(desk.store.list(view, 0, 100).await.unwrap().items);
            }
            out
        };
        let before = lists(&desk).await;
        let mut steps = 0;
        while desk.store.tidy(Duration::ZERO).await.unwrap() {
            steps += 1;
            assert!(steps < 100, "it never ends");
        }
        assert!(!desk.store.tidy(Duration::from_secs(60)).await.unwrap());
        assert_eq!(std::fs::read_dir(&files).unwrap().count(), 0);
        assert_eq!(lists(&desk).await, before);

        // Undo works for days, but not forever. What the server has not been told yet is kept.
        desk.store.advance_clock(6 * DAY);
        while desk.store.tidy(Duration::ZERO).await.unwrap() {}
        desk.store.undo(undo).await.unwrap();
        let undo = desk.click(MessageId(3), "trash").await.undo.unwrap();
        desk.store.advance_clock(8 * DAY);
        while desk.store.tidy(Duration::ZERO).await.unwrap() {}
        assert!(desk.number("SELECT count(*) FROM action").await > 0);
        desk.send().await;
        while desk.store.tidy(Duration::ZERO).await.unwrap() {}
        assert_eq!(desk.number("SELECT count(*) FROM action").await, 0);
        assert_eq!(desk.number("SELECT count(*) FROM action_message").await, 0);
        assert_eq!(desk.number("SELECT count(*) FROM action_thread").await, 0);
        assert!(desk.store.undo(undo).await.is_err());
        desk.check().await;
    });
}

#[test]
fn an_interrupted_removal_of_an_account_is_continued() {
    block_on(async {
        let mut desk = lived_in().await;
        desk.damage("UPDATE account SET removed = 1").await;
        assert!(desk.store.accounts().await.unwrap().is_empty());
        assert!(desk.store.mailboxes().await.unwrap().is_empty());
        desk.store.close().await.unwrap();
        desk.store = open(&desk.dir).await;
        while desk.store.catch_up().await.unwrap().is_some() {}
        for table in ["account", "message", "thread", "mailbox", "body", "op"] {
            let sql: &'static str = format!("SELECT count(*) FROM {table}").leak();
            assert_eq!(desk.number(sql).await, 0, "{table}");
        }
        desk.check().await;
    });
}

#[test]
fn deleted_mail_gives_its_space_back() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let mut changes = Vec::new();
        for n in 1..=120 {
            let mut m = desk.describe(&letter(n), &["Trash"]);
            // Something that does not compress.
            let mut noise = vec![0u8; 100_000];
            rand::fill(&mut noise[..]);
            let noise = noise.iter().map(|b| char::from(b' ' + b % 94)).collect();
            m.body = Some(BodyText {
                text: Some(noise),
                ..Default::default()
            });
            changes.push(Change::Upsert(Box::new(m)));
        }
        desk.sync("Trash", changes).await;
        let full = desk.store.statistics().await.unwrap();
        assert_eq!(
            (full.messages, full.conversations, full.texts, full.queued),
            (120, 120, 120, 0)
        );
        // Most of it can still be in the log, which is a file of its own.
        let size = |name: &str| {
            let path = desk.dir.path().join("store").join(name);
            std::fs::metadata(path).unwrap().len()
        };
        assert!(size("mail.db-wal") > 0);
        assert_eq!(full.database_bytes, size("mail.db") + size("mail.db-wal"));
        let pages = "SELECT * FROM pragma_page_count()";
        let before = desk.number(pages).await;
        let trash = desk.id("Trash").await;
        let limits = desk.store.empty_limits(trash).await.unwrap();
        desk.store.mailbox_emptied(trash, limits).await.unwrap();
        while desk.store.tidy(Duration::ZERO).await.unwrap() {}
        // A few megabytes are kept for new mail, which would have to ask for them again.
        let (after, free) = (
            desk.number(pages).await,
            desk.number("SELECT * FROM pragma_freelist_count()").await,
        );
        assert!(
            before > 2300 && after < before && free < 2048,
            "{before} pages before, {after} after, {free} free"
        );
        assert_eq!(desk.store.statistics().await.unwrap().messages, 0);
        desk.check().await;
    });
}
