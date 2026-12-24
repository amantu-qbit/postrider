//! What the user does, compared with what the server says afterwards.

mod common;

use bytes::Bytes;
use common::{Client, Setup, append, id_of, mail, on_every_server, set};
use pr_testbed::{
    Server,
    generate::{Mailbox, Options},
    imap::{Imap, encode_name},
};
use pr_types::*;
use std::collections::BTreeSet;

const NOW: i64 = 1_766_400_000;

impl Client {
    #[track_caller]
    fn apply<'a>(&'a self, op: RemoteOp<'a>) -> impl Future<Output = OpOutcome> + 'a {
        let at = std::panic::Location::caller();
        async move {
            self.provider
                .apply(op, false)
                .await
                .unwrap_or_else(|e| panic!("{at}: {e} {:?}", e.detail))
        }
    }

    #[track_caller]
    fn retry<'a>(&'a self, op: RemoteOp<'a>) -> impl Future<Output = OpOutcome> + 'a {
        let at = std::panic::Location::caller();
        async move {
            self.provider
                .apply(op, true)
                .await
                .unwrap_or_else(|e| panic!("{at}: {e} {:?}", e.detail))
        }
    }

    #[track_caller]
    fn fails<'a>(&'a self, op: RemoteOp<'a>) -> impl Future<Output = ErrorKind> + 'a {
        let at = std::panic::Location::caller();
        async move {
            match self.provider.apply(op, false).await {
                Ok(out) => panic!("{at}: this works: {out:?}"),
                Err(e) => e.kind,
            }
        }
    }

    /// The addresses of these messages.
    fn at(&self, folder: &str, numbers: impl IntoIterator<Item = usize>) -> Vec<RemoteRef> {
        let rows = self.store.rows_in(folder);
        let find = |n: usize| {
            let row = rows
                .values()
                .find(|r| r.message_id.as_deref() == Some(&id_of(n)));
            let (mailbox, uidvalidity, uid) = row
                .unwrap_or_else(|| panic!("no message {n}"))
                .at
                .clone()
                .unwrap();
            RemoteRef::Uid {
                mailbox,
                uidvalidity,
                uid,
            }
        };
        numbers.into_iter().map(find).collect()
    }
}

/// The numbers of the messages in a folder.
fn there(other: &mut Imap, folder: &str) -> Vec<String> {
    let messages = other.messages(folder);
    let mut ids: Vec<String> = messages
        .into_iter()
        .filter(|m| !m.has_flag("\\Deleted"))
        .map(|m| m.message_id.unwrap_or_default())
        .collect();
    ids.sort();
    ids
}

fn ids(numbers: impl IntoIterator<Item = usize>) -> Vec<String> {
    let mut ids: Vec<String> = numbers.into_iter().map(id_of).collect();
    ids.sort();
    ids
}

fn uid(r: &RemoteRef) -> u32 {
    common::store::address(r).2
}

/// Same place, other UID.
fn with_uid(r: &RemoteRef, uid: u32) -> RemoteRef {
    let (mailbox, uidvalidity, _) = common::store::address(r);
    RemoteRef::Uid {
        mailbox,
        uidvalidity,
        uid,
    }
}

