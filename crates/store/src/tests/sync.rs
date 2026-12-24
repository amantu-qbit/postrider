//! What happens to messages when the server reports something about them.

use super::*;
use pr_types::{Error, ErrorKind};

impl Desk {
    /// What is known about scopes: whether each is complete, by its id.
    async fn complete(&self) -> Vec<(String, bool)> {
        let all = self.store.scopes(self.account).await.unwrap();
        all.into_iter().map(|s| (s.scope, s.complete)).collect()
    }

    /// Everything the user can decide about a message that no server knows.
    async fn decide(&self, id: MessageId) {
        self.click_in("Inbox", id, "snooze").await;
        let category = Action::SetCategory {
            category: Category::Forums,
            always: false,
        };
        self.store
            .act(Target::Messages { ids: vec![id] }, category)
            .await
            .unwrap();
    }
    async fn has_decided(&self, id: MessageId) -> bool {
        let detail = self
            .store
            .thread(self.thread_of(id).await)
            .await
            .unwrap()
            .detail;
        detail.snoozed_until == Some(NOW + DAY) && detail.category == Category::Forums
    }
}

#[test]
fn a_message_keeps_its_row_wherever_it_goes() {
    // With an id that survives, and without; the departure or the arrival first.
    for (global, departure_first) in [(true, true), (true, false), (false, true), (false, false)] {
        for shape in [Shape::Folders, Shape::Google] {
            block_on(async {
                let what = format!("{shape:?}, {global}, {departure_first}");
                let desk = Desk::new(shape).await;
                let mut l = letter(1).unread();
                l.global_id = global.then(|| "g1".into());
                let id = desk.put_one(&l, &["Inbox"]).await;
                desk.decide(id).await;
                desk.click(id, "star").await;

                let left = desk.left(
                    if shape == Shape::Folders {
                        "Inbox"
                    } else {
                        "All"
                    },
                    &[],
                );
                let arrival = Letter { n: 1, ..l.clone() };
                if departure_first {
                    desk.sync("Inbox", vec![left]).await;
                    assert_eq!(desk.show(id).await, "nowhere unread flagged", "{what}");
                    desk.sync("Trash", vec![desk.upsert(&arrival, &["Trash"])])
                        .await;
                } else {
                    desk.sync("Trash", vec![desk.upsert(&arrival, &["Trash"])])
                        .await;
                    desk.sync("Inbox", vec![left]).await;
                }
                assert_eq!(desk.show(id).await, "Trash unread flagged", "{what}");
                assert_eq!(
                    desk.number("SELECT count(*) FROM message").await,
                    1,
                    "{what}"
                );
                assert!(desk.has_decided(id).await, "{what}");
                assert_eq!(desk.send().await, ["+FLAGGED 1"], "{what}");
                desk.check().await;
            });
        }
    }
}

#[test]
fn a_copy_is_not_mistaken_for_the_message_that_was_moved() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let original = desk.put_one(&letter(1), &["Inbox"]).await;
        // Both have been there for a while.
        let copy = desk.put_one(&letter(1), &["Work"]).await;
        desk.sync("Inbox", vec![desk.left("Inbox", &[1])]).await;
        assert_ne!(original, copy);
        assert_eq!(desk.thread_of(original).await, desk.thread_of(copy).await);
        // Now the first one is deleted. The copy has nothing to do with that.
        desk.sync("Inbox", vec![desk.left("Inbox", &[])]).await;
        assert_eq!(desk.show_all(&[original, copy]).await, ["nowhere", "Work"]);
        // Two equal messages in one folder stay two.
        let twins = [
            letter(5),
            Letter {
                subject: "Subject 5".into(),
                ..letter(5)
            },
        ];
        let mut second = desk.describe(&twins[1], &["Home"]);
        second.r#ref = desk.address(6, &["Home"]);
        desk.sync(
            "Home",
            vec![
                desk.upsert(&twins[0], &["Home"]),
                Change::Upsert(Box::new(second)),
            ],
        )
        .await;
        assert_eq!(
            desk.store
                .known_uids(desk.account, "Home", 1)
                .await
                .unwrap()
                .iter()
                .collect::<Vec<_>>(),
            [5, 6]
        );
        desk.check().await;
    });
}

#[test]
fn where_a_message_is_only_the_server_can_tell() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        // It cannot store that a message is important.
        let at = |place: &str| {
            let mut m = desk.describe(&letter(1), &[place]);
            m.flags.known = Flags::all() - Flags::IMPORTANT;
            vec![Change::Upsert(Box::new(m))]
        };
        let gone = |place: &str| vec![Change::Remove(desk.address(1, &[place]))];
        desk.sync("Inbox", at("Inbox")).await;
        let refs = vec![desk.address(1, &["Inbox"])];
        let id = desk.store.resolve(desk.account, refs).await.unwrap()[0].unwrap();
        // Another device moves it twice, and it is seen in both places before it is missed in the inbox.
        desk.sync("Work", at("Work")).await;
        desk.sync("Home", at("Home")).await;
        desk.click_in("Inbox", id, "important").await;
        desk.sync("Inbox", gone("Inbox")).await;
        assert_eq!(desk.show(id).await, "Work important");
        desk.sync("Work", gone("Work")).await;
        assert_eq!(desk.show(id).await, "Home important");
        assert_eq!(desk.number("SELECT count(*) FROM message").await, 1);
        desk.check().await;
    });
}

