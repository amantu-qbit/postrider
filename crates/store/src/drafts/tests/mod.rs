mod copies;
mod found;

use crate::db::{Commit, Lane};
use crate::model::desk::{Desk, Kind};
use crate::testing::block_on;
use crate::{AccountSettings, NewAttachment};
use pr_types::api::{Action, Draft, DraftKind, SaveDraftRes};
use pr_types::{Address, DraftId, ErrorKind, Flags, MailboxRole};

fn names(d: &Draft) -> Vec<&str> {
    d.attachments.iter().map(|a| a.name.as_str()).collect()
}

/// The same draft, whatever the server has of it and whenever it was saved.
fn text(d: &Draft) -> Draft {
    Draft {
        on_server: false,
        updated_at: 0,
        ..d.clone()
    }
}

#[test]
fn a_saved_draft_can_be_seen_at_once() {
    block_on(async {
        let d = Desk::new(Kind::Folders).await;
        let mut letter = d.letter("Plans").await;
        letter.to.push(Address {
            name: None,
            email: "second@example.net".into(),
        });
        letter.bcc.push(Address {
            name: None,
            email: "hidden@example.net".into(),
        });
        letter.quote_html = Some("<p>What was said</p>".into());
        (letter.encrypt, letter.crypto_chosen) = (true, true);
        let (saved, changes) = d.store.save_draft(letter.clone(), false).await.unwrap();
        assert_eq!(
            (saved.draft_id, saved.rev, saved.on_server),
            (letter.id, 1, false)
        );
        assert!(changes.threads[&d.account].contains(&saved.thread_id));
        assert!(changes.mailboxes[&d.account].contains(&d.mailbox(MailboxRole::Drafts).await));

        let rows = d.list(MailboxRole::Drafts).await;
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (rows[0].subject.as_str(), rows[0].snippet.as_str()),
            ("Plans", "About Plans")
        );
        assert_eq!(
            (rows[0].id, rows[0].draft_id, rows[0].message_count),
            (saved.thread_id, Some(letter.id), 0),
            "nobody has got a message yet"
        );
        let people: Vec<&str> = rows[0].people.iter().map(|p| p.email.as_str()).collect();
        assert_eq!(
            people,
            ["p1@example.net", "second@example.net", "hidden@example.net"]
        );

        let stored = d.store.draft(letter.id).await.unwrap();
        let expected = Draft {
            rev: 1,
            thread_id: Some(saved.thread_id),
            ..letter
        };
        assert_eq!((text(&stored), stored.on_server), (text(&expected), false));
        let thread = d.thread(saved.thread_id).await;
        assert_eq!(
            (thread.drafts, thread.messages.len()),
            (vec![stored], 0),
            "a draft is not a message as well"
        );
        d.check().await;
    });
}

/// Its author is not the one who gets it.
#[test]
fn a_draft_without_recipients_is_for_nobody() {
    block_on(async {
        let d = Desk::new(Kind::Folders).await;
        let letter = d.letter("Plans").await;
        let draft = d
            .save(Draft {
                to: Vec::new(),
                ..letter
            })
            .await;
        assert!(d.list(MailboxRole::Drafts).await[0].people.is_empty());
        let to = d.letter("Plans").await.to;
        d.save(Draft { to, ..draft }).await;
        let row = d.list(MailboxRole::Drafts).await.remove(0);
        assert_eq!(
            (row.people.len(), &*row.people[0].email),
            (1, "p1@example.net")
        );
        d.check().await;
    });
}

