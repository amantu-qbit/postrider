//! What the user does, and whether it happens exactly once.

use crate::client::*;
use bytes::Bytes;
use pr_graph::mock::{Fault, GraphServer, Trouble};
use pr_types::*;
use std::time::Duration;

fn id(id: &str) -> RemoteRef {
    RemoteRef::Id(id.to_owned())
}

fn refs(ids: &[String]) -> Vec<RemoteRef> {
    ids.iter().map(|i| id(i)).collect()
}

/// Every message must have been dealt with.
#[track_caller]
fn all_done(outcome: &OpOutcome) {
    assert!(
        outcome.failed.is_empty() && outcome.missing.is_empty(),
        "{outcome:?}"
    );
}

async fn apply(client: &Client, op: RemoteOp<'_>) -> OpOutcome {
    client.graph.apply(op, false).await.unwrap()
}

#[tokio::test]
async fn flags() {
    let (server, client) = inbox_with(45).await;
    client.settle().await.unwrap();
    let ids = client.ids("inbox");
    let m = &client.mailbox;
    server.requests();
    all_done(
        &apply(
            &client,
            RemoteOp::SetFlags {
                refs: refs(&ids),
                add: Flags::SEEN,
                remove: Flags::empty(),
            },
        )
        .await,
    );
    let requests = server.requests();
    assert_eq!(
        requests.iter().filter(|r| !r.starts_with(' ')).count(),
        3,
        "twenty at a time: {requests:#?}"
    );
    assert!(m.messages("inbox").iter().all(|i| i.read));

    let (add, remove) = (Flags::FLAGGED | Flags::ANSWERED, Flags::SEEN);
    all_done(
        &apply(
            &client,
            RemoteOp::SetFlags {
                refs: refs(&ids[..2]),
                add,
                remove,
            },
        )
        .await,
    );
    let item = m.message(&ids[1]).unwrap();
    assert_eq!(
        (item.read, item.flagged, item.last_verb),
        (false, true, Some(102))
    );
    let forwarded = RemoteOp::SetFlags {
        refs: refs(&ids[2..3]),
        add: Flags::FORWARDED,
        remove: Flags::empty(),
    };
    all_done(&apply(&client, forwarded).await);
    assert_eq!(m.message(&ids[2]).unwrap().last_verb, Some(104));
    client.poll().await.unwrap();
    client.assert_same();

    // Somebody else has deleted one of them.
    m.delete(&ids[5]);
    let op = RemoteOp::SetFlags {
        refs: refs(&ids[4..7]),
        add: Flags::FLAGGED,
        remove: Flags::empty(),
    };
    let outcome = apply(&client, op).await;
    assert_eq!(outcome.missing, [id(&ids[5])]);
    assert!(m.message(&ids[4]).unwrap().flagged && m.message(&ids[6]).unwrap().flagged);

    // The service has too much to do, for some of them and then for all.
    server.fail(Fault::throttled("PATCH", &ids[8][..30], 0).times(2));
    server.fail(Fault::throttled("POST", "/$batch", 1).after(1));
    let op = RemoteOp::SetFlags {
        refs: refs(&ids[8..40]),
        add: Flags::FLAGGED,
        remove: Flags::empty(),
    };
    all_done(&apply(&client, op).await);
    assert!(ids[8..40].iter().all(|i| m.message(i).unwrap().flagged));

    // A client that may not write down that a message was answered can still mark it as read.
    server.quirks(|q| q.no_verb = true);
    let op = RemoteOp::SetFlags {
        refs: refs(&ids[41..43]),
        add: Flags::ANSWERED | Flags::FLAGGED,
        remove: Flags::empty(),
    };
    all_done(&apply(&client, op).await);
    assert!(m.message(&ids[41]).unwrap().flagged);
    assert_lawful(&server);
}

#[tokio::test]
async fn nobody_is_told_that_a_message_was_read() {
    let (server, client) = inbox_with(1).await;
    let raw = mail(7).replace(
        "Subject:",
        "Disposition-Notification-To: spy@else.example\r\nSubject:",
    );
    let curious = client.mailbox.deliver(raw);
    let op = RemoteOp::SetFlags {
        refs: vec![id(&curious)],
        add: Flags::SEEN,
        remove: Flags::empty(),
    };
    all_done(&apply(&client, op).await);
    assert!(client.mailbox.message(&curious).unwrap().read);
    assert!(server.receipts().is_empty());
    assert_lawful(&server);
}