#[test]
fn a_new_numbering_loses_nothing() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let ids = desk
            .put(&(1..=4).map(letter).collect::<Vec<_>>(), &["Inbox"])
            .await;
        desk.decide(ids[0]).await;
        desk.click(ids[1], "star").await;
        desk.click(ids[2], "to Work").await;
        let looks = desk.show_all(&ids).await;

        // The folder was restored from a backup, for example. Everything stays on the screen.
        let reset = Change::ResetMailbox {
            mailbox: "Inbox".into(),
            uidvalidity: 2,
        };
        desk.sync("Inbox", vec![reset]).await;
        assert_eq!(desk.show_all(&ids).await, looks);
        assert!(
            desk.store
                .known_uids(desk.account, "Inbox", 1)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            desk.store
                .known_uids(desk.account, "Inbox", 2)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            !desk
                .complete()
                .await
                .iter()
                .find(|(s, _)| s == "Inbox")
                .unwrap()
                .1
        );
        let next = desk.next().await;
        assert!(
            next.operation.is_none(),
            "nothing can be sent without an address"
        );

        // Three of them are still there under new numbers. An ordinary sync looks at the newest part
        // only, so the fourth is given up when backfill has looked at the rest.
        let there = |n: u32| {
            let mut m = desk.describe(&letter(n), &["Inbox"]);
            m.r#ref = RemoteRef::Uid {
                mailbox: "Inbox".into(),
                uidvalidity: 2,
                uid: 100 - n,
            };
            Change::Upsert(Box::new(m))
        };
        desk.sync("Inbox", vec![there(2), there(3)]).await;
        assert_eq!(desk.show_all(&ids).await, looks);
        let pass = desk
            .store
            .begin_backfill(desk.account, &desk.scope_of("Inbox"))
            .await
            .unwrap();
        desk.store
            .apply_batch(
                &pass,
                Batch {
                    changes: vec![there(1)],
                    ..Batch::default()
                },
            )
            .await
            .unwrap();
        desk.store.end_backfill(&pass, true).await.unwrap();
        assert_eq!(desk.show_all(&ids).await[..3], looks[..3]);
        assert_eq!(desk.show(ids[3]).await, "nowhere");
        assert!(desk.has_decided(ids[0]).await);
        assert_eq!(desk.send().await, ["+FLAGGED 98", "Inbox > Work 97"]);
        assert_eq!(desk.number("SELECT count(*) FROM message").await, 4);
        desk.check().await;
    });
}

#[test]
fn a_lost_message_is_remembered_until_everything_has_been_looked_at() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let id = desk.put_one(&letter(1), &["Inbox"]).await;
        desk.sync("Inbox", vec![desk.left("Inbox", &[])]).await;
        assert_eq!(desk.show(id).await, "nowhere");
        assert_eq!(desk.listed(View::All { account_id: None }).await, [0; 0]);

        let tidy = async || desk.tidy().await;
        // Neither time nor syncs alone are enough.
        for scope in desk.scopes() {
            desk.sync(&scope.id, Vec::new()).await;
        }
        tidy().await;
        assert_eq!(desk.show(id).await, "nowhere");
        desk.store.advance_clock(700);
        tidy().await;
        assert_eq!(desk.show(id).await, "nowhere");
        // All but one, and the one says that nothing has happened.
        for scope in desk.scopes().into_iter().filter(|s| s.id != "Home") {
            desk.sync(&scope.id, Vec::new()).await;
        }
        tidy().await;
        assert_eq!(desk.show(id).await, "nowhere");
        desk.store
            .scopes_unchanged(desk.account, vec!["Home".into()], NOW + 700)
            .await
            .unwrap();
        // There could still be a mailbox we do not know.
        tidy().await;
        assert_eq!(desk.show(id).await, "nowhere");
        desk.list().await;
        tidy().await;
        assert_eq!(desk.show(id).await, "gone");
        assert_eq!(desk.number("SELECT count(*) FROM thread").await, 0);
        desk.check().await;
    });
}

/// The user has archived a message, and its folder was deleted with it before the server heard of that. Nothing ever
/// happens in the archive, so the server only says that it has not changed.
#[test]
fn what_has_never_arrived_is_not_shown_in_a_mailbox_that_does_not_change() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        for scope in desk.scopes() {
            desk.sync(&scope.id, Vec::new()).await;
        }
        let id = desk.put_one(&letter(1), &["Work"]).await;
        desk.click_in("Work", id, "archive").await;
        let op = desk.next_op().await;
        let lost = Error::new(ErrorKind::Network, "The connection was lost");
        desk.store.fail(op, &lost).await.unwrap();
        desk.sync("Work", vec![desk.left("Work", &[])]).await;
        assert_eq!(desk.show(id).await, "Archive");

        let unchanged = async |place: &str| {
            let scopes = vec![desk.scope_of(place).id];
            let answer = desk.store.scopes_unchanged(desk.account, scopes, NOW).await;
            answer.unwrap()
        };
        assert!(unchanged("Inbox").await.is_empty());
        assert_eq!(desk.show(id).await, "Archive");
        assert!(!unchanged("Archive").await.threads.is_empty());
        assert_eq!(desk.show(id).await, "nowhere");
        desk.check().await;
    });
}

