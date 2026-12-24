//! From the draft to the server that takes the message, and back.

mod filing;
mod letters;
mod speed;

use crate::db::{Commit, Lane};
use crate::model::desk::{Desk, Kind, person};
use crate::testing::block_on;
use crate::{BodyText, Changes, NextSending, Outgoing, OutgoingCopy, Sending, Sent};
use pr_types::api::{Action, Draft, DraftKind, OutboxItem, OutboxState, View};
use pr_types::{
    DraftId, Envelope, Error, ErrorKind, Flags, MailboxRole, OutboxId, RejectedRecipient,
    SubmitReceipt, Timestamp,
};

fn receipt() -> SubmitReceipt {
    SubmitReceipt::default()
}

/// A server that does not want these.
fn without(rejected: &[&str]) -> SubmitReceipt {
    let no = |email: &&str| RejectedRecipient {
        email: email.to_string(),
        code: Some(550),
        message: "No such user".into(),
    };
    SubmitReceipt {
        rejected: rejected.iter().map(no).collect(),
        ..receipt()
    }
}

fn lost() -> Error {
    Error::new(ErrorKind::Uncertain, "The connection broke")
}

fn refused() -> Error {
    Error::new(
        ErrorKind::Permission,
        "The server does not take this message",
    )
}

async fn waiting(d: &Desk) -> Vec<OutboxItem> {
    d.store.outbox().await.unwrap()
}

async fn states(d: &Desk) -> Vec<OutboxState> {
    waiting(d).await.into_iter().map(|i| i.state).collect()
}

async fn sent(d: &Desk, s: &Sending) -> Sent {
    d.store.sent(s, receipt()).await.unwrap()
}

/// What the interface hears about the outbox.
fn told(c: &Changes) -> Vec<(OutboxId, OutboxState)> {
    c.outbox.iter().map(|i| (i.id, i.state)).collect()
}

/// After the undo period.
async fn handed_out(d: &mut Desk) -> Sending {
    d.pass_time(10);
    d.hand_out().await.expect("there is something to be sent")
}

/// What happens next, seen from `at`.
async fn next(d: &Desk, at: Timestamp) -> NextSending {
    d.store.next_sending(at, Vec::new()).await.unwrap()
}

async fn take_back(d: &Desk, id: OutboxId) -> Result<Draft, ErrorKind> {
    let result = d.store.cancel_sending(id).await;
    result.map(|(draft, _)| draft).map_err(|e| e.kind)
}

/// Ids of the messages shown in the outbox, or among those with a time.
async fn shown(d: &Desk, scheduled: bool) -> Vec<Option<OutboxId>> {
    let account_id = None;
    let view = match scheduled {
        true => View::Scheduled { account_id },
        false => View::Outbox { account_id },
    };
    let page = d.store.list(view, 0, 10).await.unwrap();
    page.items.into_iter().map(|t| t.outbox_id).collect()
}

/// To two people, and to one that the others must not know about. As if it was encrypted: everybody
/// who is hidden gets a copy of their own.
async fn with_a_hidden_one(d: &mut Desk) -> Outgoing {
    let letter = Draft {
        to: vec![person(1)],
        cc: vec![person(2)],
        bcc: vec![person(3)],
        ..d.letter("Party").await
    };
    let id = d.save(letter).await.id;
    let mut m = d.outgoing(id).await;
    let hidden = m.copies[0].envelope.rcpt_to.split_off(2);
    m.copies.push(OutgoingCopy {
        envelope: Envelope {
            rcpt_to: hidden,
            ..m.copies[0].envelope.clone()
        },
        file: d.file(b"for the hidden one").await,
    });
    m.sent_copy = Some(d.file(b"with the line Bcc").await);
    m
}

