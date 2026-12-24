use super::*;
use crate::testing::{Scripted, connector, password};
use bytes::Bytes;
use pr_types::{Flags, MailboxKind};

const WORK: &str = "C: %a SELECT \"Work\"
     S: * 9 EXISTS
     S: * FLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft Junk)
     S: * OK [PERMANENTFLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft Junk \\*)] kept
     S: * OK [UIDVALIDITY 5] valid
     S: %a OK [READ-WRITE] open\n";

/// Runs an operation against servers that follow these scripts, one for each connection.
async fn run_on(
    caps: &str,
    scripts: &[String],
    op: RemoteOp<'_>,
    retry: bool,
) -> (Result<OpOutcome>, Pool) {
    run_with(&Facts::default(), caps, scripts, op, retry).await
}

/// The same with what was learnt before.
async fn run_with(
    facts: &Facts,
    caps: &str,
    scripts: &[String],
    op: RemoteOp<'_>,
    retry: bool,
) -> (Result<OpOutcome>, Pool) {
    let scripts: Vec<String> = scripts
        .iter()
        .map(|s| format!("S: * PREAUTH [CAPABILITY IMAP4rev1 {caps}] ready\n{s}"))
        .collect();
    let server = Scripted::new(&scripts.iter().map(String::as_str).collect::<Vec<_>>());
    let pool = Pool::new(connector(server.port, password("secret")));
    let out = run(&pool, facts, &op, retry).await;
    // Whoever had it wrong, the script knows it better.
    pool.trim().await;
    server.finish();
    (out, pool)
}

async fn run_one(caps: &str, script: &str, op: RemoteOp<'_>, retry: bool) -> OpOutcome {
    let script = format!("{script}\nC: %a LOGOUT\nS: %a OK");
    run_on(caps, &[script], op, retry).await.0.unwrap()
}

fn at(mailbox: &str, uid: u32) -> RemoteRef {
    RemoteRef::Uid {
        mailbox: mailbox.into(),
        uidvalidity: 5,
        uid,
    }
}

fn work(uids: impl IntoIterator<Item = u32>) -> Vec<RemoteRef> {
    uids.into_iter().map(|uid| at("Work", uid)).collect()
}

fn archive(uids: impl IntoIterator<Item = u32>) -> RemoteOp<'static> {
    RemoteOp::Move {
        refs: work(uids),
        from: "Work".into(),
        to: "Old".into(),
    }
}

fn new_at(uid: u32) -> Option<RemoteRef> {
    Some(RemoteRef::Uid {
        mailbox: "Old".into(),
        uidvalidity: 77,
        uid,
    })
}

/// The server announces MOVE and does not know it. Of two copies it names only one, because the
/// other message had just gone.
#[tokio::test]
async fn a_move_in_three_steps() {
    let script = format!(
        "{WORK}
         C: %a UID FETCH 3:4 (UID)
         C: %b UID MOVE 3:4 \"Old\"
         S: * 1 FETCH (UID 3)
         S: * 2 FETCH (UID 4)
         S: %a OK
         S: %b BAD Unknown command
         C: %a UID FETCH 3:4 (UID)
         C: %b UID COPY 3:4 \"Old\"
         S: * 1 FETCH (UID 3)
         S: * 2 FETCH (UID 4)
         S: %a OK
         S: %b OK [COPYUID 77 4 12] copied
         C: %a UID STORE 4 +FLAGS.SILENT (\\Deleted)
         C: %b UID FETCH 4 (UID FLAGS)
         C: %c UID EXPUNGE 4
         S: %a OK
         S: * 2 FETCH (UID 4 FLAGS (\\Seen \\Deleted))
         S: %b OK
         S: * 2 EXPUNGE
         S: %c OK"
    );
    let out = run_one("MOVE UIDPLUS", &script, archive([3, 4]), false).await;
    assert_eq!(out.moved, [(at("Work", 4), new_at(12))]);
    assert_eq!(out.missing, [at("Work", 3)]);
}