async fn flags(s: Setup) {
    let folder = s.with_folder("Work");
    let mut other = s.other();
    append(&mut other, &folder, 0..30);
    // Other programs have their own words for things.
    let uids = other.uids(&folder);
    other.store(
        &folder,
        &uids[10..12],
        "+FLAGS",
        &["Junk", "$Junk", "Forwarded"],
    );
    let client = s.client();
    client.sync(&folder).await;

    let read = Flags::SEEN | Flags::FLAGGED | Flags::FORWARDED;
    let refs = client.at(&folder, 0..12);
    let gone = with_uid(&refs[0], 9999);
    let mut some = refs.clone();
    some.push(gone.clone());
    let out = client
        .apply(RemoteOp::SetFlags {
            refs: some,
            add: read,
            remove: Flags::JUNK | Flags::ANSWERED,
        })
        .await;
    assert_eq!((out.missing, out.failed.len()), (vec![gone.clone()], 0));
    for m in &other.messages(&folder)[..12] {
        let has: BTreeSet<String> = m
            .flags
            .iter()
            .map(|f| f.to_lowercase())
            .filter(|f| !f.starts_with("$has"))
            .collect();
        let forwarded = if (uids[10]..=uids[11]).contains(&m.uid) {
            "forwarded"
        } else {
            "$forwarded"
        };
        let or = if s.server() == Server::Stalwart {
            "$forwarded"
        } else {
            forwarded
        };
        assert!(
            has.contains("\\seen") && has.contains("\\flagged"),
            "{has:?}"
        );
        assert!(has.contains(forwarded) || has.contains(or), "{has:?}");
        assert!(
            !has.contains("\\answered") && !has.contains("junk") && !has.contains("$junk"),
            "{has:?}"
        );
    }
    client.sync(&folder).await;
    client.compare(&mut other, &[&folder]);

    // Again, it makes no difference.
    let out = client
        .retry(RemoteOp::SetFlags {
            refs: refs.clone(),
            add: read,
            remove: Flags::empty(),
        })
        .await;
    assert!(out.missing.is_empty() && out.failed.is_empty());
    // To delete is something else.
    client
        .apply(RemoteOp::SetFlags {
            refs: refs.clone(),
            add: Flags::DELETED,
            remove: Flags::SEEN,
        })
        .await;
    client.sync(&folder).await;
    client.compare(&mut other, &[&folder]);
    assert_eq!(other.messages(&folder).len(), 30);

    // Only what is gone.
    let out = client
        .apply(RemoteOp::SetFlags {
            refs: vec![gone.clone()],
            add: read,
            remove: Flags::empty(),
        })
        .await;
    assert_eq!(out.missing, vec![gone]);
    // Another numbering: nothing is done.
    let mut stale = refs.clone();
    let RemoteRef::Uid { mailbox, uid, .. } = &refs[3] else {
        unreachable!()
    };
    stale[3] = RemoteRef::Uid {
        mailbox: mailbox.clone(),
        uidvalidity: 7,
        uid: *uid,
    };
    let op = RemoteOp::SetFlags {
        refs: stale,
        add: Flags::DRAFT,
        remove: Flags::empty(),
    };
    assert_eq!(client.fails(op).await, ErrorKind::StateExpired);
    assert!(
        other
            .messages(&folder)
            .iter()
            .all(|m| !m.has_flag("\\Draft"))
    );
    // A folder that does not exist.
    let nowhere = RemoteRef::Uid {
        mailbox: s.folder("Nowhere"),
        uidvalidity: 7,
        uid: 1,
    };
    let out = client
        .apply(RemoteOp::SetFlags {
            refs: vec![nowhere.clone()],
            add: read,
            remove: Flags::empty(),
        })
        .await;
    assert_eq!(out.missing, vec![nowhere]);
}

async fn labels(s: Setup) {
    let folder = s.with_folder("Work");
    let mut other = s.other();
    append(&mut other, &folder, 0..10);
    append(&mut other, "INBOX", 10..20);
    let client = s.client();
    for f in [folder.as_str(), "INBOX"] {
        client.sync(f).await;
    }
    // The user makes a label, and gives it to messages in two folders.
    let create = |name: &str| RemoteOp::CreateMailbox {
        name: name.into(),
        parent: None,
        kind: MailboxKind::Label,
    };
    let label = client
        .apply(create("Zu erledigen ä"))
        .await
        .mailbox
        .expect("the label");
    assert_eq!(
        (label.path.join("/").as_str(), label.kind),
        ("Zu erledigen ä", MailboxKind::Label)
    );
    assert_eq!(
        client
            .apply(create("Zu erledigen ä"))
            .await
            .mailbox
            .unwrap()
            .remote_id,
        label.remote_id
    );
    client
        .store
        .lock()
        .labels
        .insert(label.remote_id.clone(), label.clone());
    let mut refs = client.at(&folder, 2..6);
    refs.extend(client.at("INBOX", 12..14));
    let both = vec![label.remote_id.clone(), "kw:$label1".to_owned()];
    let out = client
        .apply(RemoteOp::SetLabels {
            refs: refs.clone(),
            add: both.clone(),
            remove: vec![],
        })
        .await;
    assert!(out.missing.is_empty() && out.failed.is_empty(), "{out:?}");
    for f in [folder.as_str(), "INBOX"] {
        client.sync(f).await;
    }
    client.compare(&mut other, &[&folder, "INBOX"]);
    let has = |id: &str| {
        let inner = client.store.lock();
        inner
            .rows
            .values()
            .filter(|r| r.mailboxes.contains(id))
            .count()
    };
    assert_eq!((has(&label.remote_id), has("kw:$label1")), (6, 6));
    if s.server() != Server::Stalwart {
        // The way the user has written it.
        assert!(
            other
                .messages("INBOX")
                .iter()
                .any(|m| m.has_flag("Zu_erledigen_=C3=A4")
                    && m.flags.iter().any(|f| f.starts_with("Zu")))
        );
    }

    let out = client
        .apply(RemoteOp::SetLabels {
            refs: refs[..3].to_vec(),
            add: vec![],
            remove: both.clone(),
        })
        .await;
    assert!(out.missing.is_empty() && out.failed.is_empty(), "{out:?}");
    client.sync_all().await;
    client.compare(&mut other, &[&folder, "INBOX"]);
    assert_eq!((has(&label.remote_id), has("kw:$label1")), (3, 3));

    // It gets another name, wherever it is, and the other one keeps its own.
    let rename =
        |mailbox: &str, name: &str, parent: Option<Option<String>>| RemoteOp::RenameMailbox {
            mailbox: mailbox.into(),
            name: name.into(),
            parent,
        };
    let inside = rename(&label.remote_id, "x", Some(Some("INBOX".into())));
    assert_eq!(client.fails(inside).await, ErrorKind::Invalid);
    let out = client
        .apply(rename(&label.remote_id, "Erledigt ✓", None))
        .await;
    let old = label.remote_id;
    let label = out.mailbox.expect("the label");
    assert_eq!(
        (label.path.join("/").as_str(), label.can_rename),
        ("Erledigt ✓", true)
    );
    assert_eq!(out.renamed, [(old.clone(), label.remote_id.clone())]);
    client.sync_all().await;
    client.compare(&mut other, &[&folder, "INBOX"]);
    assert_eq!(
        (has(&old), has(&label.remote_id), has("kw:$label1")),
        (0, 3, 3)
    );
    // The same to the server, and not to the user.
    let out = client
        .apply(rename(&label.remote_id, "ERLEDIGT ✓", None))
        .await;
    let again = out.mailbox.expect("the label");
    assert_eq!(
        (again.path.join("/").as_str(), &again.remote_id),
        ("ERLEDIGT ✓", &label.remote_id)
    );
    assert!(out.renamed.is_empty());

    // The label goes, wherever it is, and the other one stays.
    client
        .apply(RemoteOp::DeleteMailbox {
            mailbox: label.remote_id.clone(),
        })
        .await;
    client.sync_all().await;
    client.compare(&mut other, &[&folder, "INBOX"]);
    assert_eq!((has(&label.remote_id), has("kw:$label1")), (0, 3));
    // One of Google's, and a folder.
    for (no_label, kind) in [
        ("gl:x", ErrorKind::Unsupported),
        ("INBOX", ErrorKind::Invalid),
    ] {
        let op = RemoteOp::SetLabels {
            refs: refs.clone(),
            add: vec![no_label.into()],
            remove: vec![],
        };
        assert_eq!(client.fails(op).await, kind, "{no_label}");
    }
    let tag = rename("kw:$label1", "x", None);
    assert_eq!(client.fails(tag).await, ErrorKind::Unsupported);
}

