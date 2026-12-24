//! What a click does: on the screen, to the queue, and when it is taken back.

use super::*;
use crate::Settled;
use pr_types::ErrorKind;

/// Do something with a letter as seen in `place`. Returns how it looks then and what the server is
/// told, after making sure that telling it changes nothing on the screen, and that undoing leads
/// back, whether or not the server had been told.
async fn try_out(shape: Shape, flags: Flags, places: &[&str], action: &str) -> String {
    let undoable = action != "delete";
    let mut out = String::new();
    for told in [false, true] {
        let desk = Desk::new(shape).await;
        let id = desk.put_one(&letter(1).flags(flags), places).await;
        let before = desk.show(id).await;
        let acted = match desk.try_in(places[0], id, action).await {
            Ok(a) => a,
            Err(e) => {
                assert_eq!(
                    desk.show(id).await,
                    before,
                    "{action} has failed, and has done something"
                );
                assert!(desk.next().await.operation.is_none());
                return format!("{:?}", e.kind);
            }
        };
        let after = desk.show(id).await;
        assert_eq!(
            acted.count,
            u32::from(before != after),
            "{shape:?} {action}"
        );
        desk.check().await;
        if told {
            let ops = desk.send().await;
            out = format!("{after}: {}", ops.join(", "));
            let sent = if undoable || before == after {
                after.clone()
            } else {
                "gone".into()
            };
            assert_eq!(desk.show(id).await, sent, "{shape:?} {action}, sent");
        }
        match acted.undo.filter(|_| before != after || told) {
            Some(undo) => {
                assert!(undoable);
                desk.store.undo(undo).await.unwrap();
                assert_eq!(
                    desk.show(id).await,
                    before,
                    "{shape:?} {action}, undone, told: {told}"
                );
                let ops = desk.send().await;
                assert_eq!(ops.is_empty(), !told, "{shape:?} {action}: {ops:?}");
                assert_eq!(
                    desk.show(id).await,
                    before,
                    "{shape:?} {action}, undone and sent"
                );
                let again = desk.store.undo(undo).await.unwrap_err();
                assert_eq!(again.kind, ErrorKind::NotFound);
            }
            None => assert!(
                before == after || !undoable,
                "{shape:?} {action} cannot be undone"
            ),
        }
        desk.check().await;
    }
    out
}