/// Numbers that do not fit together are worse than none.
#[tokio::test]
async fn nonsense_about_the_new_place() {
    for codes in [
        "COPYUID 77 3:4 9",
        "COPYUID 0 3:4 9:10",
        "COPYUID 77 3:99999999 1:99999997",
        "COPYUID",
        "COPYUID 77 5:6 9:10",
    ] {
        let script = format!(
            "{WORK}
             C: %a UID FETCH 3:4 (UID)
             C: %b UID MOVE 3:4 \"Old\"
             S: * 1 FETCH (UID 3)
             S: * 2 FETCH (UID 4)
             S: %a OK
             S: * OK [{codes}] moved
             S: * 1 EXPUNGE
             S: * 1 EXPUNGE
             S: %b OK Done"
        );
        let out = run_one("MOVE UIDPLUS", &script, archive([3, 4]), false).await;
        assert_eq!(
            out.moved,
            [(at("Work", 3), None), (at("Work", 4), None)],
            "{codes}"
        );
    }
}

/// `COPYUID` comes before the end (RFC 6851, 4.3), and the connection is lost after it. What was
/// moved is known, and the rest can be tried again.
#[tokio::test]
async fn half_a_move() {
    let one = format!(
        "{WORK}
         C: %a UID FETCH 1,3 (UID)
         C: %b UID MOVE 1,3 \"Old\"
         S: * 1 FETCH (UID 1)
         S: * 3 FETCH (UID 3)
         S: %a OK
         S: * OK [COPYUID 77 3 21] moved
         S: * 3 EXPUNGE"
    );
    let out = run_on("MOVE UIDPLUS", &[one], archive([1, 3]), false)
        .await
        .0
        .unwrap();
    assert_eq!(out.moved, [(at("Work", 3), new_at(21))]);
    assert_eq!(out.failed.len(), 1);
    assert_eq!(
        (&out.failed[0].0, out.failed[0].1.kind),
        (&at("Work", 1), ErrorKind::Network)
    );
}

/// Without UIDPLUS, `EXPUNGE` would take with it what another program has marked.
#[tokio::test]
async fn the_marks_of_others() {
    let delete = |marked: &str, then: &str| {
        format!(
            "{WORK}
             C: %a UID STORE 3 +FLAGS.SILENT (\\Deleted)
             C: %b UID FETCH 3 (UID FLAGS)
             S: %a OK
             S: * 3 FETCH (UID 3 FLAGS (\\Deleted))
             S: %b OK
             C: %a UID SEARCH DELETED
             S: * SEARCH {marked}
             S: %a OK
             {then}"
        )
    };
    let op = || RemoteOp::Delete { refs: work([3]) };
    let alone = delete("3", "C: %a EXPUNGE\nS: * 3 EXPUNGE\nS: %a OK");
    assert!(run_one("", &alone, op(), false).await.failed.is_empty());
    assert!(
        run_one("", &delete("2 3", ""), op(), false)
            .await
            .failed
            .is_empty()
    );
    // Announced, but not understood.
    let script = delete("2 3", "").replace(
        "C: %b UID FETCH 3 (UID FLAGS)",
        "C: %b UID FETCH 3 (UID FLAGS)\nC: %c UID EXPUNGE 3",
    );
    let script = script.replace("S: %b OK", "S: %b OK\nS: %c BAD what?");
    assert!(
        run_one("UIDPLUS", &script, op(), false)
            .await
            .failed
            .is_empty()
    );
}

/// The connection is lost after messages were marked and before they could be removed. If their marks counted as
/// those of somebody else, nothing would ever be removed from this mailbox again.
#[tokio::test]
async fn marks_of_an_interrupted_attempt() {
    let facts = Facts::default();
    let op = |uid| RemoteOp::Delete { refs: work([uid]) };
    let mark = |uid: u32| {
        format!(
            "{WORK}
             C: %a UID STORE {uid} +FLAGS.SILENT (\\Deleted)
             C: %b UID FETCH {uid} (UID FLAGS)
             S: %a OK
             S: * {uid} FETCH (UID {uid} FLAGS (\\Deleted))
             S: %b OK
             C: %a UID SEARCH DELETED\n"
        )
    };
    let (cut, pool) = run_with(&facts, "", &[mark(3)], op(3), false).await;
    assert!(cut.is_err());
    drop(pool);
    // Somebody else has marked one, too. Ours have to wait for them.
    let waits = mark(4) + "S: * SEARCH 2 3 4\nS: %a OK\nC: %a LOGOUT\nS: %a OK";
    assert!(run_with(&facts, "", &[waits], op(4), false).await.0.is_ok());
    let all = mark(5)
        + "S: * SEARCH 3 4 5\nS: %a OK\nC: %a EXPUNGE\nS: * 3 EXPUNGE\nS: %a OK\nC: %a LOGOUT\nS: %a OK";
    assert!(run_with(&facts, "", &[all], op(5), false).await.0.is_ok());
    assert_eq!(
        facts.marked(&Place {
            mailbox: "Work".into(),
            uidvalidity: 5
        }),
        UidSet::new()
    );
}