async fn moving(s: Setup) {
    let (from, to) = (
        s.with_folder("From here"),
        s.with_folder(&encode_name("Dörthe & Söhne")),
    );
    let mut other = s.other();
    append(&mut other, &from, 0..40);
    append(&mut other, &to, 100..103);
    append(&mut other, "INBOX", 200..210);
    let client = s.client();
    client.everything().await;

    let mut refs = client.at(&from, [3, 1, 30, 31, 32]);
    refs.extend(client.at("INBOX", [205]));
    let gone = with_uid(&refs[0], 5000);
    refs.push(gone.clone());
    let op = || RemoteOp::Move {
        refs: refs.clone(),
        from: from.clone(),
        to: to.clone(),
    };
    let out = client.apply(op()).await;
    assert_eq!(
        (&out.missing, out.failed.len(), out.moved.len()),
        (&vec![gone], 0, 6)
    );
    // Where the server says where they are now, it is true.
    let now = other.messages(&to);
    let status = other.status(&to);
    for (old, new) in &out.moved {
        let row = client.store.rows_in(&common::store::address(old).0)[&uid(old)].clone();
        match new {
            Some(RemoteRef::Uid {
                mailbox,
                uidvalidity,
                uid,
            }) => {
                assert_eq!((mailbox, *uidvalidity), (&to, status.uidvalidity));
                assert_eq!(
                    now.iter().find(|m| m.uid == *uid).unwrap().message_id,
                    row.message_id
                );
            }
            None => assert_eq!(s.server(), Server::Minimal),
            Some(other) => panic!("{other:?}"),
        }
    }
    assert_eq!(
        there(&mut other, &to),
        ids([1, 3, 30, 31, 32, 100, 101, 102, 205])
    );
    assert_eq!(
        there(&mut other, &from),
        ids((0..40).filter(|n| ![1, 3, 30, 31, 32].contains(n)))
    );
    client.sync_all().await;
    client.compare(&mut other, &[]);
    // The same rows as before.
    assert_eq!(client.store.lock().rows.len(), 53);

    // It has worked, but nobody has told us.
    let out = client.retry(op()).await;
    assert_eq!(
        (out.moved.len(), out.missing.len(), out.failed.len()),
        (0, 7, 0)
    );
    assert_eq!(there(&mut other, &to).len(), 9);

    // To where they are already.
    let refs = client.at(&to, [100, 101]);
    let out = client
        .apply(RemoteOp::Move {
            refs: refs.clone(),
            from: to.clone(),
            to: to.clone(),
        })
        .await;
    assert_eq!(
        out.moved,
        refs.iter()
            .map(|r| (r.clone(), Some(r.clone())))
            .collect::<Vec<_>>()
    );
    // To a folder that does not exist.
    let op = RemoteOp::Move {
        refs: refs.clone(),
        from: to.clone(),
        to: s.folder("Nowhere"),
    };
    assert_eq!(client.fails(op).await, ErrorKind::NotFound);
    assert_eq!(
        client
            .fails(RemoteOp::Move {
                refs,
                from: to.clone(),
                to: "kw:x".into()
            })
            .await,
        ErrorKind::Invalid
    );
    assert_eq!(there(&mut other, &to).len(), 9);
}