#[test]
fn a_mailbox_that_can_never_be_read_does_not_keep_what_was_deleted_elsewhere_for_ever() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let scopes = ["Inbox", "Home"].map(|place| desk.scope_of(place));
        desk.store
            .set_scopes(desk.account, scopes.to_vec())
            .await
            .unwrap();
        // The others are not to be synchronised.
        let list = async || {
            let all = desk.list_of_server();
            let listed = desk.store.reconcile_mailboxes(desk.account, all).await;
            listed.unwrap()
        };
        let id = desk.put_one(&letter(1), &["Inbox"]).await;
        desk.sync("Inbox", vec![desk.left("Inbox", &[])]).await;
        // As long as nobody looks anywhere, nothing is forgotten.
        desk.store.advance_clock(1000 * DAY);
        desk.tidy().await;
        assert_eq!(desk.show(id).await, "nowhere");
        // The other one could have it. After a quarter of a year in which it has not said a word,
        // although the server was there every day, nobody waits for it any more.
        let mut days = 0;
        while desk.show(id).await == "nowhere" {
            days += 1;
            assert!(days < 100, "it stays for ever");
            desk.store.advance_clock(DAY);
            list().await;
            desk.sync("Inbox", Vec::new()).await;
            desk.tidy().await;
        }
        assert!(days >= 90, "it was forgotten after {days} days");
        // It counts again as soon as it can be read.
        desk.read_all(&desk.scope_of("Home")).await;
        let id = desk.put_one(&letter(2), &["Inbox"]).await;
        for _ in 0..3 {
            desk.store.advance_clock(DAY);
            list().await;
            desk.sync("Inbox", vec![desk.left("Inbox", &[])]).await;
            desk.tidy().await;
        }
        assert_eq!(desk.show(id).await, "nowhere");
        desk.sync("Home", Vec::new()).await;
        desk.tidy().await;
        assert_eq!(desk.show(id).await, "gone");
        desk.check().await;
    });
}

#[test]
fn a_mailbox_that_a_sync_mentions_belongs_to_its_scope() {
    for shape in [Shape::Sets, Shape::Google] {
        block_on(async {
            let desk = Desk::new(shape).await;
            let new = mailbox("New", None, MailboxKind::Label);
            let known = desk.put_one(&letter(1), &["Work"]).await;
            let found = letter(2);
            let mut second = desk.describe(&found, &["Inbox"]);
            second.mailboxes = if shape == Shape::Google {
                vec!["New".into(), "All".into()]
            } else {
                vec!["New".into()]
            };
            let changes = vec![
                Change::Mailbox(Box::new(new.clone())),
                Change::Upsert(Box::new(second)),
            ];
            let applied = desk.sync("Inbox", changes).await;
            assert!(
                applied.changes.mailbox_list && applied.unknown_mailboxes,
                "the engine has to hear of it"
            );
            let applied = desk
                .sync("Inbox", vec![Change::Mailbox(Box::new(new))])
                .await;
            assert!(!applied.unknown_mailboxes, "but only once");
            // Nothing has been missed, so there is no reason to read everything again.
            assert!(desk.complete().await.iter().all(|(_, c)| *c), "{shape:?}");
            // The same for one that is only named.
            let mut scope = desk.scope_of("Inbox");
            scope.mailboxes.push("New".into());
            let mut third = desk.describe(&letter(3), &["Inbox"]);
            third.mailboxes.push("Unheard".into());
            let pass = desk.store.begin_sync(desk.account, &scope).await.unwrap();
            let changes = vec![Change::Upsert(Box::new(third))];
            let applied = desk
                .store
                .apply_batch(
                    &pass,
                    Batch {
                        changes,
                        ..Batch::default()
                    },
                )
                .await
                .unwrap();
            assert!(applied.unknown_mailboxes);
            scope.mailboxes.push("Unheard".into());
            desk.store.begin_sync(desk.account, &scope).await.unwrap();
            assert!(
                desk.complete().await.iter().all(|(_, c)| *c),
                "the engine names the same mailboxes"
            );

            // A removal counts at once, even if the engine has not loaded its scopes again yet.
            let id = desk
                .store
                .resolve(desk.account, vec![desk.address(2, &["All"])])
                .await
                .unwrap()[0]
                .unwrap();
            assert!(desk.show(id).await.ends_with("New"));
            desk.sync("Inbox", vec![Change::Remove(desk.address(2, &["All"]))])
                .await;
            assert_eq!(desk.show_all(&[known, id]).await[1], "nowhere", "{shape:?}");
            desk.check().await;
        });
    }
}