#[test]
fn an_action_means_the_same_on_every_kind_of_server() {
    let (read, unread) = (Flags::SEEN, Flags::empty());
    let junk = read | Flags::JUNK;
    // Flags and mailboxes of the message, the action as seen in the first of them, and the result
    // with folders, on Google and with JMAP.
    let cases: &[(Flags, &[&str], &str, [&str; 3])] = &[
        (
            read,
            &["Inbox"],
            "archive",
            [
                "Archive: Inbox > Archive 1",
                "All: -Inbox 1",
                "Archive: +Archive -Inbox 1",
            ],
        ),
        (
            read,
            &["Inbox", "Work"],
            "archive",
            ["", "All+Work: -Inbox 1", "Work: -Inbox 1"],
        ),
        (
            read,
            &["Archive"],
            "inbox",
            ["Inbox: Archive > Inbox 1", "", "Inbox: +Inbox -Archive 1"],
        ),
        (read, &["All"], "inbox", ["", "All+Inbox: +Inbox 1", ""]),
        (
            read,
            &["Inbox"],
            "trash",
            [
                "Trash: Inbox > Trash 1",
                "Trash: All > Trash 1",
                "Trash: +Trash -Inbox 1",
            ],
        ),
        (
            read,
            &["Work", "Inbox"],
            "trash",
            ["", "Trash: All > Trash 1", "Trash: +Trash -Inbox -Work 1"],
        ),
        (
            read,
            &["Trash"],
            "inbox",
            [
                "Inbox: Trash > Inbox 1",
                "All+Inbox: Trash > Inbox 1",
                "Inbox: +Inbox -Trash 1",
            ],
        ),
        (
            read,
            &["Trash"],
            "archive",
            [
                "Archive: Trash > Archive 1",
                "All: Trash > All 1",
                "Archive: +Archive -Trash 1",
            ],
        ),
        (
            read,
            &["Trash"],
            "to Work",
            [
                "Work: Trash > Work 1",
                "All+Work: Trash > Work 1",
                "Work: +Work -Trash 1",
            ],
        ),
        (
            read,
            &["Trash"],
            "+Work",
            [
                "Unsupported",
                "All+Work: Trash > Work 1",
                "Work: +Work -Trash 1",
            ],
        ),
        (
            read,
            &["Trash"],
            "junk",
            [
                "Junk junk: +JUNK 1, Trash > Junk 1",
                "Junk junk: +JUNK 1, Trash > Junk 1",
                "Junk junk: +JUNK 1, +Junk -Trash 1",
            ],
        ),
        (
            read,
            &["Trash"],
            "delete",
            [
                "nowhere: delete 1",
                "nowhere: delete 1",
                "nowhere: delete 1",
            ],
        ),
        (
            junk,
            &["Junk"],
            "delete",
            [
                "nowhere junk: delete 1",
                "nowhere junk: delete 1",
                "nowhere junk: delete 1",
            ],
        ),
        // Only what has been thrown away already can be deleted for good.
        (
            read,
            &["Inbox"],
            "delete",
            ["Inbox: ", "All+Inbox: ", "Inbox: "],
        ),
        (
            junk,
            &["Junk"],
            "not junk",
            [
                "Inbox not_junk: +NOT_JUNK -JUNK 1, Junk > Inbox 1",
                "All+Inbox not_junk: +NOT_JUNK -JUNK 1, Junk > Inbox 1",
                "Inbox not_junk: +NOT_JUNK -JUNK 1, +Inbox -Junk 1",
            ],
        ),
        (
            read,
            &["Inbox"],
            "to Work",
            [
                "Work: Inbox > Work 1",
                "All+Work: +Work -Inbox 1",
                "Work: +Work -Inbox 1",
            ],
        ),
        (
            read,
            &["Archive"],
            "to Work",
            ["Work: Archive > Work 1", "", "Work: +Work -Archive 1"],
        ),
        (
            read,
            &["Work", "Inbox"],
            "to Home",
            [
                "",
                "All+Home: +Home -Inbox -Work 1",
                "Home: +Home -Inbox -Work 1",
            ],
        ),
        // Moving something to the trash is throwing it away, whatever it is called.
        (
            read,
            &["Inbox"],
            "to Trash",
            [
                "Trash: Inbox > Trash 1",
                "Trash: All > Trash 1",
                "Trash: +Trash -Inbox 1",
            ],
        ),
        (
            read,
            &["Trash"],
            "to Inbox",
            [
                "Inbox: Trash > Inbox 1",
                "All+Inbox: Trash > Inbox 1",
                "Inbox: +Inbox -Trash 1",
            ],
        ),
        (
            read,
            &["Inbox"],
            "+Work",
            [
                "Unsupported",
                "All+Inbox+Work: +Work 1",
                "Inbox+Work: +Work 1",
            ],
        ),
        (
            read,
            &["Inbox", "Work"],
            "-Work",
            ["", "All+Inbox: -Work 1", "Inbox: -Work 1"],
        ),
        // Nothing may be nowhere.
        (
            read,
            &["Work"],
            "-Work",
            ["Unsupported", "All: -Work 1", "Archive: +Archive -Work 1"],
        ),
        (
            read,
            &["Inbox"],
            "-Inbox",
            ["Unsupported", "All: -Inbox 1", "Archive: +Archive -Inbox 1"],
        ),
        (
            unread,
            &["Inbox"],
            "read",
            ["Inbox: +SEEN 1", "All+Inbox: +SEEN 1", "Inbox: +SEEN 1"],
        ),
        (
            read,
            &["Inbox"],
            "read",
            ["Inbox: ", "All+Inbox: ", "Inbox: "],
        ),
        (
            read,
            &["Inbox"],
            "unread",
            [
                "Inbox unread: -SEEN 1",
                "All+Inbox unread: -SEEN 1",
                "Inbox unread: -SEEN 1",
            ],
        ),
        (
            read,
            &["Inbox"],
            "star",
            [
                "Inbox flagged: +FLAGGED 1",
                "All+Inbox flagged: +FLAGGED 1",
                "Inbox flagged: +FLAGGED 1",
            ],
        ),
        (
            read | Flags::FLAGGED,
            &["Inbox"],
            "unstar",
            [
                "Inbox: -FLAGGED 1",
                "All+Inbox: -FLAGGED 1",
                "Inbox: -FLAGGED 1",
            ],
        ),
        (
            read,
            &["Inbox"],
            "important",
            [
                "Inbox important: +IMPORTANT 1",
                "All+Inbox important: +IMPORTANT 1",
                "Inbox important: +IMPORTANT 1",
            ],
        ),
        (
            read | Flags::IMPORTANT,
            &["Inbox"],
            "not important",
            [
                "Inbox: -IMPORTANT 1",
                "All+Inbox: -IMPORTANT 1",
                "Inbox: -IMPORTANT 1",
            ],
        ),
    ];
    let mut wrong = Vec::new();
    for (flags, places, action, expected) in cases {
        for (shape, expected) in SHAPES
            .into_iter()
            .zip(expected)
            .filter(|(_, e)| !e.is_empty())
        {
            let got = block_on(try_out(shape, *flags, places, action));
            if got != *expected {
                wrong.push(format!(
                    "{shape:?}, {places:?}, {action}:\n  {got}\n  {expected}"
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Question, own answer in Sent, another message that is filed, the last one, and an answer that is
/// being written.
async fn conversation(shape: Shape) -> (Desk, Vec<MessageId>) {
    let desk = Desk::new(shape).await;
    let mut ids = Vec::new();
    for (l, place) in [
        (letter(1), "Inbox"),
        (letter(2).mine().reply_to(1), "Sent"),
        (letter(3).reply_to(1).unread(), "Work"),
        (letter(4).reply_to(2).unread(), "Inbox"),
        (
            letter(5)
                .mine()
                .reply_to(4)
                .flags(Flags::SEEN | Flags::DRAFT),
            "Drafts",
        ),
    ] {
        ids.push(desk.put_one(&l, &[place]).await);
    }
    (desk, ids)
}

#[test]
fn the_place_decides_which_messages_of_a_conversation_are_meant() {
    // What a conversation looks like after an action, as seen in a mailbox. Letters that stay as
    // they are are left out.
    let cases: &[(&str, &str, [&str; 3])] = &[
        (
            "Inbox",
            "archive",
            [
                "1 Archive, 4 Archive unread",
                "1 All, 4 All unread",
                "1 Archive, 4 Archive unread",
            ],
        ),
        (
            "",
            "archive",
            [
                "1 Archive, 4 Archive unread",
                "1 All, 4 All unread",
                "1 Archive, 4 Archive unread",
            ],
        ),
        // Where a message is in one folder, that folder is what the user is cleaning up.
        (
            "Work",
            "archive",
            [
                "3 Archive unread",
                "1 All, 4 All unread",
                "1 Archive, 4 Archive unread",
            ],
        ),
        ("Inbox", "trash", ["1 Trash, 4 Trash unread", "1-4", "1-4"]),
        ("Work", "trash", ["3 Trash unread", "1-4", "1-4"]),
        ("", "trash", ["1-4", "1-4", "1-4"]),
        (
            "Drafts",
            "trash",
            ["5 Trash draft", "5 Trash draft", "5 Trash draft"],
        ),
        (
            "Inbox",
            "to Home",
            [
                "1 Home, 4 Home unread",
                "1 All+Home, 4 All+Home unread",
                "1 Home, 4 Home unread",
            ],
        ),
        (
            "Inbox",
            "junk",
            [
                "1 Junk junk, 4 Junk unread junk",
                "1 Junk junk, 4 Junk unread junk",
                "1 Junk junk, 4 Junk unread junk",
            ],
        ),
        (
            "Inbox",
            "read",
            [
                "3 Work, 4 Inbox",
                "3 All+Work, 4 All+Inbox",
                "3 Work, 4 Inbox",
            ],
        ),
        (
            "Work",
            "read",
            [
                "3 Work, 4 Inbox",
                "3 All+Work, 4 All+Inbox",
                "3 Work, 4 Inbox",
            ],
        ),
        (
            "Inbox",
            "star",
            [
                "4 Inbox unread flagged",
                "4 All+Inbox unread flagged",
                "4 Inbox unread flagged",
            ],
        ),
        (
            "Work",
            "star",
            [
                "3 Work unread flagged",
                "3 All+Work unread flagged",
                "3 Work unread flagged",
            ],
        ),
        (
            "Sent",
            "star",
            ["2 Sent flagged", "2 All+Sent flagged", "2 Sent flagged"],
        ),
    ];
    for (place, action, expected) in cases {
        for (shape, expected) in SHAPES.into_iter().zip(expected) {
            block_on(async {
                let (desk, ids) = conversation(shape).await;
                let before = desk.show_all(&ids).await;
                desk.click_in(place, ids[0], action).await;
                let after = desk.show_all(&ids).await;
                let changed: Vec<String> = (0..ids.len())
                    .filter(|i| before[*i] != after[*i])
                    .map(|i| format!("{} {}", i + 1, after[i]))
                    .collect();
                let expected = match *expected {
                    "1-4" => "1 Trash, 2 Trash, 3 Trash unread, 4 Trash unread",
                    e => e,
                };
                assert_eq!(
                    changed.join(", "),
                    expected,
                    "{shape:?}: {action} in {place}"
                );
                desk.check().await;
                desk.send().await;
                assert_eq!(
                    desk.show_all(&ids).await,
                    after,
                    "{shape:?}: {action} in {place}, sent"
                );
            });
        }
    }
}

#[test]
fn marking_as_unread_concerns_the_last_message_that_came_in() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let first = desk.put_one(&letter(1), &["Inbox"]).await;
        let second = desk.put_one(&letter(2).reply_to(1), &["Inbox"]).await;
        let answer = desk.put_one(&letter(3).mine().reply_to(2), &["Sent"]).await;
        desk.click_in("Inbox", first, "unread").await;
        assert_eq!(
            desk.show_all(&[first, second, answer]).await,
            ["Inbox", "Inbox unread", "Sent"]
        );
        // If there is only the user's own, it has to do.
        let own = desk.put_one(&letter(4).mine(), &["Sent"]).await;
        desk.click_in("Sent", own, "unread").await;
        assert_eq!(desk.show(own).await, "Sent unread");
    });
}

#[test]
fn copies_share_their_marks_but_not_their_places() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        // Written to a mailing list that sends it back.
        let sent = desk.put_one(&letter(1).mine(), &["Sent"]).await;
        let back = Letter {
            size: 9000,
            ..letter(1).mine()
        }
        .unread();
        let back = desk.put_one(&back, &["Inbox"]).await;
        assert_eq!(desk.thread_of(sent).await, desk.thread_of(back).await);
        desk.click(sent, "star").await;
        desk.click(back, "read").await;
        assert_eq!(
            desk.show_all(&[sent, back]).await,
            ["Sent flagged", "Inbox flagged"]
        );
        desk.click_in("Inbox", back, "archive").await;
        assert_eq!(
            desk.show_all(&[sent, back]).await,
            ["Sent flagged", "Archive flagged"]
        );
        // Junk is what came in.
        desk.click_in("", back, "junk").await;
        assert_eq!(
            desk.show_all(&[sent, back]).await,
            ["Sent flagged", "Junk flagged junk"]
        );
        desk.check().await;
    });
}