#[tokio::test]
async fn labels() {
    let (server, client) = inbox_with(3).await;
    client.settle().await.unwrap();
    let ids = client.ids("inbox");
    let m = &client.mailbox;
    m.set_categories(&ids[0], &["Keep", "Go"]);
    let op = |ids: &[String]| RemoteOp::SetLabels {
        refs: refs(ids),
        add: vec!["kw:New one".into()],
        remove: vec!["kw:go".into()],
    };
    all_done(&apply(&client, op(&ids)).await);
    assert_eq!(m.message(&ids[0]).unwrap().categories, ["Keep", "New one"]);
    assert_eq!(m.message(&ids[1]).unwrap().categories, ["New one"]);
    let version = m.message(&ids[0]).unwrap().version;
    all_done(&apply(&client, op(&ids)).await);
    assert_eq!(
        m.message(&ids[0]).unwrap().version,
        version,
        "nothing is written when nothing changes"
    );
    client.poll().await.unwrap();
    client.assert_same();

    // Somebody adds a category between our reading and our writing.
    for respected in [true, false] {
        server.quirks(|q| q.no_if_match = !respected);
        let hold = std::sync::Arc::new(tokio::sync::Notify::new());
        m.set_categories(&ids[2], &["Mine"]);
        server.fail(Fault::new(
            "PATCH",
            "/me/messages",
            Trouble::Hold(hold.clone()),
        ));
        let change = apply(&client, op(&ids[2..]));
        let other = async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            m.set_categories(&ids[2], &["Mine", "Theirs"]);
            hold.notify_waiters();
        };
        let (outcome, ()) = tokio::join!(change, other);
        all_done(&outcome);
        let after = m.message(&ids[2]).unwrap().categories;
        // Without versions there is no way to notice it.
        assert_eq!(
            after,
            if respected {
                vec!["Mine", "Theirs", "New one"]
            } else {
                vec!["Mine", "New one"]
            }
        );
    }

    // On the list, with a colour.
    let op = || RemoteOp::CreateMailbox {
        name: "Taxes".into(),
        parent: None,
        kind: MailboxKind::Label,
    };
    let made = apply(&client, op()).await.mailbox.unwrap();
    assert_eq!(
        (made.remote_id.as_str(), made.kind),
        ("kw:Taxes", MailboxKind::Label)
    );
    assert!(made.color.unwrap().starts_with('#'));
    apply(&client, op()).await;
    assert_eq!(
        m.categories().iter().filter(|(n, _)| n == "Taxes").count(),
        1
    );
    let delete = |label: &str| RemoteOp::DeleteMailbox {
        mailbox: label.into(),
    };
    let e = client
        .graph
        .apply(delete("kw:New one"), false)
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid, "there are messages with it");
    apply(&client, delete("kw:Taxes")).await;
    assert!(!m.categories().iter().any(|(n, _)| n == "Taxes"));
    assert_lawful(&server);
}

#[tokio::test]
async fn moving_and_copying() {
    let (server, client) = inbox_with(6).await;
    client.settle().await.unwrap();
    let ids = client.ids("inbox");
    let m = &client.mailbox;
    let (inbox, archive) = (m.folder("inbox"), m.folder("archive"));
    let op = |some: &[String]| RemoteOp::Move {
        refs: refs(some),
        from: inbox.clone(),
        to: archive.clone(),
    };
    let outcome = apply(&client, op(&ids[..2])).await;
    all_done(&outcome);
    assert!(outcome.moved.is_empty(), "the ids stay");
    assert_eq!(m.message(&ids[0]).unwrap().folder, archive);

    // The answer is lost, and the engine asks again.
    server.fail(Fault::new("POST", "/$batch", Trouble::BreakAfter).after(1));
    let e = client.graph.apply(op(&ids[2..4]), false).await;
    if let Err(e) = &e {
        assert!(e.is_transient(), "{e:?}");
    }
    all_done(&client.graph.apply(op(&ids[2..4]), true).await.unwrap());
    assert_eq!(m.messages("archive").len(), 4);

    // It is in a third folder by now.
    m.move_to(&ids[4], "junkemail");
    let outcome = apply(&client, op(&ids[4..5])).await;
    assert_eq!(outcome.missing, [id(&ids[4])]);
    assert_eq!(m.message(&ids[4]).unwrap().folder, m.folder("junkemail"));

    let copy = |some: &[String]| RemoteOp::Copy {
        refs: refs(some),
        to: archive.clone(),
    };
    all_done(&apply(&client, copy(&ids[5..])).await);
    // It has worked, but we do not know.
    all_done(&client.graph.apply(copy(&ids[5..]), true).await.unwrap());
    assert_eq!(m.messages("archive").len(), 5);
    client.poll().await.unwrap();
    client.assert_same();
    assert_lawful(&server);
}

