//! How a message that was sent gets into Sent, by whatever way.

use super::{handed_out, lost, receipt, sent, states, take_back, told, waiting, without};
use crate::model::desk::{Desk, Kind, Letter, person};
use crate::testing::block_on;
use pr_types::api::{Action, Draft, OutboxState};
use pr_types::{ErrorKind, Flags, MailboxRole, OutboxId, SubmitReceipt, ThreadId};

const KINDS: [Kind; 5] = [
    Kind::Folders,
    Kind::Items,
    Kind::Immutable,
    Kind::Google,
    Kind::Sets,
];

/// Whether the message is seen in its conversation as one that is not in Sent yet. It is there once
/// in any case.
async fn is_pending(d: &Desk, thread: ThreadId) -> bool {
    let messages = d.thread(thread).await.messages;
    assert_eq!(messages.len(), 1, "seen once, and never missing");
    messages[0].outbox.is_some()
}

async fn is_over(d: &mut Desk, subject: &str) {
    d.settle().await;
    assert_eq!(d.on_server(MailboxRole::Sent), [subject], "once");
    assert_eq!(d.subjects(MailboxRole::Sent).await, [subject]);
    assert_eq!(d.subjects(MailboxRole::Drafts).await, Vec::<String>::new());
    assert_eq!(waiting(d).await, []);
    assert_eq!(d.store.unfiled().await.unwrap(), []);
}

fn message_id(d: &Desk) -> String {
    format!("{}@desk", d.written.len() - 1)
}

#[test]
fn the_copy_that_the_server_makes_takes_over_whenever_it_comes() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum When {
        BeforeTheAnswer,
        AfterTheAnswer,
        InsteadOfAnAnswer,
        AfterACrash,
        AfterACrashAndASync,
        AtTheUpload,
        ByWayOfTheDrafts,
    }
    use When::*;
    for kind in KINDS {
        for when in [
            BeforeTheAnswer,
            AfterTheAnswer,
            InsteadOfAnAnswer,
            AfterACrash,
            AfterACrashAndASync,
            AtTheUpload,
            ByWayOfTheDrafts,
        ] {
            block_on(async {
                let mut d = Desk::new(kind).await;
                let hidden = Draft {
                    bcc: vec![person(3)],
                    ..d.letter("Hello").await
                };
                let id = d.save(hidden).await.id;
                let res = d.send(id).await;
                let s = handed_out(&mut d).await;
                let message = message_id(&d);
                let there = SubmitReceipt {
                    saved_to_sent: true,
                    ..receipt()
                };
                match when {
                    BeforeTheAnswer => {
                        d.save_copy(&message, MailboxRole::Sent);
                        d.sync().await;
                        is_pending(&d, res.thread_id).await;
                        let answer = d.store.sent(&s, there).await.unwrap();
                        assert!(answer.finished);
                    }
                    AfterTheAnswer => {
                        d.store.sent(&s, there).await.unwrap();
                        assert!(is_pending(&d, res.thread_id).await);
                        assert_eq!(waiting(&d).await, [], "there is nothing to do for the user");
                        let left = d.store.unfiled().await.unwrap();
                        assert_eq!((left.len(), left[0].expected), (1, true));
                        d.save_copy(&message, MailboxRole::Sent);
                    }
                    InsteadOfAnAnswer => {
                        d.store.sending_uncertain(&s, &lost()).await.unwrap();
                        d.save_copy(&message, MailboxRole::Sent);
                        assert!(is_pending(&d, res.thread_id).await);
                        let changes = d.sync().await;
                        assert_eq!(told(&changes), [(res.outbox_id, OutboxState::Sent)]);
                    }
                    AfterACrash => {
                        d.kill().await;
                        assert_eq!(waiting(&d).await[0].state, OutboxState::Uncertain);
                        d.save_copy(&message, MailboxRole::Sent);
                        d.sync().await;
                    }
                    AfterACrashAndASync => {
                        d.save_copy(&message, MailboxRole::Sent);
                        d.sync().await;
                        d.kill().await;
                    }
                    AtTheUpload => {
                        sent(&d, &s).await;
                        d.save_copy(&message, MailboxRole::Sent);
                        d.store.file_in_sent(res.outbox_id).await.unwrap();
                        assert!(!is_pending(&d, res.thread_id).await);
                        d.sync().await;
                    }
                    ByWayOfTheDrafts => {
                        let copy = d.save_copy(&message, MailboxRole::Drafts);
                        d.sync().await;
                        assert_eq!(
                            states(&d).await,
                            [OutboxState::Sending],
                            "it proves nothing there"
                        );
                        let answer = d.store.sent(&s, there).await.unwrap();
                        assert!(answer.finished);
                        d.move_on_server(copy, MailboxRole::Drafts, MailboxRole::Sent);
                        d.sync().await;
                    }
                }
                assert!(d.hand_out().await.is_none());
                is_over(&mut d, "Hello").await;
                assert!(!is_pending(&d, res.thread_id).await, "{kind:?} {when:?}");
                // The user wants to know that later as well, and the server cannot tell.
                let m = &d.thread(res.thread_id).await.messages[0];
                assert_eq!(m.bcc, [person(3)], "{kind:?} {when:?}");
            });
        }
    }
}

