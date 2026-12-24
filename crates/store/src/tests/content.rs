//! Texts, attachments and raw messages.

use super::*;
use crate::{BodyText, Content, StoredFile};
use pr_types::PartRole;
use tokio::io::AsyncReadExt;

fn text(s: &str) -> BodyText {
    BodyText {
        text: Some(s.into()),
        ..BodyText::default()
    }
}

impl Desk {
    async fn write_text(&self, id: MessageId, s: &str) {
        self.store
            .set_content(
                id,
                Content {
                    body: text(s),
                    ..Content::default()
                },
            )
            .await
            .unwrap();
    }
    /// Files on the disk.
    async fn files(&self) -> usize {
        // They are deleted by the thread that writes, right after a change to the database.
        self.store
            .write(Lane::Normal, Commit::Grouped, |_| Ok(()))
            .await
            .unwrap();
        std::fs::read_dir(self.dir.path().join("store/files"))
            .unwrap()
            .count()
    }
}

#[test]
fn what_was_downloaded_is_read_back() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let mut m = desk.describe(&letter(1), &["Inbox"]);
        m.preview = None;
        desk.sync("Inbox", vec![Change::Upsert(Box::new(m))]).await;
        let id = desk
            .store
            .resolve(desk.account, vec![desk.address(1, &["Inbox"])])
            .await
            .unwrap()[0]
            .unwrap();
        assert_eq!(desk.store.body(id).await.unwrap(), None);
        let missing = async || {
            desk.store
                .missing_bodies(desk.account, 0, 10)
                .await
                .unwrap()
                .len()
        };
        assert_eq!(missing().await, 1);
        // More than one dictionary's worth, with everything UTF-8 has.
        let body = BodyText {
            text: Some("Grüße \u{1F600}\n  ".repeat(20_000)),
            html: Some("<p>\0</p>".into()),
            calendar: Some(String::new()),
            truncated: true,
        };
        let mut headers = letter(1).headers();
        headers.bcc = vec![person("Boss")];
        let changes = desk
            .store
            .set_content(
                id,
                Content {
                    body: body.clone(),
                    headers: Some(headers),
                    ..Content::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(desk.store.body(id).await.unwrap(), Some(body));
        assert_eq!(missing().await, 0);
        assert_eq!(changes.threads[&desk.account].len(), 1);
        let detail = desk
            .store
            .thread(desk.thread_of(id).await)
            .await
            .unwrap()
            .detail;
        assert!(detail.messages[0].body_ready);
        assert_eq!(detail.messages[0].bcc, [person("Boss")]);
        assert!(
            detail.messages[0]
                .snippet
                .starts_with("Grüße \u{1F600} Grüße")
        );
        assert!(detail.messages[0].snippet.len() < 1000);
        // The preview of the server is as good as ours, so it stays.
        desk.write_text(id, "Something else").await;
        let detail = desk
            .store
            .thread(desk.thread_of(id).await)
            .await
            .unwrap()
            .detail;
        assert!(detail.messages[0].snippet.starts_with("Grüße"));
        // A message that has gone meanwhile is no error.
        assert!(
            desk.store
                .set_content(MessageId(99), Content::default())
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(desk.store.body(MessageId(99)).await.unwrap(), None);
        desk.check().await;
    });
}

