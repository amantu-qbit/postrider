//! What is sent, in which order, and what becomes of each possible answer.

use super::*;
use crate::content::{Owner, RAW};
use crate::local::Written;
use crate::queue::{Looked, OperationKind, Search};
use pr_types::{Error, ErrorKind};

impl Desk {
    /// Letters 1 to `n` in the inbox.
    async fn inbox(&self, n: u32) -> Vec<MessageId> {
        self.put(&(1..=n).map(letter).collect::<Vec<_>>(), &["Inbox"])
            .await
    }

    async fn queued(&self) -> u32 {
        self.store.queued_operations(None).await.unwrap()
    }
}

#[test]
fn clicks_that_cancel_each_other_never_reach_the_server() {
    // Clicks on a letter in the inbox, and what is left to be sent.
    let cases: &[(&[&str], [&str; 3])] = &[
        (&["star", "unstar"], ["", "", ""]),
        (
            &["unread", "read", "unread"],
            ["-SEEN 1", "-SEEN 1", "-SEEN 1"],
        ),
        (
            &["star", "unread", "unstar", "important"],
            [
                "-SEEN 1, +IMPORTANT 1",
                "-SEEN 1, +IMPORTANT 1",
                "-SEEN 1, +IMPORTANT 1",
            ],
        ),
        (&["archive", "inbox"], ["", "", ""]),
        // Labels stay: nobody has said from where it is to be moved.
        (
            &["archive", "to Work", "to Home"],
            [
                "Inbox > Home 1",
                "-Inbox 1, +Work 1, +Home 1",
                "+Work -Inbox 1, +Home 1",
            ],
        ),
        (&["trash", "archive", "inbox"], ["", "", ""]),
        (
            &["to Work", "trash", "to Work"],
            ["Inbox > Work 1", "+Work -Inbox 1", "+Work -Inbox 1"],
        ),
        (
            &["to Work", "star", "to Trash"],
            [
                "+FLAGGED 1, Inbox > Trash 1",
                "+FLAGGED 1, All > Trash 1",
                "+FLAGGED 1, +Trash -Inbox 1",
            ],
        ),
        (&["trash", "delete"], ["delete 1", "delete 1", "delete 1"]),
    ];
    for (clicks, expected) in cases {
        for (shape, expected) in SHAPES.into_iter().zip(expected) {
            block_on(async {
                let desk = Desk::new(shape).await;
                let id = desk.inbox(1).await[0];
                for c in *clicks {
                    desk.click(id, c).await;
                }
                let look = desk.show(id).await;
                let mut sent = desk.send().await;
                // Marks of one message can go before or after each other.
                sent.sort_by_key(|s| expected.find(s.as_str()));
                assert_eq!(sent.join(", "), *expected, "{shape:?}: {clicks:?}");
                assert_eq!(
                    desk.show(id).await,
                    look.replace("nowhere", "gone"),
                    "{shape:?}: {clicks:?}"
                );
                desk.check().await;
            });
        }
    }
}

#[test]
fn messages_with_the_same_change_share_a_call_and_keep_their_own_order() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let ids = desk.inbox(5).await;
        for (n, action) in [
            (0, "star"),
            (1, "star"),
            (1, "trash"),
            (2, "trash"),
            (3, "star"),
            (4, "star"),
            (0, "trash"),
            (0, "unread"),
        ] {
            desk.click(ids[n], action).await;
        }
        // At most three at once in tests. The second is thrown away only after it was marked.
        let sent = desk.send().await;
        assert_eq!(
            sent,
            [
                "+FLAGGED 1 2 4",
                "Inbox > Trash 1 2 3",
                "+FLAGGED 5",
                "-SEEN 1"
            ],
            "in the order of the clicks, as far as they do not fit together"
        );
        assert_eq!(desk.queued().await, 0);
        desk.check().await;
    });
}

#[test]
fn an_operation_without_an_answer_is_handed_out_again_as_a_retry() {
    block_on(async {
        let mut desk = Desk::new(Shape::Folders).await;
        let ids = desk.inbox(2).await;
        desk.click(ids[0], "star").await;
        let first = desk.next_op().await;
        assert!(!first.retry());
        // Nobody knows whether this one has worked.
        let second = desk.next_op().await;
        assert!(second.retry());
        assert_eq!(second.message_ids(), [ids[0]]);
        // What the first caller says now does not count any more.
        let outcome = desk.success(&first);
        desk.store.complete(first, outcome).await.unwrap();
        assert_eq!(desk.queued().await, 1);

        // The same across a restart, clean or not.
        desk.store.close().await.unwrap();
        desk.store = open(&desk.dir).await;
        let third = desk.next_op().await;
        assert!(third.retry());
        // A change of mind goes behind what may have happened.
        desk.click(ids[0], "unstar").await;
        desk.click(ids[1], "star").await;
        assert_eq!(tell(&third), "again: +FLAGGED 1");
        let outcome = desk.success(&third);
        desk.store.complete(third, outcome).await.unwrap();
        assert_eq!(desk.send().await, ["-FLAGGED 1", "+FLAGGED 2"]);
        assert_eq!(desk.show_all(&ids).await, ["Inbox", "Inbox flagged"]);
    });
}