#[test]
fn everything_means_what_was_there_when_the_list_was_read() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let ids = desk
                .put(&(1..=8).map(letter).collect::<Vec<_>>(), &["Inbox"])
                .await;
            let up_to = desk
                .store
                .list(desk.view("Inbox").await, 0, 3)
                .await
                .unwrap()
                .up_to;
            let late = desk.put_one(&letter(9), &["Inbox"]).await;
            // One of the conversations has grown since.
            let reply = desk.put_one(&letter(10).reply_to(3), &["Inbox"]).await;

            let all = Target::Everything {
                view: desk.view("Inbox").await,
                up_to,
            };
            let acted = desk.store.act(all, Action::Archive).await.unwrap();
            assert_eq!(acted.count, 8);
            assert_eq!(desk.listed(desk.view("Inbox").await).await, [3, 9]);
            let archived = desk.show(ids[0]).await;
            assert_eq!(archived, shape.archive());
            assert!(ids.len() == 8 && desk.show(late).await == desk.show(reply).await);

            // Taken back as a whole, although it took several transactions, and although a part of it
            // has reached the server.
            let op = desk.next_op().await;
            let outcome = desk.success(&op);
            desk.store.complete(op, outcome).await.unwrap();
            let changes = desk.store.undo(acted.undo.unwrap()).await.unwrap();
            assert_eq!(changes.threads[&desk.account].len(), 8);
            assert_eq!(
                desk.listed(desk.view("Inbox").await).await,
                [3, 9, 8, 7, 6, 5, 4, 2, 1]
            );
            desk.send().await;
            desk.check().await;
            assert_eq!(desk.listed(desk.view("Inbox").await).await.len(), 9);
        });
    }
}