#[test]
fn a_message_is_on_disk_and_seen_in_its_place_as_soon_as_the_user_has_sent_it() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let draft = d.draft("Hello").await;
        d.attach(draft.id, "a.txt", b"attached").await;
        let res = d.send(draft.id).await;
        assert_eq!(res.undo_until, d.store.now() + 10);
        for _ in 0..2 {
            let item = &waiting(&d).await[0];
            assert_eq!(
                (item.id, item.state, item.send_at, item.attempts),
                (res.outbox_id, OutboxState::Scheduled, res.undo_until, 0)
            );
            assert_eq!((&item.to[0], &*item.subject), (&person(1), "Hello"));
            let thread = d.thread(res.thread_id).await;
            assert_eq!(Some(thread.id), draft.thread_id, "where the draft was");
            assert_eq!((thread.messages.len(), thread.drafts.len()), (1, 0));
            assert_eq!(thread.messages[0].outbox.as_ref(), Some(item));
            assert!(!thread.messages[0].unread);
            assert_eq!(shown(&d, false).await, [Some(res.outbox_id)]);
            assert_eq!(shown(&d, true).await, []);
            assert_eq!(d.subjects(MailboxRole::Drafts).await, Vec::<String>::new());
            assert_eq!(d.subjects(MailboxRole::Sent).await, Vec::<String>::new());
            d.check().await;
            d.kill().await;
        }
    });
}

#[test]
fn a_message_that_waits_shows_when_it_was_sent_and_not_when_it_is_tried_next() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let draft = d.draft("Hello").await;
        d.send(draft.id).await;
        let s = handed_out(&mut d).await;
        // As soon as it could not be taken back any more.
        let sent = d.store.now();
        d.store
            .sending_failed(&s, &lost(), Some(sent + 3600))
            .await
            .unwrap();
        let view = View::Outbox { account_id: None };
        let row = d.store.list(view, 0, 10).await.unwrap().items.remove(0);
        assert_eq!((row.date, row.scheduled_at), (sent, None));
    });
}

#[test]
fn a_draft_is_sent_once_and_only_as_the_user_has_seen_it() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let conflict = async |d: &Desk, m: Outgoing| {
            let before = waiting(d).await;
            let e = d.store.enqueue(m).await.unwrap_err();
            assert_eq!(
                (e.kind, waiting(d).await),
                (ErrorKind::Conflict, before),
                "{e}"
            );
        };
        let draft = d.draft("One").await;
        let old = d.outgoing(draft.id).await;
        let two = d.go_on(&draft, "Two").await;
        conflict(&d, old).await;
        // Attachments have no version.
        let without_file = d.outgoing(draft.id).await;
        d.attach(draft.id, "a.txt", b"attached").await;
        conflict(&d, without_file).await;
        assert_eq!(d.store.draft(draft.id).await.unwrap().subject, "Two");
        d.check().await;

        // Two clicks.
        let (first, second) = (d.outgoing(draft.id).await, d.outgoing(draft.id).await);
        d.store.enqueue(first).await.unwrap();
        conflict(&d, second).await;
        let third = Outgoing {
            draft: Some((draft.id, two.rev)),
            ..with_a_hidden_one(&mut d).await
        };
        let s = handed_out(&mut d).await;
        sent(&d, &s).await;
        conflict(&d, third).await;
        // Nor can it be written any more.
        let e = d.store.save_draft(two, false).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Conflict);
        d.check().await;
    });
}

#[test]
fn a_message_that_cannot_be_sent_is_refused_as_a_whole() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let id = d.draft("One").await.id;
        let mut nobody = d.outgoing(id).await;
        nobody.copies[0].envelope.rcpt_to.clear();
        let mut nothing = d.outgoing(id).await;
        nothing.copies.clear();
        let mut nameless = d.outgoing(id).await;
        nameless.headers.message_id = None;
        let mut elsewhere = d.outgoing(id).await;
        elsewhere.account_id = pr_types::AccountId(99);
        let mut other_account = d.outgoing(id).await;
        other_account.account_id = d.second_account(false).await.0;
        for m in [nobody, nothing, nameless, elsewhere, other_account] {
            assert!(d.store.enqueue(m).await.is_err());
        }
        assert_eq!(waiting(&d).await, []);
        assert_eq!(d.subjects(MailboxRole::Drafts).await, ["One"]);
        d.check().await;
    });
}