#[test]
fn each_kind_of_error_has_its_consequence() {
    use ErrorKind as K;
    // Whether the change stays on the screen after one error and after many, and whether it may have
    // been carried out nevertheless.
    let cases = [
        (K::Network, true, true, true),
        (K::Timeout, true, true, true),
        (K::Uncertain, true, true, true),
        (K::Cancelled, true, true, true),
        (K::Storage, true, true, true),
        (K::RateLimited, true, true, false),
        (K::Auth, true, true, false),
        (K::Certificate, true, true, false),
        (K::TlsRequired, true, true, false),
        (K::Locked, true, true, false),
        (K::Protocol, true, false, true),
        (K::Internal, true, false, true),
        (K::Invalid, false, false, false),
        (K::Conflict, false, false, false),
        (K::Quota, false, false, false),
        (K::Permission, false, false, false),
        (K::Unsupported, false, false, false),
    ];
    for (kind, once, often, maybe) in cases {
        block_on(async {
            let desk = Desk::new(Shape::Folders).await;
            let id = desk.inbox(1).await[0];
            desk.click(id, "archive").await;
            for attempt in 0..20 {
                let next = desk.next().await;
                let Some(op) = next.operation else {
                    if next.sync_first.is_empty() {
                        break;
                    }
                    // Before the last attempt somebody has to look whether one of them has worked.
                    desk.sync("Inbox", Vec::new()).await;
                    continue;
                };
                assert_eq!(op.retry(), attempt > 0 && maybe, "{kind:?}");
                let answer = desk.store.fail(op, &Error::new(kind, "no")).await.unwrap();
                let stays = desk.show(id).await == "Archive";
                assert_eq!(answer.rest.is_some(), stays, "{kind:?}");
                assert_eq!(answer.refused.is_empty(), stays, "{kind:?}");
                if attempt == 0 {
                    assert_eq!(stays, once, "{kind:?}");
                }
                if let Some(r) = answer.refused.first() {
                    assert_eq!(
                        (r.action.clone(), r.error.kind),
                        (Some(Action::Archive), kind)
                    );
                    assert_eq!(r.thread_ids, [desk.thread_of(id).await]);
                    assert!(
                        !answer.changes.threads.is_empty(),
                        "the old state shows again"
                    );
                }
            }
            assert_eq!(desk.show(id).await == "Archive", often, "{kind:?}");
            desk.check().await;
        });
    }
}

#[test]
fn one_bad_message_does_not_stop_the_others() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let ids = desk.inbox(3).await;
        let all = Target::Messages { ids: ids.clone() };
        desk.store.act(all, Action::Archive).await.unwrap();
        // The server refuses whatever contains the second one, without saying why.
        let mut calls = Vec::new();
        while let Some(op) = desk.next().await.operation {
            calls.push(tell(&op));
            if op.message_ids().contains(&ids[1]) {
                desk.store.fail(op, &Error::invalid("no")).await.unwrap();
            } else {
                let outcome = desk.success(&op);
                desk.store.complete(op, outcome).await.unwrap();
            }
            assert!(calls.len() < 10, "{calls:?}");
        }
        assert_eq!(
            desk.show_all(&ids).await,
            ["Archive", "Inbox", "Archive"],
            "{calls:?}"
        );
        assert_eq!(calls[0], "Inbox > Archive 1 2 3");
        desk.check().await;
    });
}

#[test]
fn an_answer_counts_for_each_message_alone() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let ids = desk.inbox(3).await;
        desk.store
            .act(Target::Messages { ids: ids.clone() }, Action::Archive)
            .await
            .unwrap();
        let op = desk.next_op().await;
        let mut outcome = desk.success(&op);
        outcome.moved.remove(1);
        outcome.failed = vec![(
            desk.address(2, &["Inbox"]),
            Error::new(ErrorKind::Quota, "full"),
        )];
        let answer = desk.store.complete(op, outcome).await.unwrap();
        assert_eq!(answer.refused.len(), 1);
        assert_eq!(answer.refused[0].thread_ids, [desk.thread_of(ids[1]).await]);
        assert_eq!(desk.show_all(&ids).await, ["Archive", "Inbox", "Archive"]);
        assert!(desk.next().await.operation.is_none());
        desk.check().await;
    });
}