/// After a sync there may be nobody left who asks for it a second time.
#[tokio::test]
async fn what_was_interrupted_is_finished() {
    let find = "C: %a UID SEARCH DELETED\nS: * SEARCH 3 4\nS: %a OK\nC: %a EXPUNGE\nS: %a OK";
    let unknown = format!("C: %a UID EXPUNGE 3:4\nS: %a BAD what?\n{find}");
    for (caps, rest) in [
        (
            "UIDPLUS",
            "C: %a UID EXPUNGE 3:4\nS: * 3 EXPUNGE\nS: * 3 EXPUNGE\nS: %a OK",
        ),
        ("UIDPLUS", "C: %a UID EXPUNGE 3:4\nS: %a NO not now"),
        ("UIDPLUS", unknown.as_str()),
        ("", find),
    ] {
        let facts = Facts::default();
        let cut = format!("{WORK}C: %a UID STORE 3:4 +FLAGS.SILENT (\\Deleted)\nS: %a OK");
        let op = RemoteOp::Delete { refs: work([3, 4]) };
        assert!(run_with(&facts, caps, &[cut], op, false).await.0.is_err());

        let hello = format!("S: * PREAUTH [CAPABILITY IMAP4rev1 {caps}] ready\n");
        let server = Scripted::new(&[&format!("{hello}{WORK}{rest}")]);
        let mut s = connector(server.port, password("secret"))
            .open()
            .await
            .unwrap();
        // Nothing is said to the server about other mailboxes, or a second time.
        for mailbox in ["Old", "Work", "Work"] {
            moves::finish(&mut s, &facts, mailbox).await.unwrap();
        }
        drop(s);
        server.finish();
    }
}

/// The program itself was ended before what was marked could be removed, so all it knows is that there was an
/// attempt. One of the copies is where it was to go. Somebody has moved the other one on, and would not want to
/// see it twice.
#[tokio::test]
async fn marks_from_before_the_start() {
    let items = "(UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])";
    let message = |seq: u32, uid: u32, flags: &str, id: &str| {
        format!(
            "S: * {seq} FETCH (UID {uid} FLAGS ({flags}) INTERNALDATE \"01-Dec-2026 10:00:00 +0000\" RFC822.SIZE 90 BODY[HEADER.FIELDS (MESSAGE-ID)] \"Message-ID: <{id}>\")\n"
        )
    };
    let script = format!("{WORK}C: %a UID FETCH 3:4 {items}\n")
        + &message(3, 3, "\\Deleted", "a@x")
        + &message(4, 4, "\\Deleted", "b@x")
        + &format!(
            "S: %a OK
             C: %a EXAMINE \"Old\"
             S: * 1 EXISTS
             S: * OK [UIDVALIDITY 77] valid
             S: %a OK [READ-ONLY] open
             C: %a FETCH 1:* {items}\n"
        )
        + &message(1, 12, "", "a@x")
        + &format!(
            "S: %a OK
             C: %a UID SEARCH HEADER MESSAGE-ID \"b@x\"
             S: * SEARCH
             S: %a OK
             {WORK}
             C: %a UID STORE 3:4 +FLAGS.SILENT (\\Deleted)
             C: %b UID FETCH 3:4 (UID FLAGS)
             S: %a OK
             S: * 3 FETCH (UID 3 FLAGS (\\Deleted))
             S: * 4 FETCH (UID 4 FLAGS (\\Deleted))
             S: %b OK
             C: %a UID SEARCH DELETED
             S: * SEARCH 3 4
             S: %a OK
             C: %a EXPUNGE
             S: * 3 EXPUNGE
             S: * 3 EXPUNGE
             S: %a OK"
        );
    let out = run_one("", &script, archive([3, 4]), true).await;
    assert_eq!(out.moved, [(at("Work", 3), new_at(12))]);
    assert_eq!(out.missing, [at("Work", 4)]);
}