#[test]
fn an_answer_joins_the_conversation_and_a_forwarded_message_begins_one() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        d.deliver("Question", MailboxRole::Inbox, Flags::empty());
        d.sync().await;
        let original = d.message(MailboxRole::Inbox, "Question").await;
        let thread = d.list(MailboxRole::Inbox).await[0].id;
        let about = |kind, letter| Draft {
            related: Some(original),
            kind,
            ..letter
        };

        let answer = d
            .save(about(DraftKind::ReplyAll, d.letter("Re: Question").await))
            .await;
        assert_eq!(answer.thread_id, Some(thread));
        let row = d.list(MailboxRole::Inbox).await.remove(0);
        assert_eq!(
            (row.draft_id, row.message_count),
            (Some(answer.id), 1),
            "the inbox says that there is one"
        );
        let passed_on = d
            .save(about(DraftKind::Forward, d.letter("Fwd: Question").await))
            .await;
        assert_ne!(passed_on.thread_id, Some(thread));
        // It stays there, whatever is said later, and also when all conversations are found anew.
        let again = d
            .save(Draft {
                kind: DraftKind::New,
                related: None,
                subject: "Other".into(),
                ..answer
            })
            .await;
        assert_eq!(again.thread_id, Some(thread));
        d.check().await;

        // Nobody can put it into a conversation of another account.
        let (account_id, identity_id) = d.second_account(false).await;
        let other = Draft {
            account_id,
            identity_id,
            thread_id: Some(thread),
            ..d.letter("Elsewhere").await
        };
        assert_ne!(
            d.save(about(DraftKind::Reply, other)).await.thread_id,
            Some(thread)
        );
        d.check().await;
    });
}

#[test]
fn of_two_windows_the_second_is_told_about_the_first() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let first = d.draft("One").await;
        d.attach(first.id, "a.txt", b"a").await;
        let second = d.go_on(&first, "Two").await;
        assert_eq!(second.rev, 2);

        let late = Draft {
            subject: "Three".into(),
            ..first.clone()
        };
        let refused = d.store.save_draft(late.clone(), false).await.unwrap_err();
        assert_eq!(refused.kind, ErrorKind::Conflict);
        assert_eq!(
            d.store.draft(first.id).await.unwrap(),
            second,
            "and nothing has changed"
        );

        // The user wants to keep both.
        let (saved, _) = d.store.save_draft(late, true).await.unwrap();
        assert_eq!((saved.draft_id, saved.rev), (first.id, 3));
        let three = d.store.draft(first.id).await.unwrap();
        assert_eq!(
            (three.subject.as_str(), names(&three)),
            ("Three", vec!["a.txt"])
        );
        let rows = d.list(MailboxRole::Drafts).await;
        assert_eq!(rows.len(), 1, "both are in the conversation where it began");
        let drafts = d.thread(rows[0].id).await.drafts;
        let two = drafts.iter().find(|x| x.id != first.id).unwrap();
        assert_eq!((two.subject.as_str(), names(two)), ("Two", vec!["a.txt"]));
        // Each one has the file for itself.
        d.store
            .detach(two.id, &two.attachments[0].id)
            .await
            .unwrap();
        assert_eq!(d.attached(first.id, &three.attachments[0].id).await, b"a");
        d.check().await;

        // A version that was only ever shown somewhere else does not become this one.
        let stale = Draft {
            subject: "Two".into(),
            ..second
        };
        assert_eq!(
            d.store.save_draft(stale, false).await.unwrap_err().kind,
            ErrorKind::Conflict
        );
        for x in [first.id, two.id] {
            d.upload(x).await;
        }
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Drafts), ["Three", "Two"]);
    });
}