#[test]
fn attachments_belong_to_their_message() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let ids = desk.put(&[letter(1), letter(2)], &["Trash"]).await;
        desk.store
            .set_raw(ids[0], desk.file("the whole message").await)
            .await
            .unwrap();
        desk.store
            .set_part(ids[0], "2.1", desk.file("first").await)
            .await
            .unwrap();
        desk.store
            .set_part(ids[1], "2.1", desk.file("second").await)
            .await
            .unwrap();
        assert_eq!(desk.files().await, 3);
        // Downloaded again: the old one is not needed any more.
        desk.store
            .set_part(ids[0], "2.1", desk.file("first, again").await)
            .await
            .unwrap();
        assert_eq!(desk.files().await, 3);
        let read = async |id, part: &str| {
            let file = desk.store.part(id, part).await.unwrap()?;
            let mut out = String::new();
            file.reader()
                .await
                .unwrap()
                .read_to_string(&mut out)
                .await
                .unwrap();
            Some(out)
        };
        assert_eq!(read(ids[0], "2.1").await.as_deref(), Some("first, again"));
        assert_eq!(read(ids[1], "2.1").await.as_deref(), Some("second"));
        assert_eq!(read(ids[1], "2").await, None);
        assert!(desk.store.raw(ids[1]).await.unwrap().is_none());
        assert_eq!(
            desk.store
                .raw(ids[0])
                .await
                .unwrap()
                .unwrap()
                .read_all(100)
                .await
                .unwrap(),
            b"the whole message"
        );
        let trash = desk.id("Trash").await;
        let limits = desk.store.empty_limits(trash).await.unwrap();
        desk.store.mailbox_emptied(trash, limits).await.unwrap();
        assert_eq!(desk.files().await, 0);
        // For a message that is gone.
        desk.store
            .set_raw(ids[0], desk.file("late").await)
            .await
            .unwrap();
        assert_eq!(desk.files().await, 0);
        desk.check().await;
    });
}

#[test]
fn a_message_that_was_replaced_on_the_server_is_downloaded_again() {
    block_on(async {
        let desk = Desk::new(Shape::Sets).await;
        let version = |revision: &str, subject: &str, preview: &str| {
            let mut m = desk.describe(&letter(1).subject(subject), &["Drafts"]);
            m.revision = Some(revision.into());
            m.preview = Some(preview.into());
            vec![Change::Upsert(Box::new(m))]
        };
        desk.sync("Drafts", version("r1", "Old subject", "Old text"))
            .await;
        let id = desk
            .store
            .resolve(desk.account, vec![desk.address(1, &["Drafts"])])
            .await
            .unwrap()[0]
            .unwrap();
        desk.write_text(id, "Old").await;
        desk.store
            .set_raw(id, desk.file("old").await)
            .await
            .unwrap();
        // The same version once more changes nothing.
        desk.sync("Drafts", version("r1", "Old subject", "Old text"))
            .await;
        assert!(desk.store.body(id).await.unwrap().is_some());
        desk.sync("Drafts", version("r2", "New subject", "New text"))
            .await;
        assert!(desk.store.body(id).await.unwrap().is_none());
        assert!(desk.store.raw(id).await.unwrap().is_none());
        let row = desk
            .store
            .list(desk.view("Drafts").await, 0, 1)
            .await
            .unwrap()
            .items
            .remove(0);
        assert_eq!(
            (row.subject.as_str(), row.snippet.as_str()),
            ("New subject", "New text")
        );
        desk.check().await;
    });
}

#[test]
fn a_list_shows_attachments_as_soon_as_the_structure_is_known() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let id = desk.put_one(&letter(1), &["Inbox"]).await;
        let mut parts = Vec::new();
        for (id, name, role) in [
            ("1", None, PartRole::Body),
            ("2", Some("plan.pdf"), PartRole::Attachment),
        ] {
            parts.push(pr_types::RemotePart {
                id: id.into(),
                mime: "application/pdf".into(),
                charset: None,
                encoding: Default::default(),
                name: name.map(str::to_owned),
                size: 10,
                content_id: None,
                role,
                in_text: false,
                in_html: false,
            });
        }
        desk.store
            .set_content(
                id,
                Content {
                    parts: Some(parts),
                    ..Content::default()
                },
            )
            .await
            .unwrap();
        let row = desk
            .store
            .list(desk.view("Inbox").await, 0, 1)
            .await
            .unwrap()
            .items
            .remove(0);
        assert_eq!(
            (row.attachment_count, row.attachments[0].name.as_str()),
            (1, "plan.pdf")
        );
        let attachment = async || {
            desk.store
                .thread(row.id)
                .await
                .unwrap()
                .detail
                .messages
                .remove(0)
                .attachments
                .remove(0)
        };
        assert!(!attachment().await.local);
        desk.store
            .set_part(id, "2", desk.file("x").await)
            .await
            .unwrap();
        assert!(attachment().await.local);
        desk.check().await;
    });
}