#[test]
fn everybody_who_is_hidden_has_a_copy_with_a_fate_of_its_own() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let m = with_a_hidden_one(&mut d).await;
        let id = d.store.enqueue(m).await.unwrap().0.outbox_id;
        d.pass_time(10);
        let open = d.hand_out().await.unwrap();
        assert_eq!(
            open.envelope.rcpt_to,
            [person(1).email, person(2).email],
            "nobody learns of the third"
        );
        assert_eq!(
            (told(&open.changes), open.attempts),
            (vec![(id, OutboxState::Sending)], 0)
        );
        let answer = sent(&d, &open).await;
        assert_eq!(
            (answer.item.state, answer.finished),
            (OutboxState::Sending, false),
            "one is left"
        );

        let hidden = d.hand_out().await.unwrap();
        assert_eq!(hidden.envelope.rcpt_to, [person(3).email]);
        assert_eq!(
            hidden.message.read_all(100).await.unwrap(),
            b"for the hidden one"
        );
        let answer = d
            .store
            .sending_failed(&hidden, &refused(), None)
            .await
            .unwrap();
        assert_eq!(answer.item.state, OutboxState::Failed);
        assert_eq!(
            answer.item.error.unwrap().message,
            refused().message,
            "the user reads why"
        );
        assert_eq!(take_back(&d, id).await, Err(ErrorKind::Conflict));
        assert!(d.hand_out().await.is_none());

        let now = d.store.now();
        let again = d.store.send_now(id, now).await.unwrap().item;
        assert_eq!((again.state, again.error), (OutboxState::Waiting, None));
        let hidden = d.hand_out().await.unwrap();
        assert_eq!(
            (hidden.envelope.rcpt_to.clone(), hidden.attempts),
            (vec![person(3).email], 1)
        );
        assert!(sent(&d, &hidden).await.finished);
        assert!(d.hand_out().await.is_none(), "nobody gets it twice");
        d.check().await;
    });
}

#[test]
fn after_a_crash_nothing_is_sent_again_that_may_have_been_sent() {
    block_on(async {
        for told in [false, true] {
            let mut d = Desk::new(Kind::Folders).await;
            let id = d.draft("One").await.id;
            let id = d.send(id).await.outbox_id;
            d.kill().await;
            let s = handed_out(&mut d).await;
            if told {
                d.store
                    .sending_uncertain(&s, &lost())
                    .await
                    .map(|a| assert_eq!(a.item.state, OutboxState::Uncertain))
                    .unwrap();
            }
            for _ in 0..2 {
                d.kill().await;
                d.store.end_undo_periods(d.store.now()).await.unwrap();
                let item = waiting(&d).await.remove(0);
                assert_eq!((item.state, item.attempts), (OutboxState::Uncertain, 1));
                assert_eq!(item.error.unwrap().kind, ErrorKind::Uncertain);
                let later = d.store.now() + 1_000_000;
                assert!(matches!(next(&d, later).await, NextSending::Nothing));
            }
            assert_eq!(take_back(&d, id).await, Err(ErrorKind::Conflict));
            d.check().await;

            // Unless the user wants that.
            d.store.send_now(id, d.store.now()).await.unwrap();
            assert_eq!(
                take_back(&d, id).await,
                Err(ErrorKind::Conflict),
                "the first attempt may have worked"
            );
            let s = d.hand_out().await.unwrap();
            assert_eq!(s.attempts, 1);
            assert!(sent(&d, &s).await.finished);
            assert_eq!(waiting(&d).await, []);
            d.check().await;
        }
    });
}

#[test]
fn a_message_is_either_taken_back_or_handed_out() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let one = d.draft("One").await.id;
        let (res, changes) = {
            let m = d.outgoing(one).await;
            d.store.enqueue(m).await.unwrap()
        };
        let id = res.outbox_id;
        assert_eq!(told(&changes), [(id, OutboxState::Scheduled)]);
        let (draft, changes) = d.store.cancel_sending(id).await.unwrap();
        assert_eq!(draft.id, one);
        assert_eq!(told(&changes), [(id, OutboxState::Cancelled)]);
        assert_eq!(
            take_back(&d, id).await,
            Err(ErrorKind::Conflict),
            "a second click"
        );
        assert_eq!(take_back(&d, OutboxId(99)).await, Err(ErrorKind::NotFound));
        d.pass_time(10);
        assert!(d.hand_out().await.is_none());

        let id = d.send(one).await.outbox_id;
        let s = handed_out(&mut d).await;
        assert_eq!(take_back(&d, id).await, Err(ErrorKind::Conflict));
        assert!(d.store.draft(one).await.is_err(), "there is no draft again");
        // Nobody has got it, for certain.
        let retry = d.store.now() + 60;
        let answer = d.store.sending_failed(&s, &lost(), Some(retry)).await;
        let item = answer.unwrap().item;
        assert_eq!((item.state, item.send_at), (OutboxState::Waiting, retry));
        assert!(matches!(next(&d, retry - 1).await, NextSending::At(t) if t == retry));
        assert_eq!(take_back(&d, id).await.unwrap().id, one);
        assert!(matches!(next(&d, retry).await, NextSending::Nothing));

        let id = d.send(one).await.outbox_id;
        let s = handed_out(&mut d).await;
        d.store.sending_uncertain(&s, &lost()).await.unwrap();
        assert_eq!(take_back(&d, id).await, Err(ErrorKind::Conflict));
        sent(&d, &s).await;
        assert_eq!(take_back(&d, id).await, Err(ErrorKind::Conflict));
        d.check().await;
    });
}