/// We have moved messages, and before we look again somebody else deletes them at their new place.
async fn gone_before_we_look(s: Setup) {
    let work = s.with_folder("Work");
    let mut other = s.other();
    append(&mut other, "INBOX", 0..30);
    append(&mut other, &work, 100..102);
    let client = s.client();
    client.everything().await;
    // Some of them, those with the highest numbers, and all.
    for (round, deleted) in [vec![0, 2], vec![2, 3], vec![0, 1, 2, 3]]
        .into_iter()
        .enumerate()
    {
        let first = round * 4;
        let refs = client.at("INBOX", first..first + 4);
        let out = client
            .apply(RemoteOp::Move {
                refs,
                from: "INBOX".into(),
                to: work.clone(),
            })
            .await;
        assert_eq!(out.moved.len(), 4);
        for (old, new) in &out.moved {
            client.store.moved(old, new.as_ref(), &work);
        }
        let ids: Vec<_> = deleted.iter().map(|n| Some(id_of(first + n))).collect();
        let there: Vec<u32> = other
            .messages(&work)
            .iter()
            .filter(|m| ids.contains(&m.message_id))
            .map(|m| m.uid)
            .collect();
        assert_eq!(there.len(), deleted.len());
        other.expunge(&work, &there);
        client.catch_up().await;
        client.compare(&mut other, &[]);
        // The new address of a message is only known where the server tells.
        let left = client.store.find(&id_of(first + deleted[0]));
        assert!(left.iter().all(|(_, row)| row.at.is_none()), "{left:?}");
    }
}

/// A copy was made, and then the connection was lost. There must not be two.
async fn copying(s: Setup) {
    let (from, to) = (s.with_folder("From"), s.with_folder("To"));
    let mut other = s.other();
    append(&mut other, &from, 0..30);
    // Something without a Message-ID.
    let bare = b"From: a@example.org\r\nSubject: none\r\n\r\nNothing.\r\n";
    other.append(&from, bare, &[], Some(NOW));
    append(&mut other, &to, 50..60);
    let client = s.client();
    client.everything().await;
    let mut refs = client.at(&from, 0..5);
    let last = client
        .store
        .rows_in(&from)
        .into_values()
        .last()
        .unwrap()
        .at
        .unwrap();
    refs.push(RemoteRef::Uid {
        mailbox: last.0,
        uidvalidity: last.1,
        uid: last.2,
    });
    let op = || RemoteOp::Copy {
        refs: refs.clone(),
        to: to.clone(),
    };
    let out = client.apply(op()).await;
    assert_eq!(
        (out.moved.len(), out.missing.len(), out.failed.len()),
        (6, 0, 0)
    );
    assert_eq!(other.messages(&to).len(), 16);

    let out = client.retry(op()).await;
    assert_eq!(
        (out.moved.len(), out.missing.len(), out.failed.len()),
        (6, 0, 0)
    );
    assert_eq!(other.messages(&to).len(), 16, "nothing is copied twice");
    // Now their places are known in any case.
    let now = other.messages(&to);
    for (old, new) in out.moved {
        let row = client.store.rows_in(&from)[&uid(&old)].clone();
        let new = now
            .iter()
            .find(|m| m.uid == uid(new.as_ref().unwrap()))
            .unwrap();
        assert_eq!((&new.message_id, new.size), (&row.message_id, row.size));
    }
    // One of the copies was not made.
    let uids: Vec<u32> = now
        .iter()
        .filter(|m| m.message_id == Some(id_of(2)))
        .map(|m| m.uid)
        .collect();
    remove(&mut other, &to, &uids, s.server());
    client.retry(op()).await;
    assert_eq!(other.messages(&to).len(), 16);
    assert_eq!(there(&mut other, &from).len(), 31);
    client.sync_all().await;
    client.compare(&mut other, &[]);

    // The same for a move that got as far as copying.
    let refs = client.at(&from, 10..13);
    other.copy_to(&from, &refs.iter().map(uid).collect::<Vec<_>>(), &to);
    let mv = RemoteOp::Move {
        refs,
        from: from.clone(),
        to: to.clone(),
    };
    let before = other.messages(&to).len();
    client.retry(mv).await;
    assert_eq!(there(&mut other, &from).len(), 28);
    // MOVE does it in one step, so we do not look for copies. Stalwart finds them itself.
    let more = if s.server() == Server::Full { 3 } else { 0 };
    assert_eq!(other.messages(&to).len(), before + more);
}

fn remove(other: &mut Imap, folder: &str, uids: &[u32], server: Server) {
    other.store(folder, uids, "+FLAGS", &["\\Deleted"]);
    if server == Server::Minimal {
        other.command("EXPUNGE");
    } else {
        other.command(&format!(
            "UID EXPUNGE {}",
            uids.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ));
    }
}