#[test]
fn old_texts_leave_the_device_but_nothing_that_exists_only_here() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let letters: Vec<Letter> = (1..=8)
            .map(|n| letter(n).at(NOW - i64::from(n) * 10 * DAY))
            .collect();
        let ids = desk.put(&letters, &["Inbox"]).await;
        for id in &ids {
            desk.write_text(*id, "Text").await;
            desk.store
                .set_part(*id, "2", desk.file("part").await)
                .await
                .unwrap();
        }
        desk.tidy().await;
        assert_eq!(
            desk.number("SELECT count(*) FROM body").await,
            8,
            "everything is kept unless told otherwise"
        );
        let settings = pr_types::api::Settings {
            offline_days: 45,
            ..desk.store.settings().await.unwrap()
        };
        desk.store.set_settings(settings).await.unwrap();
        desk.tidy().await;
        for (n, id) in ids.iter().enumerate() {
            assert_eq!(desk.store.body(*id).await.unwrap().is_some(), n < 4, "{n}");
            assert_eq!(
                desk.store.part(*id, "2").await.unwrap().is_some(),
                n < 4,
                "{n}"
            );
        }
        assert_eq!(desk.files().await, 4);
        // What the user opens is fetched again, and what is wanted here is asked for.
        assert_eq!(
            desk.store
                .missing_bodies(desk.account, NOW - 45 * DAY, 100)
                .await
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            desk.store
                .missing_bodies(desk.account, 0, 100)
                .await
                .unwrap()
                .len(),
            4
        );
        assert_eq!(
            desk.store
                .missing_bodies(desk.account, 0, 3)
                .await
                .unwrap()
                .len(),
            3
        );
        desk.store.set_unavailable(ids[7]).await.unwrap();
        let missing: Vec<_> = desk
            .store
            .missing_bodies(desk.account, 0, 100)
            .await
            .unwrap()
            .iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(
            missing,
            ids[4..7],
            "newest first, and nothing the server cannot deliver"
        );
        assert_eq!(
            desk.number("SELECT count(*) FROM message").await,
            8,
            "the headers stay"
        );
        desk.check().await;
    });
}

#[test]
fn a_text_that_could_not_be_had_is_asked_for_again_under_a_new_address() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let is_missing = async |id| {
            let missing = desk.store.missing_bodies(desk.account, 0, 9).await;
            missing.unwrap().iter().any(|m| m.id == id)
        };
        for (n, arrival_first) in [(1, false), (2, true)] {
            let id = desk.put_one(&letter(n), &["Inbox"]).await;
            desk.store.set_unavailable(id).await.unwrap();
            // The same address once more says nothing new.
            desk.put_one(&letter(n), &["Inbox"]).await;
            assert!(!is_missing(id).await);
            // It had been moved elsewhere, which was the reason.
            let left = Change::Remove(desk.address(n, &["Inbox"]));
            if arrival_first {
                desk.put_one(&letter(n), &["Work"]).await;
                desk.sync("Inbox", vec![left]).await;
            } else {
                desk.sync("Inbox", vec![left]).await;
                desk.put_one(&letter(n), &["Work"]).await;
            }
            assert_eq!(desk.show(id).await, "Work");
            assert!(is_missing(id).await, "arrival first: {arrival_first}");
        }
        desk.check().await;
    });
}

