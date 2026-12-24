//! What a mailbox has to go through, on whatever server it is.

use super::client::Client;
use super::store::Store;
use super::*;
use pr_types::*;

pub async fn everything_that_arrives_is_synchronised(user: &User) {
    let provider = user.provider();
    let caps = MailProvider::verify(&provider).await.unwrap();
    assert!(
        caps.features
            .iter()
            .any(|f| f.starts_with("Exchange ") || f.starts_with("grommunio ")),
        "{:?}",
        caps.features
    );
    let mut client = Client::new(user).await;
    let roles: Vec<_> = client.mailboxes.iter().filter_map(|m| m.role).collect();
    for role in [
        MailboxRole::Inbox,
        MailboxRole::Drafts,
        MailboxRole::Sent,
        MailboxRole::Trash,
        MailboxRole::Junk,
    ] {
        assert!(roles.contains(&role), "{role:?} in {roles:?}");
    }
    for n in 0..3 {
        user.deliver(&simple(&format!("before {n}")));
    }
    let inbox = client.folder(MailboxRole::Inbox);
    assert_eq!(client.scope(&inbox).rank, 0);
    client
        .until_there(&inbox, &["before 0", "before 1", "before 2"])
        .await;

    let row = client.row("before 1");
    assert_eq!(
        row.headers.from,
        [Address::new(Some("Someone"), "someone@example.org")]
    );
    assert_eq!(
        row.headers.message_id.as_deref(),
        Some("before.1@example.org")
    );
    assert!(row.global_id.is_some() || user.quirks.no_search_key);
    assert!(row.thread.is_some() && row.revision.is_none());
    assert_eq!(row.known & Flags::SEEN, Flags::SEEN);
    assert!(
        !row.flags
            .intersects(Flags::SEEN | Flags::DRAFT | Flags::FLAGGED),
        "{:?}",
        row.flags
    );
    let away = (row.received_at - time_now()).abs();
    assert!(away < 60, "{away} s from now");

    // A second look finds nothing to do.
    let before = client.store.lock().upserts;
    client.sync().await;
    assert_eq!(client.store.lock().upserts, before);
}

fn time_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

pub async fn flags_are_set_and_removed(user: &User) {
    let client = Client::new(user).await;
    let other = Client::new(user).await;
    let inbox = client.folder(MailboxRole::Inbox);
    for subject in ["one", "two", "three"] {
        user.deliver(&simple(subject));
    }
    client.until_there(&inbox, &["one", "three", "two"]).await;
    other.until_there(&inbox, &["one", "three", "two"]).await;
    let all = Flags::SEEN | Flags::FLAGGED | Flags::ANSWERED;
    let flags = |client: &Client, subject: &str| {
        client.row(subject).flags & (all | Flags::FORWARDED | Flags::DRAFT)
    };

    let refs = [client.r("one"), client.r("two")];
    let outcome = flag(
        &client.provider,
        &refs,
        Flags::SEEN | Flags::FLAGGED,
        Flags::empty(),
    )
    .await
    .unwrap();
    assert!(outcome.failed.is_empty() && outcome.missing.is_empty());
    // Once more is no different.
    flag(
        &client.provider,
        &refs,
        Flags::SEEN | Flags::FLAGGED,
        Flags::empty(),
    )
    .await
    .unwrap();
    for client in [&client, &other] {
        client
            .until(&inbox, "both are read", |s| {
                s.rows()
                    .iter()
                    .filter(|r| r.flags.contains(Flags::SEEN | Flags::FLAGGED))
                    .count()
                    == 2
            })
            .await;
        assert_eq!(flags(client, "one"), Flags::SEEN | Flags::FLAGGED);
        assert_eq!(flags(client, "three"), Flags::empty());
    }

    flag(&other.provider, &refs[..1], Flags::ANSWERED, Flags::SEEN)
        .await
        .unwrap();
    flag(
        &other.provider,
        &refs[1..],
        Flags::FORWARDED,
        Flags::FLAGGED,
    )
    .await
    .unwrap();
    client
        .until(&inbox, "one is answered", |s| {
            s.row("one").unwrap().flags.contains(Flags::ANSWERED)
        })
        .await;
    client
        .until(&inbox, "two is forwarded", |s| {
            s.row("two").unwrap().flags.contains(Flags::FORWARDED)
        })
        .await;
    assert_eq!(flags(&client, "one"), Flags::FLAGGED | Flags::ANSWERED);
    assert_eq!(flags(&client, "two"), Flags::SEEN | Flags::FORWARDED);

    // A message that is gone does not keep the other from being changed.
    client
        .apply(RemoteOp::Delete {
            refs: refs[..1].to_vec(),
        })
        .await;
    let outcome = flag(
        &client.provider,
        &refs,
        Flags::SEEN | Flags::FLAGGED,
        Flags::empty(),
    )
    .await
    .unwrap();
    assert_eq!(outcome.missing, refs[..1]);
    assert!(outcome.failed.is_empty());
    client
        .until(&inbox, "two is flagged", |s| {
            s.row("two").unwrap().flags.contains(Flags::FLAGGED)
        })
        .await;
    client.until_there(&inbox, &["three", "two"]).await;

    // What this server cannot keep is no reason to fail.
    flag(
        &client.provider,
        &refs[1..],
        Flags::MDN_SENT,
        Flags::empty(),
    )
    .await
    .unwrap();
}

