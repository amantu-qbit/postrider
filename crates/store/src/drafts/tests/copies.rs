//! The copy of a draft on the server, and what others do to it.

use crate::model::desk::{Desk, Kind, Letter, Style, is_upload};
use crate::testing::block_on;
use crate::{Batch, Change, Changes, NextOperation};
use pr_types::api::{Action, Draft};
use pr_types::{DraftId, Error, ErrorKind, Flags, MailboxRole, MessageHeaders};

pub const KINDS: [Kind; 5] = [
    Kind::Folders,
    Kind::Items,
    Kind::Immutable,
    Kind::Google,
    Kind::Sets,
];

async fn stored(d: &Desk, id: DraftId) -> Draft {
    d.store.draft(id).await.unwrap()
}

async fn waiting(d: &Desk) -> Vec<DraftId> {
    d.store
        .draft_uploads()
        .await
        .unwrap()
        .into_iter()
        .map(|u| u.id)
        .collect()
}

/// A draft whose copy on the server is up to date.
async fn uploaded(d: &mut Desk, subject: &str) -> Draft {
    let id = d.draft(subject).await.id;
    d.upload(id).await;
    d.settle().await;
    assert_eq!(d.on_server(MailboxRole::Drafts), [subject]);
    stored(d, id).await
}

/// What a server has of an encrypted draft says only that it has a subject. Whoever has written it still wants to find
/// it among others.
#[test]
fn an_encrypted_draft_keeps_the_subject_that_the_user_has_given_it() {
    for kind in KINDS {
        block_on(async {
            let mut d = Desk::new(kind).await;
            let id = d.draft("The merger").await.id;
            let (file, draft, headers) = d.build(id).await;
            let outside = &mut d.server.letters.last_mut().unwrap().headers;
            outside.subject = "[...]".into();
            outside.content_type = Some("multipart/encrypted".into());
            outside.content_protocol = Some("application/pgp-encrypted".into());
            d.store
                .upload_draft(id, draft.rev, file, headers)
                .await
                .unwrap();
            d.settle().await;
            assert_eq!(d.on_server(MailboxRole::Drafts), ["[...]"]);
            let row = d.list(MailboxRole::Drafts).await.remove(0);
            assert_eq!(
                (&*row.subject, row.encrypted),
                ("The merger", true),
                "{kind:?}"
            );
            assert!(stored(&d, id).await.on_server);
            d.check().await;
        });
    }
}

#[test]
fn the_server_gets_every_version_in_place_of_the_last() {
    for kind in KINDS {
        block_on(async {
            let mut d = Desk::new(kind).await;
            let draft = d.draft("One").await;
            assert_eq!(
                (waiting(&d).await, d.push().await.is_empty()),
                (vec![draft.id], true)
            );
            d.upload(draft.id).await;
            assert_eq!(waiting(&d).await, []);
            assert!(!stored(&d, draft.id).await.on_server);
            d.push().await;
            assert_eq!(d.on_server(MailboxRole::Drafts), ["One"]);
            assert!(stored(&d, draft.id).await.on_server);

            // Whether or not a sync has seen the version in between.
            let two = d.go_on(&draft, "Two").await;
            assert!(!two.on_server, "an earlier version is, but not this one");
            d.upload(draft.id).await;
            d.push().await;
            assert_eq!(d.on_server(MailboxRole::Drafts), ["Two"]);
            assert_eq!(d.sync().await.drafts.len(), 0);
            let three = d.go_on(&two, "Three").await;
            assert_eq!(d.sync().await.drafts.len(), 0);
            d.upload(draft.id).await;
            assert_eq!(d.sync().await.drafts.len(), 0);
            assert_eq!(d.settle().await.drafts.len(), 0);
            assert_eq!(d.on_server(MailboxRole::Drafts), ["Three"]);
            assert_eq!(d.subjects(MailboxRole::Drafts).await, ["Three"]);
            assert_eq!(stored(&d, draft.id).await.rev, three.rev);
        });
    }
}

#[test]
fn versions_that_were_never_uploaded_leave_no_trace() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let mut draft = d.draft("0").await;
        for n in 1..6 {
            d.upload(draft.id).await;
            draft = d.go_on(&draft, &n.to_string()).await;
        }
        assert!(
            d.next().await.is_none(),
            "every upload was overtaken before it began"
        );
        d.upload(draft.id).await;
        d.push().await;
        assert_eq!(d.on_server(MailboxRole::Drafts), ["5"]);
        assert_eq!(d.server.mails.len(), 1);
        d.settle().await;
    });
}

#[test]
fn a_version_written_while_the_last_is_on_its_way_replaces_it() {
    for (kind, heard) in KINDS.into_iter().flat_map(|k| [(k, true), (k, false)]) {
        block_on(async {
            let mut d = Desk::new(kind).await;
            let draft = d.draft("One").await;
            d.upload(draft.id).await;
            let op = d.next().await.unwrap();
            assert!(is_upload(&op));
            let two = d.go_on(&draft, "Two").await;
            d.upload(two.id).await;
            if heard {
                d.carry_out(op).await;
            } else {
                d.carry_out_unheard(op).await;
                d.pass_time(3600);
            }
            let changes = d.settle().await;
            assert_eq!(changes.drafts.len(), 0, "nobody else has done anything");
            assert_eq!(d.on_server(MailboxRole::Drafts), ["Two"]);
            assert_eq!(d.subjects(MailboxRole::Drafts).await, ["Two"]);
        });
    }
}