#[test]
fn taking_a_message_back_restores_what_sending_has_changed() {
    block_on(async {
        for kind in [Kind::Folders, Kind::Google, Kind::Immutable] {
            let mut d = Desk::new(kind).await;
            d.deliver("Question", MailboxRole::Inbox, Flags::SEEN);
            d.sync().await;
            let question = d.message(MailboxRole::Inbox, "Question").await;
            let thread = d.list(MailboxRole::Inbox).await[0].id;
            let answer = d
                .save(Draft {
                    related: Some(question),
                    kind: DraftKind::Reply,
                    ..d.letter("Re: Question").await
                })
                .await;
            let file = d.attach(answer.id, "a.txt", b"attached").await;
            d.upload(answer.id).await;
            d.settle().await;
            let before = d.store.draft(answer.id).await.unwrap();

            let mut m = d.outgoing(answer.id).await;
            m.archive = true;
            let res = d.store.enqueue(m).await.unwrap().0;
            assert_eq!(res.thread_id, thread);
            assert_eq!(d.subjects(MailboxRole::Inbox).await, Vec::<String>::new());
            // The server may have heard of it, or not.
            if kind != Kind::Google {
                d.settle().await;
                assert_eq!(d.on_server(MailboxRole::Inbox), Vec::<String>::new());
                assert_eq!(d.on_server(MailboxRole::Drafts), Vec::<String>::new());
            }
            d.kill().await;

            let back = take_back(&d, res.outbox_id).await.unwrap();
            assert_eq!(
                (&back.html, back.rev, back.thread_id, &back.attachments),
                (
                    &before.html,
                    before.rev,
                    before.thread_id,
                    &before.attachments
                )
            );
            assert_eq!(d.attached(back.id, &file).await, b"attached");
            assert_eq!(d.list(MailboxRole::Inbox).await[0].draft_id, Some(back.id));
            let messages = d.thread(thread).await.messages;
            assert_eq!(messages.len(), 1, "what was sent is not there any more");
            assert!(!messages[0].answered);
            assert_eq!(waiting(&d).await, []);
            d.upload(back.id).await;
            d.settle().await;
            assert_eq!(d.on_server(MailboxRole::Inbox), ["Question"]);
            assert_eq!(d.on_server(MailboxRole::Drafts), ["Re: Question"]);
        }
    });
}

#[test]
fn an_archived_conversation_that_the_user_has_moved_since_stays_there() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        d.deliver("Question", MailboxRole::Inbox, Flags::SEEN);
        d.sync().await;
        let related = Some(d.message(MailboxRole::Inbox, "Question").await);
        let answer = Draft {
            related,
            kind: DraftKind::Reply,
            ..d.letter("Re: Question").await
        };
        let id = d.save(answer).await.id;
        let mut m = d.outgoing(id).await;
        m.archive = true;
        let res = d.store.enqueue(m).await.unwrap().0;
        d.act(res.thread_id, Action::Trash).await;
        take_back(&d, res.outbox_id).await.unwrap();
        assert_eq!(d.subjects(MailboxRole::Inbox).await, Vec::<String>::new());
        d.message(MailboxRole::Trash, "Question").await;
        d.settle().await;
    });
}