#[tokio::test]
async fn deleting_for_good() {
    for no_permanent_delete in [false, true] {
        for delete_moves in [true, false] {
            let (server, client) = inbox_with(24).await;
            server.quirks(|q| {
                (q.no_permanent_delete, q.delete_moves) = (no_permanent_delete, delete_moves)
            });
            client.settle().await.unwrap();
            let ids = client.ids("inbox");
            let m = &client.mailbox;
            m.delete(&ids[3]);
            // Refused for one that is there, and for one that has gone at this moment.
            let refused = |i: usize| {
                let method = if no_permanent_delete {
                    "DELETE"
                } else {
                    "POST"
                };
                Fault::status(method, &ids[i][..30], 403, "ErrorCannotDeleteObject")
            };
            server.fail(refused(5));
            let outcome = apply(
                &client,
                RemoteOp::Delete {
                    refs: refs(&ids[..23]),
                },
            )
            .await;
            assert!(outcome.missing.is_empty());
            assert_eq!(outcome.failed.len(), 1, "{outcome:?}");
            assert_eq!(
                (&outcome.failed[0].0, outcome.failed[0].1.kind),
                (&id(&ids[5]), ErrorKind::Permission)
            );
            assert_eq!(m.messages("inbox").len(), 2);
            assert!(m.messages("deleteditems").is_empty());
            all_done(
                &client
                    .graph
                    .apply(
                        RemoteOp::Delete {
                            refs: refs(&ids[..3]),
                        },
                        true,
                    )
                    .await
                    .unwrap(),
            );
            client.poll().await.unwrap();
            client.assert_same();
            assert_lawful(&server);
        }
    }
}

#[tokio::test]
async fn emptying_a_folder() {
    let (server, client) = inbox_with(0).await;
    let m = client.mailbox.clone();
    for n in 0..450 {
        m.store("deleteditems", mail(n), NOON - n as i64);
    }
    let trash = m.folder("deleteditems");
    // What has come since the user pressed the button stays.
    let until = NOON - 10;
    let stubborn = m.messages("deleteditems")[100].id.clone();
    server.fail(Fault::status("POST", &stubborn[..30], 403, "ErrorCannotDeleteObject").times(50));
    let op = || RemoteOp::EmptyMailbox {
        mailbox: trash.clone(),
        received_until: until,
        last_uid: None,
    };
    let outcome = apply(&client, op()).await;
    assert_eq!(outcome.failed.len(), 1);
    let left = m.messages("deleteditems");
    assert_eq!(left.len(), 11);
    assert!(
        left.iter()
            .all(|i| i.received_at > until || i.id == stubborn)
    );
    assert_lawful(&server);
}

#[tokio::test]
async fn folders() {
    let (server, client) = inbox_with(1).await;
    client.list().await.unwrap();
    let m = &client.mailbox;
    let create = |name: &str, parent: Option<String>| RemoteOp::CreateMailbox {
        name: name.into(),
        parent,
        kind: MailboxKind::Folder,
    };
    let a = apply(&client, create("Work", None)).await.mailbox.unwrap();
    assert_eq!(
        (a.path.as_slice(), a.can_delete),
        (&["Work".to_owned()][..], true)
    );
    let b = apply(&client, create("2026", Some(a.remote_id.clone())))
        .await
        .mailbox
        .unwrap();
    assert_eq!(b.path, ["Work", "2026"]);
    assert_eq!(b.parent.as_deref(), Some(a.remote_id.as_str()));
    // Again, because the answer to the first attempt was lost.
    let again = client
        .graph
        .apply(create("Work", None), true)
        .await
        .unwrap()
        .mailbox
        .unwrap();
    assert_eq!(again.remote_id, a.remote_id);

    let rename = |mailbox: &str, name: &str, parent| RemoteOp::RenameMailbox {
        mailbox: mailbox.into(),
        name: name.into(),
        parent,
    };
    apply(&client, rename(&b.remote_id, "2027", Some(None))).await;
    assert!(m.folders("msgfolderroot").contains(&"2027".to_owned()));
    apply(
        &client,
        rename(&b.remote_id, "2028", Some(Some(a.remote_id.clone()))),
    )
    .await;
    assert_eq!(m.folders("Work"), ["2028"]);
    let delete = |id: &str| RemoteOp::DeleteMailbox { mailbox: id.into() };
    let kind = |r: Result<OpOutcome>| r.unwrap_err().kind;
    assert_eq!(
        kind(client.graph.apply(delete(&a.remote_id), false).await),
        ErrorKind::Invalid,
        "it has a folder"
    );
    m.store("Work/2028", mail(1), NOON);
    assert_eq!(
        kind(client.graph.apply(delete(&b.remote_id), false).await),
        ErrorKind::Invalid,
        "it has a message"
    );
    m.delete(&m.messages("Work/2028")[0].id);
    apply(&client, delete(&b.remote_id)).await;
    apply(&client, delete(&a.remote_id)).await;
    apply(&client, delete(&a.remote_id)).await;
    assert!(!m.folders("msgfolderroot").contains(&"Work".to_owned()));
    let inbox = m.folder("inbox");
    assert_eq!(
        kind(client.graph.apply(delete(&inbox), false).await),
        ErrorKind::Invalid
    );
    assert_eq!(
        kind(client.graph.apply(rename(&inbox, "X", None), false).await),
        ErrorKind::Invalid
    );
    client.settle().await.unwrap();
    client.assert_same();
    assert_lawful(&server);
}