#[test]
fn an_upload_of_something_older_is_dropped() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let draft = d.draft("One").await;
        let (file, built, headers) = d.build(draft.id).await;
        d.go_on(&draft, "Two").await;
        assert!(
            d.store
                .upload_draft(draft.id, built.rev, file, headers)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(waiting(&d).await, [draft.id]);
        // The version stays the same if a file is added, but the message has to be made again.
        let (file, built, headers) = d.build(draft.id).await;
        let attachment = d.attach(draft.id, "plan.txt", b"the plan").await;
        assert!(
            d.store
                .upload_draft(draft.id, built.rev, file, headers)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(waiting(&d).await, [draft.id]);
        assert!(d.next().await.is_none());
        d.upload(draft.id).await;
        d.settle().await;
        assert_eq!(waiting(&d).await, []);
        // Taking it away is a change as well.
        d.store.detach(draft.id, &attachment).await.unwrap();
        assert_eq!(waiting(&d).await, [draft.id]);
        // Nor is one uploaded that has been discarded.
        let (file, built, headers) = d.build(draft.id).await;
        d.store.discard_draft(draft.id).await.unwrap();
        d.store
            .upload_draft(draft.id, built.rev, file, headers)
            .await
            .unwrap();
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Drafts), Vec::<String>::new());

        // Without an id of its own, a repeated upload could not be told from the first.
        let draft = d.draft("Three").await;
        let (file, built, _) = d.build(draft.id).await;
        let e = d
            .store
            .upload_draft(draft.id, built.rev, file, MessageHeaders::default())
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Internal);
        d.check().await;
    });
}

#[test]
fn drafts_are_uploaded_in_the_order_in_which_they_have_waited() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let first = d.draft("First").await;
        d.pass_time(10);
        let second = d.draft("Second").await;
        d.pass_time(10);
        let first = d.go_on(&first, "First again").await;
        let uploads = d.store.draft_uploads().await.unwrap();
        assert_eq!(
            uploads.iter().map(|u| u.id).collect::<Vec<_>>(),
            [first.id, second.id]
        );
        assert_eq!((uploads[0].rev, uploads[0].uploaded_at), (2, None));
        assert_eq!(uploads[0].changed_at, uploads[1].changed_at + 10);
        d.upload(first.id).await;
        d.pass_time(5);
        d.go_on(&first, "First, third version").await;
        let uploads = d.store.draft_uploads().await.unwrap();
        assert_eq!(
            uploads.iter().map(|u| u.id).collect::<Vec<_>>(),
            [second.id, first.id]
        );
        assert_eq!(uploads[1].uploaded_at, Some(uploads[1].changed_at - 5));
    });
}

/// What may have become of a clear copy by the moment the user wants the draft encrypted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Upload {
    Queued,
    Leaving,
    LeavingAndLost,
    LeavingUnheard,
    Lost,
    Unheard,
    There,
    Seen,
}

#[test]
fn a_withdrawn_draft_is_on_no_server() {
    use Upload::{Leaving, LeavingAndLost, LeavingUnheard, Lost, Queued, Seen, There, Unheard};
    let all = [
        Queued,
        Leaving,
        LeavingAndLost,
        LeavingUnheard,
        Lost,
        Unheard,
        There,
        Seen,
    ];
    for (kind, upload) in KINDS.into_iter().flat_map(|k| all.map(|u| (k, u))) {
        for replaces in [false, true] {
            block_on(async {
                let mut d = Desk::new(kind).await;
                let draft = d.draft("Clear").await;
                if replaces {
                    d.upload(draft.id).await;
                    d.settle().await;
                }
                let draft = d.go_on(&draft, "Clear again").await;
                d.upload(draft.id).await;
                let mut under_way = None;
                let lost = Error::new(ErrorKind::Network, "lost");
                if upload != Queued {
                    let op = d.next().await.unwrap();
                    match upload {
                        Lost => drop(d.store.fail(op, &lost).await.unwrap()),
                        Unheard => drop(d.carry_out_unheard(op).await),
                        There | Seen => drop(d.carry_out(op).await),
                        _ => under_way = Some(op),
                    }
                }
                if upload == Seen {
                    d.sync().await;
                }
                let changes = d.store.withdraw_draft(draft.id).await.unwrap();
                assert_eq!(changes.drafts.len(), 0);
                assert!(!stored(&d, draft.id).await.on_server);
                assert_eq!(waiting(&d).await, [], "until it is changed again");
                let nothing = d.store.withdraw_draft(draft.id).await.unwrap();
                assert_eq!(nothing.drafts.len(), 0);
                d.check().await;
                match (under_way, upload) {
                    (Some(op), LeavingAndLost) => drop(d.store.fail(op, &lost).await.unwrap()),
                    (Some(op), LeavingUnheard) => drop(d.carry_out_unheard(op).await),
                    (Some(op), _) => drop(d.carry_out(op).await),
                    _ => {}
                }
                d.settle().await;
                let what = format!("{kind:?}, {upload:?}, {replaces}");
                assert_eq!(
                    d.server.mails.len(),
                    0,
                    "{what}: {:?}",
                    d.on_server(MailboxRole::Drafts)
                );
                assert_eq!(
                    d.subjects(MailboxRole::Drafts).await,
                    ["Clear again"],
                    "{what}"
                );
                assert_eq!(stored(&d, draft.id).await.html, draft.html, "{what}");

                // Now encrypted.
                let draft = d.go_on(&draft, "Secret").await;
                assert_eq!(waiting(&d).await, [draft.id]);
                d.upload(draft.id).await;
                d.settle().await;
                assert_eq!(d.on_server(MailboxRole::Drafts), ["Secret"], "{what}");
            });
        }
    }
}