#[test]
fn a_move_without_a_new_address_waits_for_a_sync() {
    block_on(async {
        for tells_later in [true, false] {
            let desk = Desk::new(Shape::Folders).await;
            let id = desk.inbox(1).await[0];
            desk.click(id, "to Work").await;
            let op = desk.next_op().await;
            let moved = vec![(desk.address(1, &["Inbox"]), None)];
            desk.store
                .complete(
                    op,
                    OpOutcome {
                        moved,
                        ..OpOutcome::default()
                    },
                )
                .await
                .unwrap();
            assert_eq!(desk.show(id).await, "Work");
            assert!(desk.store.message(id).await.unwrap().r#ref.is_none());
            // It can be used, but what follows from that has to wait.
            desk.click(id, "star").await;
            let next = desk.next().await;
            assert!(next.operation.is_none());
            assert_eq!(next.sync_first, [desk.id("Work").await]);
            assert_eq!(desk.show(id).await, "Work flagged");

            if tells_later {
                let found = Letter { n: 77, ..letter(1) };
                let mut there = desk.describe(&letter(1), &["Work"]);
                there.r#ref = desk.address(found.n, &["Work"]);
                desk.sync("Work", vec![Change::Upsert(Box::new(there))])
                    .await;
                assert_eq!(
                    desk.store.message(id).await.unwrap().r#ref,
                    Some(desk.address(77, &["Work"]))
                );
                assert_eq!(desk.send().await, ["+FLAGGED 77"]);
                assert_eq!(desk.show(id).await, "Work flagged");
            } else {
                // The sync is over, and it was not there: somebody else has moved or deleted it.
                desk.sync("Work", Vec::new()).await;
                assert_eq!(desk.show(id).await, "nowhere flagged");
                assert_eq!(desk.next().await.sync_first, []);
                assert_eq!(
                    desk.queued().await,
                    0,
                    "nobody is told about changes that wait for nothing"
                );
            }
            assert_eq!(desk.number("SELECT count(*) FROM message").await, 1);
            desk.check().await;
        }
    });
}

#[test]
fn messages_that_are_missing_are_treated_according_to_what_was_asked() {
    // What was queued, how often it was tried, how the message looks when the server has said that it
    // is not there, how many mailboxes the change waits for, and how the message looks after a sync
    // that has not found it either.
    let cases = [
        // The first attempt had worked, or somebody else was faster.
        ("trash", 2, "Trash", 0, "nowhere"),
        ("trash", 1, "Trash", 1, "nowhere"),
        ("star", 1, "Inbox flagged", 1, "nowhere flagged"),
        ("star", 2, "Inbox flagged", 1, "nowhere flagged"),
    ];
    for (action, attempts, then, waits, later) in cases {
        block_on(async {
            let desk = Desk::new(Shape::Folders).await;
            let id = desk.inbox(1).await[0];
            desk.click(id, action).await;
            for _ in 1..attempts {
                let op = desk.next_op().await;
                desk.store
                    .fail(op, &Error::new(ErrorKind::Uncertain, ""))
                    .await
                    .unwrap();
            }
            let op = desk.next_op().await;
            let missing = vec![desk.address(1, &["Inbox"])];
            let answer = desk
                .store
                .complete(
                    op,
                    OpOutcome {
                        missing,
                        ..OpOutcome::default()
                    },
                )
                .await
                .unwrap();
            assert!(answer.refused.is_empty(), "sync will tell");
            assert_eq!(desk.show(id).await, then, "{action}");
            let next = desk.next().await;
            assert!(next.operation.is_none(), "trying the same again is useless");
            assert_eq!(next.sync_first.len(), waits, "{action}");
            desk.sync("Trash", Vec::new()).await;
            desk.sync("Inbox", vec![desk.left("Inbox", &[])]).await;
            assert_eq!(desk.show(id).await, later, "{action}");
            desk.check().await;
        });
    }
}

#[test]
fn deleting_what_is_missing_is_done_unless_it_was_moved_away_before() {
    block_on(async {
        for attempts in [1, 2] {
            let desk = Desk::new(Shape::Folders).await;
            let id = desk.put_one(&letter(1), &["Trash"]).await;
            desk.click(id, "delete").await;
            for _ in 1..attempts {
                let op = desk.next_op().await;
                desk.store
                    .fail(op, &Error::new(ErrorKind::Network, ""))
                    .await
                    .unwrap();
            }
            let op = desk.next_op().await;
            let missing = vec![desk.address(1, &["Trash"])];
            desk.store
                .complete(
                    op,
                    OpOutcome {
                        missing,
                        ..OpOutcome::default()
                    },
                )
                .await
                .unwrap();
            if attempts == 2 {
                assert_eq!(desk.show(id).await, "gone");
                continue;
            }
            // Another device has taken it out of the trash before we could delete it.
            desk.sync("Work", vec![desk.upsert(&letter(1), &["Work"])])
                .await;
            assert_eq!(desk.show(id).await, "Work");
            assert_eq!(desk.send().await, [""; 0]);
            desk.check().await;
        }
    });
}

#[test]
fn what_the_server_does_not_find_is_not_asked_for_again_before_a_sync() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let id = desk.inbox(1).await[0];
        desk.click(id, "star").await;
        for round in 0..5 {
            let op = desk.next_op().await;
            let answer = desk.store.fail(op, &Error::not_found("?")).await.unwrap();
            assert_eq!(answer.refused.len(), usize::from(round == 4));
            if round < 4 {
                let next = desk.next().await;
                assert!(next.operation.is_none() && next.sync_first == [desk.id("Inbox").await]);
                // The message is there after all.
                desk.sync("Inbox", vec![desk.left("Inbox", &[1])]).await;
            }
        }
        assert_eq!(desk.show(id).await, "Inbox");
    });
}

#[test]
fn a_refusal_of_what_was_taken_back_is_not_worth_a_word() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let id = desk.inbox(1).await[0];
        let undo = desk.click(id, "archive").await.undo.unwrap();
        let op = desk.next_op().await;
        desk.store.undo(undo).await.unwrap();
        let answer = desk
            .store
            .fail(op, &Error::new(ErrorKind::Permission, ""))
            .await
            .unwrap();
        assert!(answer.refused.is_empty());
        assert_eq!(desk.show(id).await, "Inbox");
        assert!(desk.next().await.operation.is_none());
    });
}

#[test]
fn a_mailbox_that_cannot_be_created_leaves_everything_as_it_was() {
    block_on(async {
        let mut desk = Desk::new(Shape::Sets).await;
        desk.account = desk
            .store
            .add_account(account(Shape::Sets))
            .await
            .unwrap()
            .id;
        let inbox = mailbox("Inbox", Some(MailboxRole::Inbox), MailboxKind::Label);
        let work = mailbox("Work", None, MailboxKind::Label);
        desk.store
            .reconcile_mailboxes(desk.account, vec![inbox, work])
            .await
            .unwrap();
        desk.store
            .set_scopes(desk.account, desk.scopes())
            .await
            .unwrap();
        desk.read_all(&desk.scopes()[0]).await;
        let ids = desk.inbox(2).await;
        desk.click(ids[0], "archive").await;
        desk.click(ids[1], "to Work").await;
        assert_eq!(desk.show_all(&ids).await, ["Archive", "Work"]);
        let op = desk.next_op().await;
        assert_eq!(tell(&op), "create Archive");
        // While that rests, only what is to go there has to wait.
        let limited = Error::new(ErrorKind::RateLimited, "not now");
        let resting = op.ids();
        desk.store.fail(op, &limited).await.unwrap();
        let next = desk.store.next_operation_except(desk.account, resting);
        let other = next.await.unwrap().operation.unwrap();
        assert_eq!(tell(&other), "+Work -Inbox 2");
        desk.store.fail(other, &limited).await.unwrap();
        let op = desk.next_op().await;
        assert_eq!(tell(&op), "create Archive");
        let answer = desk
            .store
            .fail(op, &Error::new(ErrorKind::Permission, "no"))
            .await
            .unwrap();
        assert_eq!(answer.refused.len(), 1);
        assert_eq!(answer.refused[0].action, Some(Action::Archive));
        assert!(answer.changes.mailbox_list);
        assert_eq!(desk.show_all(&ids).await, ["Inbox", "Work"]);
        assert_eq!(desk.role(MailboxRole::Archive).await, None);
        assert_eq!(desk.send().await, ["+Work -Inbox 2"]);
        desk.check().await;
    });
}