#[test]
fn an_open_conversation_is_put_away_as_far_as_it_was_seen() {
    for shape in SHAPES {
        for (action, there) in [(Action::Archive, shape.archive()), (Action::Trash, "Trash")] {
            block_on(async {
                let desk = Desk::new(shape).await;
                let seen = desk
                    .put(&[letter(1), letter(2).reply_to(1)], &["Inbox"])
                    .await;
                let id = desk.thread_of(seen[1]).await;
                let up_to = seen[1];
                // This one comes while the other two are being read.
                let late = desk.put_one(&letter(3).reply_to(1), &["Inbox"]).await;
                let before = desk.show(late).await;

                let view = Some(desk.view("Inbox").await);
                let acted = desk
                    .store
                    .act(Target::Open { id, view, up_to }, action.clone())
                    .await
                    .unwrap();
                assert_eq!(acted.count, 1);
                assert_eq!(
                    desk.show_all(&seen).await,
                    [there; 2],
                    "{shape:?} {action:?}"
                );
                assert_eq!(desk.show(late).await, before, "nobody has decided about it");
                assert_eq!(
                    desk.listed(desk.view("Inbox").await).await.len(),
                    1,
                    "because of that one"
                );
                desk.check().await;

                desk.store.undo(acted.undo.unwrap()).await.unwrap();
                assert_eq!(
                    desk.show_all(&[seen[0], seen[1], late]).await,
                    [before.as_str(); 3]
                );
                desk.check().await;
            });
        }
    }
}

#[test]
fn a_copy_that_was_found_later_is_put_away_with_the_message() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        // Somebody writes to the own address. The two are shown as one message.
        let up_to = desk.put_one(&letter(1).mine(), &["Sent"]).await;
        let came = desk.put_one(&letter(1).mine(), &["Inbox"]).await;
        let id = desk.thread_of(came).await;
        assert_eq!(desk.store.thread(id).await.unwrap().messages.len(), 1);

        let view = Some(desk.view("Inbox").await);
        let acted = desk
            .store
            .act(Target::Open { id, view, up_to }, Action::Archive)
            .await
            .unwrap();
        assert_eq!(acted.count, 1);
        assert_eq!(desk.show_all(&[up_to, came]).await, ["Sent", "Archive"]);
        desk.check().await;
    });
}

#[test]
fn undo_reaches_changes_in_every_state_of_their_processing() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let ids = desk
                .put(&(1..=8).map(letter).collect::<Vec<_>>(), &["Inbox"])
                .await;
            let before = desk.show(ids[0]).await;
            let acted = desk
                .store
                .act(Target::Messages { ids: ids.clone() }, Action::Trash)
                .await
                .unwrap();
            // 1 to 3 are done, 4 to 6 on their way, and 7 and 8 still here.
            let done = desk.next_op().await;
            let outcome = desk.success(&done);
            desk.store.complete(done, outcome).await.unwrap();
            let under_way = desk.next_op().await;

            desk.store.undo(acted.undo.unwrap()).await.unwrap();
            assert_eq!(
                desk.show_all(&ids).await,
                vec![before.clone(); 8],
                "{shape:?}"
            );
            // The answer to what was under way changes nothing any more.
            let outcome = desk.success(&under_way);
            desk.store.complete(under_way, outcome).await.unwrap();
            assert_eq!(
                desk.show_all(&ids).await,
                vec![before.clone(); 8],
                "{shape:?}"
            );
            let sent = desk.send().await;
            let numbers: Vec<&str> = sent
                .iter()
                .flat_map(|s| s.split(' ').filter(|w| w.parse::<u32>().is_ok()))
                .collect();
            assert_eq!(
                numbers,
                ["1", "2", "3", "4", "5", "6"],
                "{shape:?}: {sent:?}"
            );
            assert_eq!(desk.show_all(&ids).await, vec![before; 8], "{shape:?}");
            desk.check().await;
        });
    }
}

#[test]
fn undo_leaves_alone_what_the_user_has_changed_since() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let id = desk.put_one(&letter(1), &["Inbox"]).await;
            let inbox = desk.show(id).await;
            // Marks and places have nothing to do with each other.
            let archived = desk.click(id, "archive").await.undo.unwrap();
            desk.click(id, "star").await;
            desk.store.undo(archived).await.unwrap();
            assert_eq!(desk.show(id).await, format!("{inbox} flagged"));

            // Archived, then thrown away: it stays where it is.
            let archived = desk.click(id, "archive").await.undo.unwrap();
            let binned = desk.click(id, "trash").await.undo.unwrap();
            desk.store.undo(archived).await.unwrap();
            assert_eq!(desk.show(id).await, "Trash flagged");
            // The other one leads back to where it was when it was thrown away.
            desk.store.undo(binned).await.unwrap();
            assert_eq!(desk.show(id).await, format!("{} flagged", shape.archive()));
            desk.check().await;
        });
    }
}

#[test]
fn an_undone_undo_is_not_offered_but_later_actions_work_as_usual() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let id = desk.put_one(&letter(1), &["Inbox"]).await;
        let undo = desk.click(id, "archive").await.undo.unwrap();
        desk.send().await;
        desk.store.undo(undo).await.unwrap();
        desk.send().await;
        let undo = desk.click(id, "to Work").await.undo.unwrap();
        assert_eq!(desk.send().await, ["Inbox > Work 1"]);
        desk.store.undo(undo).await.unwrap();
        assert_eq!(desk.send().await, ["Work > Inbox 1"]);
    });
}