/// A POP3 account with letters 1 to `n`, complete.
async fn drop_box(n: u32) -> (Desk, Vec<MessageId>) {
    let desk = Desk::new(Shape::Folders).await;
    let mut new = account(Shape::Folders);
    new.caps.drop_box = true;
    new.caps.create_mailboxes = false;
    let desk = Desk {
        account: desk.store.add_account(new).await.unwrap().id,
        ..desk
    };
    let inbox = mailbox("INBOX", Some(MailboxRole::Inbox), MailboxKind::Folder);
    desk.store
        .reconcile_mailboxes(desk.account, vec![inbox])
        .await
        .unwrap();
    let scope = SyncScope {
        id: "pop".into(),
        mailboxes: vec!["INBOX".into()],
        rank: 0,
        poll: None,
    };
    desk.store
        .set_scopes(desk.account, vec![scope.clone()])
        .await
        .unwrap();
    let mut changes = Vec::new();
    for n in 1..=n {
        let mut m = desk.describe(&letter(n), &["INBOX"]);
        m.r#ref = RemoteRef::Id(format!("uidl{n}"));
        m.flags = RemoteFlags {
            known: Flags::empty(),
            set: Flags::empty(),
        };
        m.raw = Some(desk.file(&format!("raw {n}")).await);
        m.body = Some(text("Text"));
        changes.push(Change::Upsert(Box::new(m)));
    }
    let pass = desk.store.begin_sync(desk.account, &scope).await.unwrap();
    desk.store
        .apply_batch(
            &pass,
            Batch {
                changes,
                state: None,
                durable: true,
            },
        )
        .await
        .unwrap();
    desk.store.end_sync(&pass, false).await.unwrap();
    let refs = (1..=n).map(|n| RemoteRef::Id(format!("uidl{n}"))).collect();
    let ids = desk
        .store
        .resolve(desk.account, refs)
        .await
        .unwrap()
        .into_iter()
        .map(Option::unwrap)
        .collect();
    (desk, ids)
}

#[test]
fn mail_from_a_drop_box_is_complete_before_it_is_deleted_there() {
    block_on(async {
        let (desk, ids) = drop_box(4).await;
        let mut known = desk.store.known_ids(desk.account).await.unwrap();
        known.sort();
        assert_eq!(known, ["uidl1", "uidl2", "uidl3", "uidl4"]);
        // Whoever keeps mail there for some days asks for older ones only.
        let discardable = async |before| {
            let found = desk
                .store
                .discardable(desk.account, before, 10)
                .await
                .unwrap();
            found.into_iter().map(|(id, _)| id).collect::<Vec<_>>()
        };
        assert_eq!(discardable(0).await, []);
        // The letters are weeks old, but they came here a moment ago.
        assert_eq!(discardable(NOW - 1).await, []);
        assert_eq!(discardable(NOW).await, ids);
        desk.store.advance_clock(3 * DAY);
        assert_eq!(discardable(desk.store.now() - 4 * DAY).await, []);
        assert_eq!(discardable(desk.store.now() - 3 * DAY).await, ids);
        desk.store.discarded(vec![ids[0], ids[1]]).await.unwrap();
        assert_eq!(discardable(NOW).await, ids[2..]);
        assert_eq!(
            desk.show_all(&ids).await,
            vec!["INBOX unread"; 4],
            "here they stay"
        );
        let mut known = desk.store.known_ids(desk.account).await.unwrap();
        known.sort();
        assert_eq!(known, ["uidl3", "uidl4"]);

        // It is the only copy, so no window counts.
        let settings = pr_types::api::Settings {
            offline_days: 1,
            ..desk.store.settings().await.unwrap()
        };
        desk.store.set_settings(settings).await.unwrap();
        desk.tidy().await;
        for id in &ids {
            assert!(
                desk.store.raw(*id).await.unwrap().is_some()
                    && desk.store.body(*id).await.unwrap().is_some()
            );
        }
        desk.store.advance_clock(100 * DAY);
        desk.tidy().await;
        assert_eq!(desk.show(ids[0]).await, "INBOX unread");
        desk.check().await;
    });
}

#[test]
fn what_is_only_here_cannot_be_given_up() {
    block_on(async {
        let (desk, ids) = drop_box(2).await;
        for place in ["INBOX", "Trash"] {
            // The second is made up here, when something is put there.
            let off = MailboxSettings {
                synced: Some(false),
                ..Default::default()
            };
            let all = desk.store.mailboxes().await.unwrap();
            let of = |m: &&pr_types::api::Mailbox| m.account_id == desk.account && m.name == place;
            let id = all.iter().find(of).unwrap().id;
            let e = desk.store.set_mailbox_settings(id, off).await.unwrap_err();
            assert_eq!(e.kind, pr_types::ErrorKind::Unsupported, "{place}");
            assert!(desk.store.mailbox(id).await.unwrap().synced);
            desk.click(ids[0], "trash").await;
        }
        desk.store.advance_clock(3 * DAY);
        desk.tidy().await;
        assert_eq!(desk.show_all(&ids).await, ["Trash unread", "INBOX unread"]);
    });
}