/// Gone for good, but only these.
async fn deleting(s: Setup) {
    let folder = s.with_folder("Trash");
    let mut other = s.other();
    append(&mut other, &folder, 0..20);
    let client = s.client();
    client.sync(&folder).await;
    let refs = client.at(&folder, 3..6);
    let out = client.apply(RemoteOp::Delete { refs: refs.clone() }).await;
    assert_eq!((out.missing.len(), out.failed.len()), (0, 0));
    assert_eq!(other.messages(&folder).len(), 17, "they are really gone");
    let out = client.retry(RemoteOp::Delete { refs: refs.clone() }).await;
    assert_eq!(out.missing, refs);

    // Another program has marked a message and not removed it. That is not our decision.
    let theirs = uid(&client.at(&folder, [10])[0]);
    other.store(&folder, &[theirs], "+FLAGS", &["\\Deleted"]);
    client
        .apply(RemoteOp::Delete {
            refs: client.at(&folder, [11, 12]),
        })
        .await;
    let left = other.messages(&folder);
    assert!(left.iter().any(|m| m.uid == theirs), "still there");
    assert_eq!(
        left.len(),
        if s.server() == Server::Minimal {
            17
        } else {
            15
        }
    );
    client.sync(&folder).await;
    client.compare(&mut other, &[&folder]);
    assert_eq!(
        there(&mut other, &folder),
        ids([0, 1, 2, 6, 7, 8, 9, 13, 14, 15, 16, 17, 18, 19])
    );
    assert_eq!(
        client.fails(RemoteOp::Discard { refs }).await,
        ErrorKind::Unsupported
    );
}

/// What came in after the user has asked stays.
async fn emptying(s: Setup) {
    let folder = s.with_folder("Trash");
    let mut other = s.other();
    append(&mut other, &folder, 0..700);
    let client = s.client();
    client.sync(&folder).await;
    let (_, uidvalidity, last) = client
        .store
        .rows_in(&folder)
        .into_values()
        .last()
        .unwrap()
        .at
        .unwrap();
    append(&mut other, &folder, 700..705);
    let empty = |last_uid, received_until| RemoteOp::EmptyMailbox {
        mailbox: folder.clone(),
        received_until,
        last_uid,
    };
    assert_eq!(
        client.fails(empty(Some((7, last)), NOW)).await,
        ErrorKind::StateExpired
    );
    client.apply(empty(Some((uidvalidity, last)), NOW)).await;
    assert_eq!(there(&mut other, &folder), ids(700..705));
    client.sync(&folder).await;
    client.compare(&mut other, &[&folder]);
    client.retry(empty(Some((uidvalidity, last)), NOW)).await;
    assert_eq!(other.messages(&folder).len(), 5);

    // Without UIDs the time decides. Message 703 was received at this very second.
    client.apply(empty(None, 1_766_000_000 + 703 * 60)).await;
    assert_eq!(there(&mut other, &folder), ids([704]));
    assert_eq!(
        client
            .fails(RemoteOp::EmptyMailbox {
                mailbox: s.folder("Nowhere"),
                received_until: NOW,
                last_uid: Some((1, 1))
            })
            .await,
        ErrorKind::NotFound
    );
}

async fn drafts(s: Setup) {
    let folder = s.with_folder("Drafts");
    let mut other = s.other();
    append(&mut other, &folder, 0..3);
    let client = s.client();
    client.sync(&folder).await;
    let draft = |n: usize| Bytes::from(mail(n));
    let flags = Flags::DRAFT | Flags::SEEN | Flags::FORWARDED;
    let save = |message: &'static Bytes, n: usize, replace: Option<RemoteRef>| RemoteOp::Append {
        mailbox: folder.clone(),
        message,
        flags,
        received_at: Some(NOW),
        message_id: format!("<{}>", id_of(n)),
        replace: replace.map(|r| (r, None)),
    };
    let first: &'static Bytes = Box::leak(Box::new(draft(100)));
    let second: &'static Bytes = Box::leak(Box::new(draft(101)));
    let out = client.apply(save(first, 100, None)).await;
    let created = out.created.expect("the address of the draft");
    let m = other
        .messages(&folder)
        .into_iter()
        .find(|m| m.uid == uid(&created))
        .unwrap();
    assert_eq!((m.message_id, m.received_at), (Some(id_of(100)), NOW));
    for f in ["\\Draft", "\\Seen", "$Forwarded"] {
        assert!(
            m.flags.iter().any(|x| x.eq_ignore_ascii_case(f)),
            "{f}: {:?}",
            m.flags
        );
    }
    assert_eq!(other.raw(&folder, uid(&created)), mail(100));
    // It was stored, but we did not hear of it.
    let again = client.retry(save(first, 100, None)).await;
    assert_eq!(again.created.as_ref(), Some(&created));

    // A new version takes the place of the old one.
    let out = client.apply(save(second, 101, Some(created.clone()))).await;
    assert!(out.failed.is_empty() && out.missing.is_empty());
    let new = out.created.unwrap();
    assert_eq!(there(&mut other, &folder), ids([0, 1, 2, 101]));
    let out = client.retry(save(second, 101, Some(created.clone()))).await;
    assert_eq!((out.created.as_ref(), out.failed.len()), (Some(&new), 0));
    // It has gone with the first attempt. Whoever asks has to know, because it could also have another number now.
    assert_eq!(out.missing, [created]);
    assert_eq!(there(&mut other, &folder), ids([0, 1, 2, 101]));
    client.sync(&folder).await;
    client.compare(&mut other, &[&folder]);

    // The numbers do not mean the same any more: nothing is stored.
    let (mailbox, _, u) = common::store::address(&new);
    let stale = RemoteRef::Uid {
        mailbox,
        uidvalidity: 7,
        uid: u,
    };
    assert_eq!(
        client.fails(save(first, 100, Some(stale))).await,
        ErrorKind::StateExpired
    );
    assert_eq!(there(&mut other, &folder).len(), 4);
    let nowhere = RemoteOp::Append {
        mailbox: s.folder("Nowhere"),
        message: first,
        flags,
        received_at: None,
        message_id: id_of(100),
        replace: None,
    };
    assert_eq!(client.fails(nowhere).await, ErrorKind::NotFound);
}