/// Another program takes the draft, changes it and stores the result.
fn change_elsewhere(d: &mut Desk, subject: &str) {
    let old = d.mails_in(MailboxRole::Drafts)[0].0;
    d.deliver(subject, MailboxRole::Drafts, Flags::SEEN | Flags::DRAFT);
    d.server.delete(old);
}

#[test]
fn what_another_device_has_made_of_a_draft_does_not_overwrite_it() {
    for kind in KINDS {
        block_on(async {
            let mut d = Desk::new(kind).await;
            let draft = uploaded(&mut d, "Here").await;
            change_elsewhere(&mut d, "There");
            let changes = d.sync().await;
            assert_eq!(
                changes.drafts.get(&draft.id),
                Some(&false),
                "{kind:?}: its copy is gone, but the draft is not"
            );
            assert_eq!(d.sync().await.drafts.len(), 0, "and that is said once");
            let after = stored(&d, draft.id).await;
            assert_eq!(
                after,
                Draft {
                    on_server: false,
                    ..draft.clone()
                }
            );
            assert_eq!(d.subjects(MailboxRole::Drafts).await, ["Here", "There"]);
            // Nobody has decided yet, so nothing is uploaded again behind the user's back.
            assert_eq!(waiting(&d).await, []);
            d.check().await;

            // An open window goes on, and then both are there.
            d.go_on(&after, "Here again").await;
            d.upload(draft.id).await;
            d.settle().await;
            assert_eq!(d.on_server(MailboxRole::Drafts), ["Here again", "There"]);
            assert_eq!(
                d.subjects(MailboxRole::Drafts).await,
                ["Here again", "There"]
            );
        });
    }
}

/// Not every program gives its version another date. And it can be there before the server was asked about ours.
#[test]
fn a_version_with_the_same_header_is_another_one_too() {
    for kind in KINDS {
        for described in [false, true] {
            block_on(async {
                let case = format!("{kind:?}, described: {described}");
                let mut d = Desk::new(kind).await;
                let draft = d.draft("Plans").await;
                d.upload(draft.id).await;
                d.push().await;
                if described {
                    d.settle().await;
                }
                let copy = d.mails_in(MailboxRole::Drafts)[0].0;
                let mut theirs = d.server.letters[d.server.mails[&copy].letter].clone();
                theirs.size += 5;
                d.server.letters.push(theirs);
                let (letter, folder) = (
                    d.server.letters.len() - 1,
                    d.server.with_role(MailboxRole::Drafts),
                );
                d.server
                    .deliver(letter, folder.unwrap(), Flags::SEEN | Flags::DRAFT);
                d.server.delete(copy);
                let changes = d.settle().await;
                assert_eq!(changes.drafts.get(&draft.id), Some(&false), "{case}");
                let ours = stored(&d, draft.id).await;
                assert!(!ours.on_server, "{case}");
                // Whoever goes on here has not seen the other version, and must not overwrite it.
                let newer = d.go_on(&ours, "Better plans").await;
                d.upload(newer.id).await;
                d.settle().await;
                assert_eq!(
                    d.on_server(MailboxRole::Drafts),
                    ["Better plans", "Plans"],
                    "{case}"
                );
                d.check().await;
            });
        }
    }
}

/// Another program takes the draft, changes its text and stores the result under the name it had, so that only its
/// size or its date tells. Returns the new one.
fn rewrite_elsewhere(d: &mut Desk, longer: u64, later: i64) -> u32 {
    rewrite_with(d, |letter| {
        letter.size += longer;
        letter.received_at += later;
    })
}

fn rewrite_with(d: &mut Desk, change: impl FnOnce(&mut Letter)) -> u32 {
    let (old, letter) = {
        let all = d.mails_in(MailboxRole::Drafts);
        (all[0].0, all[0].1.letter)
    };
    let mut letter = d.server.letters[letter].clone();
    change(&mut letter);
    d.server.letters.push(letter);
    let place = d.server.with_role(MailboxRole::Drafts).unwrap();
    let flags = Flags::SEEN | Flags::DRAFT;
    let new = d.server.deliver(d.server.letters.len() - 1, place, flags);
    d.server.delete(old);
    new
}

#[test]
fn a_version_from_elsewhere_under_the_same_name_is_overwritten_by_nobody() {
    // Whether the server has told us about our own upload before.
    for (kind, seen) in KINDS.into_iter().flat_map(|k| [(k, false), (k, true)]) {
        for (longer, later) in [(7, 5), (7, 0), (0, 5)] {
            if !seen && longer == 0 {
                // Nobody has told yet which date it has there.
                continue;
            }
            for newer_here in [false, true] {
                block_on(async {
                    let what = format!("{kind:?}, {seen}, {longer}, {later}, {newer_here}");
                    let mut d = Desk::new(kind).await;
                    let draft = d.draft("Plans").await;
                    d.upload(draft.id).await;
                    d.push().await;
                    if seen {
                        d.sync().await;
                    }
                    let theirs = rewrite_elsewhere(&mut d, longer, later);
                    if newer_here {
                        let more = stored(&d, draft.id).await;
                        d.go_on(&more, "Plans, longer").await;
                        d.upload(draft.id).await;
                        // The server stores ours, and does not find what it was to replace.
                        d.push().await;
                    } else {
                        let changes = d.sync().await;
                        assert_eq!(changes.drafts.get(&draft.id), Some(&false), "{what}");
                        assert!(!stored(&d, draft.id).await.on_server, "{what}");
                    }
                    d.settle().await;
                    assert!(
                        d.server.mails.contains_key(&theirs),
                        "{what}: theirs is gone"
                    );
                    // Whoever goes on here does not touch it either.
                    let more = stored(&d, draft.id).await;
                    d.go_on(&more, "Plans, at last").await;
                    d.upload(draft.id).await;
                    d.settle().await;
                    assert!(
                        d.server.mails.contains_key(&theirs),
                        "{what}: theirs is gone at last"
                    );
                    let both = ["Plans", "Plans, at last"];
                    assert_eq!(d.on_server(MailboxRole::Drafts), both, "{what}");
                    // Both are in the same conversation, one as a draft and one as a message.
                    let thread = stored(&d, draft.id).await.thread_id.unwrap();
                    let seen = d.thread(thread).await;
                    let subjects = [&seen.messages[0].subject, &seen.drafts[0].subject];
                    assert_eq!(subjects, both, "{what}");
                    assert_eq!((seen.messages.len(), seen.drafts.len()), (1, 1), "{what}");
                });
            }
        }
    }
}