#[test]
fn actions_that_cannot_work_change_nothing() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let id = desk.put_one(&letter(1), &["Inbox"]).await;
        let kind = |r: pr_types::Result<Acted>| r.unwrap_err().kind;
        let target = Target::Messages { ids: vec![id] };
        for until in [NOW, NOW - 1, i64::MIN] {
            assert_eq!(
                kind(
                    desk.store
                        .act(target.clone(), Action::Snooze { until })
                        .await
                ),
                ErrorKind::Invalid
            );
        }
        let nowhere = MailboxId(99_999);
        for action in [
            Action::Move {
                mailbox_id: nowhere,
            },
            Action::AddLabel {
                mailbox_id: nowhere,
            },
            Action::RemoveLabel {
                mailbox_id: nowhere,
            },
        ] {
            assert_eq!(
                kind(desk.store.act(target.clone(), action).await),
                ErrorKind::NotFound
            );
        }
        // Into another account: that would have to be a copy.
        let other = desk
            .store
            .add_account(account(Shape::Folders))
            .await
            .unwrap()
            .id;
        let list = vec![
            mailbox("Inbox", Some(MailboxRole::Inbox), MailboxKind::Folder),
            mailbox("X", None, MailboxKind::Folder),
        ];
        let added = desk
            .store
            .reconcile_mailboxes(other, list)
            .await
            .unwrap()
            .added;
        let there = Action::Move {
            mailbox_id: added[1],
        };
        assert_eq!(
            kind(desk.store.act(target.clone(), there).await),
            ErrorKind::Invalid
        );
        // Half of a selection is not enough: nothing of it happens.
        let second = desk.put_one(&letter(2), &["Work"]).await;
        let both = Target::Messages {
            ids: vec![second, id],
        };
        assert_eq!(
            kind(desk.store.act(both, desk.action("+Home").await).await),
            ErrorKind::Unsupported
        );
        // What does not exist any more is not an error.
        let gone = Target::Messages {
            ids: vec![MessageId(4711)],
        };
        let acted = desk.store.act(gone, Action::Star).await.unwrap();
        assert!(acted.undo.is_none() && acted.count == 0 && acted.changes.is_empty());
        let gone = Target::Threads {
            ids: vec![ThreadId(4711)],
            view: None,
        };
        assert_eq!(desk.store.act(gone, Action::Trash).await.unwrap().count, 0);
        // A list that is not one of conversations.
        let all = Target::Everything {
            view: View::Outbox { account_id: None },
            up_to: MessageId(100),
        };
        assert_eq!(
            kind(desk.store.act(all, Action::Star).await),
            ErrorKind::Unsupported
        );

        assert_eq!(desk.show_all(&[id, second]).await, ["Inbox", "Work"]);
        assert!(desk.next().await.operation.is_none());
        desk.check().await;
    });
}

#[test]
fn a_snoozed_conversation_leaves_the_inbox_and_comes_back_at_the_top() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let ids = desk
                .put(&(1..=3).map(letter).collect::<Vec<_>>(), &["Inbox"])
                .await;
            let inbox = desk.view("Inbox").await;
            let snoozed = View::Snoozed { account_id: None };
            let until = NOW + 5 * DAY;
            let later = Action::Snooze { until: until + 60 };
            desk.store
                .act(Target::Messages { ids: vec![ids[1]] }, later)
                .await
                .unwrap();
            let one = Target::Threads {
                ids: vec![desk.thread_of(ids[0]).await],
                view: Some(inbox.clone()),
            };
            desk.store.act(one, Action::Snooze { until }).await.unwrap();

            assert_eq!(desk.listed(inbox.clone()).await, [3]);
            // The next one to come back is at the top.
            assert_eq!(desk.listed(snoozed.clone()).await, [1, 2]);
            assert_eq!(
                desk.store.list(snoozed.clone(), 0, 1).await.unwrap().items[0].snoozed_until,
                Some(until)
            );
            assert!(
                desk.next().await.operation.is_none(),
                "servers know nothing of this"
            );
            assert_eq!(desk.store.next_wakeup().await.unwrap(), Some(until));
            assert!(desk.store.wake(until - 1).await.unwrap().0.is_empty());

            let (woken, _) = desk.store.wake(until).await.unwrap();
            assert_eq!(woken.len(), 1);
            assert_eq!(
                (woken[0].from.email.as_str(), woken[0].subject.as_str()),
                ("ann@example.com", "Subject 1")
            );
            assert_eq!(desk.listed(inbox.clone()).await, [1, 3]);
            assert_eq!(desk.listed(snoozed.clone()).await, [2]);
            let row = desk
                .store
                .list(inbox.clone(), 0, 1)
                .await
                .unwrap()
                .items
                .remove(0);
            assert_eq!(
                (row.returned_at, row.unread_count, row.snoozed_until),
                (Some(until), 1, None)
            );
            assert_eq!(
                row.date,
                letter(1).received_at,
                "the message is as old as before"
            );
            assert_eq!(desk.send().await, ["-SEEN 1"]);

            // Once it has been opened it is an ordinary conversation again.
            desk.store.opened(row.id).await.unwrap();
            assert_eq!(desk.listed(inbox).await, [3, 1]);
            assert!(desk.store.opened(row.id).await.unwrap().is_empty());
            desk.check().await;
        });
    }
}

#[test]
fn what_was_archived_returns_to_the_inbox_when_its_snooze_ends() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let id = desk.put_one(&letter(1), &["Work"]).await;
            let undo = desk.click_in("Work", id, "snooze").await.undo.unwrap();
            assert_eq!(desk.listed(View::Snoozed { account_id: None }).await, [1]);
            assert_eq!(desk.listed(desk.view("Work").await).await, [1]);
            desk.store.undo(undo).await.unwrap();
            assert_eq!(
                desk.listed(View::Snoozed { account_id: None }).await,
                [0; 0]
            );

            desk.click_in("Work", id, "snooze").await;
            desk.store.wake(NOW + DAY).await.unwrap();
            assert_eq!(desk.listed(desk.view("Inbox").await).await, [1]);
            // Thrown away in the meantime: then nobody wants to be reminded.
            desk.click_in("Inbox", id, "snooze").await;
            desk.click(id, "trash").await;
            desk.query(|c| {
                assert_eq!(
                    c.query_row(
                        "SELECT count(*) FROM thread WHERE snoozed_until > 0",
                        [],
                        |r| r.get::<_, i64>(0)
                    )?,
                    1
                );
                Ok(())
            })
            .await;
            assert!(desk.store.wake(NOW + DAY).await.unwrap().0.is_empty());
            assert_eq!(desk.store.next_wakeup().await.unwrap(), None);
            assert_eq!(desk.show(id).await, "Trash unread");
            desk.check().await;
        });
    }
}

#[test]
fn whoever_files_a_snoozed_conversation_is_done_with_it() {
    block_on(async {
        let desk = Desk::new(Shape::Google).await;
        for (n, action) in ["archive", "trash", "to Work", "inbox", "junk", "unsnooze"]
            .into_iter()
            .enumerate()
        {
            let id = desk.put_one(&letter(n as u32 + 1), &["Inbox"]).await;
            desk.click_in("Inbox", id, "snooze").await;
            let undo = desk.click_in("Inbox", id, action).await.undo.unwrap();
            assert_eq!(desk.store.next_wakeup().await.unwrap(), None, "{action}");
            desk.store.undo(undo).await.unwrap();
            assert_eq!(
                desk.store.next_wakeup().await.unwrap(),
                Some(NOW + DAY),
                "{action}, undone"
            );
            desk.click_in("Inbox", id, "unsnooze").await;
        }
    });
}