/// A large message arrives unchanged, whatever way the literal takes.
async fn a_large_message(s: Setup) {
    let mut raw = mail(1);
    for i in 0..40_000 {
        raw.extend_from_slice(
            format!("Line {i} of a long message. p7 OK done) {{12}}\r\n").as_bytes(),
        );
    }
    let raw = Bytes::from(raw);
    let client = s.client();
    let op = || RemoteOp::Append {
        mailbox: "INBOX".into(),
        message: &raw,
        flags: Flags::empty(),
        received_at: None,
        message_id: id_of(1),
        replace: None,
    };
    let created = client.apply(op()).await.created.unwrap();
    assert!(s.other().raw("INBOX", uid(&created)) == raw);
    assert_eq!(client.retry(op()).await.created, Some(created));
    assert_eq!(s.other().messages("INBOX").len(), 1);
}

async fn folders(s: Setup) {
    let client = s.client();
    let before = client.list().await;
    let create = |name: &str, parent: Option<&str>| RemoteOp::CreateMailbox {
        name: name.into(),
        parent: parent.map(Into::into),
        kind: MailboxKind::Folder,
    };
    let top = client
        .apply(create(" Kunden & Käufer ", None))
        .await
        .mailbox
        .unwrap();
    assert_eq!(
        (top.path.clone(), &top.parent),
        (vec!["Kunden & Käufer".to_owned()], &None)
    );
    assert!(top.subscribed && top.selectable && top.can_rename && top.can_delete);
    let sub = client
        .apply(create("日本語", Some(&top.remote_id)))
        .await
        .mailbox
        .unwrap();
    assert_eq!(
        (sub.path.len(), sub.parent.as_ref()),
        (2, Some(&top.remote_id))
    );
    let deep = client
        .apply(create("a%b", Some(&sub.remote_id)))
        .await
        .mailbox
        .unwrap();
    assert_eq!(deep.path, ["Kunden & Käufer", "日本語", "a%b"]);
    // It separates the levels, or cannot be in the name of a file. Either way it is said what is wrong.
    let refused = client.provider.apply(create("a/b", None), false).await;
    let refused = refused.expect_err("no folder has this name");
    assert_eq!(refused.kind, ErrorKind::Invalid);
    assert!(refused.message.contains("name"), "{refused}");
    // An earlier attempt had worked.
    assert_eq!(
        client
            .retry(create("日本語", Some(&top.remote_id)))
            .await
            .mailbox
            .unwrap()
            .remote_id,
        sub.remote_id
    );
    // The list says the same.
    let list = client.list().await;
    for m in [&top, &sub, &deep] {
        let listed = list
            .iter()
            .find(|l| l.remote_id == m.remote_id)
            .expect("it is listed");
        assert_eq!(
            (&listed.path, &listed.parent, listed.subscribed),
            (&m.path, &m.parent, true)
        );
        assert_eq!(listed.stable_id, m.stable_id);
    }
    assert_eq!(list.len(), before.len() + 3);
    let names: BTreeSet<String> = s
        .other()
        .folders()
        .into_iter()
        .filter(|f| f.subscribed)
        .map(|f| f.name)
        .collect();
    assert!(names.contains(&sub.remote_id), "{names:?}");

    for bad in ["", "  ", "a\r\nb", "x\0y", "INBOX"] {
        let kind = client.fails(create(bad, None)).await;
        // `INBOX.INBOX` is possible.
        assert!(kind == ErrorKind::Invalid, "{bad:?}: {kind:?}");
    }
    let delimiter = if s.server() == Server::Minimal {
        "a.b"
    } else {
        "a/b"
    };
    assert_eq!(
        client.fails(create(delimiter, None)).await,
        ErrorKind::Invalid
    );

    // With messages in it, and the folder open.
    append(&mut s.other(), &sub.remote_id, 0..3);
    client.everything().await;
    let rows = client.store.lock().rows.len();
    client.sync(&sub.remote_id).await;
    let rename =
        |mailbox: &str, name: &str, parent: Option<Option<&str>>| RemoteOp::RenameMailbox {
            mailbox: mailbox.into(),
            name: name.into(),
            parent: parent.map(|p| p.map(Into::into)),
        };
    let out = client
        .apply(rename(&top.remote_id, "Archiv 2026", None))
        .await;
    let new = out.mailbox.unwrap();
    assert_eq!(new.path, ["Archiv 2026"]);
    let renamed: BTreeSet<(String, String)> = out.renamed.iter().cloned().collect();
    let expect = |old: &str| (old.to_owned(), old.replace(&top.remote_id, &new.remote_id));
    assert_eq!(
        renamed,
        [&top, &sub, &deep].map(|m| expect(&m.remote_id)).into()
    );
    // Nobody has told us that it had worked.
    let out = client
        .retry(rename(&top.remote_id, "Archiv 2026", None))
        .await;
    assert_eq!(out.renamed.into_iter().collect::<BTreeSet<_>>(), renamed);
    // The rows go with the folder.
    client.list().await;
    client.sync_all().await;
    client.compare(&mut s.other(), &[]);
    assert_eq!(client.store.lock().rows.len(), rows);
    let subscribed: BTreeSet<String> = s
        .other()
        .folders()
        .into_iter()
        .filter(|f| f.subscribed)
        .map(|f| f.name)
        .collect();
    assert!(
        !subscribed.iter().any(|n| n.contains("Kunden")),
        "{subscribed:?}"
    );

    // To another parent, and to the top.
    let sub = expect(&sub.remote_id).1;
    let out = client.apply(rename(&sub, "Japan", Some(None))).await;
    let japan = out.mailbox.unwrap();
    assert_eq!(
        (japan.path.join("/"), japan.parent),
        ("Japan".to_owned(), None)
    );
    assert_eq!(out.renamed.len(), 2);
    assert_eq!(
        client
            .fails(rename(&japan.remote_id, "x", Some(Some(&japan.remote_id))))
            .await,
        ErrorKind::Invalid
    );
    assert_eq!(
        client
            .fails(rename(&japan.remote_id, "Archiv 2026", None))
            .await,
        ErrorKind::Invalid
    );
    assert_eq!(
        client.fails(rename("INBOX", "x", None)).await,
        ErrorKind::Invalid
    );

    // Nothing is deleted that is not empty.
    let delete = |id: &str| RemoteOp::DeleteMailbox { mailbox: id.into() };
    assert_eq!(
        client.fails(delete(&japan.remote_id)).await,
        ErrorKind::Invalid
    );
    let child = out
        .renamed
        .iter()
        .find(|(_, new)| *new != japan.remote_id)
        .unwrap()
        .1
        .clone();
    client.apply(delete(&child)).await;
    client.list().await;
    assert_eq!(
        client.fails(delete(&japan.remote_id)).await,
        ErrorKind::Invalid
    );
    let mut other = s.other();
    let uids = other.uids(&japan.remote_id);
    // Messages that are only marked do not count.
    other.store(&japan.remote_id, &uids, "+FLAGS", &["\\Deleted"]);
    client.sync(&japan.remote_id).await;
    client.apply(delete(&japan.remote_id)).await;
    client.retry(delete(&japan.remote_id)).await;
    client.apply(delete(&new.remote_id)).await;
    assert_eq!(client.fails(delete("INBOX")).await, ErrorKind::Invalid);
    let after = client.list().await;
    assert_eq!(
        set(&after.iter().map(|m| &m.remote_id).collect::<Vec<_>>()),
        set(&before.iter().map(|m| &m.remote_id).collect::<Vec<_>>())
    );
}