/// The server has not said where our copy is, or nobody has heard its answer. Then the size proves nothing, but the
/// date that the other program has put in does.
#[test]
fn a_version_from_elsewhere_is_known_by_the_date_that_was_put_in() {
    let silent = [Kind::Folders, Kind::Google].map(|kind| {
        let mut style = Style::plain(kind);
        style.tells = false;
        style
    });
    let all = KINDS.into_iter().map(Style::plain).chain(silent);
    for (style, unheard) in all.flat_map(|s| [(s, false), (s, true)]) {
        for newer_here in [false, true] {
            block_on(async {
                let what = format!("{style:?}, {unheard}, {newer_here}");
                let mut d = Desk::with(style, 1).await;
                let draft = d.draft("Plans").await;
                d.upload(draft.id).await;
                let op = d.next().await.unwrap();
                match unheard {
                    true => d.carry_out_unheard(op).await,
                    false => d.carry_out(op).await,
                };
                let theirs = rewrite_with(&mut d, |l| {
                    l.headers.date = l.headers.date.map(|d| d + 60);
                });
                if newer_here {
                    let more = stored(&d, draft.id).await;
                    d.go_on(&more, "Plans, longer").await;
                    d.upload(draft.id).await;
                }
                d.settle().await;
                let more = stored(&d, draft.id).await;
                d.go_on(&more, "Plans, at last").await;
                d.upload(draft.id).await;
                d.settle().await;
                assert!(
                    d.server.mails.contains_key(&theirs),
                    "{what}: theirs is gone"
                );
                assert_eq!(
                    d.on_server(MailboxRole::Drafts),
                    ["Plans", "Plans, at last"],
                    "{what}"
                );
            });
        }
    }
}

#[test]
fn what_was_only_moved_away_and_back_is_still_the_copy() {
    for kind in KINDS {
        for seen in [false, true] {
            block_on(async {
                let mut d = Desk::new(kind).await;
                let draft = d.draft("Plans").await;
                d.upload(draft.id).await;
                d.push().await;
                if seen {
                    d.sync().await;
                }
                let copy = d.mails_in(MailboxRole::Drafts)[0].0;
                d.move_on_server(copy, MailboxRole::Drafts, MailboxRole::Trash);
                d.move_on_server(copy, MailboxRole::Trash, MailboxRole::Drafts);
                let changes = d.sync().await;
                let draft = stored(&d, draft.id).await;
                let told = changes.drafts.get(&draft.id);
                assert_eq!(
                    told,
                    (!draft.on_server).then_some(&false),
                    "{kind:?}, {seen}"
                );
                d.go_on(&draft, "Better plans").await;
                d.upload(draft.id).await;
                d.settle().await;
                let there = d.on_server(MailboxRole::Drafts);
                if draft.on_server {
                    assert_eq!(there, ["Better plans"], "{kind:?}, {seen}");
                } else {
                    // It was told in two steps, and after the first there was no copy. If it is recognised when it
                    // is there again, it is replaced after all.
                    assert!(
                        !matches!(kind, Kind::Immutable | Kind::Sets),
                        "{kind:?}, {seen}"
                    );
                    // Then our own old version, which nobody has changed, may stay or go.
                    assert_eq!(there[0], "Better plans", "{kind:?}, {seen}");
                    assert!(
                        there[1..].iter().all(|s| s == "Plans") && there.len() <= 2,
                        "{kind:?}, {seen}: {there:?}"
                    );
                }
            });
        }
    }
}

/// Servers send a draft by moving it to Sent, and people keep some of them elsewhere.
#[test]
fn a_draft_that_was_sent_from_elsewhere_is_not_replaced_by_what_is_written_here() {
    for kind in KINDS {
        for newer_here in [false, true] {
            block_on(async {
                let what = format!("{kind:?}, {newer_here}");
                let mut d = Desk::new(kind).await;
                let draft = uploaded(&mut d, "Plans").await;
                let copy = d.mails_in(MailboxRole::Drafts)[0].0;
                d.move_on_server(copy, MailboxRole::Drafts, MailboxRole::Sent);
                if newer_here {
                    d.go_on(&draft, "Better plans").await;
                }
                let changes = d.sync().await;
                let told = (!newer_here).then_some(&false);
                assert_eq!(changes.drafts.get(&draft.id), told, "{what}");
                assert!(!stored(&d, draft.id).await.on_server, "{what}");
                d.check().await;
                let more = stored(&d, draft.id).await;
                d.go_on(&more, "Better plans, at last").await;
                d.upload(draft.id).await;
                d.settle().await;
                assert_eq!(
                    d.on_server(MailboxRole::Sent),
                    ["Plans"],
                    "{what}: it was sent"
                );
                assert_eq!(
                    d.on_server(MailboxRole::Drafts),
                    ["Better plans, at last"],
                    "{what}"
                );
            });
        }
    }
}