#[test]
fn somebody_else_can_be_faster() {
    // What sync finds while a change of ours is still waiting, and what is sent then.
    let cases: &[(&str, &[&str], Flags, &str)] = &[
        ("star", &["Inbox"], Flags::SEEN.union(Flags::FLAGGED), ""),
        ("star", &["Inbox"], Flags::SEEN, "+FLAGGED 1"),
        ("to Work", &["Work"], Flags::SEEN, ""),
        // The wish is about the message, not about where it was.
        ("to Work", &["Home"], Flags::SEEN, "Home > Work 1"),
        ("trash", &["Work"], Flags::SEEN, "Work > Trash 1"),
    ];
    for (action, places, flags, expected) in cases {
        block_on(async {
            let desk = Desk::new(Shape::Folders).await;
            let id = desk.put_one(&letter(1).global_id("g"), &["Inbox"]).await;
            desk.click(id, action).await;
            let look = desk.show(id).await;
            desk.sync("Inbox", vec![desk.left("Inbox", &[])]).await;
            desk.sync(
                places[0],
                vec![desk.upsert(&letter(1).global_id("g").flags(*flags), places)],
            )
            .await;
            assert_eq!(desk.show(id).await, look, "{action}");
            assert_eq!(
                desk.send().await.join(", "),
                *expected,
                "{action}, {places:?}"
            );
            assert_eq!(desk.show(id).await, look, "{action}");
            desk.check().await;
        });
    }
}

#[test]
fn a_message_that_others_have_taken_out_of_the_trash_keeps_its_labels() {
    block_on(async {
        let desk = Desk::new(Shape::Google).await;
        let l = letter(1).global_id("g");
        let id = desk.put_one(&l, &["Trash"]).await;
        desk.click_in("Trash", id, "archive").await;
        assert_eq!(desk.show(id).await, "All");
        // Somebody does the same elsewhere, and puts a label on it.
        desk.sync("Trash", vec![desk.left("Trash", &[])]).await;
        desk.sync("Inbox", vec![desk.upsert(&l, &["Work"])]).await;
        assert_eq!(desk.show(id).await, "All+Work");
        assert_eq!(desk.send().await, [""; 0]);
        desk.check().await;
    });
}

/// Write a message on this device, as drafts and the outbox do.
async fn write(desk: &Desk, l: &Letter, to: &str, replaces: Option<MessageId>) -> MessageId {
    let mut m = desk.describe(l, &[to]);
    m.raw = Some(
        desk.file(&format!("Message-ID: <letter{}>\r\n\r\nHello", l.n))
            .await,
    );
    let (account, to) = (desk.account.0, desk.id(to).await.0);
    let id = desk
        .store
        .write(Lane::Urgent, Commit::Durable, move |w| {
            let id = w.write_message(account, m, Written::Into(to), replaces.map(|r| r.0), None)?;
            w.flush()?;
            Ok(id)
        })
        .await
        .unwrap();
    MessageId(id)
}

fn created(place: &str, uid: u32) -> OpOutcome {
    let created = Some(RemoteRef::Uid {
        mailbox: place.into(),
        uidvalidity: 1,
        uid,
    });
    OpOutcome {
        created,
        ..OpOutcome::default()
    }
}

#[test]
fn a_draft_is_uploaded_and_replaces_its_older_version() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let first = write(&desk, &letter(1).mine(), "Drafts", None).await;
        assert_eq!(desk.show(first).await, "Drafts");
        // Written again before anybody has heard of it: there is nothing to replace.
        let second = write(&desk, &letter(2).mine(), "Drafts", Some(first)).await;
        assert_eq!(desk.show_all(&[first, second]).await, ["gone", "Drafts"]);
        assert_eq!(
            desk.thread_of(second).await,
            desk.store
                .current_thread(desk.thread_of(second).await)
                .await
                .unwrap()
        );

        let op = desk.next_op().await;
        let RemoteOp::Append {
            mailbox,
            message,
            message_id: mid,
            replace,
            ..
        } = op.remote()
        else {
            panic!("{op:?}")
        };
        assert_eq!(
            (mailbox.as_str(), mid, replace),
            ("Drafts", message_id(2), None)
        );
        assert!(!message.is_empty());
        desk.store
            .complete(op, created("Drafts", 22))
            .await
            .unwrap();

        let third = write(&desk, &letter(3).mine(), "Drafts", Some(second)).await;
        assert_eq!(desk.show_all(&[second, third]).await, ["nowhere", "Drafts"]);
        assert_eq!(desk.thread_of(second).await, desk.thread_of(third).await);
        let op = desk.next_op().await;
        let RemoteOp::Append { replace, .. } = op.remote() else {
            panic!("{op:?}")
        };
        assert_eq!(replace, Some((desk.address(22, &["Drafts"]), None)));
        // Not known whether it has worked. Meanwhile the user goes on writing.
        desk.store
            .fail(op, &Error::new(ErrorKind::Timeout, ""))
            .await
            .unwrap();
        let fourth = write(&desk, &letter(4).mine(), "Drafts", Some(third)).await;
        let op = desk.next_op().await;
        assert!(op.retry(), "the doubt about the third is settled first");
        assert_eq!(op.message_ids(), [third]);
        desk.store
            .complete(op, created("Drafts", 33))
            .await
            .unwrap();
        assert_eq!(
            desk.show_all(&[second, third, fourth]).await,
            ["gone", "nowhere", "Drafts"]
        );
        let op = desk.next_op().await;
        let RemoteOp::Append { replace, .. } = op.remote() else {
            panic!("{op:?}")
        };
        assert_eq!(replace, Some((desk.address(33, &["Drafts"]), None)));
        desk.store
            .complete(op, created("Drafts", 44))
            .await
            .unwrap();
        assert_eq!(desk.number("SELECT count(*) FROM message").await, 1);
        assert_eq!(desk.number("SELECT count(*) FROM file").await, 1);
        assert_eq!(desk.queued().await, 0);
        desk.check().await;
    });
}