#[test]
fn a_drop_box_is_organised_here_alone() {
    block_on(async {
        let (desk, ids) = drop_box(4).await;
        for (id, action) in [
            (0, "archive"),
            (1, "trash"),
            (2, "star"),
            (3, "read"),
            (3, "junk"),
        ] {
            desk.click(ids[id], action).await;
        }
        assert_eq!(
            desk.show_all(&ids).await,
            [
                "Archive unread",
                "Trash unread",
                "INBOX unread flagged",
                "Junk junk"
            ]
        );
        assert!(
            desk.next().await.operation.is_none(),
            "there is nobody to tell"
        );
        assert_eq!(
            desk.store
                .queued_operations(Some(desk.account))
                .await
                .unwrap(),
            0
        );
        // Deleting for good is the exception. The server is told so that the message does not return.
        desk.click(ids[1], "delete").await;
        assert_eq!(desk.show(ids[1]).await, "nowhere unread");
        let op = desk.next_op().await;
        assert!(
            matches!(op.remote(), RemoteOp::Delete { refs } if refs == [RemoteRef::Id("uidl2".into())])
        );
        desk.store.complete(op, OpOutcome::default()).await.unwrap();
        assert_eq!(desk.show(ids[1]).await, "gone");
        // Another list from the server is no reason to give up our own folders.
        let inbox = mailbox("INBOX", Some(MailboxRole::Inbox), MailboxKind::Folder);
        let found = desk
            .store
            .reconcile_mailboxes(desk.account, vec![inbox])
            .await
            .unwrap();
        assert!(found.missing.is_empty() && found.added.is_empty());
        assert_eq!(desk.show(ids[0]).await, "Archive unread");
        desk.check().await;
    });
}

#[test]
fn a_file_can_be_read_by_those_who_asked_for_it_before_it_was_replaced() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let id = desk.put_one(&letter(1), &["Inbox"]).await;
        let replace = async |content: &str| {
            let file = desk.file(content).await;
            desk.store.set_raw(id, file).await.unwrap();
        };
        let read = async |file: &StoredFile| {
            let bytes = file.read_all(1000).await.unwrap();
            String::from_utf8(bytes).unwrap()
        };
        replace("first").await;
        let first = desk.store.raw(id).await.unwrap().unwrap();
        let again = desk.store.raw(id).await.unwrap().unwrap();
        replace("second").await;
        assert_eq!(read(&first).await, "first");
        assert_eq!(desk.files().await, 2);
        drop(first);
        assert_eq!(read(&again).await, "first");
        let mut reader = again.reader().await.unwrap();
        drop(again);
        let mut content = String::new();
        reader.read_to_string(&mut content).await.unwrap();
        assert_eq!(content, "first");
        drop(reader);
        assert_eq!(desk.files().await, 1, "nobody can read it any more");

        // It is replaced after the database was asked, but before anybody has hold of it.
        let (asked, was_asked) = tokio::sync::oneshot::channel::<()>();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let once = std::sync::Arc::new(std::sync::Mutex::new(Some((asked, wait))));
        let look = move |c: &rusqlite::Connection| {
            let found = c
                .prepare("SELECT /* test */ name, size FROM file")?
                .query_row([], |r| {
                    Ok(((), r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
                })?;
            if let Some((asked, wait)) = once.lock().unwrap().take() {
                asked.send(()).unwrap();
                wait.recv().unwrap();
            }
            Ok(Some(found))
        };
        let (found, ()) = tokio::join!(desk.store.find_file(look), async {
            was_asked.await.unwrap();
            replace("third").await;
            assert_eq!(desk.files().await, 1);
            go.send(()).unwrap();
        });
        assert_eq!(read(&found.unwrap().unwrap().1).await, "third");

        // One that is really missing does not keep anybody waiting.
        for entry in std::fs::read_dir(desk.dir.path().join("store/files")).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        let lost = desk.store.raw(id).await.unwrap().unwrap();
        assert!(lost.read_all(1000).await.is_err());
        replace("downloaded again").await;
        let new = desk.store.raw(id).await.unwrap().unwrap();
        assert_eq!(read(&new).await, "downloaded again");
    });
}