#[test]
fn a_draft_that_is_gone_comes_back_only_by_force() {
    block_on(async {
        let d = Desk::new(Kind::Folders).await;
        let draft = d.draft("Plans").await;
        let (done, _) = d.store.discard_draft(draft.id).await.unwrap();
        let more = Draft {
            subject: "More plans".into(),
            ..draft.clone()
        };
        assert_eq!(
            d.store
                .save_draft(more.clone(), false)
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Conflict
        );
        let (saved, _) = d.store.save_draft(more, true).await.unwrap();
        assert_eq!((saved.draft_id, saved.rev), (draft.id, 2));
        d.check().await;
        // The version that was discarded can still be brought back, next to this one.
        d.store.undo(done.undo.unwrap()).await.unwrap();
        assert_eq!(
            d.subjects(MailboxRole::Drafts).await,
            ["More plans", "Plans"]
        );
        assert_eq!(d.store.draft(draft.id).await.unwrap().subject, "More plans");
        assert_eq!(d.thread(saved.thread_id).await.drafts.len(), 1);
        d.check().await;

        let unknown = Draft {
            id: DraftId(4711),
            ..d.letter("Unknown").await
        };
        assert_eq!(
            d.store
                .save_draft(unknown.clone(), false)
                .await
                .unwrap_err()
                .kind,
            ErrorKind::NotFound
        );
        // It is saved nevertheless, but not under a number that is yet to be given to another one.
        assert_ne!(
            d.store.save_draft(unknown, true).await.unwrap().0.draft_id,
            DraftId(4711)
        );
        d.check().await;
    });
}

#[test]
fn saving_the_same_again_changes_nothing() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let draft = d.draft("Plans").await;
        d.upload(draft.id).await;
        d.settle().await;
        let before = d.store.draft(draft.id).await.unwrap();
        d.pass_time(60);
        // What the caller says about attachments or the server does not count.
        let same = Draft {
            attachments: Vec::new(),
            on_server: false,
            updated_at: 7,
            ..before.clone()
        };
        let (saved, changes) = d.store.save_draft(same, false).await.unwrap();
        let expected = SaveDraftRes {
            draft_id: draft.id,
            rev: draft.rev,
            thread_id: draft.thread_id.unwrap(),
            saved_at: draft.updated_at,
            on_server: true,
        };
        assert_eq!((saved, changes.is_empty()), (expected, true));
        assert_eq!(d.store.draft(draft.id).await.unwrap(), before);
        assert_eq!(d.store.draft_uploads().await.unwrap(), []);
    });
}

#[test]
fn whoever_saves_a_draft_cannot_say_that_its_quote_was_no_secret() {
    block_on(async {
        let d = Desk::new(Kind::Folders).await;
        let quote = Some("<p>A secret</p>".to_owned());
        let first = Draft {
            quote_html: quote.clone(),
            quote_encrypted: true,
            ..d.letter("Re").await
        };
        let draft = d.save(first).await;
        let draft = d
            .save(Draft {
                quote_encrypted: false,
                subject: "Re: it".into(),
                ..draft
            })
            .await;
        assert!(draft.quote_encrypted);
        // Passages of it are in the text now. The store cannot know that, but it must not hide it.
        let moved = d
            .save(Draft {
                quote_html: None,
                html: "<p>A secret</p>".into(),
                ..draft
            })
            .await;
        assert!(moved.quote_encrypted);
        let without = d
            .save(Draft {
                quote_encrypted: false,
                html: "<p>Nothing</p>".into(),
                ..moved
            })
            .await;
        assert!(
            !without.quote_encrypted,
            "without the quote there is nothing to keep secret"
        );
        // The window from which the quote was removed has an undo of its own.
        let back = d
            .save(Draft {
                quote_html: quote,
                quote_encrypted: false,
                ..without
            })
            .await;
        assert!(back.quote_encrypted);
    });
}