/// The program ends before it hears that a move has worked, and a sync says where the message is.
#[test]
fn a_message_is_not_moved_to_where_it_is() {
    for shape in SHAPES {
        block_on(async {
            let mut desk = Desk::new(shape).await;
            let l = letter(1).global_id("g");
            let id = desk.put_one(&l, &["Inbox"]).await;
            desk.click(id, "trash").await;
            let first = desk.next_op().await;
            assert!(!first.retry(), "{shape:?}: {first:?}");
            drop(first);
            desk.store.close().await.unwrap();
            desk.store = open(&desk.dir).await;
            desk.sync("Trash", vec![desk.upsert(&l, &["Trash"])]).await;
            desk.sync("Inbox", vec![desk.left("Inbox", &[])]).await;
            let sent = desk.send().await;
            assert!(sent.is_empty(), "{shape:?}: {sent:?}");
            assert_eq!(desk.queued().await, 0, "{shape:?}");
            assert_eq!(desk.show(id).await, "Trash", "{shape:?}");
            desk.check().await;
        });
    }
}

/// Its folder was deleted, and the server has put what was in there into the inbox. An adapter looks for the older
/// version where the new one goes, and what lies elsewhere it would take for something that somebody has filed.
#[test]
fn a_version_that_lies_elsewhere_is_deleted_by_itself() {
    for shape in [Shape::Google, Shape::Sets] {
        block_on(async {
            let desk = Desk::new(shape).await;
            let l = letter(1).mine().flags(Flags::DRAFT);
            let old = desk.put_one(&l, &["Inbox"]).await;
            write(&desk, &letter(2).mine(), "Drafts", Some(old)).await;
            let op = desk.next_op().await;
            let RemoteOp::Append { replace, .. } = op.remote() else {
                panic!("{op:?}")
            };
            assert_eq!(replace, None, "{shape:?}");
            let outcome = OpOutcome {
                created: Some(desk.address(2, &["Drafts"])),
                ..OpOutcome::default()
            };
            desk.store.complete(op, outcome).await.unwrap();
            assert_eq!(desk.send().await, ["delete 1"], "{shape:?}");
            assert_eq!(desk.show(old).await, "gone");
            desk.check().await;
        });
    }
}

/// A draft is deleted as what it is, and only then. What has become something else stays without a word.
#[test]
fn a_draft_is_deleted_only_as_long_as_it_is_one() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let drafts: Vec<_> = (1..=5).map(|n| letter(n).flags(Flags::DRAFT)).collect();
            let messages = drafts
                .iter()
                .map(|l| {
                    let mut m = desk.describe(l, &["Drafts"]);
                    m.revision = Some(format!("r{}", l.n));
                    Change::Upsert(Box::new(m))
                })
                .collect();
            desk.sync("Drafts", messages).await;
            let ids = desk
                .find(
                    drafts
                        .iter()
                        .map(|l| desk.describe(l, &["Drafts"]))
                        .collect(),
                )
                .await;
            // One is no draft, and the other one lies in the trash.
            let received = desk.put_one(&letter(6), &["Drafts"]).await;
            let thrown_away = letter(7).flags(Flags::DRAFT);
            let thrown_away = desk.put_one(&thrown_away, &["Trash"]).await;
            let all: Vec<i64> = ids
                .iter()
                .chain([&received, &thrown_away])
                .map(|id| id.0)
                .collect();
            desk.store
                .write(Lane::Urgent, Commit::Durable, move |w| {
                    for id in all {
                        let row = w.row(id)?.unwrap();
                        w.delete_for_good(&row, None)?;
                    }
                    w.flush()
                })
                .await
                .unwrap();
            let op = desk.next_op().await;
            assert_eq!(op.kind(), OperationKind::Delete);
            let RemoteOp::DeleteDrafts { mailbox, drafts } = op.remote() else {
                panic!("{shape:?}: {op:?}")
            };
            let expected = [1, 2, 3].map(|n| (desk.address(n, &["Drafts"]), Some(format!("r{n}"))));
            assert_eq!((mailbox.as_str(), &drafts[..]), ("Drafts", &expected[..]));
            let conflict = || Error::new(ErrorKind::Conflict, "sent");
            let outcome = OpOutcome {
                failed: vec![(drafts[1].0.clone(), conflict())],
                ..OpOutcome::default()
            };
            let answer = desk.store.complete(op, outcome).await.unwrap();
            assert!(answer.refused.is_empty() && answer.rest.is_none());
            let look = desk.show_all(&ids[..3]).await;
            assert_eq!((look[0].as_str(), look[2].as_str()), ("gone", "gone"));
            assert!(look[1].contains("Drafts"), "{look:?}");
            // An answer about all of them says little about each, so they are asked for one by one.
            let op = desk.next_op().await;
            assert_eq!(tell(&op), "delete drafts in Drafts 4 5");
            desk.store.fail(op, &conflict()).await.unwrap();
            let mut sent = Vec::new();
            for _ in 0..2 {
                let op = desk.next_op().await;
                sent.push(tell(&op));
                let answer = desk.store.fail(op, &conflict()).await.unwrap();
                assert!(answer.refused.is_empty() && answer.rest.is_none());
            }
            assert_eq!(
                sent,
                ["delete drafts in Drafts 4", "delete drafts in Drafts 5"]
            );
            assert_eq!(desk.send().await, ["delete 6 7"]);
            assert_eq!(desk.queued().await, 0);
            let look = desk.show_all(&ids[1..]).await;
            assert_eq!(look.iter().filter(|l| l.contains("Drafts")).count(), 3);
            desk.check().await;
        });
    }
}