/// The server says yes and does nothing.
#[tokio::test]
async fn what_is_not_kept_is_reported() {
    let op = |add, remove| RemoteOp::SetFlags {
        refs: work([3, 4]),
        add,
        remove,
    };
    // Another program has given the message a flag under a name that the server had not listed.
    let script = format!(
        "{WORK}
         C: %a UID STORE 3:4 +FLAGS.SILENT (\\Flagged)
         C: %b UID STORE 3:4 -FLAGS.SILENT (Junk)
         C: %c UID FETCH 3:4 (UID FLAGS)
         S: %a OK
         S: %b OK
         S: * 3 FETCH (UID 3 FLAGS (\\Flagged $Junk))
         S: * 4 FETCH (UID 4 FLAGS (\\Seen \\Flagged))
         S: * 3 FETCH (UID 3 MODSEQ (7))
         S: %c OK
         C: %a UID STORE 3 +FLAGS.SILENT (\\Flagged)
         C: %b UID STORE 3 -FLAGS.SILENT ($Junk Junk)
         C: %c UID FETCH 3 (UID FLAGS)
         S: %a OK
         S: %b OK
         S: * 3 FETCH (UID 3 FLAGS (\\Flagged))
         S: %c OK"
    );
    let out = run_one("", &script, op(Flags::FLAGGED, Flags::JUNK), false).await;
    assert!(out.failed.is_empty() && out.missing.is_empty());

    let script = format!(
        "{WORK}
         C: %a UID STORE 3:4 +FLAGS.SILENT (\\Seen)
         C: %b UID FETCH 3:4 (UID FLAGS)
         S: %a OK
         S: * 3 FETCH (UID 3 FLAGS (\\Seen))
         S: * 4 FETCH (UID 4 FLAGS ())
         S: %b OK
         C: %a UID STORE 4 +FLAGS.SILENT (\\Seen)
         C: %b UID FETCH 4 (UID FLAGS)
         S: %a OK
         S: * 4 FETCH (UID 4 FLAGS ())
         S: %b OK"
    );
    let out = run_one("", &script, op(Flags::SEEN, Flags::empty()), false).await;
    assert_eq!(
        out.failed
            .iter()
            .map(|(r, e)| (r.clone(), e.kind))
            .collect::<Vec<_>>(),
        [(at("Work", 4), ErrorKind::Permission)]
    );
}

/// Yahoo knows a few keywords and refuses others.
#[tokio::test]
async fn keywords_are_refused() {
    let script = format!(
        "{WORK}
         C: %a UID STORE 3 +FLAGS.SILENT (\\Seen $Forwarded)
         C: %b UID FETCH 3 (UID FLAGS)
         S: %a BAD [CLIENTBUG] STORE Bad flag
         S: * 3 FETCH (UID 3 FLAGS ())
         S: %b OK
         C: %a UID STORE 3 +FLAGS.SILENT (\\Seen)
         C: %b UID FETCH 3 (UID FLAGS)
         S: %a OK
         S: * 3 FETCH (UID 3 FLAGS (\\Seen))
         S: %b OK"
    );
    let op = RemoteOp::SetFlags {
        refs: work([3]),
        add: Flags::SEEN | Flags::FORWARDED,
        remove: Flags::empty(),
    };
    let out = run_one("", &script, op, false).await;
    assert!(out.failed.is_empty() && out.missing.is_empty());

    let script = "C: %a APPEND \"Sent\" (\\Seen $Forwarded) {2}
         S: %a BAD [CLIENTBUG] APPEND Bad flag
         C: %a APPEND \"Sent\" (\\Seen) {2}
         S: + go on
         C: hi
         S: %a OK [APPENDUID 5 8] stored";
    let message = Bytes::from_static(b"hi");
    let op = RemoteOp::Append {
        mailbox: "Sent".into(),
        message: &message,
        flags: Flags::SEEN | Flags::FORWARDED,
        received_at: None,
        message_id: "x@y".into(),
        replace: None,
    };
    assert_eq!(
        run_one("", script, op, false).await.created,
        Some(at("Sent", 8))
    );
}