pub async fn labels_come_and_go(user: &User) {
    let client = Client::new(user).await;
    let other = Client::new(user).await;
    let inbox = client.folder(MailboxRole::Inbox);
    for subject in ["one", "two"] {
        user.deliver(&simple(subject));
    }
    client.until_there(&inbox, &["one", "two"]).await;
    other.until_there(&inbox, &["one", "two"]).await;
    let made = client
        .apply(RemoteOp::CreateMailbox {
            name: "Größe & <Maß>".into(),
            parent: None,
            kind: MailboxKind::Label,
        })
        .await
        .mailbox
        .unwrap();
    assert_eq!(
        (made.remote_id.as_str(), made.kind),
        ("kw:Größe & <Maß>", MailboxKind::Label)
    );

    let refs = [client.r("one"), client.r("two")];
    label(&client.provider, &refs, &["Größe & <Maß>", "Work"], &[])
        .await
        .unwrap();
    // Two clients at the same time, each with a label of its own: both have to survive.
    let one = label(&client.provider, &refs, &["A"], &["Work"]);
    let two = label(&other.provider, &refs, &["B"], &[]);
    let (a, b) = if user.quirks.last_writer_wins {
        (one.await, two.await)
    } else {
        tokio::join!(one, two)
    };
    assert!(a.unwrap().failed.is_empty() && b.unwrap().failed.is_empty());
    for client in [&client, &other] {
        client
            .until(&inbox, "the labels are there", |s| {
                s.row("one").unwrap().labels() == ["A", "B", "Größe & <Maß>"]
            })
            .await;
        assert_eq!(client.row("two").labels(), ["A", "B", "Größe & <Maß>"]);
        let known = client.store.lock().mailboxes["kw:A"].clone();
        assert_eq!(
            (known.path.as_slice(), known.kind),
            (["A".to_owned()].as_slice(), MailboxKind::Label)
        );
    }
    // A label on a message is not deleted under its feet.
    let delete = || RemoteOp::DeleteMailbox {
        mailbox: "kw:A".into(),
    };
    if !user.quirks.no_category_search {
        let refused = client.provider.apply(delete(), false).await.unwrap_err();
        assert_eq!(refused.kind, ErrorKind::Invalid);
    }
    label(
        &client.provider,
        &refs,
        &[],
        &["A", "B", "Größe & <Maß>", "never there"],
    )
    .await
    .unwrap();
    client.apply(delete()).await;
    client
        .until(&inbox, "no label is left", |s| {
            s.rows().iter().all(|r| r.labels().is_empty())
        })
        .await;
}

pub async fn messages_move(user: &User) {
    let client = Client::new(user).await;
    let other = Client::new(user).await;
    let (inbox, trash) = (
        client.folder(MailboxRole::Inbox),
        client.folder(MailboxRole::Trash),
    );
    for subject in ["one", "two", "three"] {
        user.deliver(&simple(subject));
    }
    client.until_there(&inbox, &["one", "three", "two"]).await;
    other.until_there(&inbox, &["one", "three", "two"]).await;
    let refs = vec![client.r("one"), client.r("two")];
    label(&client.provider, &refs, &["Kept"], &[])
        .await
        .unwrap();
    flag(&client.provider, &refs, Flags::FLAGGED, Flags::empty())
        .await
        .unwrap();
    let before = client.row("one");

    let op = || RemoteOp::Move {
        refs: refs.clone(),
        from: inbox.clone(),
        to: trash.clone(),
    };
    let outcome = client.apply(op()).await;
    assert_eq!(
        outcome
            .moved
            .iter()
            .map(|(old, _)| old.clone())
            .collect::<Vec<_>>(),
        refs
    );
    let new = outcome.moved[0].1.clone().expect("the new id");
    client.until_there(&inbox, &["three"]).await;
    client.until_there(&trash, &["one", "two"]).await;
    let after = client.row("one");
    assert_eq!(RemoteRef::Id(after.id.clone()), new);
    // It is recognised, and nothing about it is lost.
    assert_eq!(after.global_id, before.global_id);
    assert_eq!(after.received_at, before.received_at);
    assert!(
        after.flags.contains(Flags::FLAGGED) && !after.flags.contains(Flags::SEEN),
        "{:?}",
        after.flags
    );
    assert_eq!(after.labels(), ["Kept"]);
    other.until_there(&trash, &["one", "two"]).await;
    other.until_there(&inbox, &["three"]).await;

    // The old addresses lead nowhere, and are reported as such.
    let again = client.provider.apply(op(), true).await.unwrap();
    assert_eq!((again.missing, again.failed.len()), (refs, 0));

    // To a place that does not exist: nothing is lost.
    let nowhere = create_folder(&client.provider, "Short-lived", None)
        .await
        .unwrap();
    client
        .apply(RemoteOp::DeleteMailbox {
            mailbox: nowhere.remote_id.clone(),
        })
        .await;
    let three = vec![client.r("three")];
    let op = RemoteOp::Move {
        refs: three,
        from: inbox.clone(),
        to: nowhere.remote_id,
    };
    match client.provider.apply(op, false).await {
        // The folder now lies in the one for deleted items, where a server may still find it.
        Ok(outcome) => assert!(outcome.failed.is_empty()),
        Err(e) => assert_eq!(e.kind, ErrorKind::NotFound, "{e:?}"),
    }
}

pub async fn messages_are_copied_once(user: &User) {
    let client = Client::new(user).await;
    let inbox = client.folder(MailboxRole::Inbox);
    for subject in ["one", "two"] {
        user.deliver(&simple(subject));
    }
    client.until_there(&inbox, &["one", "two"]).await;
    let target = create_folder(&client.provider, "Copies", None)
        .await
        .unwrap()
        .remote_id;
    let mut client = client;
    client.sync().await;
    let refs = vec![client.r("one"), client.r("two")];
    let outcome = client
        .apply(RemoteOp::Copy {
            refs: refs[..1].to_vec(),
            to: target.clone(),
        })
        .await;
    assert!(outcome.missing.is_empty());
    // As if the answer had been lost: what is there is not copied again.
    let op = RemoteOp::Copy {
        refs: refs.clone(),
        to: target.clone(),
    };
    let outcome = client.provider.apply(op, true).await.unwrap();
    assert!(
        outcome.missing.is_empty() && outcome.failed.is_empty(),
        "{outcome:?}"
    );
    client.until_there(&target, &["one", "two"]).await;
    client.until_there(&inbox, &["one", "two"]).await;
}