#[test]
fn a_muted_conversation_stays_out_of_the_inbox() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let id = desk.put_one(&letter(1), &["Inbox"]).await;
            let undo = desk.click_in("Inbox", id, "mute").await.undo.unwrap();
            assert_eq!(desk.show(id).await, shape.archive());
            desk.send().await;

            let new = letter(2).reply_to(1).unread().at(NOW);
            let applied = desk
                .sync("Inbox", vec![desk.upsert(&new, &["Inbox"])])
                .await;
            assert_eq!(applied.new.len(), 1);
            assert_eq!(desk.listed(desk.view("Inbox").await).await, [0; 0]);
            assert_eq!(
                desk.show(applied.new[0]).await,
                format!("{} unread", shape.archive())
            );
            assert_eq!(desk.send().await.len(), 1);
            // Rules see it, but whoever shows notifications is told.
            let arrivals = desk.store.arrivals(desk.account, 10).await.unwrap();
            assert!(
                arrivals.len() == 1
                    && arrivals[0].muted
                    && !arrivals[0].in_inbox
                    && !arrivals[0].category_chosen
                    && arrivals[0].unread
            );

            // Undoing brings back what the action had archived, and lets new mail in again.
            desk.store.undo(undo).await.unwrap();
            assert_eq!(desk.listed(desk.view("Inbox").await).await, [1]);
            let applied = desk
                .sync(
                    "Inbox",
                    vec![desk.upsert(&letter(3).reply_to(2).unread().at(NOW), &["Inbox"])],
                )
                .await;
            assert!(!desk.store.arrivals(desk.account, 10).await.unwrap()[1].muted);
            assert!(desk.show(applied.new[0]).await.contains("Inbox"));
            desk.check().await;
        });
    }
}

#[test]
fn a_decision_about_a_conversation_counts_even_if_it_has_left_the_list() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let id = desk.put_one(&letter(1), &["Inbox"]).await;
        // The screen still shows it in the trash.
        assert_eq!(desk.click_in("Trash", id, "mute").await.count, 1);
        assert_eq!(desk.show(id).await, "Archive");
        assert_eq!(desk.click_in("Trash", id, "unmute").await.count, 1);
        assert_eq!(desk.number("SELECT /* test */ muted FROM thread").await, 0);
        // Everything else is about the messages in the trash, and there are none.
        for action in ["inbox", "star", "delete", "to Work"] {
            let acted = desk.click_in("Trash", id, action).await;
            assert_eq!(acted.count, 0, "{action}");
        }
        desk.check().await;
    });
}

#[test]
fn what_has_come_back_is_told_even_if_the_rest_fails() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let letters: Vec<_> = (1..=5).map(letter).collect();
        for id in desk.put(&letters, &["Inbox"]).await {
            desk.click_in("Inbox", id, "snooze").await;
        }
        desk.damage(
            "UPDATE message SET chips = 'nonsense' WHERE id = (SELECT max(id) FROM message)",
        )
        .await;
        let (woken, changes) = desk.store.wake(NOW + DAY).await.unwrap();
        let mut back: Vec<_> = woken.iter().map(|w| w.thread_id).collect();
        back.sort();
        assert_eq!(back.len(), 3, "as many as belong together");
        assert!(changes.threads[&desk.account].iter().eq(&back));
        let inbox = desk.listed(desk.view("Inbox").await).await;
        assert_eq!(inbox.len(), 3);
        // The others are not forgotten, and neither is what is wrong with them.
        assert_eq!(desk.store.next_wakeup().await.unwrap(), Some(NOW + DAY));
        assert!(desk.store.wake(NOW + DAY).await.is_err());
    });
}

#[test]
fn new_mail_ends_a_snooze() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let id = desk.put_one(&letter(1), &["Inbox"]).await;
        desk.click_in("Inbox", id, "snooze").await;
        desk.sync(
            "Inbox",
            vec![desk.upsert(&letter(2).reply_to(1).unread().at(NOW), &["Inbox"])],
        )
        .await;
        assert_eq!(desk.store.next_wakeup().await.unwrap(), None);
        assert_eq!(desk.listed(desk.view("Inbox").await).await, [1]);

        // But not an old message that somebody has put there.
        desk.click_in("Inbox", id, "snooze").await;
        desk.sync(
            "Inbox",
            vec![desk.upsert(&letter(3).reply_to(1), &["Inbox"])],
        )
        .await;
        assert_eq!(desk.store.next_wakeup().await.unwrap(), Some(NOW + DAY));
    });
}