/// In a mailbox where nothing can be marked, that is an error and not a surprise.
#[tokio::test]
async fn flags_the_mailbox_cannot_keep() {
    let script = "C: %a SELECT \"Work\"
         S: * 9 EXISTS
         S: * FLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft)
         S: * OK [PERMANENTFLAGS (\\Seen)] Limited
         S: * OK [UIDVALIDITY 5] valid
         S: %a OK [READ-WRITE] open\n";
    // Only what is kept is sent.
    let more = "C: %a UID STORE 3 +FLAGS.SILENT (\\Seen)
         C: %b UID FETCH 3 (UID FLAGS)
         S: %a OK
         S: * 3 FETCH (UID 3 FLAGS (\\Seen))
         S: %b OK";
    let op = |add| RemoteOp::SetFlags {
        refs: work([3]),
        add,
        remove: Flags::empty(),
    };
    let all = Flags::SEEN | Flags::FLAGGED | Flags::FORWARDED;
    assert!(
        run_one("", &format!("{script}{more}"), op(all), false)
            .await
            .failed
            .is_empty()
    );
    assert!(
        run_one("", script, op(Flags::FLAGGED), false)
            .await
            .failed
            .is_empty()
    );
    let label = RemoteOp::SetLabels {
        refs: work([3]),
        add: vec!["kw:a".into()],
        remove: vec![],
    };
    let e = run_on("", &[format!("{script}C: %a LOGOUT")], label, false)
        .await
        .0
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);

    let script = script.replace("READ-WRITE", "READ-ONLY") + "C: %a LOGOUT";
    let e = run_on("", &[script], op(Flags::SEEN), false)
        .await
        .0
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Permission);
}

/// Somebody has deleted a message, and the server insists on telling before it goes on.
#[tokio::test]
async fn the_server_wants_to_say_something_first() {
    let script = format!(
        "{WORK}
         C: %a UID STORE 3:4 +FLAGS.SILENT (\\Seen)
         C: %b UID FETCH 3:4 (UID FLAGS)
         S: %a NO [EXPUNGEISSUED] Some of the requested messages no longer exist.
         S: * 4 FETCH (UID 4 FLAGS (\\Seen))
         S: %b NO [EXPUNGEISSUED] Some of the requested messages no longer exist.
         C: %a NOOP
         S: * 3 EXPUNGE
         S: %a OK
         C: %a UID STORE 3:4 +FLAGS.SILENT (\\Seen)
         C: %b UID FETCH 3:4 (UID FLAGS)
         S: %a OK
         S: * 3 FETCH (UID 4 FLAGS (\\Seen))
         S: %b OK"
    );
    let op = RemoteOp::SetFlags {
        refs: work([3, 4]),
        add: Flags::SEEN,
        remove: Flags::empty(),
    };
    let out = run_one("", &script, op, false).await;
    assert_eq!((out.missing, out.failed.len()), (vec![at("Work", 3)], 0));
}