#[test]
fn attachments_take_effect_at_once_and_make_no_new_version() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let letter = d.letter("Report").await;
        let first = d.attach(letter.id, "first.txt", b"one").await;
        let draft = d.save(letter).await;
        let long = vec![7u8; 200_000];
        let second = d.attach(draft.id, "second\r\nBcc: x.txt", &long).await;
        let now = d.store.draft(draft.id).await.unwrap();
        assert_eq!(
            (now.rev, names(&now)),
            (draft.rev, vec!["first.txt", "second Bcc: x.txt"])
        );
        assert_eq!(now.attachments[1].size, 200_000);
        assert_eq!(d.list(MailboxRole::Drafts).await[0].attachment_count, 2);

        // The window that knows nothing of the second one saves again.
        let draft = d
            .save(Draft {
                subject: "The report".into(),
                ..draft
            })
            .await;
        assert_eq!(names(&draft).len(), 2);
        assert_eq!(
            (
                d.attached(draft.id, &first).await,
                d.attached(draft.id, &second).await
            ),
            (b"one".to_vec(), long)
        );
        d.kill().await;
        assert_eq!(d.attached(draft.id, &first).await, b"one");

        d.store.detach(draft.id, &first).await.unwrap();
        d.store.detach(draft.id, &first).await.unwrap();
        let now = d.store.draft(draft.id).await.unwrap();
        assert_eq!(
            (names(&now), now.rev),
            (vec!["second Bcc: x.txt"], draft.rev)
        );
        assert_eq!(
            d.store.draft_file(draft.id, &first).await.unwrap_err().kind,
            ErrorKind::NotFound
        );
        d.check().await;
        assert_eq!(d.files().await.len(), 1);
        // Pictures in the text are not attachments that a list would show.
        let picture = NewAttachment {
            name: "p.png".into(),
            mime: "image/png".into(),
            content_id: Some("p@desk".into()),
            was_encrypted: true,
        };
        let picture = d
            .store
            .attach(draft.id, picture, d.file(b"png").await)
            .await
            .unwrap();
        assert_eq!(
            (picture.content_id.as_deref(), picture.was_encrypted),
            (Some("p@desk"), true)
        );
        let now = d.store.draft(draft.id).await.unwrap();
        assert_eq!(
            now.attachments
                .iter()
                .map(|a| a.was_encrypted)
                .collect::<Vec<_>>(),
            [false, true]
        );
        assert_eq!(d.list(MailboxRole::Drafts).await[0].attachment_count, 1);
        d.check().await;
    });
}

#[test]
fn there_is_a_limit_to_attachments_and_text() {
    block_on(async {
        let d = Desk::new(Kind::Folders).await;
        let letter = d.letter("Many").await;
        for _ in 0..500 {
            d.attach(letter.id, "x", b"").await;
        }
        let one_more = NewAttachment {
            name: "x".into(),
            ..NewAttachment::default()
        };
        let refused = d
            .store
            .attach(letter.id, one_more, d.file(b"").await)
            .await
            .unwrap_err();
        assert_eq!(refused.kind, ErrorKind::Quota);
        let draft = d.save(letter).await;
        assert_eq!(draft.attachments.len(), 500);
        let text = "x".repeat(33 << 20);
        let refused = d
            .store
            .save_draft(
                Draft {
                    html: text,
                    ..draft.clone()
                },
                false,
            )
            .await
            .unwrap_err();
        assert_eq!(refused.kind, ErrorKind::Quota);
        assert_eq!(text_of(&d, draft.id).await, "<p>About Many</p>");
        d.store.discard_draft(draft.id).await.unwrap();
        d.check().await;
    });
}

async fn text_of(d: &Desk, id: DraftId) -> String {
    d.store.draft(id).await.unwrap().html
}

#[test]
fn what_was_never_saved_is_gone_after_a_restart() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let reserved = d.letter("Nothing").await.id;
        d.attach(reserved, "file.txt", b"content").await;
        let (saved, both) = (d.letter("Something").await, b"kept");
        d.attach(saved.id, "kept.txt", both).await;
        let saved = d.save(saved).await;
        assert_eq!(
            d.subjects(MailboxRole::Drafts).await,
            ["Something"],
            "it cannot be seen before it is saved"
        );
        assert_eq!(
            d.store.draft(reserved).await.unwrap_err().kind,
            ErrorKind::NotFound
        );
        assert_eq!(d.files().await.len(), 2);
        d.kill().await;
        d.check().await;
        assert_eq!(d.files().await.len(), 1);
        assert_eq!(
            d.attached(saved.id, &saved.attachments[0].id).await,
            b"kept"
        );
        // Its number is not given to another one, which a window from before could mistake for its own.
        assert!(d.store.reserve_draft().await.unwrap() > saved.id.max(reserved));
    });
}