#[test]
fn a_draft_that_was_changed_elsewhere_is_kept_next_to_ours() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let old = write(&desk, &letter(1).mine(), "Drafts", None).await;
        let op = desk.next_op().await;
        desk.store
            .complete(op, created("Drafts", 11))
            .await
            .unwrap();
        let new = write(&desk, &letter(2).mine(), "Drafts", Some(old)).await;
        let op = desk.next_op().await;
        let failed = vec![(
            desk.address(11, &["Drafts"]),
            Error::new(ErrorKind::Conflict, "changed"),
        )];
        let answer = desk
            .store
            .complete(
                op,
                OpOutcome {
                    failed,
                    ..created("Drafts", 12)
                },
            )
            .await
            .unwrap();
        assert!(answer.refused.is_empty());
        assert_eq!(desk.show_all(&[old, new]).await, ["Drafts", "Drafts"]);
        assert_eq!(desk.queued().await, 0);
        desk.check().await;
    });
}

#[test]
fn an_upload_that_sync_finds_first_is_not_repeated() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let id = write(&desk, &letter(1).mine(), "Drafts", None).await;
        let op = desk.next_op().await;
        desk.store
            .fail(op, &Error::new(ErrorKind::Uncertain, ""))
            .await
            .unwrap();
        desk.sync("Drafts", vec![desk.upsert(&letter(1).mine(), &["Drafts"])])
            .await;
        assert_eq!(
            desk.store.message(id).await.unwrap().r#ref,
            Some(desk.address(1, &["Drafts"]))
        );
        assert!(desk.next().await.operation.is_none());
        assert_eq!(desk.number("SELECT count(*) FROM message").await, 1);
    });
}

#[test]
fn an_upload_that_is_refused_stays_and_is_tried_again_after_the_next_start() {
    block_on(async {
        let mut desk = Desk::new(Shape::Folders).await;
        let id = write(&desk, &letter(1).mine(), "Drafts", None).await;
        let op = desk.next_op().await;
        let answer = desk
            .store
            .fail(op, &Error::new(ErrorKind::Quota, "full"))
            .await
            .unwrap();
        assert!(answer.refused.len() == 1 && answer.refused[0].action.is_none());
        assert_eq!(desk.show(id).await, "Drafts", "it is the only copy");
        assert!(desk.next().await.operation.is_none());
        desk.store.close().await.unwrap();
        desk.store = open(&desk.dir).await;
        assert_eq!(desk.next_op().await.message_ids(), [id]);
        // Deleted before it was ever there: nobody has to be told.
        desk.click(id, "trash").await;
        desk.click(id, "delete").await;
        desk.check().await;
        desk.query(move |c| {
            let sql = "SELECT count(*) FROM file_ref WHERE owner = ?1 AND part = ?2";
            let files: i64 =
                c.query_row(sql, rusqlite::params![Owner::Message as i64, RAW], |r| {
                    r.get(0)
                })?;
            assert_eq!(
                files,
                i64::from(c.prepare("SELECT /* test */ 1 FROM message")?.exists([])?)
            );
            Ok(())
        })
        .await;
    });
}

#[test]
fn an_account_waits_for_itself_only() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let id = desk.inbox(1).await[0];
        desk.click(id, "star").await;
        let other = desk
            .store
            .add_account(account(Shape::Folders))
            .await
            .unwrap()
            .id;
        assert!(
            desk.store
                .next_operation(other)
                .await
                .unwrap()
                .operation
                .is_none()
        );
        assert_eq!(desk.store.queued_operations(Some(other)).await.unwrap(), 0);
        assert_eq!(
            desk.store
                .queued_operations(Some(desk.account))
                .await
                .unwrap(),
            1
        );
        assert_eq!(desk.next_op().await.account_id(), desk.account);
    });
}

#[test]
fn a_second_attempt_that_is_refused_says_nothing_about_the_first() {
    for shape in SHAPES {
        for (had_worked, taken_back) in [(true, true), (true, false), (false, true), (false, false)]
        {
            block_on(async {
                let desk = Desk::new(shape).await;
                let id = desk.inbox(1).await[0];
                let plain = desk.show(id).await;
                let undo = desk.click(id, "star").await.undo.unwrap();
                let op = desk.next_op().await;
                let e = Error::new(ErrorKind::Timeout, "");
                desk.store.fail(op, &e).await.unwrap();
                if taken_back {
                    desk.store.undo(undo).await.unwrap();
                }
                let refuse = async || {
                    let op = desk.next_op().await;
                    assert!(op.retry() && tell(&op).ends_with("+FLAGGED 1"));
                    let e = Error::new(ErrorKind::Permission, "");
                    desk.store.fail(op, &e).await.unwrap().refused.len()
                };
                assert_eq!(refuse().await, 0);
                let wished = if taken_back {
                    plain.clone()
                } else {
                    format!("{plain} flagged")
                };
                assert_eq!(desk.show(id).await, wished);

                // Only the server knows what it has done.
                let next = desk.next().await;
                assert!(next.operation.is_none() && !next.sync_first.is_empty());
                let mut there = letter(1);
                if had_worked {
                    there.flags |= Flags::FLAGGED;
                }
                desk.sync("Inbox", vec![desk.upsert(&there, &["Inbox"])])
                    .await;
                if had_worked {
                    let rest: &[&str] = if taken_back { &["-FLAGGED 1"] } else { &[] };
                    assert_eq!(desk.send().await, rest, "{shape:?}");
                    assert_eq!(desk.show(id).await, wished);
                } else {
                    assert_eq!(refuse().await, usize::from(!taken_back));
                    assert_eq!(desk.show(id).await, plain);
                }
                assert_eq!(desk.queued().await, 0);
                desk.check().await;
            });
        }
    }
}