#[test]
fn a_copy_deleted_elsewhere_is_replaced_if_there_is_something_newer_here() {
    for kind in KINDS {
        block_on(async {
            let mut d = Desk::new(kind).await;
            let draft = uploaded(&mut d, "One").await;
            let two = d.go_on(&draft, "Two").await;
            let copy = d.mails_in(MailboxRole::Drafts)[0].0;
            d.server.delete(copy);
            assert_eq!(
                d.sync().await.drafts.len(),
                0,
                "{kind:?}: nobody has deleted this version"
            );
            assert_eq!(waiting(&d).await, [two.id]);
            d.upload(two.id).await;
            d.settle().await;
            assert_eq!(d.on_server(MailboxRole::Drafts), ["Two"]);
        });
    }
}

#[test]
fn a_draft_thrown_away_elsewhere_can_be_discarded_here() {
    for kind in KINDS {
        block_on(async {
            let mut d = Desk::new(kind).await;
            let draft = uploaded(&mut d, "Plans").await;
            d.attach(draft.id, "plan.txt", b"the plan").await;
            d.upload(draft.id).await;
            d.settle().await;
            let copy = d.mails_in(MailboxRole::Drafts)[0].0;
            let (drafts, trash) = (MailboxRole::Drafts, MailboxRole::Trash);
            let (from, to) = (
                d.server.with_role(drafts).unwrap(),
                d.server.with_role(trash).unwrap(),
            );
            if d.server.is_folder(to) {
                d.server.move_to(copy, to);
            } else {
                d.server.relabel(copy, &[to], &[from]);
            }
            let changes = d.sync().await;
            assert_eq!(changes.drafts.get(&draft.id), Some(&false), "{kind:?}");
            assert_eq!(stored(&d, draft.id).await.subject, "Plans");
            // The engine sees that nobody has it open, and nothing newer is here.
            assert_eq!(waiting(&d).await, []);
            let (done, _) = d.store.discard_draft(draft.id).await.unwrap();
            assert_eq!(d.list(MailboxRole::Drafts).await.len(), 0);
            d.settle().await;
            assert_eq!(
                d.on_server(trash),
                ["Plans"],
                "{kind:?}: it stays where somebody has put it"
            );
            d.store.undo(done.undo.unwrap()).await.unwrap();
            assert_eq!(stored(&d, draft.id).await.attachments.len(), 1);
            d.check().await;
        });
    }
}

/// The server describes a message, in a version that it calls by this name.
async fn look(d: &Desk, mail: u32, revision: &str) -> Changes {
    let mut seen = d.server.describe(&d.server.mails[&mail]);
    // It adds a line to what it gets.
    (seen.revision, seen.size) = (Some(revision.into()), seen.size + 11);
    let pass = d
        .store
        .begin_sync(d.account, &d.server.scopes()[0])
        .await
        .unwrap();
    let batch = Batch {
        changes: vec![Change::Upsert(Box::new(seen))],
        ..Batch::default()
    };
    let changes = d.store.apply_batch(&pass, batch).await.unwrap().changes;
    d.store.end_sync(&pass, false).await.unwrap();
    changes
}

/// Servers whose messages keep their address when they are changed.
#[test]
fn a_copy_changed_in_place_stays_as_a_message_of_its_own() {
    block_on(async {
        for newer_here in [false, true] {
            let mut d = Desk::new(Kind::Sets).await;
            let draft = d.draft("Here").await;
            d.upload(draft.id).await;
            d.push().await;
            let copy = d.mails_in(MailboxRole::Drafts)[0].0;
            assert_eq!(look(&d, copy, "v1").await.drafts.len(), 0);
            if newer_here {
                d.go_on(&draft, "Here again").await;
            }
            let letter = d.server.mails[&copy].letter;
            d.server.letters[letter].headers.subject = "There".into();
            let changes = look(&d, copy, "v2").await;
            assert_eq!(
                changes.drafts.get(&draft.id),
                Some(&false),
                "there is another version"
            );
            let here = if newer_here { "Here again" } else { "Here" };
            assert_eq!(stored(&d, draft.id).await.subject, here);
            let both = d.thread(draft.thread_id.unwrap()).await;
            let drafts: Vec<&str> = both.drafts.iter().map(|x| x.subject.as_str()).collect();
            let messages: Vec<&str> = both.messages.iter().map(|m| m.subject.as_str()).collect();
            assert_eq!(
                (drafts, messages),
                (vec![here], vec!["There"]),
                "next to each other"
            );
            d.check().await;
            let more = d.go_on(&stored(&d, draft.id).await, "Here at last").await;
            d.upload(more.id).await;
            d.settle().await;
            assert_eq!(
                d.on_server(MailboxRole::Drafts),
                ["Here at last", "There"],
                "nothing was overwritten"
            );
        }
    });
}

#[test]
fn the_first_look_at_our_own_upload_is_not_a_change() {
    block_on(async {
        let mut d = Desk::new(Kind::Sets).await;
        let draft = d.draft("Plans").await;
        d.upload(draft.id).await;
        d.push().await;
        let copy = d.mails_in(MailboxRole::Drafts)[0].0;
        for revision in ["v1", "v1", "v2"] {
            let expected = (revision == "v2").then_some(false);
            assert_eq!(
                look(&d, copy, revision)
                    .await
                    .drafts
                    .get(&draft.id)
                    .copied(),
                expected,
                "{revision}"
            );
        }
    });
}

