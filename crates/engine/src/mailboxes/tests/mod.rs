//! Creating, changing and emptying. Deleting and exporting have files of their own.

mod chaos;
mod delete;
mod export;
mod import;

use super::*;
use crate::lists::tests::{BOTH, LONG_AGO, letter, mailbox, send_away, with_letters};
use crate::testing::server::{Call, FakeServer, Fault, Style, mail};
use crate::testing::{Bench, in_time};
use pr_types::api::AppEvent;
use std::collections::BTreeSet;
use tokio::sync::Notify;

const FOLDER: MailboxKind = MailboxKind::Folder;
const LABEL: MailboxKind = MailboxKind::Label;

fn request(
    b: &Bench,
    name: &str,
    parent_id: Option<MailboxId>,
    kind: MailboxKind,
) -> CreateMailboxReq {
    CreateMailboxReq {
        account_id: b.id,
        name: name.into(),
        parent_id,
        kind,
        color: None,
    }
}
async fn make(
    b: &Bench,
    name: &str,
    parent_id: Option<MailboxId>,
    kind: MailboxKind,
) -> Result<Mailbox> {
    create(&b.session, request(b, name, parent_id, kind)).await
}

fn nothing(mailbox_id: MailboxId) -> UpdateMailboxReq {
    UpdateMailboxReq {
        mailbox_id,
        name: None,
        color: None,
        hidden: None,
        synced: None,
        role: None,
        parent_id: None,
    }
}
fn renamed(mailbox_id: MailboxId, name: &str) -> UpdateMailboxReq {
    UpdateMailboxReq {
        name: Some(name.into()),
        ..nothing(mailbox_id)
    }
}
fn moved(mailbox_id: MailboxId, parent: MailboxId) -> UpdateMailboxReq {
    UpdateMailboxReq {
        parent_id: Some(parent),
        ..nothing(mailbox_id)
    }
}
async fn set(b: &Bench, req: UpdateMailboxReq) -> Result<Mailbox> {
    update(&b.session, req).await
}