#[test]
fn what_went_into_a_mailbox_that_is_not_kept_can_come_back() {
    for is_there in [true, false] {
        block_on(async {
            let desk = Desk::new(Shape::Folders).await;
            desk.keep("Work", false).await;
            let work = desk.id("Work").await;
            let id = desk.inbox(1).await[0];
            desk.click(id, "to Work").await;
            let op = desk.next_op().await;
            let outcome = OpOutcome {
                moved: vec![(desk.address(1, &["Inbox"]), None)],
                ..OpOutcome::default()
            };
            desk.store.complete(op, outcome).await.unwrap();
            assert_eq!(desk.next().await.sync_first, [], "nobody waits for it");

            desk.click(id, "inbox").await;
            assert_eq!(desk.show(id).await, "Inbox");
            let next = desk.next().await;
            assert!(next.operation.is_none());
            assert_eq!(next.sync_first, [work]);
            // No sync looks there, so somebody has to fetch what has arrived there last.
            let mut there = desk.describe(&letter(1), &["Work"]);
            there.r#ref = desk.address(77, &["Work"]);
            let found = if is_there { vec![there] } else { Vec::new() };
            desk.find(found).await;
            desk.store.looked_into(work).await.unwrap();
            if is_there {
                assert_eq!(desk.send().await, ["Work > Inbox 77"]);
                assert_eq!(desk.show(id).await, "Inbox");
            } else {
                // Somebody else was faster. If they have put it into another mailbox, a sync tells.
                assert_eq!(desk.show(id).await, "nowhere");
                assert_eq!(desk.next().await.sync_first, []);
            }
            assert_eq!(desk.queued().await, 0);
            desk.check().await;
        });
    }
}

#[test]
fn what_rests_does_not_hold_up_the_rest() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let ids = desk.inbox(2).await;
        desk.click(ids[0], "star").await;
        desk.click(ids[0], "archive").await;
        desk.click(ids[1], "unread").await;
        let except = async |resting: &[i64]| {
            let next = desk
                .store
                .next_operation_except(desk.account, resting.to_vec());
            next.await.unwrap()
        };
        let limited = Error::new(ErrorKind::RateLimited, "not now");
        let first = desk.next_op().await;
        assert_eq!(tell(&first), "+FLAGGED 1");
        let resting = first.ids();
        desk.store.fail(first, &limited).await.unwrap();

        let other = except(&resting).await.operation.unwrap();
        assert_eq!(tell(&other), "-SEEN 2");
        let outcome = desk.success(&other);
        desk.store.complete(other, outcome).await.unwrap();
        // The second change of the first letter waits for the first one.
        let next = except(&resting).await;
        assert!(next.operation.is_none() && next.sync_first.is_empty());
        assert_eq!(desk.send().await, ["+FLAGGED 1", "Inbox > Archive 1"]);
        desk.check().await;
    });
}

/// After a day without a connection there can be thousands of them, and the engine asks each time that
/// something has happened.
#[test]
fn asking_costs_nothing_while_everything_waits() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let ids = desk.inbox(8).await;
        let last = desk.put_one(&letter(9), &["Archive"]).await;
        for id in &ids {
            desk.click(*id, "to Work").await;
        }
        while let Some(op) = desk.next().await.operation {
            let mut outcome = desk.success(&op);
            outcome.moved.iter_mut().for_each(|(_, to)| *to = None);
            desk.store.complete(op, outcome).await.unwrap();
        }
        for id in &ids {
            desk.click(*id, "star").await;
        }

        let written = || std::fs::read(desk.dir.path().join("store/mail.db-wal")).unwrap();
        let before = written();
        assert!(!before.is_empty());
        for _ in 0..3 {
            let next = desk.next().await;
            assert!(next.operation.is_none());
            assert_eq!(next.sync_first, [desk.id("Work").await]);
        }
        assert!(written() == before, "something was written");
        // And whoever wants to change something meanwhile gets a turn after every third of them.
        let (account, mut steps, mut search) = (desk.account.0, 1, Search::default());
        while let Looked::On(rest) = desk
            .store
            .write(Lane::Normal, Commit::Grouped, move |w| {
                w.next_operation(account, "[]", search)
            })
            .await
            .unwrap()
        {
            (steps, search) = (steps + 1, rest);
        }
        assert_eq!(steps, 4, "eight in pages of three, and nothing behind them");

        // What can be done is found behind all of them.
        desk.click(last, "star").await;
        assert_eq!(desk.send().await, ["+FLAGGED 9"]);
        assert_eq!(desk.queued().await, 8);
        desk.check().await;
    });
}