/// The server knows no more of it than everybody on the way could see.
#[test]
fn an_encrypted_message_keeps_its_subject_when_the_server_describes_it() {
    for kind in KINDS {
        block_on(async {
            let mut d = Desk::new(kind).await;
            let id = d.draft("The spare key").await.id;
            let res = d.send(id).await;
            let outside = &mut d.server.letters.last_mut().unwrap().headers;
            outside.subject = "[...]".into();
            outside.content_type = Some("multipart/encrypted".into());
            outside.content_protocol = Some("application/pgp-encrypted".into());
            let s = handed_out(&mut d).await;
            sent(&d, &s).await;
            d.store.file_in_sent(res.outbox_id).await.unwrap();
            d.settle().await;
            assert_eq!(d.on_server(MailboxRole::Sent), ["[...]"], "{kind:?}");
            assert_eq!(
                d.subjects(MailboxRole::Sent).await,
                ["The spare key"],
                "{kind:?}"
            );
        });
    }
}

/// Whoever has sent something looks for it there, and the copy can take a while.
#[test]
fn what_was_sent_is_in_sent_before_its_copy_is() {
    for kind in KINDS {
        for refused in [0, 1] {
            block_on(async {
                let mut d = Desk::new(kind).await;
                let letter = Draft {
                    to: vec![person(1), person(2)],
                    ..d.letter("Hello").await
                };
                let id = d.save(letter).await.id;
                d.send(id).await;
                let nowhere = Vec::<String>::new();
                assert_eq!(
                    d.subjects(MailboxRole::Sent).await,
                    nowhere,
                    "it can still be taken back"
                );
                let s = handed_out(&mut d).await;
                assert_eq!(
                    d.subjects(MailboxRole::Sent).await,
                    nowhere,
                    "nobody has it"
                );
                let rejected = s.envelope.rcpt_to.iter().take(refused).map(String::as_str);
                let answer = without(&rejected.collect::<Vec<_>>());
                let changes = d.store.sent(&s, answer).await.unwrap().changes;
                let place = d.mailbox(MailboxRole::Sent).await;
                assert!(
                    changes.mailboxes[&d.account].contains(&place),
                    "whoever looks there is told"
                );
                let row = d.list(MailboxRole::Sent).await.remove(0);
                assert_eq!((row.subject.as_str(), row.message_count), ("Hello", 1));
                assert_eq!(row.people.len(), 2, "whom it went to");
                d.check().await;
                d.kill().await;
                assert_eq!(d.subjects(MailboxRole::Sent).await, ["Hello"]);

                // Throwing the conversation away does not reach it yet.
                d.act(row.id, Action::Trash).await;
                assert_eq!(d.subjects(MailboxRole::Sent).await, ["Hello"]);
                d.save_copy(&message_id(&d), MailboxRole::Sent);
                d.settle().await;
                assert_eq!(
                    d.subjects(MailboxRole::Sent).await,
                    ["Hello"],
                    "{kind:?}: once"
                );
                d.check().await;
            });
        }
    }
}