#[test]
fn a_mailbox_that_somebody_else_adds_is_read_from_the_start_and_our_own_is_not() {
    block_on(async {
        let desk = Desk::new(Shape::Sets).await;
        let with = |names: &[&str]| {
            let mut scope = desk.scope_of("Inbox");
            scope
                .mailboxes
                .extend(names.iter().map(|n| (*n).to_owned()));
            scope
        };
        let own = desk
            .store
            .add_mailbox(desk.account, mailbox("Own", None, MailboxKind::Label), None)
            .await
            .unwrap();
        desk.store
            .set_scopes(desk.account, vec![with(&["Own"])])
            .await
            .unwrap();
        assert_eq!(desk.complete().await, [("mail".to_owned(), true)]);
        // Left out for a while, something may have been missed.
        desk.store
            .set_scopes(desk.account, vec![with(&[])])
            .await
            .unwrap();
        desk.store
            .set_scopes(desk.account, vec![with(&["Own"])])
            .await
            .unwrap();
        assert_eq!(desk.complete().await, [("mail".to_owned(), false)]);
        let backfill = async || {
            let pass = desk
                .store
                .begin_backfill(desk.account, &with(&["Own"]))
                .await
                .unwrap();
            desk.store.end_backfill(&pass, true).await.unwrap();
        };
        backfill().await;
        assert_eq!(desk.complete().await, [("mail".to_owned(), true)]);

        let mut list = desk.list_of_server();
        list.push(mailbox("Own", None, MailboxKind::Label));
        list.push(mailbox("Foreign", None, MailboxKind::Label));
        desk.store
            .reconcile_mailboxes(desk.account, list)
            .await
            .unwrap();
        desk.store
            .set_scopes(desk.account, vec![with(&["Own", "Foreign"])])
            .await
            .unwrap();
        assert_eq!(desk.complete().await, [("mail".to_owned(), false)]);
        backfill().await;

        // Not wanted on this device for a while.
        for synced in [false, true] {
            let s = crate::MailboxSettings {
                synced: Some(synced),
                ..Default::default()
            };
            desk.store.set_mailbox_settings(own.id, s).await.unwrap();
        }
        assert_eq!(desk.complete().await, [("mail".to_owned(), false)]);
    });
}

#[test]
fn a_removal_counts_only_for_the_place_it_was_seen_in() {
    block_on(async {
        // Graph and EWS: ids, and a scope for each folder.
        let desk = Desk::new(Shape::Folders).await;
        let at = |place: &str| {
            let mut m = desk.describe(&letter(1), &[place]);
            m.r#ref = RemoteRef::Id("immutable".into());
            Change::Upsert(Box::new(m))
        };
        let gone = || Change::Remove(RemoteRef::Id("immutable".into()));
        desk.sync("Inbox", vec![at("Inbox")]).await;
        let id = desk
            .store
            .resolve(desk.account, vec![RemoteRef::Id("immutable".into())])
            .await
            .unwrap()[0]
            .unwrap();
        // Moved, and the target is asked first.
        desk.sync("Work", vec![at("Work")]).await;
        desk.sync("Inbox", vec![gone()]).await;
        assert_eq!(desk.show(id).await, "Work");
        let received_at = letter(1).received_at;
        let none = |from, until| Change::RetainIds {
            from,
            until,
            present: Vec::new(),
        };
        desk.sync("Inbox", vec![none(0, NOW)]).await;
        desk.sync(
            "Work",
            vec![none(received_at + 1, NOW), none(0, received_at)],
        )
        .await;
        assert_eq!(
            desk.show(id).await,
            "Work",
            "it is not in any of these ranges"
        );
        desk.sync("Work", vec![none(received_at, received_at + 1)])
            .await;
        assert_eq!(desk.show(id).await, "nowhere");
        assert_eq!(
            desk.store.known_ids(desk.account).await.unwrap(),
            [""; 0],
            "if it comes back, we want to know"
        );
        desk.sync("Home", vec![at("Home")]).await;
        assert_eq!(desk.show(id).await, "Home");
        desk.check().await;
    });
}

#[test]
fn what_is_destroyed_goes_even_if_it_was_also_in_a_mailbox_that_is_not_kept() {
    block_on(async {
        let desk = Desk::new(Shape::Sets).await;
        let letters: Vec<_> = (1..=4).map(letter).collect();
        let ids = desk.put(&letters, &["Inbox", "Work"]).await;
        desk.keep("Work", false).await;
        let at = |n| desk.address(n, &[]);
        let id = |n: u32| match at(n) {
            RemoteRef::Id(id) => id,
            r => panic!("{r:?}"),
        };
        // Reported as such, or found missing by comparing. The last one is only out of the inbox.
        desk.sync(
            "Inbox",
            vec![
                Change::Remove(at(1)),
                Change::RetainIds {
                    from: 0,
                    until: NOW,
                    present: vec![id(3), id(4)],
                },
                Change::Update {
                    r#ref: at(4),
                    flags: None,
                    mailboxes: Some(vec!["Work".into()]),
                },
            ],
        )
        .await;
        assert_eq!(
            desk.show_all(&ids).await,
            ["nowhere", "nowhere", "Inbox+Work", "Work"]
        );
        assert_eq!(desk.listed(View::All { account_id: None }).await, [3]);
        desk.store.advance_clock(DAY);
        desk.list().await;
        desk.sync("Inbox", Vec::new()).await;
        desk.tidy().await;
        assert_eq!(
            desk.show_all(&ids).await,
            ["gone", "gone", "Inbox+Work", "Work"]
        );
        for _ in 0..2 {
            desk.store.advance_clock(DAY);
            desk.tidy().await;
        }
        assert_eq!(desk.show_all(&ids).await[2..], ["Inbox+Work", "gone"]);
        desk.check().await;
    });
}