#[test]
fn what_waits_for_a_mailbox_that_cannot_be_read_is_taken_back() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let ids = desk.inbox(4).await;
        let (inbox, work) = (desk.id("Inbox").await, desk.id("Work").await);
        // The inbox is numbered anew, and only its newest letters can be read.
        let numbered = |n: u32, uid| {
            let mut there = desk.describe(&letter(n), &["Inbox"]);
            let mailbox = "Inbox".into();
            there.r#ref = RemoteRef::Uid {
                mailbox,
                uidvalidity: 2,
                uid,
            };
            Change::Upsert(Box::new(there))
        };
        let reset = Change::ResetMailbox {
            mailbox: "Inbox".into(),
            uidvalidity: 2,
        };
        let newest = vec![reset, numbered(3, 9), numbered(4, 10)];
        let error = Error::new(ErrorKind::Protocol, "unreadable");
        let give_up = async |mailboxes: &[MailboxId], older| {
            let answer =
                desk.store
                    .give_up_waiting(desk.account, mailboxes.to_vec(), older, &error);
            let mut refused = Vec::new();
            for r in answer.await.unwrap().refused {
                assert_eq!(r.error.kind, ErrorKind::Protocol);
                refused.push((r.action.unwrap(), r.thread_ids));
            }
            refused
        };
        desk.sync("Inbox", newest).await;
        desk.click(ids[0], "unread").await;
        desk.click(ids[0], "star").await;
        // The sync that told of the new numbers began before they were known. The next one may bring more.
        assert_eq!(give_up(&[inbox], true).await, []);
        desk.sync("Inbox", vec![]).await;
        // Nobody knows yet where this one is now, but the next sync will tell.
        desk.click(ids[2], "to Work").await;
        let op = desk.next_op().await;
        let RemoteOp::Move { refs, .. } = op.remote() else {
            panic!("{op:?}")
        };
        let outcome = OpOutcome {
            moved: refs.into_iter().map(|r| (r, None)).collect(),
            ..OpOutcome::default()
        };
        desk.store.complete(op, outcome).await.unwrap();
        desk.click(ids[2], "star").await;
        // The server says that this one is not there, which only a sync can confirm.
        desk.click(ids[3], "star").await;
        let op = desk.next_op().await;
        assert_eq!(op.message_ids(), [ids[3]]);
        desk.store.fail(op, &Error::not_found("?")).await.unwrap();
        let next = desk.next().await;
        assert!(next.operation.is_none());
        assert_eq!(BTreeSet::from_iter(next.sync_first), [inbox, work].into());

        let threads = [
            desk.thread_of(ids[0]).await,
            desk.thread_of(ids[2]).await,
            desk.thread_of(ids[3]).await,
        ];
        let star = Action::Star;
        assert_eq!(give_up(&[desk.id("Archive").await], false).await, []);
        let old = [
            (Action::MarkUnread, vec![threads[0]]),
            (star.clone(), vec![threads[0]]),
        ];
        assert_eq!(give_up(&[inbox, work], true).await, old);
        let shown = ["Inbox", "Inbox", "Work flagged", "Inbox flagged"];
        assert_eq!(desk.show_all(&ids).await, shown);
        assert_eq!(give_up(&[inbox, work], true).await, []);
        assert_eq!(desk.queued().await, 2);

        // Not even the next sync will work.
        assert_eq!(
            give_up(&[work], false).await,
            [(star.clone(), vec![threads[1]])]
        );
        assert_eq!(give_up(&[inbox], false).await, [(star, vec![threads[2]])]);
        assert_eq!(
            desk.show_all(&ids).await,
            ["Inbox", "Inbox", "Work", "Inbox"]
        );
        assert_eq!(desk.queued().await, 0);
        desk.check().await;

        // One day it can be read again.
        desk.sync("Inbox", vec![numbered(1, 5), numbered(2, 6)])
            .await;
        desk.click(ids[0], "star").await;
        assert_eq!(desk.send().await, ["+FLAGGED 5"]);
        assert_eq!(desk.number("SELECT count(*) FROM message").await, 4);
        desk.check().await;
    });
}

#[test]
fn a_draft_does_not_wait_for_ever_for_the_version_it_replaces() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let first = write(&desk, &letter(1).mine(), "Drafts", None).await;
        let op = desk.next_op().await;
        // It is there, but the server does not say where.
        let done = desk.store.complete(op, OpOutcome::default());
        done.await.unwrap();
        let second = write(&desk, &letter(2).mine(), "Drafts", Some(first)).await;
        let drafts = desk.id("Drafts").await;
        assert_eq!(desk.next().await.sync_first, [drafts]);
        let error = Error::new(ErrorKind::Protocol, "unreadable");
        let give_up = async |older| {
            let answer = desk
                .store
                .give_up_waiting(desk.account, vec![drafts], older, &error);
            answer.await.unwrap().refused.len()
        };
        assert_eq!(give_up(true).await, 0);
        assert_eq!(give_up(false).await, 1);
        let shown = ["nowhere", "Drafts"];
        assert_eq!(desk.show_all(&[first, second]).await, shown);
        let next = desk.next().await;
        assert!(next.operation.is_none() && next.sync_first.is_empty());
        assert_eq!(give_up(false).await, 0);
        desk.check().await;
    });
}

#[test]
fn a_mailbox_stands_for_what_is_read_together_with_it() {
    block_on(async {
        let desk = Desk::new(Shape::Google).await;
        let id = desk.inbox(1).await[0];
        desk.keep("All", false).await;
        desk.click(id, "star").await;
        // All labels are in one folder, which is numbered anew. Nobody finds the letter there.
        let reset = Change::ResetMailbox {
            mailbox: "All".into(),
            uidvalidity: 2,
        };
        desk.sync("Inbox", vec![reset]).await;
        desk.sync("Inbox", vec![]).await;
        let error = Error::new(ErrorKind::Protocol, "unreadable");
        let known = vec![desk.id("Inbox").await];
        let answer = desk
            .store
            .give_up_waiting(desk.account, known, true, &error);
        assert_eq!(answer.await.unwrap().refused.len(), 1);
        assert_eq!(desk.queued().await, 0);
        desk.check().await;
    });
}