pub async fn deleted_is_deleted(user: &User) {
    let client = Client::new(user).await;
    let (inbox, trash) = (
        client.folder(MailboxRole::Inbox),
        client.folder(MailboxRole::Trash),
    );
    for (n, subject) in ["old", "older", "new"].iter().enumerate() {
        let time = [1_700_000_000, 1_600_000_000, 1_790_000_000][n];
        append(
            &client.provider,
            &trash,
            &simple(subject),
            Flags::SEEN,
            Some(time),
        )
        .await
        .unwrap();
    }
    append(
        &client.provider,
        &inbox,
        &simple("other"),
        Flags::SEEN,
        None,
    )
    .await
    .unwrap();
    client.until_there(&trash, &["new", "old", "older"]).await;
    client.until_there(&inbox, &["other"]).await;
    assert_eq!(client.row("old").received_at, 1_700_000_000);

    let op = RemoteOp::EmptyMailbox {
        mailbox: trash.clone(),
        received_until: 1_700_000_000,
        last_uid: None,
    };
    client.apply(op).await;
    client.until_there(&trash, &["new"]).await;

    let refs = vec![client.r("new"), client.r("other")];
    client.apply(RemoteOp::Delete { refs: refs.clone() }).await;
    client.until_there(&trash, &[]).await;
    client.until_there(&inbox, &[]).await;
    let again = client
        .provider
        .apply(RemoteOp::Delete { refs: refs.clone() }, true)
        .await
        .unwrap();
    assert_eq!(again.missing, refs);
}

pub async fn messages_are_stored(user: &User) {
    let client = Client::new(user).await;
    let (drafts, sent) = (
        client.folder(MailboxRole::Drafts),
        client.folder(MailboxRole::Sent),
    );
    append(
        &client.provider,
        &sent,
        &simple("sent"),
        Flags::SEEN,
        Some(1_750_000_000),
    )
    .await
    .unwrap();
    append(
        &client.provider,
        &sent,
        &simple("unread"),
        Flags::FLAGGED,
        Some(1_750_000_100),
    )
    .await
    .unwrap();
    client.until_there(&sent, &["sent", "unread"]).await;
    let row = client.row("sent");
    assert_eq!(row.flags & (Flags::DRAFT | Flags::SEEN), Flags::SEEN);
    assert_eq!(row.received_at, 1_750_000_000);
    assert_eq!(row.revision, None);
    let row = client.row("unread");
    assert_eq!(
        row.flags & (Flags::DRAFT | Flags::SEEN | Flags::FLAGGED),
        Flags::FLAGGED
    );

    // A draft is saved, and saved again.
    let draft = Flags::DRAFT | Flags::SEEN;
    let first = append(&client.provider, &drafts, &simple("draft 1"), draft, None)
        .await
        .unwrap();
    client.until_there(&drafts, &["draft 1"]).await;
    let row = client.row("draft 1");
    assert_eq!(row.flags & draft, draft);
    assert!(row.revision.is_some() && row.global_id.is_none());
    let save = async |subject: &str, old: &RemoteRef, revision: Option<String>, retry: bool| {
        let bytes = bytes::Bytes::from(simple(subject));
        let op = RemoteOp::Append {
            mailbox: drafts.clone(),
            message: &bytes,
            flags: draft,
            received_at: None,
            message_id: message_id(subject),
            replace: Some((old.clone(), revision)),
        };
        client.provider.apply(op, retry).await.unwrap()
    };
    let created = |outcome: OpOutcome| {
        assert!(outcome.failed.is_empty(), "{:?}", outcome.failed);
        outcome.created.unwrap()
    };
    let second = created(save("draft 2", &first, row.revision, false).await);
    client.until_there(&drafts, &["draft 2"]).await;
    // At once, before a sync could tell the revision. And again, as if the answer had been lost.
    let third = created(save("draft 3", &second, None, false).await);
    let again = save("draft 3", &second, None, true).await;
    assert_eq!(
        again.missing,
        [second],
        "it has gone with the first attempt"
    );
    assert_eq!(third, created(again));
    client.until_there(&drafts, &["draft 3"]).await;

    // Somebody has only looked at it, or says that nobody has. That is no other version.
    let other = user.provider();
    flag(
        &other,
        std::slice::from_ref(&third),
        Flags::empty(),
        Flags::SEEN,
    )
    .await
    .unwrap();
    client
        .until(&drafts, "nobody has read it", |store| {
            let row = store.row("draft 3").unwrap();
            !row.flags.contains(Flags::SEEN)
        })
        .await;
    let revision = client.row("draft 3").revision;
    let fourth = created(save("draft 4", &third, revision, false).await);
    client.until_there(&drafts, &["draft 4"]).await;

    // Somebody else has changed it: both versions stay.
    let revision = client.row("draft 4").revision;
    flag(
        &other,
        std::slice::from_ref(&fourth),
        Flags::FLAGGED,
        Flags::empty(),
    )
    .await
    .unwrap();
    let outcome = save("draft 5", &fourth, revision, false).await;
    let refused: Vec<_> = outcome.failed.iter().map(|(r, e)| (r, e.kind)).collect();
    assert_eq!(refused, [(&fourth, ErrorKind::Conflict)]);
    client.until_there(&drafts, &["draft 4", "draft 5"]).await;
}