#[test]
fn drafts_survive_whatever_happens_to_their_mailbox() {
    for kind in [Kind::Folders, Kind::Google] {
        block_on(async {
            let mut d = Desk::new(kind).await;
            let draft = uploaded(&mut d, "Plans").await;
            d.attach(draft.id, "plan.txt", b"the plan").await;
            d.upload(draft.id).await;
            d.settle().await;
            let kept = stored(&d, draft.id).await;
            // New numbers for everything.
            for folder in d.server.choices(pr_types::MailboxKind::Folder) {
                d.server.renumber(folder);
            }
            assert_eq!(d.settle().await.drafts.len(), 0, "{kind:?}");
            assert_eq!(stored(&d, draft.id).await, kept);
            // From nothing.
            for scope in d.server.scopes() {
                d.store.reset_scope(d.account, &scope.id).await.unwrap();
            }
            assert_eq!(d.settle().await.drafts.len(), 0, "{kind:?}");
            assert_eq!(stored(&d, draft.id).await, kept);
            assert_eq!(d.subjects(MailboxRole::Drafts).await, ["Plans"]);
            assert_eq!(d.on_server(MailboxRole::Drafts), ["Plans"]);
        });
    }
}

#[test]
fn a_replaced_version_does_not_come_back_under_another_number() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let draft = uploaded(&mut d, "Plans").await;
        let newer = d.go_on(&draft, "Better plans").await;
        d.upload(newer.id).await;
        let op = d.next().await.unwrap();
        for folder in d.server.choices(pr_types::MailboxKind::Folder) {
            d.server.renumber(folder);
        }
        // The server stores the new version and does not find the old one.
        d.carry_out(op).await;
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Drafts), ["Better plans"]);
        assert_eq!(d.subjects(MailboxRole::Drafts).await, ["Better plans"]);
        d.check().await;
    });
}

#[test]
fn a_draft_thrown_away_leaves_no_older_version_on_the_server() {
    for kind in [Kind::Folders, Kind::Google, Kind::Sets] {
        block_on(async {
            let mut d = Desk::new(kind).await;
            let draft = uploaded(&mut d, "Plans").await;
            let newer = d.go_on(&draft, "Better plans").await;
            let thread = newer.thread_id.unwrap();
            // From the list, before the newer version was uploaded.
            d.act(thread, Action::Trash).await;
            let changes = d.settle().await;
            assert_eq!(changes.drafts.len(), 0, "nobody else has done that");
            assert_eq!(
                d.on_server(MailboxRole::Drafts),
                Vec::<String>::new(),
                "{kind:?}"
            );
            assert_eq!(d.subjects(MailboxRole::Trash).await, ["Better plans"]);
            d.check().await;

            let to = d.mailbox(MailboxRole::Drafts).await;
            d.act(thread, Action::Move { mailbox_id: to }).await;
            assert_eq!(waiting(&d).await, [draft.id], "taken out again");
            d.upload(draft.id).await;
            d.settle().await;
            assert_eq!(d.on_server(MailboxRole::Drafts), ["Better plans"]);
            assert_eq!(d.subjects(MailboxRole::Drafts).await, ["Better plans"]);
            d.check().await;
        });
    }
}

#[test]
fn drafts_survive_the_change_to_another_server() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let draft = uploaded(&mut d, "Plans").await;
        let kept = stored(&d, draft.id).await;
        let copy = d.mails_in(MailboxRole::Drafts)[0].0;
        d.server.delete(copy);
        d.store.reset_account(d.account).await.unwrap();
        let changes = d.sync().await;
        assert_eq!(
            changes.drafts.len(),
            0,
            "a server that never had it has not lost it"
        );
        assert_eq!(
            stored(&d, draft.id).await,
            Draft {
                on_server: false,
                ..kept
            }
        );
        assert_eq!(waiting(&d).await, [draft.id]);
        d.upload(draft.id).await;
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Drafts), ["Plans"]);
        assert_eq!(d.subjects(MailboxRole::Drafts).await, ["Plans"]);
    });
}

#[test]
fn a_withdrawn_draft_is_not_offered_to_another_server_either() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let plans = uploaded(&mut d, "Plans").await;
        let secret = d.draft("Secret").await;
        d.upload(secret.id).await;
        d.settle().await;
        d.store.withdraw_draft(secret.id).await.unwrap();
        d.settle().await;
        d.store.reset_account(d.account).await.unwrap();
        assert_eq!(waiting(&d).await, [plans.id]);
        d.settle().await;
        assert_eq!(waiting(&d).await, [plans.id]);
        assert_eq!(stored(&d, secret.id).await.subject, "Secret");
        d.check().await;
    });
}

#[test]
fn drafts_survive_the_end_of_their_mailbox() {
    for kind in [Kind::Folders, Kind::Sets] {
        block_on(async {
            let mut d = Desk::new(kind).await;
            let sent = uploaded(&mut d, "Uploaded").await;
            let queued = d.draft("Queued").await;
            d.upload(queued.id).await;
            let only_here = d.draft("Only here").await;
            let place = d.server.with_role(MailboxRole::Drafts).unwrap();
            let copy = d.mails_in(MailboxRole::Drafts)[0].0;
            d.server.delete(copy);
            d.server.places[place].gone = true;
            let gone = d.mailbox(MailboxRole::Drafts).await;
            assert_eq!(
                d.store
                    .reconcile_mailboxes(d.account, d.server.mailboxes())
                    .await
                    .unwrap()
                    .missing,
                [gone]
            );
            d.store.remove_mailbox(gone).await.unwrap();
            d.settle().await;
            for id in [sent.id, queued.id, only_here.id] {
                let x = stored(&d, id).await;
                let subject = x.subject.clone();
                let thread = d.thread(x.thread_id.unwrap()).await;
                assert_eq!(thread.drafts.len(), 1, "{kind:?}: {subject} can be seen");
                d.go_on(&x, &format!("{subject} again")).await;
            }
            d.check().await;
            for id in waiting(&d).await {
                d.upload(id).await;
            }
            d.settle().await;
            let again = d.subjects(MailboxRole::Drafts).await;
            assert_eq!(
                again,
                ["Only here again", "Queued again", "Uploaded again"],
                "{kind:?}: {:#?}",
                d.server.mails
            );
        });
    }
}