#[test]
fn only_those_who_were_rejected_are_tried_again() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let letter = Draft {
            to: vec![person(1), person(2), person(3)],
            ..d.letter("Party").await
        };
        let id = d.save(letter).await.id;
        let id = d.send(id).await.outbox_id;
        let s = handed_out(&mut d).await;
        // The server writes the address as it likes, and speaks of one that it was not asked about.
        let answer = without(&["<P2@Example.net>", "somebody@else.example"]);
        let answer = d.store.sent(&s, answer).await.unwrap();
        assert!(answer.finished);
        assert_eq!(answer.item.state, OutboxState::Sent);
        assert_eq!(answer.item.rejected.len(), 2);
        assert!(d.hand_out().await.is_none(), "not without being asked");
        d.store.file_in_sent(id).await.unwrap();
        d.settle().await;
        d.kill().await;
        assert_eq!(waiting(&d).await.len(), 1, "the user has to hear of it");
        assert_eq!(shown(&d, false).await, [Some(id)]);

        d.store.send_now(id, d.store.now()).await.unwrap();
        let s = d.hand_out().await.unwrap();
        assert_eq!(s.envelope.rcpt_to, [person(2).email]);
        // The copy in Sent is there because of the others.
        d.store.sending_uncertain(&s, &lost()).await.unwrap();
        d.kill().await;
        assert_eq!(states(&d).await, [OutboxState::Uncertain]);
        d.store.send_now(id, d.store.now()).await.unwrap();
        // One that nobody takes is a failure like others, but too late to be taken back.
        let s = d.hand_out().await.unwrap();
        d.store.sending_failed(&s, &refused(), None).await.unwrap();
        assert_eq!(states(&d).await, [OutboxState::Failed]);
        assert_eq!(take_back(&d, id).await, Err(ErrorKind::Conflict));
        d.store.send_now(id, d.store.now()).await.unwrap();
        let s = d.hand_out().await.unwrap();
        assert_eq!(s.envelope.rcpt_to, [person(2).email]);
        d.store.sending_uncertain(&s, &lost()).await.unwrap();
        d.store.send_now(id, d.store.now()).await.unwrap();
        // The answer to the last attempt comes when the user has already asked for another.
        sent(&d, &s).await;
        assert_eq!(waiting(&d).await, []);
        assert!(d.hand_out().await.is_none());
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Sent), ["Party"], "a single copy");

        let known = d.store.suggest_people("p", 10).await.unwrap();
        assert_eq!(known.len(), 3, "{known:?}");
        assert!(known.iter().all(|p| p.name.starts_with("Person")));
    });
}

#[test]
fn what_the_user_has_dealt_with_goes_and_nothing_else_does() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let settle = async |d: &Desk, id| {
            for _ in 0..2 {
                if let Err(e) = d.store.settle_sending(id).await {
                    assert_eq!(e.kind, ErrorKind::Conflict, "it is gone already");
                }
            }
        };
        let one = d.draft("One").await.id;
        let id = d.send(one).await.outbox_id;
        settle(&d, id).await;
        assert_eq!(states(&d).await, [OutboxState::Scheduled]);
        let s = handed_out(&mut d).await;
        settle(&d, id).await;
        assert_eq!(states(&d).await, [OutboxState::Sending]);
        d.store.sending_failed(&s, &refused(), None).await.unwrap();
        settle(&d, id).await;
        assert_eq!(
            states(&d).await,
            [OutboxState::Failed],
            "nobody has got it: this one is taken back, or tried again"
        );

        // It has arrived, says the user.
        d.store.send_now(id, d.store.now()).await.unwrap();
        let s = d.hand_out().await.unwrap();
        d.store.sending_uncertain(&s, &lost()).await.unwrap();
        settle(&d, id).await;
        assert_eq!(waiting(&d).await, []);
        assert_eq!(d.store.unfiled().await.unwrap().len(), 1);
        d.store.file_in_sent(id).await.unwrap();
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Sent), ["One"]);

        // Never mind the one who was rejected.
        let two = d.draft("Two").await.id;
        let id = d.send(two).await.outbox_id;
        let s = handed_out(&mut d).await;
        d.store
            .sent(&s, without(&["p1@example.net"]))
            .await
            .unwrap();
        settle(&d, id).await;
        assert_eq!(waiting(&d).await, []);
        d.store.file_in_sent(id).await.unwrap();

        // Two have it, the third will not get it.
        let m = with_a_hidden_one(&mut d).await;
        let id = d.store.enqueue(m).await.unwrap().0.outbox_id;
        let s = handed_out(&mut d).await;
        sent(&d, &s).await;
        let s = d.hand_out().await.unwrap();
        d.store.sending_failed(&s, &refused(), None).await.unwrap();
        settle(&d, id).await;
        assert_eq!(waiting(&d).await, []);
        d.store.file_in_sent(id).await.unwrap();
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Sent), ["One", "Party", "Two"]);
    });
}