/// Whoever opens a draft again has to find everybody who is to get it, however the server tells it.
pub async fn drafts_keep_their_hidden_recipients(user: &User) {
    let client = Client::new(user).await;
    let drafts = client.folder(MailboxRole::Drafts);
    let sent = client.folder(MailboxRole::Sent);
    let secret = |subject: &str, bcc: &str| {
        simple(subject).replacen("Subject:", &format!("Bcc: {bcc}\r\nSubject:"), 1)
    };
    let carl = address(Some("Carl, C."), "carl@example.org");
    let dora = address(None, "dora@example.org");
    let emil = address(Some("Emil"), "emil@example.org");

    let mut old: Option<RemoteRef> = None;
    for (subject, bcc, expected) in [
        (
            "draft 1",
            "\"Carl, C.\" <carl@example.org>,\r\n dora@example.org",
            vec![carl.clone(), dora.clone()],
        ),
        (
            "draft 2",
            "dora@example.org, Emil <emil@example.org>",
            vec![dora, emil],
        ),
        ("draft 3", "", Vec::new()),
    ] {
        let message = match bcc {
            "" => simple(subject),
            bcc => secret(subject, bcc),
        };
        let op = RemoteOp::Append {
            mailbox: drafts.clone(),
            message: &bytes::Bytes::from(message),
            flags: Flags::DRAFT | Flags::SEEN,
            received_at: None,
            message_id: message_id(subject),
            replace: old.take().map(|r| (r, None)),
        };
        old = client.apply(op).await.created;
        client.until_there(&drafts, &[subject]).await;
        assert_eq!(client.row(subject).headers.bcc, expected, "{subject}");

        let mut file = Vec::new();
        let r = client.r(subject);
        let size = client
            .provider
            .fetch_raw(&r, Priority::Interactive, &mut file)
            .await
            .unwrap();
        assert_eq!(size, file.len() as u64);
        let request = ContentRequest {
            token: 1,
            r#ref: r,
            parts: Vec::new(),
            want_raw: true,
            max_part_bytes: 1 << 20,
        };
        let mut content = Sink::ask(&client.provider, vec![request], Priority::Interactive).await;
        let Ok(RemoteContent::Raw(raw)) = content.remove(0) else {
            panic!("not the raw message")
        };
        for raw in [&file[..], &raw] {
            let text = String::from_utf8_lossy(raw);
            assert_eq!(pr_mime::parse_headers(raw).bcc, expected, "{text}");
            assert_eq!(pr_mime::parse_headers(raw).subject, subject);
            assert!(text.contains(&format!("Hello {subject}")), "{text}");
        }
    }

    // What was sent shows its owner who got it.
    append(
        &client.provider,
        &sent,
        &secret("sent", "\"Carl, C.\" <carl@example.org>"),
        Flags::SEEN,
        None,
    )
    .await
    .unwrap();
    client.until_there(&sent, &["sent"]).await;
    assert_eq!(client.row("sent").headers.bcc, [carl]);
}

pub async fn folders_are_managed(user: &User) {
    let mut client = Client::new(user).await;
    let provider = &client.provider;
    let work = create_folder(provider, "Work & <Life>", None)
        .await
        .unwrap();
    assert_eq!(work.path, ["Work & <Life>"]);
    assert!(work.can_rename && work.can_delete && work.role.is_none());
    let same = create_folder(provider, "Work & <Life>", None)
        .await
        .unwrap();
    assert_eq!(same.remote_id, work.remote_id);
    let inside = create_folder(provider, "Inside", Some(&work.remote_id))
        .await
        .unwrap();
    assert_eq!(inside.path, ["Work & <Life>", "Inside"]);
    assert_eq!(inside.parent.as_ref(), Some(&work.remote_id));

    let delete = |id: &str| RemoteOp::DeleteMailbox {
        mailbox: id.to_owned(),
    };
    assert_eq!(
        provider
            .apply(delete(&work.remote_id), false)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Invalid
    );
    let inbox = client.folder(MailboxRole::Inbox);
    assert_eq!(
        provider
            .apply(delete(&inbox), false)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Invalid
    );

    let rename = |id: &str, name: &str, parent: Option<Option<&str>>| RemoteOp::RenameMailbox {
        mailbox: id.to_owned(),
        name: name.to_owned(),
        parent: parent.map(|p| p.map(str::to_owned)),
    };
    let into_itself = rename(
        &work.remote_id,
        "Work & <Life>",
        Some(Some(&inside.remote_id)),
    );
    assert_eq!(
        provider.apply(into_itself, false).await.unwrap_err().kind,
        ErrorKind::Invalid
    );
    let outcome = client
        .apply(rename(&inside.remote_id, "Outside", Some(None)))
        .await;
    let outside = outcome.mailbox.unwrap();
    assert_eq!(
        (outside.path.as_slice(), outside.parent.as_ref()),
        (["Outside".to_owned()].as_slice(), None)
    );
    // The id stays, so nothing has to be synchronised again.
    assert_eq!(outside.remote_id, inside.remote_id);
    let again = provider
        .apply(rename(&inside.remote_id, "Outside", Some(None)), true)
        .await
        .unwrap();
    assert_eq!(again.mailbox.unwrap(), outside);
    let taken = provider
        .apply(rename(&inside.remote_id, "Work & <Life>", None), false)
        .await
        .unwrap_err();
    assert_eq!(taken.kind, ErrorKind::Conflict, "{taken:?}");

    append(
        provider,
        &work.remote_id,
        &simple("in the way"),
        Flags::SEEN,
        None,
    )
    .await
    .unwrap();
    assert_eq!(
        provider
            .apply(delete(&work.remote_id), false)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Invalid
    );
    client.apply(delete(&outside.remote_id)).await;
    client.apply(delete(&outside.remote_id)).await;
    client.sync().await;
    let find = |id: &str| client.mailboxes.iter().find(|m| m.remote_id == id);
    assert_eq!(find(&work.remote_id).unwrap().total, Some(1));
    match find(&outside.remote_id) {
        // The next best thing is to put it where deleted things are.
        Some(there) => {
            assert!(user.quirks.folders_go_to_the_bin);
            let bin = role(&client.mailboxes, MailboxRole::Trash);
            assert_eq!(there.parent.as_deref(), Some(bin.as_str()));
        }
        None => assert!(!user.quirks.folders_go_to_the_bin),
    }
}

/// Text, HTML, a picture inside and a file with every byte there is.
pub fn with_everything(subject: &str) -> (String, Vec<u8>) {
    let file: Vec<u8> = (0..=255u8).cycle().take(70_000).collect();
    let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &file);
    let lines: Vec<&str> = encoded
        .as_bytes()
        .chunks(76)
        .map(|l| std::str::from_utf8(l).unwrap())
        .collect();
    let message = format!(
        "From: \"Jürgen Weiß\" <j@example.org>\r\nTo: you@example.org\r\nSubject: {subject}\r\n\
         Date: Tue, 1 Dec 2026 10:00:00 +0000\r\nMessage-ID: {}\r\nMIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=\"=_mixed_1\"\r\n\r\n\
         --=_mixed_1\r\nContent-Type: multipart/related; boundary=\"=_related_2\"\r\n\r\n\
         --=_related_2\r\nContent-Type: multipart/alternative; boundary=\"=_alternative_3\"\r\n\r\n\
         --=_alternative_3\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n\
         Gr=C3=BC=C3=9Fe & <Text>\r\n\
         --=_alternative_3\r\nContent-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n\
         <p>Gr=C3=BC=C3=9Fe &amp; <b>HTML</b> <img src=3D\"cid:pic@x\"></p>\r\n--=_alternative_3--\r\n\
         --=_related_2\r\nContent-Type: image/gif; name=pic.gif\r\nContent-ID: <pic@x>\r\n\
         Content-Disposition: inline; filename=pic.gif\r\nContent-Transfer-Encoding: base64\r\n\r\n\
         R0lGODlhAQABAAAAACH5BAEKAAEALAAAAAABAAEAAAICTAEAOw==\r\n--=_related_2--\r\n\
         --=_mixed_1\r\nContent-Type: application/octet-stream; name=\"bytes.bin\"\r\n\
         Content-Disposition: attachment; filename=\"bytes.bin\"\r\nContent-Transfer-Encoding: base64\r\n\r\n\
         {}\r\n--=_mixed_1--\r\n",
        message_id(subject),
        lines.join("\r\n")
    );
    (message, file)
}

