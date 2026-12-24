//! Letters that the program writes by itself.

use super::{next, receipt, refused, sent, shown, states, take_back, waiting, without};
use crate::db::Lane;
use crate::model::desk::{Desk, Kind};
use crate::testing::block_on;
use crate::{Changes, NextSending, Outgoing};
use pr_types::api::{ListReq, OutboxState, SendRes, ThreadRow, View};
use pr_types::{Error, ErrorKind, Flags, MailboxRole};

const DAY: i64 = 86_400;

async fn enqueue(d: &Desk, m: Outgoing) -> (SendRes, Changes) {
    d.store.enqueue(m).await.unwrap()
}

/// The answer for a letter that is known already.
async fn known(d: &Desk, id: &str) -> SendRes {
    let (answer, changes) = enqueue(d, d.own_letter(id).await).await;
    assert!(changes.is_empty(), "{changes:?}");
    answer
}

async fn remembered(d: &Desk) -> u32 {
    let sql = "SELECT count(*) FROM outbox_known";
    let count = move |c: &rusqlite::Connection| Ok(c.query_row(sql, [], |r| r.get(0))?);
    d.store.read(Lane::Normal, count).await.unwrap()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Fate {
    Waits,
    UnderWay,
    InDoubt,
    TriedAgain,
    Failed,
    Refused,
    Sent,
    TakenBack,
}

#[test]
fn a_letter_goes_out_once_however_often_the_program_writes_it() {
    use Fate::*;
    for fate in [
        Waits, UnderWay, InDoubt, TriedAgain, Failed, Refused, Sent, TakenBack,
    ] {
        for killed in [false, true] {
            block_on(async {
                let mut d = Desk::new(Kind::Folders).await;
                let mut m = d.own_letter("a filter, one message@example.org").await;
                m.copies[0].envelope.rcpt_to =
                    vec!["p1@example.net".into(), "p2@example.net".into()];
                let (first, _) = enqueue(&d, m).await;
                let late = Error::new(ErrorKind::Network, "Not now");
                let store = d.store.clone();
                if fate != Waits && fate != TakenBack {
                    let s = d.hand_out().await.unwrap();
                    match fate {
                        InDoubt => drop(store.sending_uncertain(&s, &late).await.unwrap()),
                        TriedAgain => {
                            let at = Some(store.now() + 60);
                            store.sending_failed(&s, &late, at).await.unwrap();
                        }
                        Failed => drop(store.sending_failed(&s, &refused(), None).await.unwrap()),
                        Refused => {
                            let one = without(&["p2@example.net"]);
                            store.sent(&s, one).await.unwrap();
                        }
                        Sent => drop(store.sent(&s, receipt()).await.unwrap()),
                        _ => {}
                    }
                }
                if fate == TakenBack {
                    let draft = take_back(&d, first.outbox_id).await.unwrap();
                    store.discard_draft(draft.id).await.unwrap();
                }
                drop(store);
                if killed {
                    d.kill().await;
                }

                let before = (states(&d).await, d.files().await);
                for _ in 0..2 {
                    assert_eq!(known(&d, "a filter, one message@example.org").await, first);
                }
                assert_eq!((states(&d).await, d.files().await), before, "{fate:?}");
                let expected = match fate {
                    Waits => vec![OutboxState::Scheduled],
                    UnderWay if !killed => vec![OutboxState::Sending],
                    UnderWay | InDoubt => vec![OutboxState::Uncertain],
                    TriedAgain => vec![OutboxState::Waiting],
                    Failed => vec![OutboxState::Failed],
                    Refused => vec![OutboxState::Sent],
                    Sent | TakenBack => vec![],
                };
                assert_eq!(before.0, expected, "{fate:?}");
                if fate != Waits && fate != TriedAgain {
                    let now = d.store.now();
                    assert!(matches!(next(&d, now).await, NextSending::Nothing));
                }
                d.check().await;
            });
        }
    }
}

/// What the user sees of a conversation in the inbox: its row, and the messages in it.
async fn seen(d: &Desk) -> (ThreadRow, Vec<String>) {
    let row = d.list(MailboxRole::Inbox).await.remove(0);
    let messages = d.thread(row.id).await.messages;
    (row, messages.into_iter().map(|m| m.subject).collect())
}

#[test]
fn a_letter_is_in_its_conversation_only_if_something_is_wrong_with_it() {
    for trouble in [Fate::Failed, Fate::Refused, Fate::InDoubt, Fate::Waits] {
        block_on(async {
            let mut d = Desk::new(Kind::Folders).await;
            d.deliver("Question", MailboxRole::Inbox, Flags::empty());
            d.sync().await;
            let before = seen(&d).await;
            assert_eq!(before.1, ["Question"]);
            let mut m = d.own_letter("read it@example.org").await;
            m.thread_id = Some(before.0.id);
            m.copies[0].envelope.rcpt_to.push("p2@example.net".into());
            let (letter, _) = enqueue(&d, m).await;
            assert_eq!(letter.thread_id, before.0.id);
            assert_eq!(seen(&d).await, before, "it waits");
            assert_eq!(shown(&d, false).await, [Some(letter.outbox_id)]);
            let query = View::Search {
                query: "Forwarded".into(),
                account_id: None,
            };
            let find = async |d: &Desk| {
                let req = ListReq {
                    view: query.clone(),
                    offset: 0,
                    limit: 10,
                    preview: false,
                };
                d.store.search(req, Vec::new()).await.unwrap().total
            };
            assert_eq!(find(&d).await, 0);

            // Nobody has to do anything if there is no network.
            let s = d.hand_out().await.unwrap();
            assert_eq!(seen(&d).await, before, "it is being sent");
            let late = Error::new(ErrorKind::Network, "Not now");
            let at = Some(d.store.now() + 60);
            d.store.sending_failed(&s, &late, at).await.unwrap();
            assert_eq!(seen(&d).await, before, "it is tried again");
            d.pass_time(60);
            let s = d.hand_out().await.unwrap();

            match trouble {
                Fate::Failed => drop(d.store.sending_failed(&s, &refused(), None).await.unwrap()),
                Fate::Refused => {
                    let one = without(&["p2@example.net"]);
                    d.store.sent(&s, one).await.unwrap();
                }
                // Nobody has heard how it has ended.
                Fate::InDoubt => {
                    d.kill().await;
                    while d.store.catch_up().await.unwrap().is_some() {}
                }
                _ => {
                    let password = Error::new(ErrorKind::Auth, "The password is wrong");
                    let at = Some(d.store.now() + 60);
                    d.store.sending_failed(&s, &password, at).await.unwrap();
                }
            }
            let now = seen(&d).await;
            assert_eq!(now.1, ["Question", "Forwarded"], "{trouble:?}");
            assert_eq!((now.0.message_count, find(&d).await), (2, 1));
            assert_eq!(shown(&d, false).await, [Some(letter.outbox_id)]);
            d.check().await;

            // It stays until it is over, and then everything is as it was.
            let id = letter.outbox_id;
            if trouble == Fate::Refused {
                d.store.settle_sending(id).await.unwrap();
            } else {
                d.store.send_now(id, d.store.now()).await.unwrap();
                let s = d.hand_out().await.unwrap();
                assert_eq!(seen(&d).await.1, ["Question", "Forwarded"]);
                assert!(sent(&d, &s).await.finished);
            }
            assert_eq!(seen(&d).await, before);
            assert_eq!(states(&d).await, []);
            d.check().await;
        });
    }
}

#[test]
fn two_tasks_that_write_the_same_letter_write_one() {
    block_on(async {
        let d = Desk::new(Kind::Folders).await;
        let (a, b) = (
            d.own_letter("one@example.org").await,
            d.own_letter("one@example.org").await,
        );
        let (a, b) = tokio::join!(d.store.enqueue(a), d.store.enqueue(b));
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(a.0, b.0);
        assert_eq!(a.1.is_empty() as u8 + b.1.is_empty() as u8, 1);
        assert_eq!(waiting(&d).await.len(), 1);
        d.check().await;
    });
}

#[test]
fn a_letter_is_forgotten_a_month_after_it_has_left_the_outbox() {
    block_on(async {
        let mut d = Desk::new(Kind::Folders).await;
        let (gone, _) = enqueue(&d, d.own_letter("gone@example.org").await).await;
        let s = d.hand_out().await.unwrap();
        assert!(sent(&d, &s).await.finished);
        let (stays, _) = enqueue(&d, d.own_letter("stays@example.org").await).await;
        let s = d.hand_out().await.unwrap();
        d.store.sending_failed(&s, &refused(), None).await.unwrap();

        d.pass_time(29 * DAY);
        d.check().await;
        assert_eq!(known(&d, "gone@example.org").await, gone);
        d.pass_time(2 * DAY);
        d.check().await;
        assert_eq!(remembered(&d).await, 1);
        assert_eq!(
            known(&d, "stays@example.org").await,
            stays,
            "nobody has seen to it"
        );
        let (again, changes) = enqueue(&d, d.own_letter("gone@example.org").await).await;
        assert!(again.outbox_id > stays.outbox_id && !changes.is_empty());

        for id in [stays.outbox_id, again.outbox_id] {
            let draft = take_back(&d, id).await.unwrap();
            d.store.discard_draft(draft.id).await.unwrap();
        }
        d.pass_time(29 * DAY);
        d.check().await;
        assert_eq!(
            known(&d, "stays@example.org").await,
            stays,
            "its time began with that"
        );
        d.pass_time(2 * DAY);
        d.check().await;
        assert_eq!(remembered(&d).await, 0);
    });
}

#[test]
fn a_letter_is_known_only_where_it_was_written_and_only_as_a_letter() {
    block_on(async {
        let d = Desk::new(Kind::Folders).await;
        let (other, _) = d.second_account(false).await;
        let (first, _) = enqueue(&d, d.own_letter("one@example.org").await).await;
        let elsewhere = Outgoing {
            account_id: other,
            ..d.own_letter("<one@example.org>").await
        };
        let (second, _) = enqueue(&d, elsewhere).await;
        assert_ne!(first.outbox_id, second.outbox_id);
        // What the user sends always goes out, and is not remembered.
        for _ in 0..2 {
            let by_hand = Outgoing {
                keep: true,
                ..d.own_letter("one@example.org").await
            };
            assert!(!enqueue(&d, by_hand).await.1.is_empty());
        }
        assert_eq!((waiting(&d).await.len(), remembered(&d).await), (4, 2));
        assert_eq!(known(&d, " <one@example.org>").await, first);
        d.store.remove_account(other).await.unwrap();
        assert_eq!((waiting(&d).await.len(), remembered(&d).await), (3, 1));
        assert_eq!(d.subjects(MailboxRole::Drafts).await, Vec::<String>::new());
        d.check().await;
    });
}