#[test]
fn an_unknown_message_is_not_updated_and_an_unknown_removal_is_ignored() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let id = desk.put_one(&letter(1), &["Inbox"]).await;
        let flags = Some(RemoteFlags {
            known: Flags::all(),
            set: Flags::FLAGGED,
        });
        let update = |r| Change::Update {
            r#ref: r,
            flags,
            mailboxes: None,
        };
        let applied = desk
            .sync(
                "Inbox",
                vec![
                    update(desk.address(9, &["Inbox"])),
                    Change::Remove(desk.address(8, &["Inbox"])),
                ],
            )
            .await;
        assert_eq!(
            (
                applied.report.added,
                applied.report.updated,
                applied.report.removed
            ),
            (0, 0, 0)
        );
        assert!(applied.changes.threads.is_empty());
        desk.sync("Inbox", vec![update(desk.address(1, &["Inbox"]))])
            .await;
        assert_eq!(desk.show(id).await, "Inbox unread flagged");
        // An address under another numbering is another address.
        let old = RemoteRef::Uid {
            mailbox: "Inbox".into(),
            uidvalidity: 7,
            uid: 1,
        };
        desk.sync("Inbox", vec![update(old.clone()), Change::Remove(old)])
            .await;
        assert_eq!(desk.show(id).await, "Inbox unread flagged");
    });
}

#[test]
fn flags_that_a_server_cannot_store_stay_here() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let described = || {
            let mut m = desk.describe(&letter(1), &["Inbox"]);
            m.flags = RemoteFlags {
                known: Flags::SEEN,
                set: Flags::SEEN | Flags::FLAGGED,
            };
            vec![Change::Upsert(Box::new(m))]
        };
        desk.sync("Inbox", described()).await;
        let id = desk
            .store
            .resolve(desk.account, vec![desk.address(1, &["Inbox"])])
            .await
            .unwrap()[0]
            .unwrap();
        assert_eq!(
            desk.show(id).await,
            "Inbox",
            "what it cannot know does not count"
        );
        desk.click(id, "star").await;
        desk.click(id, "unread").await;
        assert_eq!(desk.send().await, ["-SEEN 1"]);
        desk.sync("Inbox", described()).await;
        assert_eq!(desk.show(id).await, "Inbox flagged");
        desk.check().await;
    });
}

#[test]
fn a_batch_counts_completely_or_not_at_all() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let state = async || {
            let all = desk.store.scopes(desk.account).await.unwrap();
            all.into_iter()
                .find(|s| s.scope == "Inbox")
                .unwrap()
                .state
                .unwrap()
                .0
        };
        let pass = desk
            .store
            .begin_sync(desk.account, &desk.scope_of("Inbox"))
            .await
            .unwrap();
        assert_eq!(pass.state, Some(SyncState(b"0".to_vec())));
        // The caller gives up while the batch is waiting for its turn or being written.
        for n in 1..=5 {
            let batch = Batch {
                changes: vec![desk.upsert(&letter(n), &["Inbox"])],
                state: Some(SyncState(n.to_string().into_bytes())),
                durable: n % 2 == 0,
            };
            let mut write = std::pin::pin!(desk.store.apply_batch(&pass, batch));
            let _ = futures_poll(write.as_mut()).await;
        }
        // Once this has had its turn, so have the others.
        desk.check().await;
        let known = desk
            .store
            .known_uids(desk.account, "Inbox", 1)
            .await
            .unwrap()
            .len();
        assert_eq!(state().await, known.to_string().into_bytes());
    });
}

/// Look at a future once and leave it.
async fn futures_poll<F: Future>(mut f: std::pin::Pin<&mut F>) -> bool {
    std::future::poll_fn(|cx| std::task::Poll::Ready(f.as_mut().poll(cx).is_ready())).await
}

#[test]
fn an_expired_state_starts_over_without_losing_or_repeating_anything() {
    block_on(async {
        let desk = Desk::new(Shape::Sets).await;
        let ids = desk
            .put(&(1..=5).map(letter).collect::<Vec<_>>(), &["Inbox"])
            .await;
        desk.store.reset_scope(desk.account, "mail").await.unwrap();
        let pass = desk
            .store
            .begin_sync(desk.account, &desk.scope_of("Inbox"))
            .await
            .unwrap();
        assert!(pass.state.is_none());
        let from = letter(4).received_at;
        let recent = Change::RetainIds {
            from,
            until: NOW,
            present: vec!["id5".into(), "id9".into()],
        };
        let fresh = letter(9).unread().at(NOW - 5);
        let changes = vec![
            recent,
            desk.upsert(&letter(5), &["Inbox"]),
            desk.upsert(&fresh, &["Inbox"]),
        ];
        let batch = Batch {
            changes,
            state: Some(SyncState(b"new".to_vec())),
            durable: false,
        };
        let applied = desk.store.apply_batch(&pass, batch).await.unwrap();
        desk.store.end_sync(&pass, false).await.unwrap();
        assert_eq!(applied.new.len(), 1, "what has arrived since is still news");
        assert_eq!(
            desk.show_all(&ids).await,
            ["Inbox", "Inbox", "Inbox", "nowhere", "Inbox"]
        );
        let pass = desk
            .store
            .begin_backfill(desk.account, &desk.scope_of("Inbox"))
            .await
            .unwrap();
        let old = Change::RetainIds {
            from: 0,
            until: from,
            present: vec!["id1".into(), "id3".into()],
        };
        desk.store
            .apply_batch(
                &pass,
                Batch {
                    changes: vec![old],
                    ..Batch::default()
                },
            )
            .await
            .unwrap();
        desk.store.end_backfill(&pass, true).await.unwrap();
        assert_eq!(
            desk.show_all(&ids).await,
            ["Inbox", "nowhere", "Inbox", "nowhere", "Inbox"]
        );
        desk.check().await;
    });
}