fn wants(
    token: u64,
    row: &super::store::Row,
    want_raw: bool,
    max_part_bytes: u64,
) -> ContentRequest {
    let parts = row
        .parts
        .iter()
        .filter(|p| matches!(p.role, PartRole::Body | PartRole::Calendar));
    ContentRequest {
        token,
        r#ref: RemoteRef::Id(row.id.clone()),
        parts: parts.cloned().collect(),
        want_raw,
        max_part_bytes,
    }
}

fn text(content: &Result<RemoteContent>) -> (String, bool) {
    let Ok(RemoteContent::Encoded(parts)) = content else {
        panic!("{content:?}")
    };
    let [part] = parts.as_slice() else {
        panic!("{parts:?}")
    };
    assert_eq!(part.part.encoding, TransferEncoding::Identity);
    assert_eq!(part.part.charset.as_deref(), Some("utf-8"));
    (
        String::from_utf8(part.data.to_vec()).unwrap(),
        part.truncated,
    )
}

pub async fn contents_are_fetched(user: &User) {
    let client = Client::new(user).await;
    let inbox = client.folder(MailboxRole::Inbox);
    let (message, file) = with_everything("everything");
    user.deliver(&message);
    user.deliver(&simple("plain"));
    let long = "All work and no play. ".repeat(5000);
    user.deliver(
        &simple("long").replace(
            "Hello long",
            &long
                .as_bytes()
                .chunks(66)
                .map(|l| std::str::from_utf8(l).unwrap())
                .collect::<Vec<_>>()
                .join("\r\n"),
        ),
    );
    client
        .until_there(&inbox, &["everything", "long", "plain"])
        .await;

    let row = client.row("everything");
    let [body, picture, attached] = row.parts.as_slice() else {
        panic!("{:?}", row.parts)
    };
    assert_eq!(
        (body.role, body.mime.as_str()),
        (PartRole::Body, "text/html")
    );
    assert_eq!(
        (picture.mime.as_str(), picture.content_id.as_deref()),
        ("image/gif", Some("pic@x"))
    );
    // Shown to the user as a file if in doubt, because otherwise nobody would ever see it.
    let role = if user.quirks.nothing_is_inline {
        PartRole::Attachment
    } else {
        PartRole::Inline
    };
    assert_eq!(picture.role, role);
    assert_eq!(
        (attached.role, attached.name.as_deref()),
        (PartRole::Attachment, Some("bytes.bin"))
    );
    assert!(
        (60_000..90_000).contains(&attached.size),
        "{}",
        attached.size
    );

    let gone = append(&client.provider, &inbox, &simple("gone"), Flags::SEEN, None)
        .await
        .unwrap();
    client
        .apply(RemoteOp::Delete {
            refs: vec![gone.clone()],
        })
        .await;
    let lost = super::store::Row {
        id: match gone {
            RemoteRef::Id(id) => id,
            _ => panic!(),
        },
        ..client.row("plain")
    };
    for priority in [Priority::Interactive, Priority::Background] {
        let requests = vec![
            wants(1, &row, false, 1 << 20),
            wants(2, &client.row("plain"), false, 1 << 20),
            wants(3, &client.row("long"), false, 1000),
            wants(4, &row, true, 1 << 20),
            wants(5, &lost, false, 1 << 20),
            wants(6, &lost, true, 1 << 20),
        ];
        let all = Sink::ask(&client.provider, requests, priority).await;
        let (html, cut) = text(&all[0]);
        assert!(html.contains("Grüße &amp; <b>HTML</b>") && !cut, "{html}");
        assert!(text(&all[1]).0.contains("Hello plain"));
        let (long, cut) = text(&all[2]);
        assert!(
            (900..=1000).contains(&long.len()) && cut,
            "{} {cut}",
            long.len()
        );
        let Ok(RemoteContent::Raw(raw)) = &all[3] else {
            panic!("{:?}", all[3])
        };
        let raw = String::from_utf8_lossy(raw);
        assert!(raw.contains("Subject: everything") && raw.contains("bytes.bin"));
        for lost in &all[4..] {
            assert_eq!(lost.as_ref().unwrap_err().kind, ErrorKind::NotFound);
        }
    }

    let r = client.r("everything");
    let mut out = Vec::new();
    let n = client
        .provider
        .fetch_part(&r, attached, Priority::Interactive, &mut out)
        .await
        .unwrap();
    assert_eq!(n as usize, out.len());
    assert!(
        out == file,
        "the file is damaged: {} bytes instead of {}",
        out.len(),
        file.len()
    );
    let mut raw = Vec::new();
    let n = client
        .provider
        .fetch_raw(&r, Priority::Background, &mut raw)
        .await
        .unwrap();
    assert_eq!(n as usize, raw.len());
    assert!(raw.windows(19).any(|w| w == b"Subject: everything"));
    let nowhere = RemoteRef::Id(lost.id);
    let mut none = Vec::new();
    let e = client
        .provider
        .fetch_raw(&nowhere, Priority::Interactive, &mut none)
        .await
        .unwrap_err();
    assert_eq!((e.kind, none.len()), (ErrorKind::NotFound, 0));

    // Single messages, for a search or a notification.
    let refs = [client.r("plain"), nowhere, r];
    let mut found = client.provider.fetch_messages(&refs).await.unwrap();
    found.sort_by_key(|m| m.size);
    assert_eq!(
        found.iter().map(|m| &m.r#ref).collect::<Vec<_>>(),
        [&refs[0], &refs[2]]
    );
    assert_eq!(found[0].mailboxes, [inbox]);
}

/// Waits for a signal that `is` true for.
async fn heard(
    signals: &mut tokio::sync::mpsc::Receiver<RemoteSignal>,
    what: &str,
    is: impl Fn(&RemoteSignal) -> bool,
) {
    let wait = async {
        while let Some(signal) = signals.recv().await {
            if is(&signal) {
                return true;
            }
        }
        false
    };
    let heard = tokio::time::timeout(LONG, wait).await;
    assert_eq!(heard, Ok(true), "never heard of {what}");
}

pub async fn news_come_by_themselves(user: &User) {
    let client = Client::new(user).await;
    let (inbox, trash) = (
        client.folder(MailboxRole::Inbox),
        client.folder(MailboxRole::Trash),
    );
    let watcher = user.provider();
    let (send, mut signals) = tokio::sync::mpsc::channel(16);
    let scopes = client.scopes.clone();
    let watching = tokio::spawn(async move {
        let result = watcher.watch(&scopes, send).await;
        panic!("nobody watches any more: {result:?}");
    });
    heard(&mut signals, "listening", |s| {
        matches!(s, RemoteSignal::Listening)
    })
    .await;

    let changed = |id: &str| {
        let id = id.to_owned();
        move |s: &RemoteSignal| matches!(s, RemoteSignal::Changed { scopes } if scopes.contains(&id))
    };
    user.deliver(&simple("news"));
    heard(&mut signals, "a new message", changed(&inbox)).await;
    client.until_there(&inbox, &["news"]).await;
    let refs = vec![client.r("news")];
    flag(&client.provider, &refs, Flags::SEEN, Flags::empty())
        .await
        .unwrap();
    heard(&mut signals, "a flag", changed(&inbox)).await;
    let op = RemoteOp::Move {
        refs,
        from: inbox.clone(),
        to: trash.clone(),
    };
    client.apply(op).await;
    heard(&mut signals, "a move", changed(&trash)).await;
    let made = create_folder(&client.provider, "New", None).await.unwrap();
    heard(&mut signals, "a new folder", |s| {
        matches!(s, RemoteSignal::MailboxesChanged)
    })
    .await;
    client
        .apply(RemoteOp::DeleteMailbox {
            mailbox: made.remote_id,
        })
        .await;
    heard(&mut signals, "a lost folder", |s| {
        matches!(s, RemoteSignal::MailboxesChanged)
    })
    .await;
    assert!(!watching.is_finished());
    watching.abort();
}

pub async fn only_what_has_changed_is_synchronised(user: &User) {
    let mut client = Client::new(user).await;
    // What has not changed then is for the sync to find out.
    let certain = !user.quirks.folders_say_little;
    let (inbox, trash) = (
        client.folder(MailboxRole::Inbox),
        client.folder(MailboxRole::Trash),
    );
    append(
        &client.provider,
        &inbox,
        &simple("here"),
        Flags::empty(),
        None,
    )
    .await
    .unwrap();
    // The server's clock only knows seconds, so what has just changed is not trusted.
    tokio::time::sleep(std::time::Duration::from_millis(3500)).await;
    client.sync().await;
    let ask = async |client: &Client| {
        let states: Vec<_> = client
            .scopes
            .iter()
            .map(|s| (s.clone(), client.store.lock().states.get(&s.id).cloned()))
            .collect();
        let mut changed = client.provider.changed(&states).await.unwrap();
        changed.sort();
        changed
    };
    assert!(!certain || ask(&client).await.is_empty());

    let there = append(
        &client.provider,
        &trash,
        &simple("there"),
        Flags::empty(),
        None,
    )
    .await
    .unwrap();
    let changed = ask(&client).await;
    assert!(changed.contains(&trash) && (!certain || changed.len() == 1));
    client.sync().await;
    flag(
        &client.provider,
        &[client.r("here")],
        Flags::FLAGGED,
        Flags::empty(),
    )
    .await
    .unwrap();
    assert!(ask(&client).await.contains(&inbox));
    client.sync().await;
    client.apply(RemoteOp::Delete { refs: vec![there] }).await;
    assert!(ask(&client).await.contains(&trash));
    client.sync().await;
    tokio::time::sleep(std::time::Duration::from_millis(3500)).await;
    ask(&client).await;
    client.sync().await;
    assert!(!certain || ask(&client).await.is_empty());
}

/// Says what is missing or too much instead of printing everything.
#[track_caller]
pub fn assert_same(found: &[String], expected: &[String]) {
    let missing: Vec<_> = expected.iter().filter(|e| !found.contains(e)).collect();
    let extra: Vec<_> = found.iter().filter(|f| !expected.contains(f)).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "missing: {missing:?}, too much: {extra:?}"
    );
    assert_eq!(found.len(), expected.len(), "some are there twice");
}

