//! Whatever happens while a mailbox is being deleted, no message may get lost.

use super::*;
use std::time::Duration;

async fn remove(b: &Bench, mailbox_id: MailboxId) -> Result<()> {
    delete(&b.session, MailboxRef { mailbox_id }).await
}
/// "Old" with two others inside of each other, and one next to it that is only called alike.
fn filled(style: Style) -> FakeServer {
    let server = FakeServer::new(style);
    for (name, n) in [
        ("Old", 3),
        ("Old/Inner", 2),
        ("Old/Inner/Core", 1),
        ("Older", 1),
        ("INBOX", 1),
    ] {
        if name != "INBOX" {
            server.create(name);
        }
        for i in 0..n {
            server.deliver_at(
                name,
                letter(format!("{i} of {name}")),
                LONG_AGO + i64::from(i) * 60,
            );
        }
    }
    server
}
/// Every message, by its subject.
fn all_mail(server: &FakeServer) -> Vec<String> {
    everywhere(server)
        .into_iter()
        .map(|(subject, _)| subject)
        .collect()
}
/// Those with a word in their subject, and where they are.
fn places(server: &FakeServer, word: &str) -> BTreeSet<String> {
    everywhere(server)
        .into_iter()
        .filter(|(s, _)| s.contains(word))
        .flat_map(|(_, m)| m)
        .collect()
}
async fn begun(b: &Bench, id: MailboxId) -> (Arc<Notify>, tokio::task::JoinHandle<Result<()>>) {
    let gate = Arc::new(Notify::new());
    b.server.fault(Call::Apply, Fault::Hold(gate.clone()));
    let (s, asked) = (b.session.clone(), b.server.count(Call::Apply));
    let deletion = tokio::spawn(async move { delete(&s, MailboxRef { mailbox_id: id }).await });
    b.until("the server is asked", async || {
        b.server.count(Call::Apply) > asked
    })
    .await;
    (gate, deletion)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_mail_goes_to_trash_and_the_mailboxes_go_away() {
    for style in BOTH {
        // The second time without a trash, which has to be created first.
        for trash in [true, false] {
            let server = filled(style);
            if !trash {
                server.drop_mailbox("Trash");
            }
            let before = all_mail(&server);
            let mut b = Bench::new(server).await;
            let old = mailbox(&b, "Old").await;
            remove(&b, old).await.unwrap();
            b.event("the list has changed", |e| {
                matches!(e, AppEvent::MailboxesChanged).then_some(())
            })
            .await;
            assert!(
                !tree(&b)
                    .await
                    .iter()
                    .any(|n| n.starts_with("Old/") || n == "Old"),
                "{style:?}"
            );
            assert!(tree(&b).await.contains(&"Older".to_owned()));
            b.settled().await;
            assert!(
                !b.server
                    .mailboxes()
                    .iter()
                    .any(|n| n.starts_with("Old/") || n == "Old")
            );
            assert_eq!(all_mail(&b.server), before, "{style:?}");
            assert_eq!(
                places(&b.server, "of Old"),
                ["Older", "Trash"].map(str::to_owned).into()
            );
            assert_eq!(b.subjects(b.role(MailboxRole::Trash)).await.len(), 6);
            // It can be done once only, and does not come back.
            assert_eq!(remove(&b, old).await.unwrap_err().kind, ErrorKind::NotFound);
            b.restart().await;
            b.settled().await;
            assert!(!tree(&b).await.contains(&"Old".to_owned()));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conversation_keeps_its_other_places() {
    let mut b = Bench::new(filled(Style::Labels)).await;
    let (old, inner) = (mailbox(&b, "Old").await, mailbox(&b, "Old/Inner").await);
    let work = mailbox(&b, "Work").await;
    let label = async |subject: &str, mailbox_id| {
        let id = b.row(subject).await.unwrap().id;
        b.act(
            Target::Threads {
                ids: vec![id],
                view: None,
            },
            Action::AddLabel { mailbox_id },
        )
        .await;
    };
    label("Letter 0 of Old", work).await;
    label("Letter 1 of Old", inner).await;
    label("Letter 0 of INBOX", old).await;
    // In Trash, and still with the label.
    let id = b.row("Letter 2 of Old").await.unwrap().id;
    b.act(
        Target::Threads {
            ids: vec![id],
            view: None,
        },
        Action::Trash,
    )
    .await;
    b.settled().await;
    remove(&b, old).await.unwrap();
    b.settled().await;
    let all = everywhere(&b.server);
    let at = |subject: &str| all.iter().find(|m| m.0 == subject).unwrap().1.clone();
    assert_eq!(at("Letter 0 of Old"), ["Work"]);
    assert_eq!(at("Letter 1 of Old"), ["Trash"]);
    assert_eq!(at("Letter 2 of Old"), ["Trash"]);
    assert_eq!(at("Letter 0 of INBOX"), ["INBOX"]);
    assert_eq!(b.server.subjects("Trash").len(), 5);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mail_that_was_never_here_goes_to_trash_as_well() {
    for style in BOTH {
        // Older mail cannot be downloaded, and one mailbox is not kept here.
        let server = FakeServer::new(style).with(|o| o.page = 300);
        server.create("Old/Inner");
        server.create("Old");
        for n in 0..1100 {
            server.deliver_at("Old", letter(n), LONG_AGO + n * 60);
        }
        for _ in 0..200 {
            server.fault(Call::Backfill, Fault::Before(ErrorKind::Permission));
        }
        let mut b = Bench::idle(server).await;
        b.session.begin().await.unwrap();
        let known = async || b.session.store.stored_mailboxes(b.id).await.unwrap().len();
        b.until("the newest are here", async || {
            known().await > 0 && b.row("Letter 1099").await.is_some()
        })
        .await;
        send_away(&mut b, "Old/Inner").await;
        for n in 0..3 {
            b.server
                .deliver("Old/Inner", letter(format!("{n} of Inner")));
        }
        let before = all_mail(&b.server);
        let old = mailbox(&b, "Old").await;
        assert!(shown(&b, old).await.len() < 1100);
        remove(&b, old).await.unwrap();
        assert_eq!(all_mail(&b.server), before, "{style:?}");
        assert_eq!(b.server.subjects("Trash").len(), 1103);
        assert!(!b.server.mailboxes().iter().any(|n| n.starts_with("Old")));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whatever_fails_nothing_is_lost_and_it_can_be_done_again() {
    let before = Fault::Before(ErrorKind::Network);
    let after = Fault::After(ErrorKind::Timeout);
    let refused = Fault::Before(ErrorKind::Permission);
    let mut failed = 0;
    // Three moves, then three mailboxes.
    let every = |call, times: usize| {
        (0..times).flat_map(move |n| [&before, &after, &refused].map(|f| (call, n, f.clone())))
    };
    let some = |faults: Vec<(Call, usize, Fault)>, n: usize| {
        faults.into_iter().step_by(n).collect::<Vec<_>>()
    };
    let applied: Vec<_> = every.clone()(Call::Apply, 6).collect();
    let mut asked: Vec<_> = every(Call::Search, 2).collect();
    asked.extend(applied.iter().cloned());
    for (style, silent_moves, faults) in [
        (Style::Folders, false, asked),
        (Style::Folders, true, some(applied.clone(), 2)),
        (Style::Labels, false, some(applied, 2)),
    ] {
        for (call, at, fault) in faults {
            let server = filled(style).with(|o| o.silent_moves = silent_moves);
            let before = all_mail(&server);
            let mut b = Bench::new(server).await;
            let old = mailbox(&b, "Old").await;
            for _ in 0..at {
                // These do nothing.
                let open = Arc::new(Notify::new());
                open.notify_one();
                b.server.fault(call, Fault::Hold(open));
            }
            b.server.fault(call, fault.clone());
            let what = format!("{style:?}, {silent_moves}, {call:?} {at} meets {fault:?}");
            if let Err(e) = remove(&b, old).await {
                failed += 1;
                assert_eq!(all_mail(&b.server), before, "{what}: {e:?}");
                b.server.heal();
                b.account().sync_now();
                match remove(&b, old).await {
                    // The server had done it, but could not tell.
                    Err(e) if e.kind == ErrorKind::NotFound => {}
                    other => other.unwrap_or_else(|e| panic!("{what}: {e:?}")),
                }
            }
            b.server.heal();
            b.settled().await;
            assert_eq!(all_mail(&b.server), before, "{what}");
            assert_eq!(b.server.subjects("Trash").len(), 6, "{what}");
            assert!(
                !b.server
                    .mailboxes()
                    .iter()
                    .any(|n| n.starts_with("Old/") || n == "Old"),
                "{what}"
            );
        }
    }
    assert!(
        failed > 0,
        "some of these cannot be put right without the user"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_refuses_every_move_keeps_mail_and_mailbox() {
    for style in BOTH {
        let mut b = Bench::new(filled(style)).await;
        let before = everywhere(&b.server);
        for _ in 0..100 {
            b.server
                .fault(Call::Apply, Fault::Before(ErrorKind::Permission));
        }
        let old = mailbox(&b, "Old").await;
        let e = remove(&b, old).await.unwrap_err();
        assert!(e.message.contains("still there"), "{e:?}");
        b.server.heal();
        b.settled().await;
        assert_eq!(everywhere(&b.server), before, "{style:?}");
        assert_eq!(shown(&b, old).await.len(), 3);
        // Nobody keeps it from being changed any more.
        assert_eq!(set(&b, renamed(old, "Kept")).await.unwrap().name, "Kept");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn everything_else_goes_on_while_a_mailbox_is_being_deleted() {
    for style in BOTH {
        let mut b = Bench::new(filled(style)).await;
        let (old, inner, work) = (
            mailbox(&b, "Old").await,
            mailbox(&b, "Old/Inner").await,
            mailbox(&b, "Work").await,
        );
        let (gate, deletion) = begun(&b, old).await;
        // The innermost mailbox comes first, and the server may hear of that before the others are done.
        b.until("the mail is out of sight", async || {
            shown(&b, old).await.is_empty()
        })
        .await;
        // Not twice, and nothing may be put there or taken away.
        for id in [old, inner] {
            assert_eq!(remove(&b, id).await.unwrap_err().kind, ErrorKind::Conflict);
            assert_eq!(
                make(&b, "New", Some(id), FOLDER).await.unwrap_err().kind,
                ErrorKind::Conflict
            );
            assert_eq!(
                set(&b, renamed(id, "New")).await.unwrap_err().kind,
                ErrorKind::Conflict
            );
            assert_eq!(
                set(&b, moved(work, id)).await.unwrap_err().kind,
                ErrorKind::Conflict
            );
        }
        // The user goes on with other things.
        assert_eq!(b.inbox().await, ["Letter 0 of INBOX"]);
        b.act(b.thread("Letter 0 of INBOX").await, Action::Star)
            .await;
        let red = UpdateMailboxReq {
            color: Some("#f00".into()),
            ..nothing(work)
        };
        assert_eq!(set(&b, red).await.unwrap().color.as_deref(), Some("#f00"));
        // And other people send mail there.
        b.server.deliver("Old", letter("late of Old"));
        assert!(!deletion.is_finished());
        gate.notify_one();
        deletion.await.unwrap().unwrap();
        b.settled().await;
        assert_eq!(
            places(&b.server, "late").into_iter().collect::<Vec<_>>(),
            ["Trash"],
            "{style:?}"
        );
        assert!(!b.server.mailboxes().contains(&"Old".to_owned()));
        assert!(
            b.server.messages("INBOX")[0]
                .flags
                .contains(pr_types::Flags::FLAGGED)
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn it_goes_on_without_whoever_asked_but_not_without_the_session() {
    for style in BOTH {
        let mut b = Bench::new(filled(style)).await;
        let before = all_mail(&b.server);
        let core = mailbox(&b, "Old/Inner/Core").await;
        let (gate, deletion) = begun(&b, core).await;
        deletion.abort();
        gate.notify_one();
        b.until("it is gone", async || {
            !b.server.mailboxes().contains(&"Old/Inner/Core".to_owned())
        })
        .await;
        b.settled().await;

        let old = mailbox(&b, "Old").await;
        let (_gate, deletion) = begun(&b, old).await;
        b.restart().await;
        assert_eq!(
            deletion.await.unwrap().unwrap_err().kind,
            ErrorKind::Cancelled
        );
        b.settled().await;
        assert_eq!(all_mail(&b.server), before, "{style:?}");
        remove(&b, old).await.unwrap();
        b.settled().await;
        assert_eq!(all_mail(&b.server), before, "{style:?}");
        assert_eq!(b.server.subjects("Trash").len(), 6);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_connection_nothing_is_moved() {
    for style in BOTH {
        let mut b = Bench::new(filled(style)).await;
        let old = mailbox(&b, "Old").await;
        b.server.offline(true);
        let e = tokio::time::timeout(Duration::from_secs(10), remove(&b, old))
            .await
            .unwrap()
            .unwrap_err();
        assert!(
            e.kind == ErrorKind::Network && e.message.contains("connection"),
            "{e:?}"
        );
        assert_eq!(shown(&b, old).await.len(), 3, "{style:?}");
        assert_eq!(b.session.store.queued_operations(None).await.unwrap(), 0);

        // It breaks when the mail is on its way.
        b.server.heal();
        b.account().sync_now();
        b.settled().await;
        let (gate, deletion) = begun(&b, old).await;
        b.server.offline(true);
        gate.notify_one();
        let e = deletion.await.unwrap().unwrap_err();
        assert!(
            e.kind == ErrorKind::Network && e.message.contains("Trash"),
            "{e:?}"
        );
        b.server.heal();
        b.account().sync_now();
        b.settled().await;
        remove(&b, old).await.unwrap();
        b.settled().await;
        assert_eq!(b.server.subjects("Trash").len(), 6, "{style:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mark_is_taken_off_and_the_mail_stays_where_it_is() {
    let mut b = Bench::new(with_letters(Style::Folders, "INBOX", 2)).await;
    let label = make(&b, "To do", None, LABEL).await.unwrap().id;
    for subject in ["Letter 0", "Letter 1"] {
        b.act(
            b.thread(subject).await,
            Action::AddLabel { mailbox_id: label },
        )
        .await;
    }
    // Not even sent yet.
    remove(&b, label).await.unwrap();
    b.settled().await;
    assert!(b.server.subjects("kw:to_do").is_empty());
    assert!(
        b.server
            .messages("INBOX")
            .iter()
            .all(|m| m.keywords.is_empty())
    );
    assert_eq!(b.inbox().await.len(), 2);
    assert!(!tree(&b).await.contains(&"To do".to_owned()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_account_needs_cannot_be_deleted() {
    for style in BOTH {
        let mut b = Bench::new(filled(style)).await;
        let before = everywhere(&b.server);
        for name in ["INBOX", "Archive", "Trash", "Sent"] {
            assert_eq!(
                remove(&b, mailbox(&b, name).await).await.unwrap_err().kind,
                ErrorKind::Invalid,
                "{name}"
            );
        }
        // One of them is inside.
        let (old, inner) = (mailbox(&b, "Old").await, mailbox(&b, "Old/Inner").await);
        set(
            &b,
            UpdateMailboxReq {
                role: Some(MailboxRole::Archive),
                ..nothing(inner)
            },
        )
        .await
        .unwrap();
        assert_eq!(remove(&b, old).await.unwrap_err().kind, ErrorKind::Invalid);
        assert_eq!(
            remove(&b, MailboxId(987_654)).await.unwrap_err().kind,
            ErrorKind::NotFound
        );
        b.settled().await;
        assert_eq!(b.server.count(Call::Apply), 0);
        assert_eq!(everywhere(&b.server), before);

        // Somebody else was faster.
        let work = mailbox(&b, "Work").await;
        b.server.offline(true);
        b.server.drop_mailbox("Work");
        b.server.heal();
        match remove(&b, work).await {
            Ok(()) => {}
            Err(e) => assert_eq!(e.kind, ErrorKind::NotFound),
        }
        b.settled().await;
    }
}