#[test]
fn discarding_can_be_undone_with_everything() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        d.deliver("Question", MailboxRole::Inbox, Flags::empty());
        d.sync().await;
        let related = Some(d.message(MailboxRole::Inbox, "Question").await);
        let answer = Draft {
            related,
            kind: DraftKind::Reply,
            ..d.letter("Re: Question").await
        };
        let draft = d.save(answer).await;
        let file = d.attach(draft.id, "plan.txt", b"the plan").await;
        d.upload(draft.id).await;
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Drafts), ["Re: Question"]);
        let before = d.store.draft(draft.id).await.unwrap();

        let (done, changes) = d.store.discard_draft(draft.id).await.unwrap();
        assert_eq!(done.count, 1);
        assert!(changes.threads[&d.account].contains(&draft.thread_id.unwrap()));
        assert_eq!(
            d.store.draft(draft.id).await.unwrap_err().kind,
            ErrorKind::NotFound
        );
        assert_eq!(d.list(MailboxRole::Drafts).await.len(), 0);
        assert_eq!(d.list(MailboxRole::Inbox).await[0].draft_id, None);
        let (twice, _) = d.store.discard_draft(draft.id).await.unwrap();
        assert_eq!((twice.undo, twice.count), (None, 0));
        // Even if the server has deleted it, and the program was ended.
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Drafts), Vec::<String>::new());
        d.kill().await;

        d.store.undo(done.undo.unwrap()).await.unwrap();
        let after = d.store.draft(draft.id).await.unwrap();
        assert_eq!(
            text(&after),
            text(&before),
            "in the same version, so an open window can go on"
        );
        assert_eq!(d.attached(draft.id, &file).await, b"the plan");
        assert_eq!(d.list(MailboxRole::Inbox).await[0].draft_id, Some(draft.id));
        // The server gets it again.
        assert_eq!(d.store.draft_uploads().await.unwrap().len(), 1);
        d.upload(draft.id).await;
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Drafts), ["Re: Question"]);
    });
}

#[test]
fn a_discarded_draft_is_deleted_when_it_cannot_come_back() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let draft = d.draft("Plans").await;
        d.attach(draft.id, "plan.txt", b"the plan").await;
        d.store.discard_draft(draft.id).await.unwrap();
        d.check().await;
        assert_eq!(d.files().await.len(), 1);
        d.pass_time(8 * 24 * 3600);
        d.check().await;
        assert_eq!(d.files().await.len(), 0);
        let rows = |c: &rusqlite::Connection| {
            Ok(c.query_row("SELECT count(*) FROM draft", [], |r| r.get(0))?)
        };
        assert_eq!(d.store.read::<i64, _>(Lane::Normal, rows).await.unwrap(), 0);
    });
}

#[test]
fn drafts_of_an_account_go_with_it_and_only_those() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let (account_id, identity_id) = d.second_account(false).await;
        let mut discarded = None;
        for n in 0..5 {
            let letter = Draft {
                account_id,
                identity_id,
                ..d.letter(&format!("Other {n}")).await
            };
            d.attach(letter.id, "x.txt", b"x").await;
            let draft = d.save(letter).await;
            if n == 0 {
                discarded = d.store.discard_draft(draft.id).await.unwrap().0.undo;
            }
        }
        let kept = d.draft("Kept").await;
        d.attach(kept.id, "y.txt", b"y").await;
        let accounts = d.store.accounts().await.unwrap();
        let here = accounts
            .iter()
            .find(|a| a.id == account_id)
            .unwrap()
            .only_here;
        assert_eq!(here, 4, "the user is told how much is only on this device");
        d.store.remove_account(account_id).await.unwrap();
        assert_eq!(d.subjects(MailboxRole::Drafts).await, ["Kept"]);
        d.check().await;
        assert_eq!(d.files().await.len(), 1);
        let _ = d.store.undo(discarded.unwrap()).await;
        assert_eq!(
            d.subjects(MailboxRole::Drafts).await,
            ["Kept"],
            "and undo does not bring one back"
        );
        d.check().await;
        let late = Draft {
            account_id,
            ..d.letter("Late").await
        };
        assert_eq!(
            d.store.save_draft(late, true).await.unwrap_err().kind,
            ErrorKind::NotFound
        );
        d.settle().await;
    });
}