#[test]
fn an_answer_that_comes_late_is_heard_if_somebody_has_the_message() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let one = d.draft("One").await.id;
        let id = d.send(one).await.outbox_id;
        let first = handed_out(&mut d).await;
        d.store.sending_uncertain(&first, &lost()).await.unwrap();
        d.store.send_now(id, d.store.now()).await.unwrap();
        // This says nothing about what is to come.
        d.store
            .sending_failed(&first, &refused(), None)
            .await
            .unwrap();
        assert_eq!(states(&d).await, [OutboxState::Waiting]);
        let second = d.hand_out().await.unwrap();
        sent(&d, &first).await;
        assert_eq!(states(&d).await, [OutboxState::Sending]);
        d.store.sending_uncertain(&second, &lost()).await.unwrap();
        d.store.send_now(id, d.store.now()).await.unwrap();

        assert!(sent(&d, &first).await.finished);
        assert!(d.hand_out().await.is_none(), "it has arrived already");
        // Whatever is said now, it has been sent.
        d.store.file_in_sent(id).await.unwrap();
        let e = d.store.sent(&second, receipt()).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Conflict);
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Sent), ["One"]);
    });
}

#[test]
fn whoever_quits_ends_the_undo_period_but_not_a_time_that_was_chosen() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let (one, two) = (d.draft("One").await.id, d.draft("Two").await.id);
        let first = d.send(one).await.outbox_id;
        let mut m = d.outgoing(two).await;
        let noon = d.store.now() + 40_000;
        (m.scheduled, m.send_at) = (true, noon);
        let second = d.store.enqueue(m).await.unwrap().0.outbox_id;
        assert_eq!(shown(&d, true).await, [Some(second)]);
        assert_eq!(shown(&d, false).await, [Some(first)]);

        let now = d.store.now();
        assert!(matches!(next(&d, now).await, NextSending::At(t) if t == now + 10));
        d.store.end_undo_periods(now).await.unwrap();
        assert_eq!(d.hand_out().await.unwrap().outbox_id, first);
        assert!(matches!(next(&d, now).await, NextSending::At(t) if t == noon));

        // The computer slept through it.
        d.kill().await;
        d.pass_time(200_000);
        let s = d.hand_out().await.unwrap();
        assert_eq!(s.outbox_id, second);
        d.store.sending_failed(&s, &refused(), None).await.unwrap();
        assert_eq!(shown(&d, true).await, []);
        assert_eq!(shown(&d, false).await.len(), 2, "both need the user now");
        d.check().await;
    });
}

#[test]
fn a_time_that_was_chosen_can_be_changed_to_now() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let one = d.draft("One").await.id;
        let mut m = d.outgoing(one).await;
        (m.scheduled, m.send_at) = (true, d.store.now() + 40_000);
        let id = d.store.enqueue(m).await.unwrap().0.outbox_id;
        d.store.send_now(id, d.store.now()).await.unwrap();
        assert_eq!(shown(&d, true).await, []);
        let s = d.hand_out().await.unwrap();
        // Nothing can be hurried that is on its way.
        d.store.send_now(id, d.store.now()).await.unwrap();
        assert!(d.hand_out().await.is_none());
        sent(&d, &s).await;
        // It is sent now, and not at the time that was planned.
        let thread = d.thread(s.changes.outbox[0].thread_id).await;
        assert_eq!(thread.messages[0].date, d.store.now());
        d.check().await;
    });
}

#[test]
fn nobody_waits_for_a_clock_that_was_set_back() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let (one, two) = (d.draft("One").await.id, d.draft("Two").await.id);
        let id = d.send(one).await.outbox_id;
        let mut m = d.outgoing(two).await;
        let noon = d.store.now() + 40_000;
        (m.scheduled, m.send_at) = (true, noon);
        d.store.enqueue(m).await.unwrap();

        let year_ago = d.store.now() - 365 * 86_400;
        assert!(matches!(next(&d, year_ago).await, NextSending::At(t) if t == year_ago + 10));
        assert!(matches!(next(&d, year_ago + 9).await, NextSending::At(t) if t == year_ago + 10));
        assert_eq!(waiting(&d).await[0].send_at, year_ago + 10);
        let NextSending::Now(s) = next(&d, year_ago + 10).await else {
            panic!("the period is over");
        };
        assert_eq!(s.outbox_id, id);
        assert!(
            matches!(next(&d, year_ago + 10).await, NextSending::At(t) if t == noon),
            "noon is noon"
        );
        d.check().await;
    });
}