#[test]
fn a_tab_is_chosen_for_a_conversation_and_learned_for_its_sender() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let promo = |n| letter(n).from("Shop").category(Category::Promotions);
        let ids = desk.put(&[promo(1), promo(2)], &["Inbox"]).await;
        let tab = |category| View::Role {
            role: MailboxRole::Inbox,
            account_id: None,
            category: Some(category),
        };
        assert_eq!(desk.listed(tab(Category::Promotions)).await, [2, 1]);

        let target = |id: MessageId| Target::Messages { ids: vec![id] };
        let once = Action::SetCategory {
            category: Category::Updates,
            always: false,
        };
        desk.store.act(target(ids[0]), once).await.unwrap();
        assert_eq!(desk.listed(tab(Category::Updates)).await, [1]);
        // An answer from anybody stays in the tab the user chose, and is announced there.
        let answer = letter(3).reply_to(1).unread().at(NOW);
        desk.put_one(&answer.category(Category::Primary), &["Inbox"])
            .await;
        assert_eq!(desk.listed(tab(Category::Updates)).await, [1]);
        let news = desk.store.arrivals(desk.account, 10).await.unwrap();
        let tabs: Vec<_> = news
            .iter()
            .map(|a| (a.category, a.category_chosen))
            .collect();
        assert_eq!(tabs, [(Category::Updates, true)]);

        let always = Action::SetCategory {
            category: Category::Primary,
            always: true,
        };
        let undo = desk
            .store
            .act(target(ids[1]), always)
            .await
            .unwrap()
            .undo
            .unwrap();
        desk.put_one(&promo(4), &["Inbox"]).await;
        assert_eq!(desk.listed(tab(Category::Primary)).await, [4, 2]);
        desk.store.undo(undo).await.unwrap();
        desk.put_one(&promo(5), &["Inbox"]).await;
        assert_eq!(desk.listed(tab(Category::Promotions)).await, [5, 2]);

        // First the conversation, and then the question whether that is meant for all of them.
        let social = |always| Action::SetCategory {
            category: Category::Social,
            always,
        };
        desk.store.act(target(ids[1]), social(false)).await.unwrap();
        let taught = desk.store.act(target(ids[1]), social(true)).await.unwrap();
        assert_eq!(taught.count, 1);
        assert!(
            desk.store
                .act(target(ids[1]), social(true))
                .await
                .unwrap()
                .undo
                .is_none(),
            "it is known"
        );
        desk.put_one(&promo(6), &["Inbox"]).await;
        desk.store.undo(taught.undo.unwrap()).await.unwrap();
        desk.put_one(&promo(7), &["Inbox"]).await;
        assert_eq!(desk.listed(tab(Category::Social)).await, [6, 2]);
        assert_eq!(desk.listed(tab(Category::Promotions)).await, [7, 5]);
        desk.check().await;
    });
}

#[test]
fn new_mail_is_reported_once_and_rules_are_applied_together_with_that() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let new: Vec<_> = (1..=4)
                .map(|n| letter(n).unread().at(NOW - 60 + i64::from(n)))
                .collect();
            let changes = new.iter().map(|l| desk.upsert(l, &["Inbox"])).collect();
            let applied = desk.sync("Inbox", changes).await;
            assert_eq!(applied.new.len(), 4);
            let arrivals = desk.store.arrivals(desk.account, 10).await.unwrap();
            assert_eq!(
                arrivals.iter().map(|a| a.message_id).collect::<Vec<_>>(),
                applied.new
            );
            assert_eq!(arrivals[0].headers.subject, "Subject 1");
            assert!(arrivals.iter().all(|a| a.in_inbox
                && a.unread
                && !a.muted
                && !a.blocked
                && !a.body_ready));

            // The program can end before anybody has dealt with them.
            let missing = Action::Move {
                mailbox_id: MailboxId(4711),
            };
            let settle = |id, actions| Settled {
                message_id: id,
                actions,
            };
            let settled = vec![
                settle(
                    applied.new[0],
                    vec![desk.action("to Work").await, Action::MarkRead],
                ),
                settle(applied.new[1], vec![missing, Action::Star]),
                settle(
                    applied.new[2],
                    vec![Action::SetCategory {
                        category: Category::Forums,
                        always: false,
                    }],
                ),
            ];
            desk.store
                .settle_arrivals(desk.account, settled.clone())
                .await
                .unwrap();
            let looks = desk.show_all(&applied.new).await;
            assert!(looks[0].ends_with("Work"), "{looks:?}");
            assert!(
                looks[1].ends_with("Inbox unread flagged"),
                "a mailbox that has disappeared stops nothing"
            );
            let forums = View::Role {
                role: MailboxRole::Inbox,
                account_id: None,
                category: Some(Category::Forums),
            };
            assert_eq!(desk.listed(forums).await, [3]);
            assert_eq!(
                desk.store.arrivals(desk.account, 10).await.unwrap().len(),
                1
            );
            // Once is enough.
            assert!(
                desk.store
                    .settle_arrivals(desk.account, settled)
                    .await
                    .unwrap()
                    .is_empty()
            );
            // After a day nobody wants to be told any more.
            desk.store.advance_clock(DAY + 1);
            assert!(
                desk.store
                    .arrivals(desk.account, 10)
                    .await
                    .unwrap()
                    .is_empty()
            );
            desk.check().await;
        });
    }
}

#[test]
fn filters_for_older_mail_leave_out_what_the_user_wrote_and_count_conversations() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            // More messages of one conversation than fit into a portion, and another one.
            let mut letters: Vec<_> = (1..=5).map(|n| letter(n).reply_to(1)).collect();
            letters.push(letter(6));
            let mut ids = desk.put(&letters, &["Inbox"]).await;
            for (l, place) in [
                (letter(7).mine().reply_to(1), "Sent"),
                (letter(8).mine(), "Drafts"),
                (letter(9), "Junk"),
            ] {
                desk.put_one(&l, &[place]).await;
            }
            // Something they have sent to themselves has arrived nevertheless.
            let places: &[&str] = if shape == Shape::Folders {
                &["Inbox"]
            } else {
                &["Inbox", "Sent"]
            };
            ids.push(desk.put_one(&letter(10).mine(), places).await);
            // And one that nobody can see any more is not worked on behind their back.
            desk.put_one(&letter(11), &["Work"]).await;
            desk.sync("Work", vec![Change::Remove(desk.address(11, &["Work"]))])
                .await;
            assert_eq!(desk.show(MessageId(ids[6].0 + 1)).await, "nowhere");
            let all = desk
                .store
                .messages_of(Some(desk.account), MessageId(0), 100)
                .await
                .unwrap();
            assert_eq!(all, ids, "{shape:?}");

            let work: Vec<_> = all.iter().map(|id| (*id, vec![Action::Star])).collect();
            let acted = desk.store.act_on_each(work.clone()).await.unwrap();
            assert_eq!(acted.count, 3);
            let again = desk.store.act_on_each(work).await.unwrap();
            assert_eq!((again.count, again.undo), (0, None));
            desk.check().await;
        });
    }
}