/// All mailboxes are looked at before the first one is changed.
#[tokio::test]
async fn several_mailboxes() {
    let refs = || vec![at("Work", 3), at("INBOX", 1), at("Gone", 1)];
    let op = || RemoteOp::Delete { refs: refs() };
    let status = |inbox: u32| {
        format!(
            "C: %a STATUS \"Work\" (UIDVALIDITY)
             C: %b STATUS \"INBOX\" (UIDVALIDITY)
             C: %c STATUS \"Gone\" (UIDVALIDITY)
             S: * STATUS Work (UIDVALIDITY 5)
             S: %a OK
             S: * STATUS inbox (UIDVALIDITY {inbox})
             S: %b OK
             S: %c NO [NONEXISTENT] No such mailbox\n"
        )
    };
    let e = run_on("UIDPLUS", &[status(6) + "C: %a LOGOUT"], op(), false)
        .await
        .0
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::StateExpired);

    // The first one works, and then the connection is lost.
    let script = format!(
        "{}{WORK}
         C: %a UID STORE 3 +FLAGS.SILENT (\\Deleted)
         C: %b UID FETCH 3 (UID FLAGS)
         C: %c UID EXPUNGE 3
         S: %a OK
         S: * 3 FETCH (UID 3 FLAGS (\\Deleted))
         S: %b OK
         S: %c OK
         C: %a SELECT \"INBOX\"",
        status(5)
    );
    let out = run_on("UIDPLUS", &[script], op(), false).await.0.unwrap();
    assert_eq!(out.missing, [at("Gone", 1)]);
    assert_eq!(
        out.failed
            .iter()
            .map(|(r, e)| (r.clone(), e.kind))
            .collect::<Vec<_>>(),
        [(at("INBOX", 1), ErrorKind::Network)]
    );
}

/// The connection had died while nobody looked. Whether the copy was made is not known, so the
/// second attempt looks for it.
#[tokio::test]
async fn a_dead_connection_leaves_a_doubt() {
    let first = format!("{WORK}C: %a NOOP\nS: %a OK");
    let second = "C: %a SELECT \"Work\"
         S: * 9 EXISTS
         S: * OK [UIDVALIDITY 5] valid
         S: %a OK [READ-WRITE] open
         C: %a UID FETCH 3 (UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])
         S| * 3 FETCH (UID 3 FLAGS () INTERNALDATE \"01-Jan-2024 00:00:00 +0000\" RFC822.SIZE 9 BODY[HEADER.FIELDS (MESSAGE-ID)] {19}\\r\\nMessage-ID: <a>\\r\\n\\r\\n)\\r\\n
         S: %a OK
         C: %a EXAMINE \"Old\"
         S: * 2 EXISTS
         S: * OK [UIDVALIDITY 77] valid
         S: %a OK [READ-ONLY] open
         C: %a FETCH 1:* (UID FLAGS INTERNALDATE RFC822.SIZE BODY.PEEK[HEADER.FIELDS (MESSAGE-ID)])
         S| * 1 FETCH (UID 8 FLAGS () RFC822.SIZE 10 BODY[HEADER.FIELDS (MESSAGE-ID)] {19}\\r\\nMessage-ID: <a>\\r\\n\\r\\n)\\r\\n
         S| * 2 FETCH (UID 9 FLAGS () RFC822.SIZE 9 BODY[HEADER.FIELDS (MESSAGE-ID)] {19}\\r\\nMESSAGE-ID: <a>\\r\\n\\r\\n)\\r\\n
         S: %a OK
         C: %a SELECT \"Work\"
         S: * 9 EXISTS
         S: * OK [UIDVALIDITY 5] valid
         S: %a OK [READ-WRITE] open
         C: %a LOGOUT";
    let hello = "S: * PREAUTH [CAPABILITY IMAP4rev1 UIDPLUS] ready\n";
    let server = Scripted::new(&[&format!("{hello}{first}"), &format!("{hello}{second}")]);
    let pool = Pool::new(connector(server.port, password("secret")));
    // The mailbox is open, and then nothing comes back any more.
    {
        let mut lease = pool.take(Lane::Bulk).await.unwrap();
        lease
            .session()
            .ask(Command::open("Work", false, false, ""), LONG)
            .await
            .unwrap()
            .unwrap();
        lease
            .session()
            .ask(Command::new("NOOP"), LONG)
            .await
            .unwrap()
            .unwrap();
    }
    let op = RemoteOp::Copy {
        refs: work([3]),
        to: "Old".into(),
    };
    let out = run(&pool, &Facts::default(), &op, false).await;
    pool.trim().await;
    server.finish();
    assert_eq!(out.unwrap().moved, [(at("Work", 3), new_at(9))]);
}

