use super::*;
use crate::lists::tests::{BOTH, letter, mailbox, with_letters};
use crate::testing::server::{Call, FakeServer, Fault, Style, mail};
use crate::testing::{Bench, INBOX};
use pr_types::{Flags, Timestamp};

/// Later than every message.
const NOW: MessageId = MessageId(i64::MAX);
const DAY: Timestamp = 24 * 3600;

async fn act(b: &Bench, target: Target, action: Action) -> ActionRes {
    apply(&b.session, ActionReq { target, action })
        .await
        .unwrap()
}
async fn refusal(b: &Bench, target: Target, action: Action) -> ErrorKind {
    apply(&b.session, ActionReq { target, action })
        .await
        .unwrap_err()
        .kind
}
/// The conversation with this subject, seen in this view.
async fn seen_in(b: &Bench, subject: &str, view: &View) -> Target {
    let all = b.list(view.clone()).await;
    let ids = all
        .iter()
        .filter(|t| t.subject == subject)
        .map(|t| t.id)
        .collect();
    Target::Threads {
        ids,
        view: Some(view.clone()),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_action_shows_at_once_and_the_server_follows_and_so_does_undo() {
    for style in BOTH {
        let b = Bench::new(with_letters(style, "INBOX", 2)).await;
        let done = act(&b, seen_in(&b, "Letter 0", &INBOX).await, Action::Archive).await;
        assert_eq!(done.count, 1);
        assert_eq!(b.inbox().await, ["Letter 1"], "{style:?}");
        b.until("the server has it", async || {
            b.server.subjects("Archive") == ["Letter 0"]
        })
        .await;
        assert_eq!(b.server.subjects("INBOX"), ["Letter 1"]);

        undo(
            &b.session,
            UndoReq {
                action_id: done.undo.unwrap(),
            },
        )
        .await
        .unwrap();
        assert_eq!(b.inbox().await.len(), 2);
        b.until("the server has it back", async || {
            b.server.subjects("INBOX").len() == 2
        })
        .await;
        let again = undo(
            &b.session,
            UndoReq {
                action_id: done.undo.unwrap(),
            },
        )
        .await;
        assert_eq!(
            again.unwrap_err().kind,
            ErrorKind::NotFound,
            "once is enough"
        );
    }
}

/// A key pressed twice, or a click and the undo right behind it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn of_two_quick_orders_the_later_one_counts() {
    let b = Bench::new(with_letters(Style::Folders, "INBOX", 1)).await;
    let letter = b.thread("Letter 0").await;
    for _ in 0..10 {
        for (first, second, starred) in [
            (Action::Star, Action::Unstar, false),
            (Action::Unstar, Action::Star, true),
        ] {
            tokio::join!(
                act(&b, letter.clone(), first),
                act(&b, letter.clone(), second)
            );
            assert_eq!(b.row("Letter 0").await.unwrap().starred, starred);
        }
    }
    b.until("the server has it", async || {
        b.server.messages("INBOX")[0].flags.contains(Flags::FLAGGED)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_makes_no_sense_is_refused_and_changes_nothing() {
    let b = Bench::new(with_letters(Style::Folders, "INBOX", 1)).await;
    let letter = b.thread("Letter 0").await;
    let now = b.session.now();
    for until in [0, now - 1, now, now + 6 * 366 * DAY, i64::MAX, i64::MIN] {
        assert_eq!(
            refusal(&b, letter.clone(), Action::Snooze { until }).await,
            ErrorKind::Invalid,
            "{until}"
        );
    }
    let nowhere = MailboxId(999_999);
    assert_eq!(
        refusal(
            &b,
            letter.clone(),
            Action::Move {
                mailbox_id: nowhere
            }
        )
        .await,
        ErrorKind::NotFound
    );

    let Target::Threads { ids, .. } = &letter else {
        unreachable!()
    };
    let without = Target::Threads {
        ids: ids.clone(),
        view: None,
    };
    let archive = View::Mailbox {
        mailbox_id: mailbox(&b, "Archive").await,
    };
    let everything = |view| Target::Everything { view, up_to: NOW };
    for target in [
        letter.clone(),
        without,
        everything(INBOX),
        everything(View::All { account_id: None }),
        everything(archive),
    ] {
        assert_eq!(
            refusal(&b, target.clone(), Action::DeleteForever).await,
            ErrorKind::Invalid,
            "{target:?}"
        );
    }
    assert_eq!(b.server.count(Call::Apply), 0);
    assert_eq!(b.inbox().await, ["Letter 0"]);

    // It is not wrong to have selected nothing.
    for target in [
        Target::Threads {
            ids: vec![],
            view: None,
        },
        Target::Messages { ids: vec![] },
    ] {
        for action in [
            Action::Archive,
            Action::DeleteForever,
            Action::Snooze { until: 0 },
        ] {
            assert_eq!(
                act(&b, target.clone(), action).await,
                ActionRes {
                    undo: None,
                    count: 0,
                    error: None
                }
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn trash_and_spam_can_be_deleted_for_good_and_nothing_else_is() {
    for style in BOTH {
        for (role, name) in [(MailboxRole::Trash, "Trash"), (MailboxRole::Junk, "Junk")] {
            let server = with_letters(style, name, 4);
            server.deliver("INBOX", mail("Anna <anna@example.com>", "Stays", "Hello"));
            let b = Bench::new(server).await;
            let done = act(
                &b,
                seen_in(&b, "Letter 0", &b.role(role)).await,
                Action::DeleteForever,
            )
            .await;
            assert_eq!(
                done,
                ActionRes {
                    undo: None,
                    count: 1,
                    error: None
                },
                "{style:?}"
            );
            b.until("the server has it", async || {
                b.server.subjects(name).len() == 3
            })
            .await;

            // The store looks at every single one.
            let mut ids = Vec::new();
            for (subject, view) in [("Letter 1", b.role(role)), ("Stays", INBOX)] {
                let Target::Threads { ids: seen, .. } = seen_in(&b, subject, &view).await else {
                    unreachable!()
                };
                ids.push(b.session.store.thread(seen[0]).await.unwrap().messages[0].id);
            }
            let done = act(
                &b,
                Target::Messages { ids: ids.clone() },
                Action::DeleteForever,
            )
            .await;
            assert_eq!(
                done,
                ActionRes {
                    undo: None,
                    count: 1,
                    error: None
                },
                "{style:?}"
            );
            b.until("the server has it", async || {
                b.server.subjects(name).len() == 2
            })
            .await;
            assert!(!b.server.subjects(name).contains(&"Letter 1".to_owned()));

            let view = View::Mailbox {
                mailbox_id: mailbox(&b, name).await,
            };
            assert_eq!(
                act(
                    &b,
                    Target::Everything { view, up_to: NOW },
                    Action::DeleteForever
                )
                .await
                .count,
                2
            );
            b.until("nothing is left", async || {
                b.server.subjects(name).is_empty()
            })
            .await;
            assert_eq!(
                act(&b, Target::Messages { ids }, Action::DeleteForever)
                    .await
                    .count,
                0
            );
            assert_eq!(b.server.subjects("INBOX"), ["Stays"]);
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whoever_waits_for_the_next_snooze_hears_of_a_new_one() {
    let b = Bench::new(with_letters(Style::Folders, "INBOX", 1)).await;
    let until = b.session.now() + DAY;
    let letter = b.thread("Letter 0").await;

    let moved = b.session.clock_moved.notified();
    let done = act(&b, letter, Action::Snooze { until }).await;
    moved.await;
    assert_eq!(b.session.store.next_wakeup().await.unwrap(), Some(until));
    assert_eq!(b.inbox().await, [""; 0]);

    let moved = b.session.clock_moved.notified();
    undo(
        &b.session,
        UndoReq {
            action_id: done.undo.unwrap(),
        },
    )
    .await
    .unwrap();
    moved.await;
    assert_eq!(b.session.store.next_wakeup().await.unwrap(), None);
    assert_eq!(b.inbox().await, ["Letter 0"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_that_nobody_waits_for_is_carried_out_completely() {
    for style in BOTH {
        // More than one portion of the store.
        let b = Bench::new(with_letters(style, "INBOX", 510)).await;
        let everything = Target::Everything {
            view: INBOX,
            up_to: NOW,
        };
        let mut request = Box::pin(apply(
            &b.session,
            ActionReq {
                target: everything,
                action: Action::Star,
            },
        ));
        let begun = std::future::poll_fn(|cx| {
            std::task::Poll::Ready(request.as_mut().poll(cx).is_pending())
        })
        .await;
        assert!(begun);
        drop(request);
        let starred = async || {
            b.session
                .store
                .list(View::Starred { account_id: None }, 0, 0)
                .await
                .unwrap()
                .total
        };
        b.until("all are starred", async || starred().await == 510)
            .await;
        let there = || {
            b.server
                .messages("INBOX")
                .iter()
                .filter(|m| m.flags.contains(Flags::FLAGGED))
                .count()
        };
        b.until("on the server as well", async || there() == 510)
            .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_arrives_after_the_list_was_read_is_left_alone() {
    for style in BOTH {
        let b = Bench::new(with_letters(style, "INBOX", 3)).await;
        let up_to = b.session.store.list(INBOX, 0, 50).await.unwrap().up_to;
        b.server.deliver("INBOX", letter("late"));
        b.until("it is here", async || b.inbox().await.len() == 4)
            .await;
        assert_eq!(
            act(&b, Target::Everything { view: INBOX, up_to }, Action::Trash)
                .await
                .count,
            3
        );
        assert_eq!(b.inbox().await, ["Letter late"]);
        b.until("the server has it", async || {
            b.server.subjects("Trash").len() == 3
        })
        .await;
        assert_eq!(b.server.subjects("INBOX"), ["Letter late"]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_arrives_in_an_open_conversation_stays_until_it_was_seen() {
    for style in BOTH {
        let b = Bench::new(with_letters(style, "INBOX", 1)).await;
        let Target::Threads { ids, .. } = b.thread("Letter 0").await else {
            unreachable!()
        };
        let messages = async || b.session.store.thread(ids[0]).await.unwrap().messages;
        let up_to = messages().await[0].id;
        b.server.deliver("INBOX", reply(&b, "INBOX", 0));
        b.until("the answer belongs to it", async || {
            messages().await.len() == 2
        })
        .await;

        let open = Target::Open {
            id: ids[0],
            view: Some(INBOX),
            up_to,
        };
        assert_eq!(act(&b, open, Action::Archive).await.count, 1);
        b.until("the server has it", async || {
            b.server.subjects("Archive") == ["Letter 0"]
        })
        .await;
        assert_eq!(b.server.subjects("INBOX"), ["Re: Letter 0"], "{style:?}");
        assert_eq!(b.inbox().await.len(), 1, "because of the answer");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mail_of_several_accounts_cannot_be_filed_in_one_of_them() {
    let b = Bench::new(with_letters(Style::Folders, "INBOX", 2)).await;
    let other = b
        .add_account(
            "other@example.com",
            &with_letters(Style::Folders, "INBOX", 2),
        )
        .await;
    b.until("both are here", async || b.inbox().await.len() == 4)
        .await;
    let work = Action::Move {
        mailbox_id: mailbox(&b, "Work").await,
    };
    let everything = |view| Target::Everything { view, up_to: NOW };
    assert_eq!(
        refusal(&b, everything(INBOX), work.clone()).await,
        ErrorKind::Invalid
    );
    let theirs = View::Role {
        role: MailboxRole::Inbox,
        account_id: Some(other),
        category: None,
    };
    assert_eq!(
        refusal(&b, everything(theirs), work.clone()).await,
        ErrorKind::Invalid
    );
    assert_eq!(b.inbox().await.len(), 4);
    assert_eq!(
        act(&b, everything(b.role(MailboxRole::Inbox)), work.clone())
            .await
            .count,
        2
    );
    // Nothing of the other account is in this list.
    assert_eq!(
        act(&b, everything(View::Starred { account_id: None }), work)
            .await
            .count,
        0
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_done_before_an_error_can_be_taken_back() {
    // More than one portion of the store.
    let mut b = Bench::new(with_letters(Style::Folders, "INBOX", 510)).await;
    let total = async |b: &Bench, view| b.session.store.list(view, 0, 0).await.unwrap().total;
    b.until("all are here", async || total(&b, INBOX).await == 510)
        .await;
    b.add_account(
        "other@example.com",
        &with_letters(Style::Folders, "INBOX", 1),
    )
    .await;
    b.until("the other one as well", async || {
        total(&b, INBOX).await == 511
    })
    .await;
    let mut ids = Vec::new();
    for offset in [0, 500] {
        let page = b.session.store.list(INBOX, offset, 500).await.unwrap();
        ids.extend(page.items.into_iter().map(|t| (t.account_id != b.id, t.id)));
    }
    // The one that spoils it comes last.
    ids.sort_unstable();
    let ids: Vec<ThreadId> = ids.into_iter().map(|(_, id)| id).collect();
    assert_eq!(ids.len(), 511);

    let work = mailbox(&b, "Work").await;
    let target = Target::Threads {
        ids,
        view: Some(INBOX),
    };
    let done = act(&b, target, Action::Move { mailbox_id: work }).await;
    assert_eq!(done.error.unwrap().kind, ErrorKind::Invalid);
    assert!((1..510).contains(&done.count), "{}", done.count);
    assert_eq!(
        total(&b, View::Mailbox { mailbox_id: work }).await,
        done.count
    );
    undo(
        &b.session,
        UndoReq {
            action_id: done.undo.unwrap(),
        },
    )
    .await
    .unwrap();
    assert_eq!(total(&b, INBOX).await, 511);
    b.settled().await;
    assert_eq!(
        (
            b.server.messages("INBOX").len(),
            b.server.messages("Work").len()
        ),
        (510, 0)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refusal_is_explained_and_the_change_is_gone() {
    for style in BOTH {
        let mut b = Bench::new(with_letters(style, "INBOX", 3)).await;
        b.server
            .fault(Call::Apply, Fault::Before(ErrorKind::Permission));
        let everything = Target::Everything {
            view: INBOX,
            up_to: NOW,
        };
        assert_eq!(act(&b, everything, Action::Archive).await.count, 3);
        let failed = |e: &AppEvent| match e {
            AppEvent::ActionFailed {
                account_id,
                action,
                thread_ids,
                error,
            } => Some((*account_id, action.clone(), thread_ids.len(), error.kind)),
            _ => None,
        };
        let told = b.event("the user is told", failed).await;
        assert_eq!(
            told,
            (b.id, Action::Archive, 3, ErrorKind::Permission),
            "{style:?}"
        );
        assert_eq!(b.inbox().await.len(), 3, "{style:?}");
        assert!(b.session.actions.refusals().is_empty());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_refused_in_portions_is_explained_once() {
    let mut b = Bench::new(FakeServer::new(Style::Folders)).await;
    let portion = |action: Option<Action>, threads: std::ops::Range<i64>| Refused {
        action,
        thread_ids: threads.map(ThreadId).collect(),
        error: Error::permission("not in this folder"),
    };
    let all = vec![
        portion(Some(Action::Archive), 0..500),
        portion(None, 7..8),
        portion(Some(Action::Star), 3..4),
        portion(Some(Action::Archive), 499..700),
    ];
    refused(&b.session, &b.account(), all).await;
    let mut told = Vec::new();
    for _ in 0..2 {
        let failed = |e: &AppEvent| match e {
            AppEvent::ActionFailed {
                action, thread_ids, ..
            } => Some((action.clone(), thread_ids.len())),
            _ => None,
        };
        told.push(b.event("the user is told", failed).await);
    }
    told.sort_by_key(|(_, n)| *n);
    assert_eq!(told, [(Action::Star, 1), (Action::Archive, 700)]);
    assert!(b.session.actions.refusals().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn many_things_at_a_time_end_where_the_last_one_leads() {
    for style in BOTH {
        let mut b = Bench::new(with_letters(style, "INBOX", 20)).await;
        let everything = || Target::Everything {
            view: View::All { account_id: None },
            up_to: NOW,
        };
        let mut all = tokio::task::JoinSet::new();
        for i in 0..40 {
            let (s, target) = (b.session.clone(), everything());
            let action = [
                Action::Star,
                Action::MarkRead,
                Action::Unstar,
                Action::MarkUnread,
            ][i % 4]
                .clone();
            all.spawn(async move { apply(&s, ActionReq { target, action }).await.unwrap() });
        }
        all.join_all().await;
        act(&b, everything(), Action::Star).await;
        act(&b, everything(), Action::MarkRead).await;
        b.settled().await;
        let wanted = Flags::FLAGGED | Flags::SEEN;
        assert!(
            b.server
                .messages("INBOX")
                .iter()
                .all(|m| m.flags.contains(wanted)),
            "{style:?}"
        );
    }
}

/// The answer to the letter with this number.
fn reply(b: &Bench, mailbox: &str, n: u32) -> String {
    let all = b.server.messages(mailbox);
    let first = all
        .into_iter()
        .find(|m| m.subject == format!("Letter {n}"))
        .unwrap();
    format!(
        "From: Anna <anna@example.com>\r\nTo: me@example.com\r\nSubject: Re: Letter {n}\r\nMessage-ID: <re{n}@fake.example>\r\n\
         In-Reply-To: <{}>\r\nDate: Wed, 23 Dec 2026 10:00:00 +0000\r\n\r\ntext\r\n",
        first.message_id.unwrap().trim_matches(['<', '>'])
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_opened_from_a_search_can_be_deleted_for_good_if_all_of_it_is_in_trash() {
    let search = |query: &str| {
        Some(View::Search {
            query: query.into(),
            account_id: None,
        })
    };
    for style in BOTH {
        let b = Bench::new(with_letters(style, "INBOX", 2)).await;
        b.server.deliver("INBOX", reply(&b, "INBOX", 0));
        let messages = async |id| b.session.store.thread(id).await.unwrap().messages;
        let Target::Threads { ids, .. } = b.thread("Letter 0").await else {
            unreachable!()
        };
        b.until("the answer belongs to it", async || {
            messages(ids[0]).await.len() == 2
        })
        .await;
        act(&b, b.thread("Letter 1").await, Action::Trash).await;

        // Only the user who looks at the trash knows that it is about a part.
        let first = messages(ids[0]).await[0].id;
        act(&b, Target::Messages { ids: vec![first] }, Action::Trash).await;
        for view in [
            search("letter"),
            search("in:inbox letter"),
            Some(INBOX),
            None,
        ] {
            let open = Target::Open {
                id: ids[0],
                view: view.clone(),
                up_to: NOW,
            };
            for target in [
                Target::Threads {
                    ids: ids.clone(),
                    view,
                },
                open,
            ] {
                assert_eq!(
                    refusal(&b, target.clone(), Action::DeleteForever).await,
                    ErrorKind::Invalid,
                    "{target:?}"
                );
            }
        }
        let trash = b.role(MailboxRole::Trash);
        let part = Target::Threads {
            ids: ids.clone(),
            view: Some(trash.clone()),
        };
        assert_eq!(act(&b, part, Action::DeleteForever).await.count, 1);
        assert_eq!(messages(ids[0]).await.len(), 1, "{style:?}");

        let Target::Threads { ids, .. } = seen_in(&b, "Letter 1", &trash).await else {
            unreachable!()
        };
        let target = Target::Threads {
            ids,
            view: search("in:anywhere letter"),
        };
        assert_eq!(
            act(&b, target.clone(), Action::DeleteForever).await.count,
            1,
            "{style:?}"
        );
        assert_eq!(
            act(&b, target, Action::DeleteForever).await.count,
            0,
            "it is gone already"
        );
        b.until("the server has it", async || {
            b.server.subjects("INBOX") == ["Re: Letter 0"]
        })
        .await;
        b.until("nothing is left", async || {
            b.server.subjects("Trash").is_empty()
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_search_in_the_trash_can_be_deleted_for_good() {
    let search = |query: &str| View::Search {
        query: query.into(),
        account_id: None,
    };
    for style in BOTH {
        let server = with_letters(style, "Trash", 3);
        server.deliver("Trash", mail("Anna <anna@example.com>", "Stays", "Hello"));
        server.deliver("INBOX", letter(7));
        let b = Bench::new(server).await;
        for query in ["letter", "in:anywhere letter", "in:trash OR letter"] {
            let target = Target::Everything {
                view: search(query),
                up_to: NOW,
            };
            assert_eq!(
                refusal(&b, target, Action::DeleteForever).await,
                ErrorKind::Invalid,
                "{query}"
            );
        }
        // The word need not be complete, like in the list that the user has seen.
        let target = Target::Everything {
            view: search("in:trash lett"),
            up_to: NOW,
        };
        assert_eq!(
            act(&b, target, Action::DeleteForever).await.count,
            3,
            "{style:?}"
        );
        b.until("the server has it", async || {
            b.server.subjects("Trash") == ["Stays"]
        })
        .await;
        assert_eq!(b.server.subjects("INBOX"), ["Letter 7"]);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn everything_of_a_search_includes_what_the_server_has_found() {
    use crate::lists::tests::{LONG_AGO, changed, send_away};
    for style in BOTH {
        let mut b = Bench::new(FakeServer::new(style)).await;
        send_away(&mut b, "Work").await;
        for i in 0..5 {
            b.server.deliver_at("Work", letter(i), LONG_AGO + i);
        }
        let view = View::Search {
            query: "text".into(),
            account_id: None,
        };
        let req = ListReq {
            view: view.clone(),
            offset: 0,
            limit: 50,
            preview: false,
        };
        let mut page = crate::lists::list(&b.session, req.clone()).await.unwrap();
        while page.coverage == pr_types::api::Coverage::Loading {
            changed(&mut b).await;
            page = crate::lists::list(&b.session, req.clone()).await.unwrap();
        }
        let n = page.total;
        assert!(n >= 5, "{style:?}");
        // One of them grows before the user has decided.
        b.server.deliver("INBOX", reply(&b, "Work", 0));
        b.until("it is here", async || {
            b.inbox().await.iter().any(|s| s.contains("Letter 0"))
        })
        .await;
        let done = act(
            &b,
            Target::Everything {
                view,
                up_to: page.up_to,
            },
            Action::Star,
        )
        .await;
        assert_eq!(done.count, n - 1, "{style:?}");
        let starred = b.subjects(View::Starred { account_id: None }).await;
        assert!(
            !starred.iter().any(|s| s.contains("Letter 0")),
            "{starred:?}"
        );
        undo(
            &b.session,
            UndoReq {
                action_id: done.undo.unwrap(),
            },
        )
        .await
        .unwrap();
        assert!(
            b.subjects(View::Starred { account_id: None })
                .await
                .is_empty()
        );
    }
}