/// More messages than fit into a command line, with holes between them.
async fn many_at_once(s: Setup) {
    let (from, to) = (s.with_folder("From"), s.with_folder("To"));
    let mut other = s.other();
    append(&mut other, &from, 0..1000);
    let client = s.client();
    client.everything().await;
    let refs = client.at(&from, (0..1000).step_by(2));
    let out = client
        .apply(RemoteOp::SetFlags {
            refs: refs.clone(),
            add: Flags::FLAGGED,
            remove: Flags::SEEN,
        })
        .await;
    assert!(out.missing.is_empty() && out.failed.is_empty());
    client.sync_all().await;
    client.compare(&mut other, &[]);
    let out = client
        .apply(RemoteOp::Move {
            refs,
            from,
            to: to.clone(),
        })
        .await;
    assert_eq!(
        (out.moved.len(), out.missing.len(), out.failed.len()),
        (500, 0, 0)
    );
    client.sync_all().await;
    client.compare(&mut other, &[]);
    assert_eq!(client.store.lock().rows.len(), 1000);
    client
        .apply(RemoteOp::Delete {
            refs: client.at(&to, (0..1000).step_by(4)),
        })
        .await;
    client.sync_all().await;
    client.compare(&mut other, &[]);
    assert_eq!(client.store.rows_in(&to).len(), 250);
}