fn draft(n: usize, version: usize) -> Bytes {
    format!(
        "From: me@here.example\r\nTo: you@else.example\r\nBcc: quiet@else.example\r\nSubject: Draft {n}\r\n\
         Message-ID: <d{n}.{version}@here.example>\r\nMIME-Version: 1.0\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\r\nVersion {version}\r\n"
    )
    .into()
}

async fn store_draft(
    client: &Client,
    message: &Bytes,
    message_id: &str,
    replace: Option<(RemoteRef, Option<String>)>,
    retry: bool,
) -> Result<OpOutcome> {
    let op = RemoteOp::Append {
        mailbox: client.mailbox.folder("drafts"),
        message,
        flags: Flags::DRAFT | Flags::SEEN,
        received_at: None,
        message_id: message_id.into(),
        replace,
    };
    client.graph.apply(op, retry).await
}

/// What the store has as the revision of a draft.
async fn revision(client: &Client, r: &RemoteRef) -> Option<String> {
    let found = client
        .graph
        .fetch_messages(std::slice::from_ref(r))
        .await
        .unwrap();
    assert!(found[0].flags.set.contains(Flags::DRAFT));
    found[0].revision.clone()
}

#[tokio::test]
async fn drafts() {
    let (server, client) = inbox_with(0).await;
    client.settle().await.unwrap();
    let m = &client.mailbox;
    let first = store_draft(&client, &draft(1, 1), "d1.1@here.example", None, false)
        .await
        .unwrap()
        .created
        .unwrap();
    let stored = &m.messages("drafts")[0];
    assert_eq!(
        (id(&stored.id), stored.raw.clone()),
        (first.clone(), draft(1, 1))
    );
    assert_eq!(
        (stored.draft, stored.read, stored.bcc.as_slice()),
        (true, true, &["quiet@else.example".to_owned()][..])
    );

    // The next version takes its place.
    let old = revision(&client, &first).await;
    assert!(old.is_some());
    let replace = Some((first.clone(), old));
    let outcome = store_draft(&client, &draft(1, 2), "d1.2@here.example", replace, false)
        .await
        .unwrap();
    all_done(&outcome);
    let second = outcome.created.unwrap();
    assert_eq!(
        m.messages("drafts")
            .iter()
            .map(|d| id(&d.id))
            .collect::<Vec<_>>(),
        std::slice::from_ref(&second)
    );

    // Somebody has written in it on another device: both stay.
    let old = revision(&client, &second).await;
    let RemoteRef::Id(raw) = &second else {
        unreachable!()
    };
    m.rewrite(raw, draft(1, 7));
    let outcome = store_draft(
        &client,
        &draft(1, 3),
        "d1.3@here.example",
        Some((second, old)),
        false,
    )
    .await
    .unwrap();
    assert_eq!(outcome.failed[0].1.kind, ErrorKind::Conflict);
    assert_eq!(m.messages("drafts").len(), 2);

    // It has disappeared, which is as good as replaced.
    let third = outcome.created.unwrap();
    let RemoteRef::Id(raw) = &third else {
        unreachable!()
    };
    let old = revision(&client, &third).await;
    m.delete(raw);
    let outcome = store_draft(
        &client,
        &draft(1, 4),
        "d1.4@here.example",
        Some((third.clone(), old)),
        false,
    )
    .await
    .unwrap();
    all_done(&outcome);
    client.poll().await.unwrap();
    client.assert_same();
    assert_lawful(&server);
}