#[test]
fn accounts_that_cannot_send_hold_up_nobody_else() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let (account_id, identity_id) = d.second_account(false).await;
        let other = Draft {
            account_id,
            identity_id,
            ..d.letter("Other").await
        };
        let (one, other) = (d.draft("One").await.id, d.save(other).await.id);
        let first = d.send(one).await.outbox_id;
        let second = d.send(other).await.outbox_id;
        d.pass_time(10);
        let now = d.store.now();
        let next = d.store.next_sending(now, vec![d.account]).await.unwrap();
        assert!(matches!(&next, NextSending::Now(s) if s.outbox_id == second));

        let switch = async |d: &Desk, enabled| {
            let new = crate::AccountSettings {
                enabled: Some(enabled),
                ..Default::default()
            };
            d.store.update_account(d.account, new).await.unwrap();
        };
        switch(&d, false).await;
        assert!(d.hand_out().await.is_none());
        assert_eq!(waiting(&d).await.len(), 2, "it is not forgotten");
        assert_eq!(
            shown(&d, false).await,
            [Some(second)],
            "in what covers all accounts"
        );
        switch(&d, true).await;
        assert_eq!(shown(&d, false).await, [Some(first), Some(second)]);
        assert_eq!(d.hand_out().await.unwrap().outbox_id, first);
        d.check().await;
    });
}

#[test]
fn a_message_with_a_missing_file_does_not_stop_the_others() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let (one, two) = (d.draft("One").await.id, d.draft("Two").await.id);
        let first = d.send(one).await.outbox_id;
        d.pass_time(1);
        let second = d.send(two).await.outbox_id;
        d.store
            .write(Lane::Normal, Commit::Grouped, |w| {
                w.detach(crate::content::Owner::Copy, 1, None)
            })
            .await
            .unwrap();
        d.pass_time(10);
        assert_eq!(d.hand_out().await.unwrap().outbox_id, second);
        let broken = waiting(&d).await.into_iter().find(|i| i.id == first);
        assert_eq!(broken.unwrap().state, OutboxState::Failed);
        assert_eq!(take_back(&d, first).await.unwrap().subject, "One");
        d.check().await;
    });
}

#[test]
fn what_the_app_writes_by_itself_leaves_nothing_behind() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let one = d.draft("Read: Question").await.id;
        let mut m = d.outgoing(one).await;
        d.store.discard_draft(one).await.unwrap();
        (m.draft, m.thread_id, m.keep) = (None, None, false);
        m.send_at = d.store.now();
        m.copies[0].envelope.mail_from.clear();
        d.store.enqueue(m).await.unwrap();
        let s = d.hand_out().await.unwrap();
        assert_eq!(s.envelope.mail_from, "");
        assert!(sent(&d, &s).await.finished);
        assert_eq!(waiting(&d).await, []);
        assert_eq!(d.store.unfiled().await.unwrap(), []);
        let thread = s.changes.outbox[0].thread_id;
        assert!(d.store.thread(thread).await.is_err());
        assert!(
            d.store.suggest_people("p1", 5).await.unwrap().is_empty(),
            "the user has not written to them"
        );
        d.settle().await;
        assert_eq!(d.on_server(MailboxRole::Sent), Vec::<String>::new());
    });
}

#[test]
fn something_that_never_was_a_draft_becomes_one_if_it_is_taken_back() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let one = d.draft("Accepted: Party").await.id;
        let m = d.outgoing(one).await;
        d.store.discard_draft(one).await.unwrap();
        let letter = Outgoing {
            draft: None,
            body: BodyText {
                text: Some("I'll be there <maybe>".into()),
                ..BodyText::default()
            },
            ..m
        };
        let res = d.store.enqueue(letter).await.unwrap().0;
        let draft = take_back(&d, res.outbox_id).await.unwrap();
        assert_ne!(draft.id, one);
        assert_eq!(draft.id, d.store.draft(draft.id).await.unwrap().id);
        assert_eq!(
            (&*draft.subject, &draft.to[0]),
            ("Accepted: Party", &person(1))
        );
        assert_eq!(draft.html, "<div>I'll be there &lt;maybe&gt;</div>");
        assert_eq!(
            (draft.account_id, draft.identity_id),
            (d.account, d.identity)
        );
        assert_eq!(draft.thread_id, Some(res.thread_id));
        assert_eq!(d.subjects(MailboxRole::Drafts).await, ["Accepted: Party"]);
        d.check().await;
    });
}