#[test]
fn a_draft_can_move_to_another_account() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let (account_id, identity_id) = d.second_account(false).await;
        let draft = d.draft("Plans").await;
        let file = d.attach(draft.id, "plan.txt", b"the plan").await;
        d.upload(draft.id).await;
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Drafts), ["Plans"]);
        let moved = d
            .save(Draft {
                account_id,
                identity_id,
                ..d.store.draft(draft.id).await.unwrap()
            })
            .await;
        assert_eq!(
            (moved.id, moved.account_id, moved.on_server),
            (draft.id, account_id, false)
        );
        assert_ne!(moved.thread_id, draft.thread_id);
        assert_eq!(d.attached(draft.id, &file).await, b"the plan");
        let rows = d.list(MailboxRole::Drafts).await;
        assert_eq!((rows.len(), rows[0].account_id), (1, account_id));
        assert_eq!(
            d.store.draft_uploads().await.unwrap()[0].account_id,
            account_id
        );
        // The other server does not keep what has gone away.
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Drafts), Vec::<String>::new());
    });
}

#[test]
fn an_account_that_is_switched_off_keeps_its_drafts() {
    block_on(async {
        let d = Desk::new(Kind::Folders).await;
        let draft = d.draft("Plans").await;
        let off = AccountSettings {
            enabled: Some(false),
            ..AccountSettings::default()
        };
        d.store.update_account(d.account, off).await.unwrap();
        let more = d
            .go_on(&d.store.draft(draft.id).await.unwrap(), "More plans")
            .await;
        assert_eq!(more.rev, 2);
        d.check().await;
    });
}

#[test]
fn a_draft_in_the_trash_is_only_a_message_until_it_is_taken_out() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let draft = d.draft("Plans").await;
        let file = d.attach(draft.id, "plan.txt", b"the plan").await;
        let thread = draft.thread_id.unwrap();
        for uploaded in [false, true] {
            if uploaded {
                d.upload(draft.id).await;
                d.settle().await;
            }
            d.act(thread, Action::Trash).await;
            assert_eq!(d.subjects(MailboxRole::Trash).await, ["Plans"]);
            assert_eq!(d.list(MailboxRole::Drafts).await.len(), 0);
            let shown = d.thread(thread).await;
            assert_eq!((shown.drafts.len(), shown.messages.len()), (0, 1));
            let attached = &shown.messages[0].attachments[0];
            assert_eq!(attached.name, "plan.txt");
            assert!(
                d.store
                    .part(shown.messages[0].id, &attached.part)
                    .await
                    .unwrap()
                    .is_some(),
                "it can be opened"
            );
            assert_eq!(
                d.store.draft_uploads().await.unwrap(),
                [],
                "it stays in the trash"
            );
            d.settle().await;
            d.act(
                thread,
                Action::Move {
                    mailbox_id: d.mailbox(MailboxRole::Drafts).await,
                },
            )
            .await;
            let shown = d.thread(thread).await;
            assert_eq!((shown.drafts.len(), shown.messages.len()), (1, 0));
            assert_eq!(d.attached(draft.id, &file).await, b"the plan");
            d.check().await;
        }
        // Whoever has it open while somebody throws it away does not lose it.
        d.act(thread, Action::Trash).await;
        let more = d
            .go_on(&d.store.draft(draft.id).await.unwrap(), "More plans")
            .await;
        assert_eq!(
            (more.id, d.subjects(MailboxRole::Drafts).await),
            (draft.id, vec!["More plans".to_owned()])
        );
        assert_eq!(d.list(MailboxRole::Trash).await.len(), 0);
        d.upload(draft.id).await;
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Drafts), ["More plans"]);
        assert_eq!(d.on_server(MailboxRole::Trash), Vec::<String>::new());

        d.act(thread, Action::Trash).await;
        d.settle().await;
        let mut changes = d.act(thread, Action::DeleteForever).await;
        let shown = d.thread(thread).await;
        assert_eq!(
            (shown.drafts.len(), shown.messages.len()),
            (0, 0),
            "although the server still has it"
        );
        changes.merge(d.settle().await);
        assert_eq!(
            changes.drafts.get(&draft.id),
            Some(&true),
            "an open window has to be told"
        );
        assert_eq!(
            d.store.draft(draft.id).await.unwrap_err().kind,
            ErrorKind::NotFound
        );
        assert_eq!(
            (d.files().await.len(), d.on_server(MailboxRole::Trash).len()),
            (0, 0)
        );
    });
}