/// What the user sees, with what each one is in.
async fn tree(b: &Bench) -> Vec<String> {
    let all = list(&b.session).await.unwrap();
    let path = |m: &Mailbox| {
        let above =
            std::iter::successors(Some(m), |m| all.iter().find(|o| Some(o.id) == m.parent_id));
        let mut names: Vec<&str> = above.map(|m| m.name.as_str()).collect();
        names.reverse();
        names.join("/")
    };
    let mut out: Vec<String> = all.iter().map(path).collect();
    out.sort();
    out
}
async fn shown(b: &Bench, id: MailboxId) -> Vec<String> {
    b.subjects(View::Mailbox { mailbox_id: id }).await
}
/// All messages of the server and where they are.
fn everywhere(server: &FakeServer) -> Vec<(String, Vec<String>)> {
    let ids: BTreeSet<u32> = server
        .mailboxes()
        .iter()
        .flat_map(|m| server.messages(m))
        .map(|m| m.id)
        .collect();
    let all: Vec<_> = server
        .mailboxes()
        .iter()
        .flat_map(|m| server.messages(m))
        .collect();
    let one = |id: &u32| {
        all.iter()
            .find(|m| m.id == *id)
            .map(|m| (m.subject.clone(), m.mailboxes.clone()))
    };
    let mut out: Vec<_> = ids.iter().filter_map(one).collect();
    out.sort();
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_mailbox_is_there_and_on_the_server_and_takes_mail() {
    for style in BOTH {
        let mut b = Bench::new(with_letters(style, "INBOX", 1)).await;
        let req = CreateMailboxReq {
            color: Some("#3a6fb0".into()),
            ..request(&b, "  Projects ", None, FOLDER)
        };
        let top = create(&b.session, req).await.unwrap();
        b.event("the list has changed", |e| {
            matches!(e, AppEvent::MailboxesChanged).then_some(())
        })
        .await;
        assert_eq!(
            (top.name.as_str(), top.color.as_deref(), top.parent_id),
            ("Projects", Some("#3a6fb0"), None)
        );
        assert_eq!(
            top.kind,
            if style == Style::Labels {
                LABEL
            } else {
                FOLDER
            }
        );
        assert!(top.synced && top.selectable && !top.hidden && top.can_rename && top.can_delete);

        let inside = make(&b, "Plans", Some(top.id), FOLDER).await.unwrap();
        assert_eq!(inside.parent_id, Some(top.id));
        assert!(b.server.mailboxes().contains(&"Projects/Plans".to_owned()));
        assert!(
            tree(&b).await.contains(&"Projects/Plans".to_owned()),
            "{style:?}"
        );

        let letter = b.thread("Letter 0").await;
        b.act(
            letter,
            Action::Move {
                mailbox_id: inside.id,
            },
        )
        .await;
        b.settled().await;
        assert_eq!(b.server.subjects("Projects/Plans"), ["Letter 0"]);
        // What others put there comes as well.
        b.server
            .deliver("Projects", super::tests::letter("from outside"));
        b.until("it is synced", async || {
            shown(&b, top.id).await == ["Letter from outside"]
        })
        .await;
        let before = tree(&b).await;
        b.restart().await;
        assert_eq!(tree(&b).await, before);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn names_can_be_in_any_script_and_come_back_as_they_were() {
    const NAMES: [&str; 14] = [
        "Überstunden",
        "日本語の仕事",
        "עבודה חשובה",
        "Работа",
        "Δουλειά",
        "😀 Fun",
        "R&D",
        "50 % off *",
        "say \"hi\"",
        "back\\slash",
        "v1.2.3",
        "a|b?",
        "~&-",
        "Ａ wide one",
    ];
    for style in BOTH {
        let mut b = Bench::new(FakeServer::new(style)).await;
        let mut ids = Vec::new();
        for name in NAMES {
            let new = make(&b, name, None, FOLDER).await.unwrap();
            assert_eq!(new.name, name);
            ids.push(new.id);
        }
        b.settled().await;
        let all = tree(&b).await;
        assert!(
            NAMES.iter().all(|n| all.contains(&(*n).to_owned())),
            "{all:?}"
        );
        for (id, name) in ids.into_iter().zip(NAMES) {
            let changed = set(&b, renamed(id, &format!("{name}!"))).await.unwrap();
            assert_eq!(changed.name, format!("{name}!"));
            assert!(b.server.mailboxes().contains(&changed.name));
        }

        // Only the server knows its separator.
        assert_eq!(
            make(&b, "this/that", None, FOLDER).await.unwrap_err().kind,
            ErrorKind::Invalid
        );
        let work = mailbox(&b, "Work").await;
        assert_eq!(
            set(&b, renamed(work, "this/that")).await.unwrap_err().kind,
            ErrorKind::Invalid
        );
        b.settled().await;
        let asked = b.server.count(Call::Apply);
        let long = "x".repeat(LONGEST + 1);
        for name in [
            "",
            "  \t ",
            "two\nlines",
            "two\u{2028}lines",
            "nul\0",
            long.as_str(),
        ] {
            assert_eq!(
                make(&b, name, None, FOLDER).await.unwrap_err().kind,
                ErrorKind::Invalid,
                "{name:?}"
            );
            assert_eq!(
                set(&b, renamed(work, name)).await.unwrap_err().kind,
                ErrorKind::Invalid,
                "{name:?}"
            );
        }
        assert_eq!(
            b.server.count(Call::Apply),
            asked,
            "nobody has to ask the server about these"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_name_is_used_once_in_each_place() {
    for style in BOTH {
        let mut b = Bench::new(FakeServer::new(style)).await;
        let work = mailbox(&b, "Work").await;
        let asked = b.server.count(Call::Apply);
        for name in ["Work", "wORK", "inbox"] {
            let e = make(&b, name, None, FOLDER).await.unwrap_err();
            assert_eq!(e.kind, ErrorKind::Conflict, "{name}");
        }
        set(
            &b,
            UpdateMailboxReq {
                hidden: Some(true),
                ..nothing(work)
            },
        )
        .await
        .unwrap();
        let e = make(&b, "Work", None, FOLDER).await.unwrap_err();
        assert!(
            e.kind == ErrorKind::Conflict && e.message.contains("hidden"),
            "{e:?}"
        );
        assert_eq!(b.server.count(Call::Apply), asked);

        // Somewhere else it is free.
        let inner = make(&b, "Work", Some(work), FOLDER).await.unwrap();
        for req in [moved(inner.id, MailboxId(0)), renamed(work, "Sent")] {
            assert_eq!(set(&b, req).await.unwrap_err().kind, ErrorKind::Conflict);
        }
        // Another way to write it is not another name.
        assert_eq!(set(&b, renamed(work, "WORK")).await.unwrap().name, "WORK");
        b.settled().await;
        assert_eq!(b.server.count(Call::Apply), asked + 2);
        assert!(b.server.mailboxes().contains(&"WORK/Work".to_owned()));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accents_can_be_written_in_two_ways_that_look_the_same() {
    for style in BOTH {
        let mut b = Bench::new(FakeServer::new(style)).await;
        assert_eq!(
            make(&b, "Cafe\u{301}", None, FOLDER).await.unwrap().name,
            "Caf\u{e9}"
        );
        assert!(b.server.mailboxes().contains(&"Caf\u{e9}".to_owned()));
        for name in ["Caf\u{e9}", "CAFE\u{301}"] {
            assert_eq!(
                make(&b, name, None, FOLDER).await.unwrap_err().kind,
                ErrorKind::Conflict
            );
        }
        // What others have written the other way stays so until the user wants another name.
        let theirs = "re\u{301}sume\u{301}";
        b.server.create(theirs);
        b.until("it is here", async || {
            tree(&b).await.contains(&theirs.to_owned())
        })
        .await;
        b.settled().await;
        let (id, asked) = (mailbox(&b, theirs).await, b.server.count(Call::Apply));
        let colored = set(
            &b,
            UpdateMailboxReq {
                color: Some("#123".into()),
                ..renamed(id, theirs)
            },
        )
        .await
        .unwrap();
        assert_eq!(
            (colored.name.as_str(), b.server.count(Call::Apply)),
            (theirs, asked)
        );
        assert_eq!(
            make(&b, "R\u{e9}sum\u{e9}", None, FOLDER)
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Conflict
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_an_answer_nothing_is_pretended_and_the_truth_comes_out() {
    for style in BOTH {
        let mut b = Bench::new(FakeServer::new(style)).await;
        let before = tree(&b).await;
        b.server.offline(true);
        let e = make(&b, "Plans", None, FOLDER).await.unwrap_err();
        assert!(
            e.kind == ErrorKind::Network && e.message.contains("connection"),
            "{e:?}"
        );
        assert_eq!(tree(&b).await, before);
        b.server.heal();
        b.account().sync_now();
        b.settled().await;
        assert_eq!(tree(&b).await, before);

        // It was done, but nobody has told us.
        b.server
            .fault(Call::Apply, Fault::After(ErrorKind::Timeout));
        assert_eq!(
            make(&b, "Plans", None, FOLDER).await.unwrap_err().kind,
            ErrorKind::Timeout
        );
        b.until("it shows", async || {
            tree(&b).await.contains(&"Plans".to_owned())
        })
        .await;
        assert_eq!(
            make(&b, "Plans", None, FOLDER).await.unwrap_err().kind,
            ErrorKind::Conflict
        );

        let plans = mailbox(&b, "Plans").await;
        b.server
            .fault(Call::Apply, Fault::After(ErrorKind::Network));
        assert_eq!(
            set(&b, renamed(plans, "Ideas")).await.unwrap_err().kind,
            ErrorKind::Network
        );
        b.until("the new name shows", async || {
            tree(&b).await.contains(&"Ideas".to_owned())
        })
        .await;
        b.settled().await;
        if style == Style::Folders {
            assert_eq!(mailbox(&b, "Ideas").await, plans, "it is the same one");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_request_that_nobody_waits_for_and_two_at_once_leave_one_mailbox() {
    for style in BOTH {
        let mut b = Bench::new(FakeServer::new(style)).await;
        let gate = Arc::new(Notify::new());
        b.server.fault(Call::Apply, Fault::Hold(gate.clone()));
        let mut request = Box::pin(make(&b, "Plans", None, FOLDER));
        let asked = b.server.count(Call::Apply);
        while b.server.count(Call::Apply) == asked {
            let begun = std::future::poll_fn(|cx| {
                std::task::Poll::Ready(request.as_mut().poll(cx).is_pending())
            })
            .await;
            assert!(begun);
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        drop(request);
        gate.notify_one();
        b.until("it is there", async || {
            tree(&b).await.contains(&"Plans".to_owned())
        })
        .await;

        let (one, two) = tokio::join!(
            make(&b, "Ideas", None, FOLDER),
            make(&b, "Ideas", None, FOLDER)
        );
        let done: Vec<MailboxId> = [one, two]
            .into_iter()
            .filter_map(|r| r.map(|m| m.id).ok())
            .collect();
        assert!(!done.is_empty() && done.iter().all(|id| *id == done[0]));
        b.settled().await;
        assert_eq!(tree(&b).await.iter().filter(|n| *n == "Ideas").count(), 1);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn where_there_are_folders_labels_are_marks_on_messages() {
    let mut b = Bench::new(with_letters(Style::Folders, "INBOX", 2)).await;
    let label = make(&b, "To do", None, LABEL).await.unwrap();
    assert_eq!(
        (label.kind, label.name.as_str(), label.parent_id),
        (LABEL, "To do", None)
    );
    assert_eq!(b.server.count(Call::Apply), 1);
    b.act(
        b.thread("Letter 0").await,
        Action::AddLabel {
            mailbox_id: label.id,
        },
    )
    .await;
    b.settled().await;
    assert_eq!(b.server.subjects("kw:to_do"), ["Letter 0"]);
    assert_eq!(b.server.subjects("INBOX").len(), 2, "it stays where it is");
    assert_eq!(shown(&b, label.id).await, ["Letter 0"]);

    // A folder may be called like a label, but two labels must differ.
    assert!(make(&b, "To do", None, FOLDER).await.is_ok());
    assert_eq!(
        make(&b, "to do", None, LABEL).await.unwrap_err().kind,
        ErrorKind::Conflict
    );
    let work = mailbox(&b, "Work").await;
    let asked = b.server.count(Call::Apply);
    for req in [
        request(&b, "Inner", Some(work), LABEL),
        request(&b, "Inner", Some(label.id), FOLDER),
    ] {
        assert_eq!(
            create(&b.session, req).await.unwrap_err().kind,
            ErrorKind::Invalid
        );
    }
    assert_eq!(b.server.count(Call::Apply), asked);
    let later = set(&b, renamed(label.id, "Later")).await.unwrap();
    assert_eq!((later.id, later.name.as_str()), (label.id, "Later"));
    b.settled().await;
    assert_eq!(
        (b.server.subjects("kw:later"), b.server.subjects("kw:to_do")),
        (vec!["Letter 0".to_owned()], vec![])
    );
    assert_eq!(shown(&b, label.id).await, ["Letter 0"]);
    let labels = b
        .session
        .store
        .mailboxes()
        .await
        .unwrap()
        .into_iter()
        .filter(|m| m.kind == LABEL);
    assert_eq!(labels.map(|m| m.name).collect::<Vec<_>>(), ["Later"]);
    let red = UpdateMailboxReq {
        color: Some("#c00".into()),
        ..nothing(label.id)
    };
    assert_eq!(set(&b, red).await.unwrap().color.as_deref(), Some("#c00"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mailbox_moves_with_everything_in_it() {
    for style in BOTH {
        let server = FakeServer::new(style);
        for (name, n) in [("Old", 1), ("Old/Inner", 2), ("Old/Inner/Core", 3)] {
            server.create(name);
            server.deliver(name, letter(n));
        }
        let mut b = Bench::new(server).await;
        let ids = [
            mailbox(&b, "Old").await,
            mailbox(&b, "Old/Inner").await,
            mailbox(&b, "Old/Inner/Core").await,
        ];
        let [old, inner, core] = ids;
        let work = mailbox(&b, "Work").await;
        let mut rows = Vec::new();
        for id in ids {
            rows.push(b.list(View::Mailbox { mailbox_id: id }).await[0].id);
        }

        assert_eq!(set(&b, renamed(old, "New")).await.unwrap().name, "New");
        let new = set(
            &b,
            UpdateMailboxReq {
                parent_id: Some(work),
                ..renamed(inner, "Middle")
            },
        )
        .await
        .unwrap();
        assert_eq!((new.name.as_str(), new.parent_id), ("Middle", Some(work)));
        b.settled().await;
        let all = tree(&b).await;
        for path in ["New", "Work", "Work/Middle", "Work/Middle/Core"] {
            assert!(
                all.contains(&path.to_owned()) && b.server.mailboxes().contains(&path.to_owned()),
                "{path}: {all:?}"
            );
        }
        let top = set(&b, moved(core, MailboxId(0))).await.unwrap();
        assert_eq!(top.parent_id, None);
        b.settled().await;
        assert!(b.server.mailboxes().contains(&"Core".to_owned()));
        for (id, row) in ids.into_iter().zip(rows) {
            let now: Vec<_> = b
                .list(View::Mailbox { mailbox_id: id })
                .await
                .iter()
                .map(|t| t.id)
                .collect();
            assert_eq!(now, [row], "{style:?}: nothing was fetched anew");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_cannot_be_changed_is_refused_before_anything_happens() {
    for style in BOTH {
        let server = FakeServer::new(style);
        server.create("Work/Inner");
        let b = Bench::new(server).await;
        let other = FakeServer::new(style);
        let other = b.add_account("other@example.com", &other).await;
        b.until("the other account is here", async || {
            !b.session
                .store
                .stored_mailboxes(other)
                .await
                .unwrap()
                .is_empty()
        })
        .await;
        let theirs = b.session.store.stored_mailboxes(other).await.unwrap()[0].id;
        let (inbox, work, inner) = (
            mailbox(&b, "INBOX").await,
            mailbox(&b, "Work").await,
            mailbox(&b, "Work/Inner").await,
        );
        let before = list(&b.session).await.unwrap();
        let asked = b.server.count(Call::Apply);
        let color = |c: &str| UpdateMailboxReq {
            color: Some(c.into()),
            ..nothing(work)
        };
        let role = |id, role| UpdateMailboxReq {
            role: Some(role),
            ..nothing(id)
        };
        for (req, kind) in [
            (moved(work, work), ErrorKind::Invalid),
            (moved(work, inner), ErrorKind::Invalid),
            (moved(work, theirs), ErrorKind::NotFound),
            (moved(work, MailboxId(987_654)), ErrorKind::NotFound),
            (renamed(inbox, "Everything"), ErrorKind::Unsupported),
            (moved(inbox, work), ErrorKind::Unsupported),
            (renamed(MailboxId(987_654), "Nothing"), ErrorKind::NotFound),
            (
                UpdateMailboxReq {
                    synced: Some(false),
                    ..nothing(inbox)
                },
                ErrorKind::Invalid,
            ),
            (role(inbox, MailboxRole::Archive), ErrorKind::Invalid),
            (role(work, MailboxRole::Inbox), ErrorKind::Invalid),
            (role(work, MailboxRole::All), ErrorKind::Invalid),
            (color("red"), ErrorKind::Invalid),
            (color("#12345"), ErrorKind::Invalid),
            (color("#\u{ff11}\u{ff12}\u{ff13}"), ErrorKind::Invalid),
            // One thing that is wrong keeps the others from being done.
            (
                UpdateMailboxReq {
                    name: Some("Good".into()),
                    ..color("bad")
                },
                ErrorKind::Invalid,
            ),
        ] {
            assert_eq!(
                set(&b, req.clone()).await.unwrap_err().kind,
                kind,
                "{req:?}"
            );
        }
        // The server refuses, which cannot be known before.
        b.server
            .fault(Call::Apply, Fault::Before(ErrorKind::Permission));
        let both = UpdateMailboxReq {
            color: Some("#123".into()),
            ..renamed(work, "Good")
        };
        assert_eq!(set(&b, both).await.unwrap_err().kind, ErrorKind::Permission);
        assert_eq!(b.server.count(Call::Apply), asked + 1);
        assert_eq!(list(&b.session).await.unwrap(), before);

        // And nothing at all is fine.
        assert_eq!(set(&b, nothing(work)).await.unwrap().id, work);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn colour_place_in_the_list_and_purpose_need_no_connection() {
    for style in BOTH {
        let mut b = Bench::new(with_letters(style, "INBOX", 1)).await;
        let work = mailbox(&b, "Work").await;
        b.server.offline(true);
        let req = UpdateMailboxReq {
            color: Some("#00AAff".into()),
            hidden: Some(true),
            role: Some(MailboxRole::Archive),
            ..nothing(work)
        };
        let new = set(&b, req).await.unwrap();
        assert_eq!(
            (new.color.as_deref(), new.hidden, new.role),
            (Some("#00AAff"), true, Some(MailboxRole::Archive))
        );
        b.event("the list has changed", |e| {
            matches!(e, AppEvent::MailboxesChanged).then_some(())
        })
        .await;
        b.act(b.thread("Letter 0").await, Action::Archive).await;
        assert_eq!(shown(&b, work).await, ["Letter 0"]);
        b.server.heal();
        b.account().sync_now();
        b.settled().await;
        assert_eq!(b.server.subjects("Work"), ["Letter 0"], "{style:?}");
        assert!(b.server.subjects("Archive").is_empty());
        assert_eq!(
            set(
                &b,
                UpdateMailboxReq {
                    color: Some(String::new()),
                    ..nothing(work)
                }
            )
            .await
            .unwrap()
            .color,
            None
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mailbox_that_is_kept_again_is_brought_up_to_date() {
    for style in BOTH {
        let mut b = Bench::new(with_letters(style, "Work", 2)).await;
        let View::Mailbox { mailbox_id: work } = send_away(&mut b, "Work").await else {
            unreachable!()
        };
        b.server.deliver("Work", letter("unseen"));
        let probe = |n| b.server.deliver("INBOX", letter(n));
        probe("second probe");
        b.until("the probe is here", async || {
            b.row("Letter second probe").await.is_some()
        })
        .await;
        if style == Style::Folders {
            // Servers with labels report what happens in all of them.
            assert!(
                b.row("Letter unseen").await.is_none(),
                "nobody has asked for it"
            );
        }

        let called = || {
            b.session
                .timers
                .called
                .load(std::sync::atomic::Ordering::Relaxed)
        };
        let before = called();
        assert!(
            set(
                &b,
                UpdateMailboxReq {
                    synced: Some(true),
                    ..nothing(work)
                }
            )
            .await
            .unwrap()
            .synced
        );
        assert!(
            called() > before,
            "what is to be kept has changed, and nobody looks at what is there"
        );
        b.until("all of it is here", async || {
            shown(&b, work).await.len() == 3
        })
        .await;
        b.settled().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn emptying_deletes_what_was_there_when_the_user_asked() {
    for style in BOTH {
        for name in ["Trash", "Junk"] {
            let mut server = with_letters(style, name, 60);
            server.deliver("INBOX", letter("stays"));
            // Older mail is still on its way, and has to go nevertheless.
            server = server.with(|o| o.page = 20);
            server.fault(Call::Backfill, Fault::Before(ErrorKind::Network));
            let mut b = Bench::idle(server).await;
            b.session.begin().await.unwrap();
            let id = async || {
                let all = b.session.store.stored_mailboxes(b.id).await.unwrap();
                all.into_iter()
                    .find(|m| m.remote.remote_id == name)
                    .map(|m| m.id)
            };
            b.until("the mailboxes are known", async || id().await.is_some())
                .await;
            let id = id().await.unwrap();
            b.until("something is here", async || {
                !shown(&b, id).await.is_empty()
            })
            .await;

            let gate = Arc::new(Notify::new());
            b.server.fault(Call::Apply, Fault::Hold(gate.clone()));
            let emptied = tokio::spawn({
                let s = b.session.clone();
                async move { empty(&s, MailboxRef { mailbox_id: id }).await }
            });
            b.until("the server is asked", async || {
                b.server.count(Call::Apply) == 1
            })
            .await;
            b.server.deliver(name, letter("late"));
            gate.notify_one();
            emptied.await.unwrap().unwrap();
            b.settled().await;
            assert_eq!(b.server.subjects(name), ["Letter late"], "{style:?}");
            assert_eq!(shown(&b, id).await, ["Letter late"]);
            assert_eq!(b.inbox().await, ["Letter stays"]);
        }
        let b = Bench::new(with_letters(style, "INBOX", 1)).await;
        for name in ["INBOX", "Work", "Archive"] {
            let mailbox_id = mailbox(&b, name).await;
            let e = empty(&b.session, MailboxRef { mailbox_id })
                .await
                .unwrap_err();
            assert_eq!(e.kind, ErrorKind::Invalid, "{name}");
        }
        assert_eq!(b.server.count(Call::Apply), 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn emptying_includes_what_is_on_its_way_and_what_is_not_kept_here() {
    for style in BOTH {
        let mut b = Bench::new(with_letters(style, "INBOX", 2)).await;
        let trash = mailbox(&b, "Trash").await;
        let gate = Arc::new(Notify::new());
        b.server.fault(Call::Apply, Fault::Hold(gate.clone()));
        b.act(b.thread("Letter 0").await, Action::Trash).await;
        b.until("it is being moved", async || {
            b.server.count(Call::Apply) == 1
        })
        .await;
        assert_eq!(shown(&b, trash).await, ["Letter 0"]);
        let emptied = tokio::spawn({
            let s = b.session.clone();
            async move { empty(&s, MailboxRef { mailbox_id: trash }).await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        gate.notify_one();
        emptied.await.unwrap().unwrap();
        assert!(shown(&b, trash).await.is_empty(), "{style:?}");
        b.settled().await;
        assert!(b.server.subjects("Trash").is_empty(), "{style:?}");

        // Nobody has ever looked into this one from here.
        send_away(&mut b, "Junk").await;
        for n in 0..3 {
            b.server.deliver("Junk", letter(format!("unknown {n}")));
        }
        empty(
            &b.session,
            MailboxRef {
                mailbox_id: mailbox(&b, "Junk").await,
            },
        )
        .await
        .unwrap();
        assert!(b.server.subjects("Junk").is_empty(), "{style:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn emptying_that_fails_has_deleted_nothing_or_everything() {
    for style in BOTH {
        let mut b = Bench::new(with_letters(style, "Trash", 3)).await;
        let mailbox_id = mailbox(&b, "Trash").await;
        b.server.offline(true);
        let e = empty(&b.session, MailboxRef { mailbox_id })
            .await
            .unwrap_err();
        assert!(
            e.kind == ErrorKind::Network && e.message.contains("connection"),
            "{e:?}"
        );
        assert_eq!(shown(&b, mailbox_id).await.len(), 3);
        b.server.heal();
        b.account().sync_now();
        b.settled().await;
        assert_eq!(b.server.subjects("Trash").len(), 3);
        b.server
            .fault(Call::Apply, Fault::After(ErrorKind::Timeout));
        assert_eq!(
            empty(&b.session, MailboxRef { mailbox_id })
                .await
                .unwrap_err()
                .kind,
            ErrorKind::Timeout
        );
        b.until("the truth is found out", async || {
            shown(&b, mailbox_id).await.is_empty()
        })
        .await;
        b.settled().await;
    }
}

/// Its connections stay open, and nothing comes. Those who sync wait for minutes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_has_fallen_silent_does_not_keep_the_user_waiting() {
    for style in BOTH {
        let b = Bench::new(with_letters(style, "INBOX", 1)).await;
        let silent = |call| b.server.fault(call, Fault::Hold(Arc::new(Notify::new())));
        let asked = b.server.count(Call::Sync);
        silent(Call::Sync);
        b.account().sync_now();
        b.until("the server is asked", async || {
            b.server.count(Call::Sync) > asked
        })
        .await;
        // Nobody can change anything while this goes on.
        let new = in_time("the sync is given up", make(&b, "Boats", None, FOLDER))
            .await
            .unwrap();
        silent(Call::Apply);
        let e = in_time("the change is given up", set(&b, renamed(new.id, "Ships")))
            .await
            .unwrap_err();
        assert!(
            e.kind == ErrorKind::Network && e.message.contains("cannot be reached"),
            "{style:?} {e:?}"
        );
        assert_eq!(
            set(&b, renamed(new.id, "Ships")).await.unwrap().name,
            "Ships",
            "{style:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_drop_box_has_a_trash_of_its_own_on_this_device() {
    let server = with_letters(Style::Labels, "INBOX", 3).with(|o| o.drop_box = true);
    let b = Bench::new(server).await;
    assert_eq!(
        make(&b, "Plans", None, FOLDER).await.unwrap_err().kind,
        ErrorKind::Unsupported
    );
    b.act(b.thread("Letter 0").await, Action::Trash).await;
    let trash = list(&b.session)
        .await
        .unwrap()
        .into_iter()
        .find(|m| m.role == Some(MailboxRole::Trash))
        .unwrap();
    assert_eq!(shown(&b, trash.id).await, ["Letter 0"]);
    b.server.offline(true);
    empty(
        &b.session,
        MailboxRef {
            mailbox_id: trash.id,
        },
    )
    .await
    .unwrap();
    assert!(shown(&b, trash.id).await.is_empty());
    assert_eq!(
        b.inbox().await,
        ["Letter 2", "Letter 1"],
        "the only copy of the others is safe"
    );
    for req in [renamed(trash.id, "Bin"), moved(trash.id, trash.id)] {
        assert_eq!(set(&b, req).await.unwrap_err().kind, ErrorKind::Unsupported);
    }
}