/// Stores `n` messages, five of which arrive in each second. Returns their subjects, the oldest
/// first, and the time of the first.
pub async fn fill(user: &User, mailbox: &str, n: usize) -> (Vec<String>, i64) {
    use futures_util::StreamExt;
    let provider = user.provider();
    let start = 1_700_000_000;
    let subjects: Vec<String> = (0..n).map(|n| format!("m {n:05}")).collect();
    let provider = &provider;
    let jobs =
        futures_util::stream::iter(subjects.iter().enumerate()).map(|(n, subject)| async move {
            let time = start + (n / 5) as i64;
            append(provider, mailbox, &simple(subject), Flags::SEEN, Some(time))
                .await
                .unwrap();
        });
    jobs.buffer_unordered(4).collect::<Vec<()>>().await;
    (subjects, start)
}

pub async fn a_large_folder_shows_the_newest_first(user: &User) {
    let other = user.provider();
    let archive = create_folder(&other, "Archive", None)
        .await
        .unwrap()
        .remote_id;
    let (subjects, start) = fill(user, &archive, 1300).await;

    let provider = user.provider();
    let store = Store::default();
    let mailboxes = provider.list_mailboxes().await.unwrap();
    store.learn(&mailboxes);
    let scopes = provider.scopes(&mailboxes);
    let scope = scope(&scopes, &archive);
    // The first call shows the newest, without going through the folder.
    provider.sync(scope, &store.context(scope)).await.unwrap();
    assert_same(&store.subjects(&archive), &subjects[1250..]);
    // What arrives during the long way through the folder is there with the next sync.
    append(
        &other,
        &archive,
        &simple("just now"),
        Flags::empty(),
        Some(time_now()),
    )
    .await
    .unwrap();
    provider.sync(scope, &store.context(scope)).await.unwrap();
    assert!(store.row("just now").is_some());

    // One step at a time, and between them somebody else changes old and new messages.
    let id = |subject: &str| store.row(subject).map(|r| RemoteRef::Id(r.id));
    let newest = id("m 01299").unwrap();
    let mut gone = vec!["m 01299".to_owned()];
    other
        .apply(RemoteOp::Delete { refs: vec![newest] }, false)
        .await
        .unwrap();
    let mut steps = 0;
    while !provider
        .backfill(scope, &store.context(scope))
        .await
        .unwrap()
        .done
    {
        steps += 1;
        assert!(steps < 200, "the backfill does not end");
        if steps % 2 == 1 && gone.len() < 8 {
            // One that the client knows by now, and one that it does not.
            let known = store.subjects(&archive);
            let victim = known[known.len() / 3].clone();
            other
                .apply(
                    RemoteOp::Delete {
                        refs: vec![id(&victim).unwrap()],
                    },
                    false,
                )
                .await
                .unwrap();
            gone.push(victim);
        }
    }
    store.sync(&provider, scope).await.unwrap();
    let mut expected: Vec<String> = subjects
        .iter()
        .filter(|s| !gone.contains(s))
        .cloned()
        .collect();
    expected.insert(0, "just now".into());
    assert_same(&store.subjects(&archive), &expected);
    assert!(store.rows().iter().all(|r| r.received_at >= start));
    let state = store.lock().states[&archive].clone();
    assert!(state.0.len() < 40_000, "a state of {} bytes", state.0.len());
}