#[test]
fn an_error_leaves_the_version_before() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let draft = d.draft("Plans").await;
        let execute = |sql: &'static str| {
            d.store.write(Lane::Normal, Commit::Durable, move |w| {
                Ok(w.conn.execute_batch(sql)?)
            })
        };
        // The last thing that every change writes.
        execute("CREATE TRIGGER broken_1 BEFORE UPDATE OF people ON thread BEGIN SELECT raise(ABORT, 'x'); END")
            .await
            .unwrap();
        execute(
            "CREATE TRIGGER broken_2 BEFORE DELETE ON thread BEGIN SELECT raise(ABORT, 'x'); END",
        )
        .await
        .unwrap();
        let more = Draft {
            subject: "More plans".into(),
            ..draft.clone()
        };
        assert!(d.store.save_draft(more.clone(), false).await.is_err());
        assert!(d.store.save_draft(more.clone(), true).await.is_err());
        let new = NewAttachment {
            name: "x.txt".into(),
            ..NewAttachment::default()
        };
        assert!(
            d.store
                .attach(draft.id, new, d.file(b"x").await)
                .await
                .is_err()
        );
        assert!(d.store.discard_draft(draft.id).await.is_err());
        execute("DROP TRIGGER broken_1; DROP TRIGGER broken_2")
            .await
            .unwrap();
        assert_eq!(d.store.draft(draft.id).await.unwrap(), draft);
        assert_eq!(d.save(more).await.rev, 2);
        d.kill().await;
        d.check().await;
        assert_eq!(d.files().await.len(), 0, "of what could not be attached");
    });
}

#[test]
fn what_runs_with_every_message_needs_no_scan() {
    block_on(async {
        let d = Desk::new(Kind::Folders).await;
        for sql in [
            super::stored::WAITING,
            "SELECT id FROM draft WHERE message_id = ?1 AND phase = 0",
            "SELECT id FROM draft WHERE thread_id = ?1 ORDER BY id",
            "SELECT id FROM draft WHERE action_id = ?1 AND phase = 2",
            "SELECT message_id FROM op WHERE replaces = ?1 LIMIT 1",
        ] {
            let plan: Vec<String> = d
                .store
                .read(Lane::Normal, move |c| {
                    let mut s = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
                    let n = s.parameter_count();
                    Ok(
                        s.query_map(rusqlite::params_from_iter(vec![1; n]), |r| r.get(3))?
                            .collect::<Result<_, _>>()?,
                    )
                })
                .await
                .unwrap();
            assert!(
                !plan.is_empty()
                    && plan
                        .iter()
                        .all(|l| l.contains(" INDEX ") && !l.contains("TEMP")),
                "{sql}: {plan:?}"
            );
        }
    });
}