#[test]
fn whoever_reads_a_file_does_not_notice_that_others_write_it() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let id = desk.put_one(&letter(1), &["Inbox"]).await;
        desk.store
            .set_part(id, "2", desk.file("0").await)
            .await
            .unwrap();
        let write = async {
            for n in 1..200 {
                let file = desk.file(&n.to_string()).await;
                desk.store.set_part(id, "2", file).await.unwrap();
            }
        };
        let read = async {
            let mut last = 0;
            while last < 199 {
                let file = desk.store.part(id, "2").await.unwrap().unwrap();
                let content = file.read_all(10).await.unwrap();
                let n: u32 = String::from_utf8(content).unwrap().parse().unwrap();
                assert!(n >= last);
                last = n;
            }
        };
        tokio::join!(write, read);
        assert_eq!(desk.files().await, 1);
    });
}

#[test]
fn mail_that_is_imported_into_a_drop_box_stays_there() {
    block_on(async {
        let (desk, ids) = drop_box(1).await;
        let all = desk.store.mailboxes().await.unwrap();
        let of = |role| {
            let mut mine = all.iter().filter(|m| m.account_id == desk.account);
            mine.find(|m| m.role == Some(role)).unwrap().id
        };
        let (inbox, archive) = (of(MailboxRole::Inbox), of(MailboxRole::Archive));
        let brought = async |n: u32| {
            let mut m = desk.describe(&letter(n), &["INBOX"]);
            m.r#ref = RemoteRef::Id(String::new());
            m.raw = Some(desk.file(&format!("raw {n}")).await);
            m.body = Some(text("Text"));
            m
        };
        for n in [7, 8] {
            let changes = desk
                .store
                .import_message(archive, brought(n).await)
                .await
                .unwrap();
            assert!(!changes.is_empty());
        }
        let view = View::Mailbox {
            mailbox_id: archive,
        };
        assert_eq!(desk.listed(view).await, [8, 7]);
        for (place, n, there) in [(archive, 7, true), (archive, 9, false), (inbox, 7, false)] {
            let found = desk.store.has_message(place, message_id(n)).await.unwrap();
            assert_eq!(found, there, "{n}");
        }
        assert!(desk.store.has_message(inbox, message_id(1)).await.unwrap());

        // The server knows nothing of it, so it is neither asked for it nor told to delete it.
        assert_eq!(desk.store.known_ids(desk.account).await.unwrap(), ["uidl1"]);
        let on_server = desk.store.discardable(desk.account, NOW, 10).await.unwrap();
        assert_eq!(on_server.len(), 1);
        assert_eq!(on_server[0].0, ids[0]);
        assert!(desk.next().await.operation.is_none());

        // It is the only copy.
        desk.store.advance_clock(400 * DAY);
        desk.tidy().await;
        let row: i64 = desk
            .query(|c| {
                let sql = "SELECT /* test */ id FROM message WHERE subject = 'Subject 7'";
                Ok(c.query_row(sql, [], |r| r.get(0))?)
            })
            .await;
        let id = MessageId(row);
        assert_eq!(desk.show(id).await, "Archive");
        assert!(desk.store.raw(id).await.unwrap().is_some());
        // And it is gone when the user deletes it from the trash, without asking anybody.
        desk.click(id, "trash").await;
        assert_eq!(desk.show(id).await, "Trash");
        desk.click(id, "delete").await;
        assert_eq!(desk.show(id).await, "gone");
        assert!(desk.next().await.operation.is_none());
        desk.check().await;

        // Where mail is on a server, only the server can take it.
        let desk = Desk::new(Shape::Folders).await;
        let e = desk
            .store
            .import_message(desk.id("Work").await, brought(7).await)
            .await
            .unwrap_err();
        assert_eq!(e.kind, pr_types::ErrorKind::Invalid);
    });
}