/// A star that is set here and taken away on the phone, before anybody has compared the flags. On a server without
/// mod-sequences everything looks as it did when we looked last.
async fn taken_back_elsewhere(s: Setup) {
    let folder = s.with_folder("Work");
    let mut other = s.other();
    append(&mut other, &folder, 0..30);
    let uids = other.uids(&folder);
    other.store(&folder, &uids, "-FLAGS", &["\\Flagged", "\\Seen"]);
    let client = s.client();
    client.everything().await;
    client.catch_up().await;
    let (star, read) = (client.at(&folder, 3..4), client.at(&folder, 7..9));
    for (refs, add, numbers) in [(star, Flags::FLAGGED, 3..4), (read, Flags::SEEN, 7..9)] {
        let op = RemoteOp::SetFlags {
            refs,
            add,
            remove: Flags::empty(),
        };
        client.apply(op).await;
        // The store knows it from the answer.
        let ids: Vec<_> = numbers.map(|n| Some(id_of(n))).collect();
        for row in client.store.lock().rows.values_mut() {
            if ids.contains(&row.message_id) {
                row.flags.insert(add);
            }
        }
    }
    client.compare(&mut other, &[&folder]);
    // As long as the folder is open, every server tells what others do in it.
    client.sync("INBOX").await;
    other.store(&folder, &uids[3..4], "-FLAGS", &["\\Flagged"]);
    other.store(&folder, &uids[7..9], "-FLAGS", &["\\Seen"]);
    assert!(client.catch_up().await.contains(&folder));
    client.compare(&mut other, &[&folder]);
    client.catch_up().await;
    client.sync("INBOX").await;
    assert!(!client.changed().await.contains(&folder), "that was all");
}

on_every_server!(
    flags,
    taken_back_elsewhere,
    labels,
    moving,
    gone_before_we_look,
    copying,
    deleting,
    emptying,
    drafts,
    a_large_message,
    folders,
    many_at_once,
);

/// The mailbox is full.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_space() {
    let Some(testbed) = pr_testbed::Testbed::get() else {
        return;
    };
    let user = testbed.user_with_quota("no_space", 60_000);
    let s = Setup { testbed, user };
    let client = s.client();
    let raw = Bytes::from([mail(1), vec![b'x'; 200_000]].concat());
    let op = RemoteOp::Append {
        mailbox: "INBOX".into(),
        message: &raw,
        flags: Flags::empty(),
        received_at: None,
        message_id: id_of(1),
        replace: None,
    };
    let e = client.provider.apply(op, false).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Quota, "{e:?}");
    assert!(s.other().messages("INBOX").is_empty());
    // The connection goes on.
    let small = Bytes::from(mail(2));
    let op = RemoteOp::Append {
        mailbox: "INBOX".into(),
        message: &small,
        flags: Flags::empty(),
        received_at: None,
        message_id: id_of(2),
        replace: None,
    };
    client.apply(op).await;
}

/// A mailbox as people have it. Everything that can be done is done to some messages.
async fn a_real_mailbox(s: Setup) {
    let mailbox = Mailbox::new(Options::new(11, NOW, 300).owner(&s.user.name));
    s.testbed.fill(&s.user, &mailbox);
    let (work, trash) = (s.with_folder("Projects 2026"), s.with_folder("Bin"));
    let client = s.client();
    client.everything().await;
    let refs: Vec<RemoteRef> = {
        let inner = client.store.lock();
        inner
            .places
            .keys()
            .map(|(m, v, u)| RemoteRef::Uid {
                mailbox: m.clone(),
                uidvalidity: *v,
                uid: *u,
            })
            .collect()
    };
    let some = |k: usize| refs.iter().skip(k).step_by(5).cloned().collect::<Vec<_>>();
    let rows = client.store.lock().rows.len();
    client
        .apply(RemoteOp::SetFlags {
            refs: some(0),
            add: Flags::FLAGGED,
            remove: Flags::SEEN,
        })
        .await;
    client
        .apply(RemoteOp::SetLabels {
            refs: some(1),
            add: vec!["kw:$label2".into()],
            remove: vec![],
        })
        .await;
    let out = client
        .apply(RemoteOp::Move {
            refs: some(2),
            from: String::new(),
            to: work.clone(),
        })
        .await;
    assert_eq!((out.missing.len(), out.failed.len()), (0, 0));
    let out = client
        .apply(RemoteOp::Move {
            refs: some(3),
            from: String::new(),
            to: trash.clone(),
        })
        .await;
    assert_eq!((out.missing.len(), out.failed.len()), (0, 0));
    let out = client.apply(RemoteOp::Delete { refs: some(4) }).await;
    assert_eq!((out.missing.len(), out.failed.len()), (0, 0));
    client.sync_all().await;
    client.compare(&mut s.other(), &[]);
    let waiting = client
        .store
        .lock()
        .rows
        .values()
        .filter(|r| r.at.is_none())
        .count();
    assert_eq!(waiting, some(4).len());
    // Most of them found their rows again. Some have neither a Message-ID nor an id of the server.
    let now = client.store.lock().rows.len();
    assert!(now >= rows && now - rows < 25, "{rows} rows, then {now}");
}

on_every_server!(a_real_mailbox);