/// Before anybody has told which version the server has: a draft can be saved again within seconds.
#[tokio::test]
async fn what_others_have_made_of_a_draft_stays_even_if_nobody_has_looked_since() {
    let (server, client) = inbox_with(0).await;
    let m = &client.mailbox;
    let work = m.add_folder("msgfolderroot", "Work");
    type Change<'a> = &'a dyn Fn(&str);
    let others: [(&str, Change<'_>); 3] = [
        ("written in", &|id| m.rewrite(id, draft(9, 9))),
        ("filed", &|id| m.move_to(id, &work)),
        ("sent", &|id| m.move_to(id, "sentitems")),
    ];
    for (what, other) in others {
        // The files of the second are sent on their own, so nobody says which version comes out.
        for size in [0, 3_100_000] {
            let id = |v: usize| format!("{}.{size}.{v}@here.example", what.replace(' ', "-"));
            let version = |v: usize| {
                let header = format!(
                    "From: me@here.example\r\nTo: you@else.example\r\nBcc: quiet@else.example\r\n\
                     Subject: Draft\r\nMessage-ID: <{}>\r\n",
                    id(v)
                );
                with_files(&header, if size == 0 { &[] } else { &[3_100_000] })
            };
            let save = async |v: usize, old: Option<&RemoteRef>| {
                let replace = old.map(|r| (r.clone(), None));
                store_draft(&client, &version(v), &id(v), replace, false)
                    .await
                    .unwrap()
            };
            let first = save(1, None).await.created.unwrap();
            // Nothing has happened, so it is replaced.
            let stored = save(2, Some(&first)).await;
            all_done(&stored);
            let second = stored.created.unwrap();
            let RemoteRef::Id(raw) = &second else {
                unreachable!()
            };
            other(raw);
            let stored = save(3, Some(&second)).await;
            let [(failed, e)] = &stored.failed[..] else {
                panic!("{what}, {size}: {stored:?}")
            };
            assert_eq!(
                (failed, e.kind),
                (&second, ErrorKind::Conflict),
                "{what}, {size}"
            );
            assert!(m.message(raw).is_some(), "{what}, {size}");
        }
    }
    assert_lawful(&server);
}

/// The user withdraws a draft, or has sent it from here, and another device was faster.
#[tokio::test]
async fn only_what_is_still_a_draft_is_deleted_as_one() {
    // The service may not know the function that deletes for good, or not compare versions.
    for (no_permanent_delete, no_if_match) in [(false, false), (true, false), (false, true)] {
        let (server, client) = inbox_with(0).await;
        server.quirks(|q| {
            (q.no_permanent_delete, q.no_if_match) = (no_permanent_delete, no_if_match);
            q.delete_moves = true;
        });
        let m = &client.mailbox;
        let work = m.add_folder("msgfolderroot", "Work");
        let mut drafts = Vec::new();
        for n in 0..6 {
            let name = format!("d{n}.1@here.example");
            let stored = store_draft(&client, &draft(n, 1), &name, None, false).await;
            let r = stored.unwrap().created.unwrap();
            let revision = revision(&client, &r).await;
            assert!(revision.is_some());
            drafts.push((r, revision));
        }
        let raw = |n: usize| match &drafts[n].0 {
            RemoteRef::Id(id) => id.clone(),
            other => panic!("{other:?}"),
        };
        m.move_to(&raw(1), "sentitems");
        m.move_to(&raw(2), &work);
        m.rewrite(&raw(3), draft(9, 9));
        m.delete(&raw(4));
        let op = || RemoteOp::DeleteDrafts {
            mailbox: m.folder("drafts"),
            drafts: drafts.clone(),
        };
        for retry in [false, true] {
            let outcome = client.graph.apply(op(), retry).await.unwrap();
            let failed: Vec<_> = outcome.failed.iter().map(|(r, e)| (r, e.kind)).collect();
            let expected = [1, 2, 3].map(|n: usize| (&drafts[n].0, ErrorKind::Conflict));
            assert_eq!(failed, expected);
            assert!(outcome.missing.is_empty(), "ids do not change");
        }
        let there = |n: usize| m.message(&raw(n)).is_some();
        assert_eq!(
            [0, 1, 2, 3, 4, 5].map(there),
            [false, true, true, true, false, false]
        );
        assert!(m.messages("deleteditems").is_empty());
        assert_lawful(&server);
    }
}

/// Without a function that deletes for good, a draft goes to the deleted ones first. If the second step fails, the next
/// attempt has to know that nobody else has thrown it away.
#[tokio::test]
async fn a_draft_that_was_deleted_halfway_does_not_stay_in_the_trash() {
    let (server, client) = inbox_with(0).await;
    server.quirks(|q| (q.no_permanent_delete, q.delete_moves) = (true, true));
    let m = &client.mailbox;
    let mut drafts = Vec::new();
    for n in 0..2 {
        let name = format!("d{n}.1@here.example");
        let stored = store_draft(&client, &draft(n, 1), &name, None, false).await;
        drafts.push((stored.unwrap().created.unwrap(), None));
    }
    let RemoteRef::Id(first) = &drafts[0].0 else {
        unreachable!()
    };
    let RemoteRef::Id(second) = &drafts[1].0 else {
        unreachable!()
    };
    let op = |n: usize| RemoteOp::DeleteDrafts {
        mailbox: m.folder("drafts"),
        drafts: vec![drafts[n].clone()],
    };
    let fault = Fault::status("DELETE", &first[..30], 403, "ErrorItemSave");
    server.fail(fault.after(1));
    let outcome = client.graph.apply(op(0), false).await;
    assert!(outcome.is_err() || !outcome.unwrap().failed.is_empty());
    assert_eq!(m.messages("deleteditems").len(), 1);
    all_done(&client.graph.apply(op(0), true).await.unwrap());
    assert!(m.message(first).is_none());
    // Thrown away by somebody else.
    m.move_to(second, "deleteditems");
    let outcome = client.graph.apply(op(1), true).await.unwrap();
    assert_eq!(outcome.failed[0].1.kind, ErrorKind::Conflict);
    assert!(m.message(second).is_some());
    assert_lawful(&server);
}

/// The version that was looked at goes along with the deletion, and a service that refuses it nevertheless is
/// believed only once.
#[tokio::test]
async fn a_draft_is_looked_at_again_if_its_version_is_refused() {
    for (times, versions) in [(1, true), (2, false)] {
        let (server, client) = inbox_with(0).await;
        let stored = store_draft(&client, &draft(1, 1), "d1.1@here.example", None, false).await;
        let r = stored.unwrap().created.unwrap();
        let refused = Fault::status("POST", "permanentDelete", 412, "ErrorIrresolvableConflict");
        server.fail(refused.times(times));
        server.requests();
        let op = RemoteOp::DeleteDrafts {
            mailbox: client.mailbox.folder("drafts"),
            drafts: vec![(r, None)],
        };
        all_done(&apply(&client, op).await);
        assert!(client.mailbox.messages("drafts").is_empty(), "{versions}");
        assert_lawful(&server);
    }
}

#[tokio::test]
async fn a_draft_whose_answer_was_lost_is_stored_once() {
    let (server, client) = inbox_with(0).await;
    let m = &client.mailbox;
    let first = store_draft(&client, &draft(1, 1), "d1.1@here.example", None, false)
        .await
        .unwrap()
        .created
        .unwrap();
    let replace = || Some((first.clone(), None));
    server.fail(Fault::new("POST", "/me/messages", Trouble::BreakAfter));
    let e = store_draft(&client, &draft(1, 2), "d1.2@here.example", replace(), false)
        .await
        .unwrap_err();
    assert!(e.is_transient(), "{e:?}");
    assert_eq!(m.messages("drafts").len(), 2);
    let outcome = store_draft(&client, &draft(1, 2), "d1.2@here.example", replace(), true)
        .await
        .unwrap();
    all_done(&outcome);
    let left = m.messages("drafts");
    assert_eq!((left.len(), id(&left[0].id)), (1, outcome.created.unwrap()));
    assert_eq!(left[0].raw, draft(1, 2));
    assert_lawful(&server);
}

#[tokio::test]
async fn a_draft_for_a_service_with_ideas_of_its_own() {
    let (server, client) = inbox_with(0).await;
    server.quirks(|q| (q.mime_without_bcc, q.own_message_ids) = (true, false));
    store_draft(&client, &draft(1, 1), "d1.1@here.example", None, false)
        .await
        .unwrap();
    let stored = &client.mailbox.messages("drafts")[0];
    assert_eq!(
        stored.bcc,
        ["quiet@else.example"],
        "the hidden recipients are not lost"
    );
    assert_lawful(&server);
}

/// Whoever goes on writing on another day still sees whom it is to go to in secret.
#[tokio::test]
async fn hidden_recipients_of_a_draft_come_back() {
    let header = |id: &str| {
        format!(
            "From: me@here.example\r\nTo: you@else.example\r\nBcc: \"Quiet, Ann\" <quiet@else.example>,\r\n \
             =?utf-8?q?M=C3=BCller?= <m@else.example>, third@else.example\r\nSubject: S\r\n\
             Message-ID: <{id}>\r\n"
        )
    };
    for mime_without_bcc in [false, true] {
        let (server, client) = inbox_with(0).await;
        server.quirks(|q| q.mime_without_bcc = mime_without_bcc);
        client.settle().await.unwrap();
        for (id, size) in [
            ("small@here.example", 10),
            ("large@here.example", 4_000_000),
        ] {
            let message = with_files(&header(id), &[size]);
            let stored = store_draft(&client, &message, id, None, false).await;
            all_done(&stored.unwrap());
        }
        client.poll().await.unwrap();
        let rows = client.rows();
        assert_eq!(rows.len(), 2);
        for row in rows.values() {
            let bcc = headers(&row.message).bcc;
            let shown = bcc.iter().map(|a| (a.name.as_deref(), a.email.as_str()));
            assert_eq!(
                shown.collect::<Vec<_>>(),
                [
                    (Some("Quiet, Ann"), "quiet@else.example"),
                    (Some("M\u{fc}ller"), "m@else.example"),
                    (None, "third@else.example"),
                ]
            );
        }
        assert_lawful(&server);
    }
}

/// A message with files of these sizes.
pub fn with_files(header: &str, sizes: &[usize]) -> Bytes {
    use base64::Engine as _;
    let mut out = format!(
        "{header}MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"mixed\"\r\n\r\n\
         --mixed\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>Look at this</p>\r\n"
    );
    for (n, size) in sizes.iter().enumerate() {
        out += &format!(
            "--mixed\r\nContent-Type: application/octet-stream\r\nContent-Transfer-Encoding: base64\r\n\
             Content-Disposition: attachment; filename=\"file {n}.bin\"\r\n\r\n"
        );
        let data: Vec<u8> = (0..*size).map(|i| (i * 7 + n) as u8).collect();
        for line in base64::engine::general_purpose::STANDARD
            .encode(data)
            .as_bytes()
            .chunks(76)
        {
            out += std::str::from_utf8(line).unwrap();
            out += "\r\n";
        }
    }
    (out + "--mixed--\r\n").into()
}

/// The names and the content of the files in a message.
pub fn files_in(raw: &[u8]) -> Vec<(String, Vec<u8>)> {
    let parsed = pr_mime::parse_message(raw);
    let files = parsed
        .parts
        .iter()
        .filter(|p| p.role == PartRole::Attachment);
    files
        .map(|p| {
            (
                p.name.clone().unwrap_or_default(),
                pr_mime::part_bytes(raw, &p.id).unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_draft_with_large_files() {
    let (server, client) = inbox_with(0).await;
    let header = "From: me@here.example\r\nTo: you@else.example\r\nSubject: Large\r\nMessage-ID: <large@here.example>\r\n";
    let message = with_files(header, &[100, 9_000_000, 3_100_000, 2_000_000]);
    // Pieces get lost on the way, and one arrives although the answer does not.
    server.fail(Fault::new("PUT", "/upload", Trouble::BreakBefore));
    server.fail(Fault::new("PUT", "/upload", Trouble::BreakAfter).after(1));
    let outcome = store_draft(&client, &message, "large@here.example", None, false)
        .await
        .unwrap();
    all_done(&outcome);
    let stored = client.mailbox.messages("drafts");
    assert_eq!(stored.len(), 1);
    assert_eq!(
        pr_mime::parse_headers(&stored[0].raw).message_id.as_deref(),
        Some("large@here.example")
    );
    let mut files = files_in(&stored[0].raw);
    files.sort();
    let mut expected = files_in(&message);
    expected.sort();
    assert!(
        files == expected,
        "{:?}",
        files.iter().map(|(n, d)| (n, d.len())).collect::<Vec<_>>()
    );
    assert_lawful(&server);

    // It is found by its name if the answer to the last request was lost.
    let again = store_draft(&client, &message, "large@here.example", None, true)
        .await
        .unwrap();
    assert_eq!(again.created, outcome.created);

    // One that was interrupted half-way is not taken for the whole, and does not stay.
    let message: Bytes = String::from_utf8(message.to_vec())
        .unwrap()
        .replace("large@here", "other@here")
        .into();
    server.requests();
    server.fail(Fault::new(
        "PUT",
        "/upload",
        Trouble::Hold(std::sync::Arc::default()),
    ));
    tokio::select! {
        _ = store_draft(&client, &message, "other@here.example", None, false) => panic!("it cannot be done"),
        () = seen(&server, "PUT (upload)") => {}
    }
    assert_eq!(client.mailbox.messages("drafts").len(), 2);
    store_draft(&client, &message, "other@here.example", None, true)
        .await
        .unwrap();
    let stored = client.mailbox.messages("drafts");
    assert_eq!(stored.len(), 2);
    assert!(stored.iter().all(|d| files_in(&d.raw).len() == 4));
    assert_lawful(&server);
}

#[tokio::test]
async fn a_file_of_which_nobody_knows_whether_it_has_arrived() {
    let (server, client) = inbox_with(0).await;
    let header = "From: me@here.example\r\nSubject: Large\r\nMessage-ID: <large@here.example>\r\n";
    let message = with_files(header, &[5_000_000]);
    server.fail(Fault::new("PUT", "/upload", Trouble::BreakAfter).after(1));
    let e = store_draft(&client, &message, "large@here.example", None, false)
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Network, "it can be tried again");
    assert!(client.mailbox.messages("drafts").is_empty());
    store_draft(&client, &message, "large@here.example", None, true)
        .await
        .unwrap();
    assert_eq!(
        files_in(&client.mailbox.messages("drafts")[0].raw),
        files_in(&message)
    );
    assert_lawful(&server);
}

#[tokio::test]
async fn a_signed_draft_is_not_taken_apart() {
    let (server, client) = inbox_with(0).await;
    let body = "x".repeat(4_000_000);
    let signed = format!(
        "From: me@here.example\r\nSubject: S\r\nMessage-ID: <s@here.example>\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/signed; micalg=pgp-sha256; protocol=\"application/pgp-signature\"; boundary=s\r\n\r\n\
         --s\r\nContent-Type: text/plain\r\n\r\n{body}\r\n--s\r\n\
         Content-Type: application/pgp-signature\r\n\r\nx\r\n--s--\r\n"
    );
    let e = store_draft(&client, &signed.into(), "s@here.example", None, false)
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
    assert!(client.mailbox.messages("drafts").is_empty());
    assert_lawful(&server);
}

async fn import(
    client: &Client,
    folder: &str,
    message: &Bytes,
    name: &str,
    retry: bool,
) -> Result<OpOutcome> {
    let op = RemoteOp::Append {
        mailbox: client.mailbox.folder(folder),
        message,
        flags: Flags::SEEN | Flags::FLAGGED | Flags::ANSWERED,
        received_at: Some(NOON),
        message_id: name.into(),
        replace: None,
    };
    client.graph.apply(op, retry).await
}

fn old_mail(n: usize) -> Bytes {
    let header = format!(
        "Received: from a by b; Mon, 12 Nov 2018 10:01:02 +0000\r\nFrom: \"Ann, A.\" <ann@else.example>\r\n\
         To: me@here.example, Bob <bob@else.example>\r\nCc: c@else.example\r\nSubject: =?utf-8?q?Gr=C3=BC=C3=9Fe?= {n}\r\n\
         Date: Mon, 12 Nov 2018 10:01:02 +0000\r\nMessage-ID: <old{n}@else.example>\r\nReferences: <a@x> <b@x>\r\n\
         In-Reply-To: <b@x>\r\n"
    );
    with_files(&header, &[1000, 50_000])
}

#[tokio::test]
async fn messages_that_are_no_drafts() {
    let (server, client) = inbox_with(0).await;
    client.settle().await.unwrap();
    let m = &client.mailbox;
    let outcome = import(&client, "archive", &old_mail(1), "old1@else.example", false)
        .await
        .unwrap();
    let stored = &m.messages("archive")[0];
    assert_eq!(outcome.created, Some(id(&stored.id)));
    assert_eq!(
        (
            stored.draft,
            stored.read,
            stored.flagged,
            stored.received_at
        ),
        (false, true, true, NOON)
    );
    assert_eq!(stored.last_verb, Some(102));
    assert!(
        m.messages("drafts").is_empty(),
        "the detour leaves nothing behind"
    );
    let (before, after) = (
        pr_mime::parse_message(&old_mail(1)),
        pr_mime::parse_message(&stored.raw),
    );
    let brief = |p: &pr_mime::Parsed| {
        let h = &p.headers;
        (
            h.subject.clone(),
            h.from.clone(),
            h.to.clone(),
            h.cc.clone(),
            h.date,
            h.message_id.clone(),
            h.references.clone(),
            h.in_reply_to.clone(),
        )
    };
    assert_eq!(brief(&after), brief(&before));
    assert_eq!(files_in(&stored.raw), files_in(&old_mail(1)));
    assert!(after.body.html.unwrap().contains("Look at this"));
    client.poll().await.unwrap();
    client.assert_same();
    assert_eq!(
        headers(&client.row(&stored.id).message).references,
        ["a@x", "b@x"]
    );

    // Once more, because the answer was lost.
    server.fail(Fault::new("POST", "/messages", Trouble::BreakAfter).after(1));
    let e = import(&client, "archive", &old_mail(2), "old2@else.example", false)
        .await
        .unwrap_err();
    assert!(e.is_transient(), "{e:?}");
    import(&client, "archive", &old_mail(2), "old2@else.example", true)
        .await
        .unwrap();
    assert_eq!(m.messages("archive").len(), 2);
    assert!(m.messages("drafts").is_empty());
    assert_lawful(&server);
}

#[tokio::test]
async fn a_service_that_makes_drafts_of_everything() {
    let (server, client) = inbox_with(0).await;
    server.quirks(|q| q.always_drafts = true);
    for n in 0..2 {
        let e = import(&client, "archive", &old_mail(n), "old@else.example", false)
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Unsupported);
    }
    assert!(
        client.mailbox.messages("archive").is_empty()
            && client.mailbox.messages("drafts").is_empty()
    );
    // It is not tried again.
    let creations = server
        .requests()
        .iter()
        .filter(|r| *r == "POST /me/messages")
        .count();
    assert_eq!(creations, 1);
    assert_lawful(&server);
}

#[tokio::test]
async fn a_full_mailbox_says_so() {
    let (server, client) = inbox_with(1).await;
    client.mailbox.set_full(true);
    let e = store_draft(&client, &draft(1, 1), "d1.1@here.example", None, false)
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Quota);
    assert_lawful(&server);
}

#[tokio::test]
async fn an_operation_without_a_connection_fails_as_a_whole() {
    let (server, client) = inbox_with(3).await;
    client.settle().await.unwrap();
    let ids = client.ids("inbox");
    drop(server);
    let op = RemoteOp::SetFlags {
        refs: refs(&ids),
        add: Flags::SEEN,
        remove: Flags::empty(),
    };
    let e = client.graph.apply(op, false).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Network);
    let _ = GraphServer::start().await;
}