#[test]
fn a_sync_in_several_calls_counts_from_its_beginning() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let id = desk.put_one(&letter(1), &["Inbox"]).await;
        let scope = desk.scope_of("Work");
        // The first call of a sync of Work, before the message is moved there.
        let pass = desk.store.begin_sync(desk.account, &scope).await.unwrap();
        desk.store.end_sync(&pass, true).await.unwrap();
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
        // The second one may still not know of it.
        let pass = desk.store.begin_sync(desk.account, &scope).await.unwrap();
        desk.store.end_sync(&pass, false).await.unwrap();
        assert_eq!(desk.show(id).await, "Work");
        // But the next sync has to.
        let pass = desk.store.begin_sync(desk.account, &scope).await.unwrap();
        desk.store.end_sync(&pass, false).await.unwrap();
        assert_eq!(desk.show(id).await, "nowhere");
    });
}

/// A series of patches, or a conversation that was brought over from another server.
#[test]
fn what_arrives_within_one_second_is_read_in_the_order_it_was_written_in() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let newest_first = (1..=5).rev().map(|n| {
                let l = letter(n).at(NOW);
                let l = if n > 1 { l.reply_to(1) } else { l };
                let mut m = desk.describe(&l, &["Inbox"]);
                m.headers.date = Some(NOW - 100 + i64::from(n));
                Change::Upsert(Box::new(m))
            });
            desk.sync("Inbox", newest_first.collect()).await;
            let known = desk
                .store
                .resolve(desk.account, vec![desk.address(3, &["Inbox"])])
                .await
                .unwrap();
            let thread = desk.thread_of(known[0].unwrap()).await;
            let all = desk.store.thread(thread).await.unwrap().detail.messages;
            let read: Vec<_> = all.iter().map(|m| m.snippet.as_str()).collect();
            assert_eq!(
                read,
                ["Text 1", "Text 2", "Text 3", "Text 4", "Text 5"],
                "{shape:?}"
            );
        });
    }
}

#[test]
fn what_was_searched_for_on_the_server_can_be_read_and_used() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let known = desk.put_one(&letter(1), &["Inbox"]).await;
        let recent = letter(2).unread().at(NOW);
        let found = vec![
            desk.describe(&recent, &["Work"]),
            desk.describe(&letter(1), &["Inbox"]),
        ];
        let found = desk.find(found).await;
        assert_eq!(found.len(), 2);
        assert_eq!(found[1], known, "it is here already");
        assert!(
            desk.store
                .arrivals(desk.account, 10)
                .await
                .unwrap()
                .is_empty(),
            "nobody has to be told"
        );
        desk.click(found[0], "archive").await;
        assert_eq!(
            desk.show(found[0]).await,
            "Work unread",
            "it is in no inbox"
        );
        desk.click(found[0], "to Home").await;
        assert_eq!(desk.send().await, ["Work > Home 2"]);
        desk.check().await;
    });
}

#[test]
fn what_is_found_before_a_sync_has_brought_it_is_new_mail_nevertheless() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let new = [1, 2, 3].map(|n| letter(n).unread().at(NOW));
            let find = async || {
                let found = new.iter().map(|l| desk.describe(l, &["Inbox"])).collect();
                desk.find(found).await
            };
            let sync = async || {
                let changes = new.iter().map(|l| desk.upsert(l, &["Inbox"])).collect();
                desk.sync("Inbox", changes).await.new
            };
            let ids = find().await;
            assert_eq!(find().await, ids);
            let news = desk.store.arrivals(desk.account, 10).await.unwrap();
            assert!(news.is_empty(), "the user is just looking at it");
            // One of them has been dealt with.
            desk.click(ids[1], "star").await;
            assert_eq!(sync().await, [ids[0], ids[2]], "{shape:?}");
            assert_eq!(sync().await, []);
            // Found once more, but not for the first time.
            find().await;
            assert_eq!(sync().await, []);
            desk.check().await;
        });
    }
}