#[test]
fn a_draft_from_another_device_is_continued_here() {
    for kind in KINDS {
        block_on(async {
            let mut d = Desk::new(kind).await;
            d.deliver(
                "From the phone",
                MailboxRole::Drafts,
                Flags::DRAFT | Flags::SEEN,
            );
            d.deliver(
                "From the tablet",
                MailboxRole::Drafts,
                Flags::DRAFT | Flags::SEEN,
            );
            d.sync().await;
            let phone = d.message(MailboxRole::Drafts, "From the phone").await;
            assert_eq!(d.store.draft_of(phone).await.unwrap(), None);
            let mine = d.letter("From the phone").await;
            d.store.adopt_draft(mine.id, phone).await.unwrap();
            assert_eq!(
                d.store.draft_of(phone).await.unwrap(),
                None,
                "nothing has been saved yet"
            );
            assert_eq!(
                d.subjects(MailboxRole::Drafts).await,
                ["From the phone", "From the tablet"]
            );
            d.check().await;
            let draft = d
                .save(Draft {
                    subject: "Finished here".into(),
                    ..mine
                })
                .await;
            assert_eq!(
                d.subjects(MailboxRole::Drafts).await,
                ["Finished here", "From the tablet"]
            );
            assert!(!draft.on_server);
            assert_eq!(
                d.store.draft_of(phone).await.unwrap(),
                Some(draft.id),
                "a window that still has the old one"
            );
            let late = d.letter("Late").await.id;
            assert_eq!(
                d.store.adopt_draft(late, phone).await.unwrap_err().kind,
                ErrorKind::Conflict
            );
            d.store.adopt_draft(draft.id, phone).await.unwrap();
            d.upload(draft.id).await;
            d.settle().await;
            assert_eq!(
                d.on_server(MailboxRole::Drafts),
                ["Finished here", "From the tablet"]
            );
        });
    }
}

#[test]
fn a_draft_from_another_device_that_was_only_opened_stays() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        for subject in ["Left alone", "Not wanted"] {
            d.deliver(subject, MailboxRole::Drafts, Flags::DRAFT | Flags::SEEN);
        }
        d.sync().await;
        let (alone, unwanted) = (
            d.message(MailboxRole::Drafts, "Left alone").await,
            d.message(MailboxRole::Drafts, "Not wanted").await,
        );
        let (first, second) = (d.letter("Left alone").await, d.letter("Not wanted").await);
        d.store.adopt_draft(first.id, alone).await.unwrap();
        // Opened again in another window, after the first one was closed.
        d.store.adopt_draft(second.id, alone).await.unwrap();
        d.store.adopt_draft(second.id, unwanted).await.unwrap();
        let (done, _) = d.store.discard_draft(second.id).await.unwrap();
        assert_eq!(done.count, 1);
        d.kill().await;
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Drafts), ["Left alone"]);
        assert_eq!(d.on_server(MailboxRole::Trash), ["Not wanted"]);
        d.store.undo(done.undo.unwrap()).await.unwrap();
        d.settle().await;
        assert_eq!(
            d.on_server(MailboxRole::Drafts),
            ["Left alone", "Not wanted"]
        );

        // Only drafts can be continued, and only those that exist.
        d.deliver("A letter", MailboxRole::Inbox, Flags::empty());
        d.sync().await;
        let letter = d.message(MailboxRole::Inbox, "A letter").await;
        let mine = d.letter("Mine").await.id;
        assert_eq!(
            d.store.adopt_draft(mine, letter).await.unwrap_err().kind,
            ErrorKind::Invalid
        );
        let gone = pr_types::MessageId(4711);
        assert_eq!(
            d.store.adopt_draft(mine, gone).await.unwrap_err().kind,
            ErrorKind::NotFound
        );
    });
}

#[test]
fn a_draft_that_has_a_copy_can_take_over_another_one() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let draft = uploaded(&mut d, "Mine").await;
        change_elsewhere(&mut d, "Theirs");
        d.sync().await;
        // The user has seen both, and goes on with what has become of them.
        let theirs = d.message(MailboxRole::Drafts, "Theirs").await;
        d.store.adopt_draft(draft.id, theirs).await.unwrap();
        assert_eq!(d.subjects(MailboxRole::Drafts).await, ["Mine"]);
        assert_eq!(waiting(&d).await, [draft.id]);
        d.upload(draft.id).await;
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Drafts), ["Mine"]);
    });
}

#[test]
fn drafts_of_a_drop_box_stay_here() {
    block_on(async {
        let d = Desk::new(Kind::Folders).await;
        let (account_id, identity_id) = d.second_account(true).await;
        let draft = d
            .save(Draft {
                account_id,
                identity_id,
                ..d.letter("Plans").await
            })
            .await;
        let draft = d.go_on(&draft, "More plans").await;
        let file = d.attach(draft.id, "plan.txt", b"the plan").await;
        assert_eq!((waiting(&d).await, draft.on_server), (vec![], false));
        assert_eq!(d.subjects(MailboxRole::Drafts).await, ["More plans"]);
        assert_eq!(
            d.store.withdraw_draft(draft.id).await.unwrap().drafts.len(),
            0
        );
        assert!(
            d.store
                .next_operation(account_id)
                .await
                .unwrap()
                .operation
                .is_none()
        );
        d.act(draft.thread_id.unwrap(), Action::Trash).await;
        assert_eq!(d.list(MailboxRole::Drafts).await.len(), 0);
        let mailbox_id = d.mailbox_of(account_id, MailboxRole::Drafts).await;
        d.act(draft.thread_id.unwrap(), Action::Move { mailbox_id })
            .await;
        assert_eq!(d.subjects(MailboxRole::Drafts).await, ["More plans"]);
        let (done, _) = d.store.discard_draft(draft.id).await.unwrap();
        d.check().await;
        d.store.undo(done.undo.unwrap()).await.unwrap();
        assert_eq!(d.attached(draft.id, &file).await, b"the plan");
        d.check().await;
    });
}