#[test]
fn an_answer_marks_the_message_once_somebody_has_it() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        d.deliver("Question", MailboxRole::Inbox, Flags::SEEN);
        d.sync().await;
        let question = d.message(MailboxRole::Inbox, "Question").await;
        let answer = Draft {
            related: Some(question),
            kind: DraftKind::Reply,
            to: vec![person(1), person(2)],
            ..d.letter("Re: Question").await
        };
        let id = d.save(answer).await.id;
        let res = d.send(id).await;
        let s = handed_out(&mut d).await;
        let answered = async |d: &Desk| d.thread(res.thread_id).await.messages[0].answered;
        assert!(!answered(&d).await);
        let answer = d
            .store
            .sent(&s, without(&["p2@example.net"]))
            .await
            .unwrap();
        assert!(answered(&d).await);
        assert!(!answer.changes.is_empty(), "the interface hears of it");
        d.push().await;
        let (_, mail) = d.mails_in(MailboxRole::Inbox)[0];
        assert!(mail.flags.contains(Flags::ANSWERED));
        assert!(d.store.draft(DraftId(id.0)).await.is_err());
        d.check().await;
    });
}

#[test]
fn two_messages_of_one_conversation_are_told_apart_while_they_wait() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        d.deliver("Question", MailboxRole::Inbox, Flags::SEEN);
        d.sync().await;
        let related = Some(d.message(MailboxRole::Inbox, "Question").await);
        for text in ["First thought", "Second thought"] {
            let answer = Draft {
                related,
                kind: DraftKind::Reply,
                ..d.letter(&format!("Re: {text}")).await
            };
            let id = d.save(answer).await.id;
            d.send(id).await;
        }
        let page = d
            .store
            .list(View::Outbox { account_id: None }, 0, 10)
            .await
            .unwrap();
        assert!(page.items[0].id == page.items[1].id, "one conversation");
        let mut said: Vec<_> = page.items.into_iter().map(|r| r.snippet).collect();
        said.sort();
        assert_eq!(
            said,
            ["About Re: First thought", "About Re: Second thought"]
        );
    });
}

#[test]
fn a_removed_account_takes_its_outbox_along() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        d.deliver("Question", MailboxRole::Inbox, Flags::SEEN);
        d.sync().await;
        let related = Some(d.message(MailboxRole::Inbox, "Question").await);
        for n in 0..5 {
            let letter = d.letter(&format!("Letter {n}")).await;
            let id = d.save(Draft { related, ..letter }).await.id;
            d.attach(id, "a.txt", b"attached").await;
            d.send(id).await;
        }
        let s = handed_out(&mut d).await;
        // Removing takes a moment, and may be interrupted.
        let hide = |w: &mut crate::work::Work| {
            w.conn.execute("UPDATE account SET removed = 1", [])?;
            w.boxes_changed();
            Ok(())
        };
        d.store
            .write(Lane::Normal, Commit::Durable, hide)
            .await
            .unwrap();
        assert_eq!(waiting(&d).await, []);
        assert!(d.hand_out().await.is_none());
        // The sender does not know yet.
        sent(&d, &s).await;
        d.kill().await;
        assert!(d.store.sent(&s, receipt()).await.is_err());
        d.check().await;
        assert_eq!(d.files().await, Vec::<String>::new());
    });
}

#[test]
fn what_the_sender_asks_all_the_time_needs_no_scan() {
    block_on(async {
        let d = Desk::new(Kind::Folders).await;
        for sql in [
            super::sending::DUE,
            super::sending::AHEAD,
            "SELECT 1 FROM outbox_copy WHERE outbox_id = ?1 AND accepted = 1 LIMIT 1",
            "SELECT id FROM outbox WHERE message_id = ?1",
            super::letters::OLD,
            "SELECT 1 FROM outbox_known WHERE account_id = ?1 AND message_id = ?2",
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
            let is_fine = |l: &String| {
                l.contains("USING INDEX")
                    || l.contains("USING INTEGER PRIMARY KEY")
                    || l.contains("USING PRIMARY KEY")
                    || l.contains("USING COVERING INDEX")
                    || l == "USE TEMP B-TREE FOR DISTINCT"
            };
            assert!(
                !plan.is_empty() && plan.iter().all(is_fine),
                "{sql}: {plan:?}"
            );
        }
    });
}