#[test]
fn an_answer_that_was_overtaken_changes_nothing() {
    for shape in SHAPES {
        block_on(async {
            let desk = Desk::new(shape).await;
            let at = &["Inbox"];
            let letters = [1, 2, 3, 4, 5].map(|n| letter(n).unread());
            let ids = desk.put(&letters[..4], at).await;
            let refs = [1, 2, 3, 4, 5].map(|n| desk.address(n, at));
            let answer = async || {
                letters
                    .iter()
                    .map(|l| desk.describe(l, at))
                    .collect::<Vec<_>>()
            };
            let look = desk.store.begin_look(desk.account, refs.to_vec());
            let look = look.await.unwrap();

            // Before the server's answer is here, the user has read one and moved another …
            let answer = answer().await;
            desk.click(ids[0], "read").await;
            desk.click(ids[1], "to Work").await;
            desk.send().await;
            // … and a sync says that one has a star, one is gone, and one is new and was read.
            let star = desk.describe(&letter(3), at).flags;
            let star = RemoteFlags {
                set: Flags::FLAGGED,
                ..star
            };
            let star = Change::Update {
                r#ref: refs[2].clone(),
                flags: Some(star),
                mailboxes: None,
            };
            let gone = Change::Remove(refs[3].clone());
            let new = desk.upsert(&letter(5), at);
            desk.sync("Inbox", vec![star, gone, new]).await;
            let looks = desk.show_all(&ids).await;
            assert_eq!(looks[3], "nowhere unread");

            let found = desk.store.add_found(&look, answer).await.unwrap();
            assert_eq!(found.ids[..4], ids, "{shape:?}");
            assert_eq!(desk.show_all(&ids).await, looks, "{shape:?}");
            assert!(!desk.show(found.ids[4]).await.contains("unread"));
            assert_eq!(desk.number("SELECT count(*) FROM message").await, 5);
            desk.check().await;

            // Whoever asks now gets something newer.
            let again = desk.find(vec![desk.describe(&letters[3], at)]).await;
            assert_eq!(again, ids[3..4]);
            assert!(desk.show(ids[3]).await.contains("Inbox"), "{shape:?}");
            desk.check().await;
        });
    }
}

#[test]
fn whoever_syncs_labels_knows_their_folder_even_if_that_is_not_kept() {
    block_on(async {
        let desk = Desk::new(Shape::Google).await;
        let ids = desk.put(&[letter(1), letter(2)], &["Inbox"]).await;
        desk.keep("All", false).await;
        assert_eq!(desk.show_all(&ids).await, ["All+Inbox"; 2]);

        // Its messages get new numbers, and one is not there any more.
        let reset = |uidvalidity| Change::ResetMailbox {
            mailbox: "All".into(),
            uidvalidity,
        };
        desk.click(ids[0], "star").await;
        let mut there = desk.describe(&letter(1), &["Inbox"]);
        there.r#ref = RemoteRef::Uid {
            mailbox: "All".into(),
            uidvalidity: 2,
            uid: 7,
        };
        let pass = desk
            .store
            .begin_sync(desk.account, &desk.scope_of("Inbox"))
            .await
            .unwrap();
        let batch = |changes| Batch {
            changes,
            ..Batch::default()
        };
        desk.store
            .apply_batch(&pass, batch(vec![reset(2)]))
            .await
            .unwrap();
        // The engine does not find a scope by a mailbox that is not kept.
        let next = desk.next().await;
        assert!(next.operation.is_none());
        let named = &desk.store.mailbox(next.sync_first[0]).await.unwrap();
        assert!(named.synced, "{named:?}");
        desk.store
            .apply_batch(&pass, batch(vec![Change::Upsert(Box::new(there))]))
            .await
            .unwrap();
        desk.store.end_sync(&pass, false).await.unwrap();
        desk.read_all(&desk.scope_of("Inbox")).await;
        assert_eq!(desk.show(ids[0]).await, "All+Inbox flagged");
        assert_eq!(desk.show(ids[1]).await, "nowhere");
        assert_eq!(desk.send().await, ["+FLAGGED 7"]);
        desk.check().await;
    });
}

#[test]
fn hostile_batches_are_bounded() {
    block_on(async {
        let desk = Desk::new(Shape::Google).await;
        let mut m = desk.describe(&letter(1), &["Inbox"]);
        let long = "x".repeat(100_000);
        m.mailboxes = (0..5000)
            .map(|n| format!("label {n}"))
            .chain([long.clone(), String::new(), "kw:$Hidden".into()])
            .collect();
        m.mailboxes.insert(0, "All".into());
        m.headers.subject = long.clone();
        m.headers.message_id = Some(long.clone());
        m.headers.references = vec![long.clone(); 5000];
        m.headers.from = vec![
            Address {
                name: Some(long.clone()),
                email: long.clone()
            };
            1000
        ];
        m.headers.to = m.headers.from.clone();
        m.received_at = i64::MAX;
        m.headers.date = Some(i64::MIN);
        m.size = u64::MAX;
        m.global_id = Some(long.clone());
        let r = m.r#ref.clone();
        desk.sync("Inbox", vec![Change::Upsert(Box::new(m))]).await;
        let id = desk.store.resolve(desk.account, vec![r]).await.unwrap()[0].unwrap();
        assert!(desk.number("SELECT count(*) FROM message_mailbox").await <= 100);
        assert!(
            desk.number("SELECT max(length(data)) FROM message_detail")
                .await
                < 200_000
        );
        assert!(desk.number("SELECT count(*) FROM thread_ref").await < 1000);
        let row = desk
            .store
            .list(View::All { account_id: None }, 0, 10)
            .await
            .unwrap()
            .items
            .remove(0);
        assert!(row.subject.len() < 10_000);
        assert!(serde_json::to_string(&row).unwrap().len() < 100_000);
        desk.click(id, "trash").await;
        desk.check().await;
    });
}