/// A server that files what it was given names nobody who got it in secret. The engine puts our
/// version there instead, and a sync can come at any time.
#[test]
fn our_version_can_take_the_place_of_the_one_that_the_server_has_filed() {
    for kind in KINDS {
        for syncs in 0..3 {
            block_on(async {
                let mut d = Desk::new(kind).await;
                let hidden = Draft {
                    bcc: vec![person(3)],
                    ..d.letter("Hello").await
                };
                let id = d.save(hidden).await.id;
                let res = d.send(id).await;
                let s = handed_out(&mut d).await;
                let message = message_id(&d);
                let theirs = d.save_copy(&message, MailboxRole::Sent);
                sent(&d, &s).await;
                if syncs > 0 {
                    d.sync().await;
                    assert!(!is_pending(&d, res.thread_id).await);
                }
                let is_ours = |l: &Letter| l.headers.message_id.as_ref() == Some(&message);
                let ours = d.server.letters.iter().position(is_ours).unwrap();
                let place = d.server.with_role(MailboxRole::Sent).unwrap();
                d.server.deliver(ours, place, Flags::SEEN);
                if syncs > 1 {
                    d.sync().await;
                    is_pending(&d, res.thread_id).await;
                }
                d.server.delete(theirs);
                is_over(&mut d, "Hello").await;
                let m = &d.thread(res.thread_id).await.messages[0];
                assert_eq!(m.bcc, [person(3)], "{kind:?} {syncs}");
                assert!(m.outbox.is_none(), "{kind:?} {syncs}");
            });
        }
    }
}

#[test]
fn a_message_that_no_server_has_kept_is_uploaded_once() {
    for kind in KINDS {
        block_on(async {
            let mut d = Desk::new(kind).await;
            let id = d.draft("Hello").await.id;
            let res = d.send(id).await;
            let early = d.store.file_in_sent(res.outbox_id).await.unwrap_err();
            assert_eq!(early.kind, ErrorKind::Conflict);
            let s = handed_out(&mut d).await;
            d.pass_time(5);
            sent(&d, &s).await;
            d.kill().await;
            let left = d.store.unfiled().await.unwrap();
            assert_eq!(
                (left.len(), left[0].outbox_id, left[0].sent_at),
                (1, res.outbox_id, d.store.now())
            );
            assert!(!left[0].expected);
            for _ in 0..2 {
                d.store.file_in_sent(res.outbox_id).await.unwrap();
            }
            assert_eq!(d.subjects(MailboxRole::Sent).await, ["Hello"]);
            assert_eq!(d.store.unfiled().await.unwrap(), []);
            // The answer to the upload is lost, but the server has it.
            let op = d.next().await.unwrap();
            d.carry_out_unheard(op).await;
            d.kill().await;
            is_over(&mut d, "Hello").await;
            assert!(!is_pending(&d, res.thread_id).await);
        });
    }
}

#[test]
fn an_account_without_a_server_for_it_keeps_sent_messages_here() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let (account_id, identity_id) = d.second_account(true).await;
        let letter = Draft {
            account_id,
            identity_id,
            ..d.letter("From a drop box").await
        };
        let id = d.save(letter).await.id;
        d.attach(id, "a.txt", b"attached").await;
        let res = d.send(id).await;
        let s = handed_out(&mut d).await;
        assert!(sent(&d, &s).await.finished);
        d.store.file_in_sent(res.outbox_id).await.unwrap();
        d.kill().await;
        assert_eq!(d.subjects(MailboxRole::Sent).await, ["From a drop box"]);
        assert!(!is_pending(&d, res.thread_id).await);
        assert_eq!(waiting(&d).await, []);
        assert_eq!(d.store.unfiled().await.unwrap(), []);
        let op = d.store.next_operation(account_id).await.unwrap().operation;
        assert!(op.is_none(), "there is nobody to tell");
        d.check().await;
    });
}