pub async fn only_the_wanted_time_is_synchronised(user: &User) {
    let other = user.provider();
    let archive = create_folder(&other, "Archive", None)
        .await
        .unwrap()
        .remote_id;
    let (subjects, start) = fill(user, &archive, 700).await;
    let provider = user.provider();
    let store = Store::default();
    let mailboxes = provider.list_mailboxes().await.unwrap();
    store.learn(&mailboxes);
    let scopes = provider.scopes(&mailboxes);
    let scope = scope(&scopes, &archive);
    let all = async |store: &Store| {
        store.sync(&provider, scope).await.unwrap();
        store.backfill(&provider, scope).await.unwrap();
        store.subjects(&archive)
    };
    // Everything from second 100 on.
    *store.oldest_wanted.lock().unwrap() = Some(start + 100);
    assert_same(&all(&store).await, &subjects[500..]);
    // Something old arrives in the folder and is left out, something new is not.
    append(
        &other,
        &archive,
        &simple("old"),
        Flags::SEEN,
        Some(start + 50),
    )
    .await
    .unwrap();
    append(
        &other,
        &archive,
        &simple("new"),
        Flags::SEEN,
        Some(start + 5000),
    )
    .await
    .unwrap();
    let mut expected = subjects[500..].to_vec();
    expected.push("new".into());
    assert_same(&all(&store).await, &expected);
    // The user wants more.
    *store.oldest_wanted.lock().unwrap() = Some(start + 20);
    let mut expected = subjects[100..].to_vec();
    expected.extend(["new".into(), "old".into()]);
    assert_same(&all(&store).await, &expected);
    *store.oldest_wanted.lock().unwrap() = None;
    let mut expected = subjects;
    expected.extend(["new".into(), "old".into()]);
    assert_same(&all(&store).await, &expected);
}

/// Whatever the write is that fails, going on from what was written leads to the same end.
pub async fn an_interrupted_sync_goes_on(user: &User) {
    let other = user.provider();
    let archive = create_folder(&other, "Archive", None)
        .await
        .unwrap()
        .remote_id;
    let (subjects, _) = fill(user, &archive, 640).await;
    let store = Store::default();
    let mut deaths = 0;
    loop {
        // A new process each time, which may write three times before it dies.
        let provider = user.provider();
        let mailboxes = provider.list_mailboxes().await.unwrap();
        store.learn(&mailboxes);
        let scopes = provider.scopes(&mailboxes);
        let scope = scope(&scopes, &archive);
        store.lock().fail_after = Some(3);
        let result = match store.sync(&provider, scope).await {
            Ok(()) => store.backfill(&provider, scope).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(()) => break,
            Err(e) => assert_eq!(e.kind, ErrorKind::Storage, "{e:?}"),
        }
        deaths += 1;
        assert!(deaths < 100, "it gets nowhere");
    }
    assert!(deaths > 2);
    store.lock().fail_after = None;
    assert_same(&store.subjects(&archive), &subjects);
}