#[test]
fn an_unknown_account_or_scope_is_an_error_and_a_removed_one_is_quiet() {
    block_on(async {
        let desk = Desk::new(Shape::Folders).await;
        let scope = desk.scope_of("Inbox");
        let pass = desk.store.begin_sync(desk.account, &scope).await.unwrap();
        let unknown = desk
            .store
            .begin_sync(AccountId(99), &scope)
            .await
            .unwrap_err();
        assert_eq!(unknown.kind, ErrorKind::NotFound);
        // Mail that comes in while the account is being removed must not come back to life.
        desk.store.remove_account(desk.account).await.unwrap();
        let batch = Batch {
            changes: vec![desk.upsert(&letter(1), &["Inbox"])],
            ..Batch::default()
        };
        assert!(
            desk.store
                .apply_batch(&pass, batch)
                .await
                .unwrap()
                .changes
                .is_empty()
        );
        desk.store.end_sync(&pass, false).await.unwrap();
        for table in ["message", "thread", "mailbox", "sync_scope", "list_count"] {
            let sql: &'static str = format!("SELECT count(*) FROM {table}").leak();
            assert_eq!(desk.number(sql).await, 0, "{table}");
        }
    });
}

#[test]
fn a_mailbox_that_joins_during_a_backfill_is_read_by_the_next() {
    block_on(async {
        // One scope for all mailboxes.
        let desk = Desk::new(Shape::Sets).await;
        desk.keep("Work", false).await;
        let complete = async || {
            let all = desk.store.scopes(desk.account).await.unwrap();
            all.iter().all(|s| s.complete)
        };
        let begin = async || {
            let scope = desk.scope_of("Inbox");
            desk.store
                .begin_backfill(desk.account, &scope)
                .await
                .unwrap()
        };
        let pass = begin().await;
        desk.keep("Work", true).await;
        // Nobody has told this one that there is another mailbox to look into.
        desk.store.end_backfill(&pass, true).await.unwrap();
        assert!(!complete().await);
        let pass = begin().await;
        desk.store.end_backfill(&pass, true).await.unwrap();
        assert!(complete().await);
        desk.check().await;
    });
}

/// Years of mail come with an account, and with them everybody the user writes to.
#[test]
fn whom_the_user_has_written_to_from_elsewhere_is_a_contact() {
    use pr_types::api::{ContactKind, ContactListReq};
    for shape in [Shape::Folders, Shape::Google, Shape::Sets] {
        block_on(async {
            let desk = Desk::new(shape).await;
            let known = async || {
                let req = ContactListReq {
                    text: String::new(),
                    kind: ContactKind::All,
                    offset: 0,
                    limit: 10,
                };
                let all = desk.store.contacts(req).await.unwrap().items;
                let one =
                    |c: pr_types::api::Contact| format!("{} {} {}", c.name, c.frequency, c.saved);
                all.into_iter().map(one).collect::<Vec<_>>()
            };
            desk.put(&[letter(1).from("Bob"), letter(2)], &["Inbox"])
                .await;
            assert!(known().await.is_empty(), "whoever writes is nobody yet");
            let news = || {
                let mut m = desk.describe(&letter(3).mine(), &["Sent"]);
                // Twice in one message, and without a name.
                let again = Address::new(None, "ann@example.com");
                m.headers.cc = vec![person("Cleo"), person("Ann"), again];
                m.headers.bcc = vec![Address::new(None, "dan@example.com")];
                Change::Upsert(Box::new(m))
            };
            desk.sync("Sent", vec![news()]).await;
            let sent = ["Ann 1 false", "Cleo 1 false", " 1 false"];
            assert_eq!(known().await, sent);
            // The server mentions it again, for whatever reason.
            desk.sync("Sent", vec![news()]).await;
            assert_eq!(known().await, sent);
            desk.put_one(&letter(4).mine(), &["Sent"]).await;
            assert_eq!(known().await, ["Ann 2 false", "Cleo 1 false", " 1 false"]);
            if shape == Shape::Sets {
                // Another device writes a draft, and when it is sent the same message is in Sent.
                desk.put_one(&letter(5).mine(), &["Drafts"]).await;
                assert_eq!(
                    known().await[0],
                    "Ann 2 false",
                    "it can still be thrown away"
                );
                let sent = || Change::Update {
                    r#ref: desk.address(5, &["Drafts"]),
                    flags: None,
                    mailboxes: Some(vec!["Sent".into()]),
                };
                for _ in 0..2 {
                    desk.sync("Sent", vec![sent()]).await;
                    assert_eq!(known().await[0], "Ann 3 false");
                }
            }
            desk.check().await;
        });
    }
}