#[test]
fn a_server_that_refuses_a_draft_does_not_stop_the_next_version() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let draft = d.draft("Too long").await;
        d.upload(draft.id).await;
        let op = d.next().await.unwrap();
        let answer = d
            .store
            .fail(op, &Error::new(ErrorKind::Quota, "too long"))
            .await
            .unwrap();
        assert_eq!(answer.refused.len(), 1);
        assert_eq!(
            d.subjects(MailboxRole::Drafts).await,
            ["Too long"],
            "here it stays"
        );
        let NextOperation {
            operation: None, ..
        } = d.store.next_operation(d.account).await.unwrap()
        else {
            panic!("it is not repeated by itself");
        };
        let draft = d.go_on(&draft, "Shorter").await;
        d.upload(draft.id).await;
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Drafts), ["Shorter"]);
    });
}

#[test]
fn a_program_that_is_killed_while_it_uploads_makes_no_second_copy() {
    for (kind, arrived) in KINDS.into_iter().flat_map(|k| [(k, true), (k, false)]) {
        block_on(async {
            let mut d = Desk::new(kind).await;
            let draft = d.draft("Plans").await;
            d.upload(draft.id).await;
            let op = d.next().await.unwrap();
            if arrived {
                d.server.apply(&op.remote(), false, || None).unwrap();
            }
            d.kill().await;
            drop(op);
            assert_eq!(stored(&d, draft.id).await.rev, draft.rev);
            d.settle().await;
            assert_eq!(
                d.on_server(MailboxRole::Drafts),
                ["Plans"],
                "{kind:?}, {arrived}"
            );
            assert_eq!(d.subjects(MailboxRole::Drafts).await, ["Plans"]);
        });
    }
}

#[test]
fn labels_and_stars_stay_with_a_draft() {
    for kind in [Kind::Google, Kind::Sets] {
        block_on(async {
            let mut d = Desk::new(kind).await;
            let draft = uploaded(&mut d, "One").await;
            d.act(draft.thread_id.unwrap(), Action::Star).await;
            d.push().await;
            let (copy, place) = (
                d.mails_in(MailboxRole::Drafts)[0].0,
                d.server.with_role(MailboxRole::Drafts),
            );
            let labels = d.server.choices(pr_types::MailboxKind::Label);
            let label = labels
                .into_iter()
                .find(|p| d.server.places[*p].role.is_none() && Some(*p) != place)
                .unwrap();
            let name = d.server.places[label].name.clone();
            d.server.relabel(copy, &[label], &[]);
            d.sync().await;
            let all = d.store.mailboxes().await.unwrap();
            let label = all.iter().find(|m| m.name == name).unwrap().id;
            let labelled = |rows: Vec<pr_types::api::ThreadRow>| {
                rows.iter()
                    .map(|r| (r.starred, r.label_ids.contains(&label)))
                    .collect::<Vec<_>>()
            };
            assert_eq!(labelled(d.list(MailboxRole::Drafts).await), [(true, true)]);
            let two = d.go_on(&draft, "Two").await;
            assert_eq!(labelled(d.list(MailboxRole::Drafts).await), [(true, true)]);
            d.upload(two.id).await;
            assert_eq!(labelled(d.list(MailboxRole::Drafts).await), [(true, true)]);
            d.settle().await;
            let places = |d: &Desk| d.mails_in(MailboxRole::Drafts)[0].1.labels.len();
            assert_eq!(places(&d), 2, "{kind:?}");
            let three = d.go_on(&two, "Three").await;
            d.upload(three.id).await;
            d.settle().await;
            assert_eq!(labelled(d.list(MailboxRole::Drafts).await), [(true, true)]);
            assert_eq!(
                (places(&d), d.on_server(MailboxRole::Drafts)),
                (2, vec!["Three".to_owned()])
            );
        });
    }
}

#[test]
fn a_draft_that_was_sent_from_elsewhere_is_not_deleted_with_the_draft_here() {
    for kind in KINDS {
        for anew in [false, true] {
            block_on(async {
                let what = format!("{kind:?}, {anew}");
                let mut d = Desk::new(kind).await;
                let draft = uploaded(&mut d, "Plans").await;
                d.store.withdraw_draft(draft.id).await.unwrap();
                let (copy, letter) = {
                    let all = d.mails_in(MailboxRole::Drafts);
                    (all[0].0, all[0].1.letter)
                };
                // Some programs move the draft, and others store what they have sent.
                if anew {
                    let place = d.server.with_role(MailboxRole::Sent).unwrap();
                    d.server.deliver(letter, place, Flags::SEEN);
                    d.server.delete(copy);
                } else {
                    d.move_on_server(copy, MailboxRole::Drafts, MailboxRole::Sent);
                }
                d.sync().await;
                d.settle().await;
                assert_eq!(d.on_server(MailboxRole::Sent), ["Plans"], "{what}");
                assert_eq!(d.on_server(MailboxRole::Drafts).len(), 0, "{what}");
            });
        }
    }
}