pub async fn the_server_searches(user: &User) {
    let client = Client::new(user).await;
    let inbox = client.folder(MailboxRole::Inbox);
    let archive = create_folder(&client.provider, "Archive", None)
        .await
        .unwrap()
        .remote_id;
    let day = |n: i64| 1_780_000_000 + n * 86_400;
    let from = |name: &str, address: &str, subject: &str| {
        simple(subject).replace(
            "Someone <someone@example.org>",
            &format!("{name} <{address}>"),
        )
    };
    let (attached, _) = with_everything("files");
    let all = [
        (
            &inbox,
            from("Anna Bell", "anna@example.org", "Project plan"),
            Flags::empty(),
            0,
        ),
        (
            &inbox,
            from("Bert", "bert@example.net", "Lunch"),
            Flags::SEEN,
            1,
        ),
        (
            &archive,
            from("Anna Bell", "anna@example.org", "Old project"),
            Flags::SEEN | Flags::FLAGGED,
            2,
        ),
        (&archive, attached, Flags::SEEN, 3),
    ];
    let mut names = HashMap::new();
    for (folder, message, flags, n) in &all {
        let id = append(&client.provider, folder, message, *flags, Some(day(*n)))
            .await
            .unwrap();
        names.insert(id, *n);
    }
    let find = async |query: RemoteQuery, limit: u32| {
        // An index needs a moment for what is new.
        let refs = match client.provider.search(&query, limit).await {
            Ok(refs) => refs,
            Err(e) => panic!("{query:?}: {e:?} {:?}", e.detail),
        };
        refs.iter().map(|r| names[r]).collect::<Vec<_>>()
    };
    let nothing = RemoteQuery::default;
    let some = |all: &[&str]| all.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    // Newest first, from everywhere, and no more than wanted.
    assert_eq!(find(nothing(), 100).await, [3, 2, 1, 0]);
    assert_eq!(find(nothing(), 3).await, [3, 2, 1]);
    assert_eq!(find(nothing(), 0).await, [0i64; 0]);
    let here = || RemoteQuery {
        mailbox: Some(inbox.clone()),
        ..nothing()
    };
    assert_eq!(find(here(), 100).await, [1, 0]);

    assert_eq!(
        find(
            RemoteQuery {
                unread: Some(true),
                ..nothing()
            },
            100
        )
        .await,
        [0]
    );
    assert_eq!(
        find(
            RemoteQuery {
                unread: Some(false),
                ..here()
            },
            100
        )
        .await,
        [1]
    );
    assert_eq!(
        find(
            RemoteQuery {
                flagged: Some(true),
                ..nothing()
            },
            100
        )
        .await,
        [2]
    );
    assert_eq!(
        find(
            RemoteQuery {
                flagged: Some(false),
                ..nothing()
            },
            100
        )
        .await,
        [3, 1, 0]
    );
    assert_eq!(
        find(
            RemoteQuery {
                has_attachment: Some(true),
                ..nothing()
            },
            100
        )
        .await,
        [3]
    );
    assert_eq!(
        find(
            RemoteQuery {
                larger: Some(50_000),
                ..nothing()
            },
            100
        )
        .await,
        [3]
    );
    assert_eq!(
        find(
            RemoteQuery {
                smaller: Some(50_000),
                ..nothing()
            },
            100
        )
        .await,
        [2, 1, 0]
    );
    let between = RemoteQuery {
        since: Some(day(1)),
        before: Some(day(3)),
        ..nothing()
    };
    assert_eq!(find(between.clone(), 100).await, [2, 1]);

    assert_eq!(
        find(
            RemoteQuery {
                subject: some(&["project"]),
                ..nothing()
            },
            100
        )
        .await,
        [2, 0]
    );
    assert_eq!(
        find(
            RemoteQuery {
                subject: some(&["project", "plan"]),
                ..nothing()
            },
            100
        )
        .await,
        [0]
    );
    assert_eq!(
        find(
            RemoteQuery {
                from: some(&["bell"]),
                ..nothing()
            },
            100
        )
        .await,
        [2, 0]
    );
    assert_eq!(
        find(
            RemoteQuery {
                from: some(&["bert@example.net"]),
                ..nothing()
            },
            100
        )
        .await,
        [1]
    );
    let mixed = RemoteQuery {
        from: some(&["anna"]),
        unread: Some(true),
        ..here()
    };
    assert_eq!(find(mixed, 100).await, [0]);
    let mixed = RemoteQuery {
        from: some(&["anna"]),
        ..between
    };
    // Days, for an index that does not know the hour.
    assert!(matches!(find(mixed, 100).await.as_slice(), [2] | [2, 0]));
    assert_eq!(
        find(
            RemoteQuery {
                text: some(&["Hello lunch"]),
                ..nothing()
            },
            100
        )
        .await,
        [1]
    );
    assert_eq!(
        find(
            RemoteQuery {
                text: some(&["nowhere"]),
                ..nothing()
            },
            100
        )
        .await,
        [0i64; 0]
    );

    let gone = create_folder(&client.provider, "Gone", None)
        .await
        .unwrap()
        .remote_id;
    client
        .apply(RemoteOp::DeleteMailbox {
            mailbox: gone.clone(),
        })
        .await;
    let lost = RemoteQuery {
        mailbox: Some(gone),
        ..nothing()
    };
    assert_eq!(find(lost, 100).await, [0i64; 0]);
    if !user.quirks.no_category_search {
        let first = client.provider.search(&nothing(), 1).await.unwrap();
        label(&client.provider, &first, &["My work"], &[])
            .await
            .unwrap();
        let labelled = RemoteQuery {
            mailbox: Some("kw:My work".into()),
            ..nothing()
        };
        assert_eq!(find(labelled.clone(), 100).await, [3]);
        assert_eq!(
            find(
                RemoteQuery {
                    subject: some(&["files"]),
                    ..labelled
                },
                100
            )
            .await,
            [3]
        );
    }
}

pub async fn the_owner_is_away(user: &User) {
    let provider = user.provider();
    let known = provider.identities().await.unwrap();
    assert_eq!(
        known.iter().map(|a| a.email.as_str()).collect::<Vec<_>>(),
        [user.address.as_str()]
    );

    let before = provider.vacation().await.unwrap();
    assert!(!before.enabled && before.message.is_empty(), "{before:?}");
    let now = time_now();
    let away = Vacation {
        enabled: true,
        from: Some(now + 86_400),
        until: Some(now + 10 * 86_400),
        subject: String::new(),
        message: "I am away.\n\n  Yours, <Jürgen> & co.".into(),
        contacts_only: !user.quirks.replies_to_everybody,
    };
    provider.set_vacation(&away).await.unwrap();
    assert_eq!(user.provider().vacation().await.unwrap(), away);
    let always = Vacation {
        from: None,
        until: None,
        contacts_only: false,
        ..away.clone()
    };
    provider.set_vacation(&always).await.unwrap();
    assert_eq!(provider.vacation().await.unwrap(), always);
    // Back again. The text stays for the next time.
    let back = Vacation {
        enabled: false,
        ..always
    };
    provider.set_vacation(&back).await.unwrap();
    assert_eq!(provider.vacation().await.unwrap(), back);
    let empty = Vacation {
        enabled: true,
        message: String::new(),
        ..back
    };
    assert_eq!(
        provider.set_vacation(&empty).await.unwrap_err().kind,
        ErrorKind::Invalid
    );
}