#[test]
fn without_sent_on_the_server_the_message_goes_where_the_user_finds_it() {
    for folders in [vec!["INBOX", "Archive"], vec!["INBOX"]] {
        block_on(async {
            let mut d = Desk::new(Kind::Folders).await;
            let mut all = d.server.mailboxes();
            all.retain(|m| folders.contains(&&*m.path[0]));
            assert_eq!(all.len(), folders.len());
            let caps = pr_types::ProviderCaps {
                create_mailboxes: false,
                ..d.server.style.caps()
            };
            let mut new = crate::model::desk::new_account("other@example.org", &d.server.style);
            new.caps = caps;
            let a = d.store.add_account(new).await.unwrap();
            d.store.reconcile_mailboxes(a.id, all).await.unwrap();
            let letter = Draft {
                account_id: a.id,
                identity_id: a.identities[0].id,
                ..d.letter("Hello").await
            };
            let id = d.save(letter).await.id;
            let res = d.send(id).await;
            let s = handed_out(&mut d).await;
            sent(&d, &s).await;
            d.store.file_in_sent(res.outbox_id).await.unwrap();
            assert!(!is_pending(&d, res.thread_id).await);
            let role = match folders.len() {
                2 => MailboxRole::Archive,
                _ => MailboxRole::Inbox,
            };
            let place = d.mailbox_of(a.id, role).await;
            assert_eq!(d.thread(res.thread_id).await.mailbox_ids, [place]);
            d.check().await;
        });
    }
}

#[test]
fn a_copy_in_sent_proves_nothing_about_one_of_several() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let m = super::with_a_hidden_one(&mut d).await;
        let message = m.headers.message_id.clone().unwrap();
        let id = d.store.enqueue(m).await.unwrap().0.outbox_id;
        let s = handed_out(&mut d).await;
        d.store.sending_uncertain(&s, &lost()).await.unwrap();
        let s = d.hand_out().await.unwrap();
        d.save_copy(&message, MailboxRole::Sent);
        d.sync().await;
        sent(&d, &s).await;
        assert_eq!(waiting(&d).await[0].state, OutboxState::Uncertain);
        assert_eq!(d.store.unfiled().await.unwrap(), [], "but it is there");
        d.kill().await;
        assert_eq!(waiting(&d).await[0].state, OutboxState::Uncertain);
        d.store.settle_sending(id).await.unwrap();
        is_over(&mut d, "Party").await;
    });
}

#[test]
fn a_message_deleted_in_sent_by_another_device_is_still_told_about() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let id = d.draft("Hello").await.id;
        let id: OutboxId = d.send(id).await.outbox_id;
        let s = handed_out(&mut d).await;
        d.store
            .sent(&s, super::without(&["p1@example.net"]))
            .await
            .unwrap();
        d.store.file_in_sent(id).await.unwrap();
        d.settle().await;
        let (key, _) = d.mails_in(MailboxRole::Sent)[0];
        d.server.delete(key);
        d.settle().await;
        assert_eq!(waiting(&d).await.len(), 1);
        assert_eq!(take_back(&d, id).await, Err(ErrorKind::Conflict));
        d.store.send_now(id, d.store.now()).await.unwrap();
        let s = d.hand_out().await.unwrap();
        assert_eq!(s.envelope.rcpt_to, ["p1@example.net"]);
        assert!(sent(&d, &s).await.finished);
        assert_eq!(waiting(&d).await, []);
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Sent), Vec::<String>::new());
    });
}