/// A message that is too large is not sent at all, and one that finds no room only up to its size.
#[tokio::test]
async fn no_room() {
    let message = Bytes::from(vec![b'x'; 5000]);
    let op = || RemoteOp::Append {
        mailbox: "Sent".into(),
        message: &message,
        flags: Flags::SEEN,
        received_at: Some(0),
        message_id: "x@y".into(),
        replace: None,
    };
    let e = run_on("APPENDLIMIT=4999", &["C: %a LOGOUT".into()], op(), false)
        .await
        .0
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Quota);
    let script = "C: %a APPEND \"Sent\" (\\Seen) \"01-Jan-1970 00:00:00 +0000\" {5000}
         S: %a NO [OVERQUOTA] full
         C: %a LOGOUT";
    let e = run_on("LITERAL-", &[script.into()], op(), false)
        .await
        .0
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Quota);
}

/// Runs an operation at Proton Mail Bridge, which refuses mailboxes at the top.
async fn at_bridge(script: &str, op: RemoteOp<'_>) -> OpOutcome {
    let script = format!(
        r#"S: * PREAUTH [CAPABILITY IMAP4rev1 ID IDLE MOVE UIDPLUS UNSELECT] Proton Mail Bridge 3.21.2 - gluon session ID 1
        C: %a LIST "" "*"
        C: %b LSUB "" "*"
        S: * LIST (\Noinferiors \Unmarked) "/" "INBOX"
        S: * LIST (\Noselect \Unmarked) "/" "Folders"
        S: * LIST (\Unmarked) "/" "Folders/Club"
        S: * LIST (\Noselect \Unmarked) "/" "Labels"
        S: %a OK LIST
        S: %b OK LSUB
        C: %a STATUS "INBOX" *
        C: %b STATUS "Folders/Club" *
        S: %a OK
        S: %b OK
        {script}
        C: %a LOGOUT
        S: %a OK"#
    );
    let server = Scripted::new(&[&script]);
    let pool = Pool::new(connector(server.port, password("secret")));
    let out = run(&pool, &Facts::default(), &op, false).await;
    pool.trim().await;
    server.finish();
    out.unwrap()
}

#[tokio::test]
async fn folders_at_proton_are_made_where_folders_belong() {
    let out = at_bridge(
        r#"C: %a CREATE "Folders/Choir"
        S: %a OK CREATE
        C: %a SUBSCRIBE "Folders/Choir"
        S: %a NO already subscribed to this mailbox
        C: %a LIST "" "Folders/Choir"
        C: %b LSUB "" "Folders/Choir"
        C: %c STATUS "Folders/Choir" *
        S: * LIST (\Unmarked) "/" "Folders/Choir"
        S: %a OK
        S: * LSUB (\Unmarked) "/" "Folders/Choir"
        S: %b OK
        S: %c OK"#,
        RemoteOp::CreateMailbox {
            name: "Choir".into(),
            parent: None,
            kind: MailboxKind::Folder,
        },
    )
    .await;
    assert_eq!(out.mailbox.unwrap().remote_id, "Folders/Choir");
}

#[tokio::test]
async fn folders_at_proton_stay_there_when_they_are_moved_to_the_top() {
    let out = at_bridge(
        r#"C: %a LIST "" "Folders/Club/2026"
        C: %b LIST "" "Folders/Club/2026/*"
        S: * LIST (\Unmarked) "/" "Folders/Club/2026"
        S: %a OK
        S: %b OK
        C: %a LSUB "" "Folders/Club/2026"
        C: %b LSUB "" "Folders/Club/2026/*"
        S: %a OK
        S: %b OK
        C: %a RENAME "Folders/Club/2026" "Folders/2026"
        S: %a OK RENAME
        C: %a LIST "" "Folders/2026"
        C: %b LSUB "" "Folders/2026"
        C: %c STATUS "Folders/2026" *
        S: * LIST (\Unmarked) "/" "Folders/2026"
        S: %a OK
        S: * LSUB (\Unmarked) "/" "Folders/2026"
        S: %b OK
        S: %c OK"#,
        RemoteOp::RenameMailbox {
            mailbox: "Folders/Club/2026".into(),
            name: "2026".into(),
            parent: Some(None),
        },
    )
    .await;
    assert_eq!(out.mailbox.unwrap().remote_id, "Folders/2026");
}