#[test]
fn what_is_not_new_is_not_reported_as_new() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let applied = desk
                .sync("Inbox", vec![desk.upsert(&letter(1).unread(), &["Inbox"])])
                .await;
            assert!(applied.new.is_empty(), "it is weeks old");
            // It was here, and somebody has put it into the inbox.
            let known = letter(2).unread().at(NOW).global_id("g2");
            desk.sync("Work", vec![desk.upsert(&known, &["Work"])])
                .await;
            desk.sync("Inbox", Vec::new()).await;
            desk.sync("Inbox", vec![desk.upsert(&known, &["Inbox"])])
                .await;
            assert!(
                desk.store
                    .arrivals(desk.account, 10)
                    .await
                    .unwrap()
                    .is_empty(),
                "{shape:?}"
            );
            // What was sent to other folders by the server is no news either.
            let applied = desk
                .sync(
                    "Work",
                    vec![desk.upsert(&letter(3).unread().at(NOW), &["Work"])],
                )
                .await;
            assert!(applied.new.is_empty());
        });
    }
}

#[test]
fn a_message_that_somebody_puts_back_is_not_news_again() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let new = letter(1).unread().at(NOW);
        let applied = desk
            .sync("Inbox", vec![desk.upsert(&new, &["Inbox"])])
            .await;
        let id = applied.new[0];
        desk.click(id, "archive").await;
        // This server does not say where it went.
        let op = desk.next_op().await;
        let RemoteOp::Move { refs, .. } = op.remote() else {
            panic!("{op:?}")
        };
        let outcome = OpOutcome {
            moved: refs.into_iter().map(|r| (r, None)).collect(),
            ..OpOutcome::default()
        };
        desk.store.complete(op, outcome).await.unwrap();
        // Another device puts it back before anybody has looked at the inbox again.
        let mut back = desk.describe(&new, &["Inbox"]);
        back.r#ref = desk.address(2, &["Inbox"]);
        let changes = vec![desk.left("Inbox", &[]), Change::Upsert(Box::new(back))];
        let applied = desk.sync("Inbox", changes).await;
        assert!(applied.new.is_empty());
        desk.sync("Archive", vec![desk.left("Archive", &[])]).await;
        assert_eq!(desk.show(id).await, "Inbox unread");
        assert_eq!(desk.number("SELECT count(*) FROM message").await, 1);

        // A second delivery is something else: rules have to deal with it, too.
        let mut twins = Vec::new();
        for n in [3, 4] {
            let mut twin = desk.describe(&letter(3).unread().at(NOW), &["Inbox"]);
            twin.r#ref = desk.address(n, &["Inbox"]);
            twins.push(Change::Upsert(Box::new(twin)));
        }
        assert_eq!(desk.sync("Inbox", twins).await.new.len(), 2);
        desk.check().await;
    });
}

#[test]
fn a_mailbox_that_an_action_needs_is_created() {
    block_on(async {
        // A server that has only an inbox.
        let desk = Desk::new(Shape::Folders).await;
        let bare = Desk {
            account: desk
                .store
                .add_account(account(Shape::Folders))
                .await
                .unwrap()
                .id,
            ..desk
        };
        let inbox = mailbox("Inbox", Some(MailboxRole::Inbox), MailboxKind::Folder);
        bare.store
            .reconcile_mailboxes(bare.account, vec![inbox])
            .await
            .unwrap();
        bare.store
            .set_scopes(bare.account, vec![bare.scope_of("Inbox")])
            .await
            .unwrap();
        bare.read_all(&bare.scope_of("Inbox")).await;
        let ids = bare.put(&[letter(1), letter(2)], &["Inbox"]).await;
        bare.click(ids[0], "trash").await;
        bare.click(ids[1], "trash").await;
        assert_eq!(bare.show_all(&ids).await, ["Trash", "Trash"]);
        assert_eq!(bare.send().await, ["create Trash", "Inbox > Trash 1 2"]);
        // The server has not said what it is for, but we know.
        assert_eq!(
            bare.role(MailboxRole::Trash).await.as_deref(),
            Some("Trash")
        );
        assert_eq!(bare.show_all(&ids).await, ["Trash", "Trash"]);
        bare.check().await;
    });
}

#[test]
fn what_is_done_before_an_error_can_be_taken_back() {
    block_on(async {
        // More than fit into one portion.
        let desk = Desk::new(Shape::Folders).await;
        let ids = desk
            .put(&(1..=4).map(letter).collect::<Vec<_>>(), &["Inbox"])
            .await;
        // Something is wrong with what is queued for the last one.
        desk.click(ids[3], "star").await;
        desk.damage("UPDATE op SET kind = 99").await;
        let mut threads = Vec::new();
        for id in &ids {
            threads.push(desk.thread_of(*id).await);
        }
        let shown = async || desk.show_all(&ids).await;
        let before = shown().await;
        let archive = async |ids: &[ThreadId]| {
            let ids = ids.to_vec();
            desk.store
                .act(Target::Threads { ids, view: None }, Action::Archive)
                .await
        };
        // Nothing has happened, and there is nothing to be taken back.
        assert!(archive(&threads[2..]).await.is_err());
        assert_eq!(shown().await, before);

        let done = archive(&threads).await.unwrap();
        assert_eq!(done.error.unwrap().kind, ErrorKind::Storage);
        assert_eq!(done.count, 3);
        assert_eq!(done.changes.threads[&desk.account].len(), 3);
        assert_eq!(shown().await[..3], ["Archive"; 3]);
        desk.store.undo(done.undo.unwrap()).await.unwrap();
        assert_eq!(shown().await, before);

        // The same for what a filter does with old mail.
        let work = |ids: &[MessageId]| ids.iter().map(|id| (*id, vec![Action::Archive])).collect();
        assert!(desk.store.act_on_each(work(&ids[2..])).await.is_err());
        let done = desk.store.act_on_each(work(&ids)).await.unwrap();
        assert_eq!(
            (done.count, done.error.unwrap().kind),
            (3, ErrorKind::Storage)
        );
        assert_eq!(shown().await[..3], ["Archive"; 3]);
        desk.store.undo(done.undo.unwrap()).await.unwrap();
        assert_eq!(shown().await, before);
    });
}
