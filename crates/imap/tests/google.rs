//! Google, which cannot be reached from here. What stands in for it is in `common/google.rs`.

mod common;

use common::{
    Client,
    alike::{client, compare, compare_with},
    google::{ENGLISH, GERMAN, Google, Names, Place, World},
    id_of, in_time, mail,
};
use pr_testbed::lag::{Fault, Lag, Side};
use pr_types::*;
use std::collections::BTreeSet;

const T: i64 = 1_766_000_000;
const ALL: &str = "gl:";

fn setup(names: Names) -> (Google, Client) {
    let google = Google::new(names);
    let client = client(google.port);
    (google, client)
}

/// Delivers messages with these numbers.
fn fill(
    w: &mut World,
    numbers: std::ops::Range<usize>,
    labels: &[&str],
    flags: &[&str],
) -> Vec<u64> {
    numbers
        .map(|n| w.deliver(&mail(n), T + n as i64 * 60, labels, flags))
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn labels_are_mailboxes() {
    let (google, client) = setup(GERMAN);
    {
        let mut w = google.world();
        fill(
            &mut w,
            0..3,
            &["\\Inbox", "Arbeit/M&APw-nchen", "Arbeit"],
            &["\\Seen"],
        );
        fill(&mut w, 3..5, &["Arbeit"], &[]);
    }
    let caps = client.provider.verify().await.unwrap();
    assert!(
        caps.multi_mailbox
            && caps.auto_saves_sent
            && caps.server_threads
            && caps.push
            && caps.keywords
    );
    let list = client.list().await;
    let show = |m: &RemoteMailbox| (m.remote_id.clone(), m.path.join("|"), m.role, m.kind);
    use MailboxKind::*;
    use MailboxRole::*;
    let want = [
        ("gl:\\Inbox", "Inbox", Some(Inbox), Label),
        (
            "[Google Mail]/Alle Nachrichten",
            "Alle Nachrichten",
            Some(All),
            Folder,
        ),
        ("gl:Arbeit", "Arbeit", None, Label),
        ("gl:Arbeit/M&APw-nchen", "Arbeit|München", None, Label),
        ("gl:\\Draft", "Entwürfe", Some(Drafts), Label),
        ("gl:\\Sent", "Gesendet", Some(Sent), Label),
        (
            "[Google Mail]/Papierkorb",
            "Papierkorb",
            Some(Trash),
            Folder,
        ),
        ("[Google Mail]/Spam", "Spam", Some(Junk), Folder),
    ];
    assert_eq!(
        list.iter().map(show).collect::<Vec<_>>(),
        want.map(|(a, b, c, d)| (a.into(), b.into(), c, d))
    );
    let of = |id: &str| list.iter().find(|m| m.remote_id == id).unwrap().clone();
    let work = of("gl:Arbeit");
    assert!(work.can_rename && work.can_delete && work.selectable && work.subscribed);
    assert_eq!((work.total, work.unread), (Some(5), Some(2)));
    assert!(work.stable_id.is_some());
    assert_eq!(
        of("gl:Arbeit/M&APw-nchen").parent.as_deref(),
        Some("gl:Arbeit")
    );
    assert_eq!(
        of("[Google Mail]/Papierkorb").stable_id.as_deref(),
        Some("gm:trash")
    );
    assert!(!of("gl:\\Sent").can_rename && !of("[Google Mail]/Spam").can_delete);

    let scopes = client.provider.scopes(&list);
    let show: Vec<_> = scopes
        .iter()
        .map(|s| (s.id.as_str(), s.rank, s.mailboxes.len()))
        .collect();
    assert_eq!(
        show,
        [
            (ALL, 0, 6),
            ("[Google Mail]/Papierkorb", 3, 1),
            ("[Google Mail]/Spam", 3, 1)
        ]
    );
    client.everything().await;
    compare(&client, &google.world());
}

/// What the inbox shows comes first, however old it is.
#[tokio::test(flavor = "multi_thread")]
async fn the_inbox_comes_first() {
    in_time(async {
        let (google, client) = setup(ENGLISH);
        {
            let mut w = google.world();
            fill(&mut w, 0..70, &["\\Inbox"], &[]);
            fill(&mut w, 70..1200, &["Lists"], &["\\Seen"]);
            fill(
                &mut w,
                1200..1210,
                &["\\Inbox", "\\Important"],
                &["\\Flagged"],
            );
            fill(&mut w, 1210..1800, &[], &["\\Seen"]);
        }
        let scopes = client.scopes().await;
        google.world().commands.clear();
        client
            .provider
            .sync(&scopes[0], &client.store.context(ALL))
            .await
            .unwrap();
        {
            let store = client.store.lock();
            let inbox = store
                .rows
                .values()
                .filter(|r| r.mailboxes.contains("gl:\\Inbox"))
                .count();
            assert_eq!((inbox, store.rows.len()), (50, 50), "a page of the inbox");
        }
        assert!(
            google.world().commands.len() <= 5,
            "{:#?}",
            google.world().commands
        );
        client.everything().await;
        compare(&client, &google.world());
        // Nothing has happened since.
        assert_eq!(client.changed().await, Vec::<String>::new());
    })
    .await;
}

/// Everything that can happen in the web interface.
#[tokio::test(flavor = "multi_thread")]
async fn changes_by_others() {
    in_time(async {
        let (google, mut client) = setup(ENGLISH);
        let ids = {
            let mut w = google.world();
            fill(&mut w, 0..40, &["\\Inbox", "Work"], &[])
        };
        client.everything().await;
        let created = client.store.lock().created;
        assert_eq!(created, 40);

        type Step<'a> = (&'a str, Box<dyn Fn(&mut World) + 'a>, &'a [&'a str]);
        let steps: Vec<Step> = vec![
            (
                "archived",
                Box::new(|w| w.relabel(ids[0], &[], &["\\Inbox"])),
                &[ALL],
            ),
            (
                "starred",
                Box::new(|w| w.flag(ids[1], &["\\Flagged"], &[])),
                &[ALL],
            ),
            (
                "read",
                Box::new(|w| w.flag(ids[2], &["\\Seen"], &[])),
                &[ALL],
            ),
            (
                "important",
                Box::new(|w| w.relabel(ids[3], &["\\Important"], &[])),
                &[ALL],
            ),
            (
                "a new label",
                Box::new(|w| w.relabel(ids[4], &["Never/heard of"], &["Work"])),
                &[ALL],
            ),
            (
                "a keyword",
                Box::new(|w| w.flag(ids[4], &["$Label1", "$Forwarded"], &[])),
                &[ALL],
            ),
            (
                "to the trash",
                Box::new(|w| w.move_to(ids[5], Place::Trash)),
                &[ALL, "[Gmail]/Trash"],
            ),
            (
                "to the spam",
                Box::new(|w| w.move_to(ids[6], Place::Spam)),
                &[ALL, "[Gmail]/Spam"],
            ),
            (
                "back again",
                Box::new(|w| w.move_to(ids[5], Place::All)),
                &[ALL, "[Gmail]/Trash"],
            ),
            (
                "into the inbox",
                Box::new(|w| w.relabel(ids[5], &["\\Inbox"], &[])),
                &[ALL],
            ),
            ("deleted", Box::new(|w| w.delete(ids[7])), &[ALL]),
            (
                "deleted from the spam",
                Box::new(|w| w.delete(ids[6])),
                &["[Gmail]/Spam"],
            ),
        ];
        for (what, step, expected) in steps {
            step(&mut google.world());
            let changed = client.catch_up().await;
            assert_eq!(common::set(&changed), common::set(expected), "{what}");
            compare(&client, &google.world());
        }
        assert_eq!(
            client.store.lock().created,
            40,
            "no message was taken for a new one"
        );

        // Many things at once, and the program was not running.
        {
            let mut w = google.world();
            for (i, id) in ids[10..40].iter().enumerate() {
                match i % 5 {
                    0 => w.delete(*id),
                    1 => w.move_to(*id, Place::Trash),
                    2 => w.relabel(*id, &["Later"], &["\\Inbox"]),
                    3 => w.flag(*id, &["\\Seen", "\\Flagged"], &[]),
                    _ => {}
                }
            }
            fill(&mut w, 100..160, &["\\Inbox"], &[]);
            fill(&mut w, 160..170, &["\\Sent"], &["\\Seen"]);
        }
        client.restart();
        client.catch_up().await;
        compare(&client, &google.world());
        assert_eq!(client.store.lock().created, 110);
    })
    .await;
}

/// Labels that get another name, or go. Google need not say that the messages have changed.
#[tokio::test(flavor = "multi_thread")]
async fn labels_are_renamed_and_deleted() {
    let (google, client) = setup(ENGLISH);
    fill(
        &mut google.world(),
        0..10,
        &["\\Inbox", "Work", "Work/Urgent"],
        &[],
    );
    fill(&mut google.world(), 10..15, &["Old"], &[]);
    client.everything().await;
    google.world().rename_label("Work", "Job");
    client.list().await;
    client.catch_up().await;
    compare(&client, &google.world());
    google.world().delete_label("Old");
    client.list().await;
    client.catch_up().await;
    compare(&client, &google.world());
    // The name is free again.
    fill(&mut google.world(), 20..22, &["Old", "Work"], &[]);
    client.catch_up().await;
    compare(&client, &google.world());
}

/// A message can show the new name of a label before we have the new list, because the inbox comes
/// first after a start. No label may get lost by that.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_name_is_seen_before_the_list() {
    let (google, mut client) = setup(ENGLISH);
    let ids = fill(
        &mut google.world(),
        0..10,
        &["\\Inbox", "Work", "Work/Tax"],
        &[],
    );
    client.everything().await;
    let mut old = "Work".to_owned();
    for (i, new) in ["Job", "Task", "Duty", "Toil"].into_iter().enumerate() {
        let before = google.world().commands.len();
        google.world().rename_label(&old, new);
        google.world().flag(ids[i], &["\\Flagged"], &[]);
        fill(&mut google.world(), 10 + i..11 + i, &[new, "Fresh"], &[]);
        if i == 1 {
            client.restart();
        }
        if i == 2 {
            // The names in the store are two behind.
            client.sync(ALL).await;
            google.world().rename_label(new, "Labour");
            google.world().rename_label("Labour", new);
            google.world().flag(ids[9], &["\\Flagged"], &[]);
        }
        client.sync(ALL).await;
        {
            let store = client.store.lock();
            let count = |label: &str| {
                let id = format!("gl:{label}");
                let rows = store.rows.values();
                rows.filter(|r| r.mailboxes.contains(&id)).count()
            };
            assert_eq!((count(&old), count(new)), (11 + i, 0));
        }
        // Later syncs know it.
        google.world().flag(ids[i], &[], &["\\Flagged"]);
        client.sync(ALL).await;
        let commands = google.world().commands.split_off(before);
        let lists = commands.iter().filter(|c| c.starts_with("LIST"));
        assert!(lists.count() <= 1, "{commands:?}");
        client.list().await;
        client.catch_up().await;
        compare(&client, &google.world());
        old = new.to_owned();
    }
    assert_eq!(client.store.lock().created, 14);
}

/// A label that is not shown in IMAP is none of ours, though messages tell its name.
#[tokio::test(flavor = "multi_thread")]
async fn a_hidden_label() {
    let (google, client) = setup(ENGLISH);
    let ids = {
        let mut w = google.world();
        w.hidden.insert("Secret".into());
        fill(&mut w, 0..10, &["\\Inbox", "Secret", "Work"], &[])
    };
    for id in &ids[..3] {
        client.everything().await;
        google.world().flag(*id, &["\\Flagged"], &[]);
        client.sync(ALL).await;
    }
    let store = client.store.lock();
    let known = store.known_mailboxes();
    assert!(known.iter().any(|m| m.remote_id == "gl:Work"));
    assert!(!known.iter().any(|m| m.remote_id == "gl:Secret"));
    let row = |r: &common::store::Row| r.mailboxes.iter().cloned().collect::<Vec<_>>().join(" ");
    for r in store.rows.values() {
        assert_eq!(row(r), "[Gmail]/All Mail gl:Work gl:\\Inbox");
    }
    // Once because of the name, and once for each list.
    let w = google.world();
    let lists = w.commands.iter().filter(|c| c.starts_with("LIST")).count();
    assert_eq!(lists, 4, "{:?}", w.commands);
}

/// The user keeps only some labels on this device, and changes their mind.
#[tokio::test(flavor = "multi_thread")]
async fn only_some_labels() {
    in_time(async {
        let (google, client) = setup(ENGLISH);
        let ids = {
            let mut w = google.world();
            fill(&mut w, 0..300, &["Lists"], &["\\Seen"]);
            fill(&mut w, 300..400, &["Work"], &[]);
            fill(&mut w, 400..420, &["\\Inbox"], &[]);
            fill(&mut w, 420..430, &["He said \"no\\yes\""], &[]);
            let ids = fill(&mut w, 430..440, &[], &["\\Seen"]);
            fill(&mut w, 440..450, &["\\Inbox", "Lists"], &[]);
            ids
        };
        let mut scope = client.scope(ALL).await;
        let keep = |labels: &[&str]| labels.iter().map(|l| (*l).to_owned()).collect::<Vec<_>>();
        async fn bring_up(client: &Client, scope: &SyncScope) {
            client.try_sync(scope).await.unwrap();
            client.try_backfill(scope).await.unwrap();
        }
        let labels = ["gl:\\Inbox", "gl:Work", "gl:He said \"no\\yes\""];
        scope.mailboxes = keep(&labels);
        bring_up(&client, &scope).await;
        compare_with(&client, &google.world(), Some(&labels));

        {
            let mut w = google.world();
            w.relabel(ids[0], &["Work"], &[]);
            w.relabel(ids[1], &["Lists"], &[]);
            w.flag(ids[2], &[], &["\\Seen"]);
            let inbox = w.list("INBOX");
            w.relabel(inbox[0].1, &[], &["\\Inbox"]);
            w.relabel(inbox[1].1, &["Work"], &["\\Inbox"]);
            fill(&mut w, 500..505, &["Lists"], &[]);
            fill(&mut w, 505..510, &["\\Inbox"], &[]);
        }
        client.try_sync(&scope).await.unwrap();
        compare_with(&client, &google.world(), Some(&labels));

        // By its new name it is none of those that are kept.
        google.world().rename_label("Work", "Job");
        google.world().flag(ids[0], &["\\Flagged"], &[]);
        client.try_sync(&scope).await.unwrap();
        google.world().rename_label("Job", "Work");
        compare_with(&client, &google.world(), Some(&labels));

        // One less. What only it had is for the store to remove, and nothing else changes.
        scope.mailboxes = keep(&labels[..1]);
        fill(&mut google.world(), 510..512, &["Work"], &[]);
        client.try_sync(&scope).await.unwrap();
        assert!(client.store.find(&id_of(511)).is_empty());
        // It comes back, with what has come in the meantime, and then everything else.
        scope.mailboxes = keep(&labels);
        bring_up(&client, &scope).await;
        compare_with(&client, &google.world(), Some(&labels));
        scope.mailboxes.push(google.world().all_mail());
        bring_up(&client, &scope).await;
        compare(&client, &google.world());
    })
    .await;
}

fn refs(client: &Client, numbers: std::ops::Range<usize>) -> Vec<RemoteRef> {
    let at = |n: usize| match client.store.find(&id_of(n)).as_slice() {
        [(_, row)] => row
            .at
            .clone()
            .unwrap_or_else(|| panic!("message {n} has no address")),
        rows => panic!("message {n} has {} rows", rows.len()),
    };
    numbers
        .map(at)
        .map(|(mailbox, uidvalidity, uid)| RemoteRef::Uid {
            mailbox,
            uidvalidity,
            uid,
        })
        .collect()
}

async fn done(client: &Client, op: RemoteOp<'_>) -> OpOutcome {
    let out = client
        .provider
        .apply(op, false)
        .await
        .unwrap_or_else(|e| panic!("{e} {:?}", e.detail));
    assert!(out.failed.is_empty(), "{:?}", out.failed);
    out
}

/// Archive, label, star, delete, and take back.
#[tokio::test(flavor = "multi_thread")]
async fn what_the_user_does() {
    in_time(async {
        let (google, client) = setup(ENGLISH);
        let ids = fill(&mut google.world(), 0..30, &["\\Inbox"], &[]);
        google.world().relabel(ids[29], &["Work"], &[]);
        client.everything().await;
        let s = |l: &[&str]| l.iter().map(|l| (*l).to_owned()).collect::<Vec<_>>();
        let mail_of = |n: usize| google.world().mails[&ids[n]].clone();
        let (inbox, trash, spam) = ("gl:\\Inbox", "[Gmail]/Trash", "[Gmail]/Spam");

        let archive = RemoteOp::SetLabels {
            refs: refs(&client, 0..3),
            add: s(&["gl:Work"]),
            remove: s(&[inbox]),
        };
        assert!(done(&client, archive).await.missing.is_empty());
        assert_eq!(mail_of(1).labels, BTreeSet::from(["Work".to_owned()]));
        let flags = RemoteOp::SetFlags {
            refs: refs(&client, 3..5),
            add: Flags::FLAGGED | Flags::IMPORTANT | Flags::FORWARDED,
            remove: Flags::empty(),
        };
        done(&client, flags).await;
        assert!(
            mail_of(3).labels.contains("\\Important") && mail_of(4).flags.contains("\\Flagged")
        );
        let flags = RemoteOp::SetFlags {
            refs: refs(&client, 4..5),
            add: Flags::SEEN,
            remove: Flags::IMPORTANT,
        };
        done(&client, flags).await;
        assert!(!mail_of(4).labels.contains("\\Important") && mail_of(4).flags.contains("\\Seen"));
        client.catch_up().await;
        compare(&client, &google.world());

        // From one label to another nothing gets a new address.
        let r = refs(&client, 5..7);
        let out = done(
            &client,
            RemoteOp::Move {
                refs: r.clone(),
                from: inbox.into(),
                to: "gl:Work".into(),
            },
        )
        .await;
        assert_eq!(
            out.moved,
            r.iter()
                .map(|r| (r.clone(), Some(r.clone())))
                .collect::<Vec<_>>()
        );
        assert_eq!(mail_of(6).labels, BTreeSet::from(["Work".to_owned()]));
        done(
            &client,
            RemoteOp::Copy {
                refs: refs(&client, 5..6),
                to: "gl:Work/New".into(),
            },
        )
        .await;
        assert!(mail_of(5).labels.contains("Work/New"));
        let e = client
            .provider
            .apply(
                RemoteOp::Copy {
                    refs: r,
                    to: spam.into(),
                },
                false,
            )
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Unsupported);

        // To the trash and the spam, with the new addresses.
        for (n, to) in [(7..12, trash), (12..15, spam)] {
            let out = done(
                &client,
                RemoteOp::Move {
                    refs: refs(&client, n.clone()),
                    from: inbox.into(),
                    to: to.into(),
                },
            )
            .await;
            assert_eq!(out.moved.len(), n.len());
            for ((old, new), n) in out.moved.iter().zip(n) {
                let Some(RemoteRef::Uid { mailbox, uid, .. }) = new else {
                    panic!("{old:?} to {new:?}")
                };
                assert_eq!(
                    (mailbox.as_str(), Some(*uid)),
                    (to, google.world().uid(to, ids[n]))
                );
            }
        }
        client.catch_up().await;
        compare(&client, &google.world());
        assert_eq!(client.store.lock().created, 30);

        // Back: into the inbox, to a label, and to nowhere in particular.
        for (n, to) in [
            (7..8, inbox),
            (8..9, "gl:Work"),
            (9..10, "[Gmail]/All Mail"),
            (12..13, inbox),
        ] {
            let from = if n.start < 12 { trash } else { spam };
            let r = refs(&client, n.clone());
            let out = done(
                &client,
                RemoteOp::Move {
                    refs: r.clone(),
                    from: from.into(),
                    to: to.into(),
                },
            )
            .await;
            assert_eq!(out.moved.len(), 1);
            assert_eq!(
                (&out.moved[0].0, out.moved[0].1.is_some()),
                (&r[0], n.start == 9),
                "{to}"
            );
            assert_eq!(mail_of(n.start).place, Place::All);
        }
        client.catch_up().await;
        compare(&client, &google.world());
        assert_eq!(client.store.lock().created, 30);
        let e = client.provider.apply(
            RemoteOp::SetLabels {
                refs: refs(&client, 10..11),
                add: s(&["gl:Work"]),
                remove: vec![],
            },
            false,
        );
        assert_eq!(e.await.unwrap_err().kind, ErrorKind::Unsupported);

        // For good, from the trash and from anywhere else.
        done(
            &client,
            RemoteOp::Delete {
                refs: refs(&client, 10..11),
            },
        )
        .await;
        done(
            &client,
            RemoteOp::Delete {
                refs: refs(&client, 20..22),
            },
        )
        .await;
        for n in [10, 20, 21] {
            assert!(!google.world().mails.contains_key(&ids[n]), "message {n}");
        }
        client.catch_up().await;
        compare(&client, &google.world());

        // Someone has been faster.
        let r = refs(&client, 22..24);
        google.world().move_to(ids[22], Place::Trash);
        let op = RemoteOp::SetLabels {
            refs: r.clone(),
            add: s(&["gl:Work"]),
            remove: vec![],
        };
        assert_eq!(done(&client, op).await.missing, r[..1]);

        // The trash is emptied up to where the user has seen it.
        let last = {
            let mut w = google.world();
            let last = w.list(trash).last().unwrap().0;
            w.move_to(ids[25], Place::Trash);
            (w.uidvalidity(trash), last)
        };
        let op = RemoteOp::EmptyMailbox {
            mailbox: trash.into(),
            received_until: i64::MAX,
            last_uid: Some(last),
        };
        done(&client, op).await;
        assert_eq!(google.world().list(trash).len(), 1);
        let op = RemoteOp::EmptyMailbox {
            mailbox: "[Gmail]/All Mail".into(),
            received_until: i64::MAX,
            last_uid: None,
        };
        assert_eq!(
            client.provider.apply(op, false).await.unwrap_err().kind,
            ErrorKind::Invalid
        );
        client.catch_up().await;
        compare(&client, &google.world());
    })
    .await;
}

/// A draft is saved again and again. Only the latest version stays, and none of them in the trash.
#[tokio::test(flavor = "multi_thread")]
async fn drafts() {
    in_time(async {
        let (google, client) = setup(ENGLISH);
        fill(&mut google.world(), 0..30, &["\\Inbox"], &[]);
        client.everything().await;
        let (mut old, mut retry) = (None, false);
        for n in 100..104 {
            let message = bytes::Bytes::from(mail(n));
            let op = |old: &Option<RemoteRef>| RemoteOp::Append {
                mailbox: "gl:\\Draft".into(),
                message: &message,
                flags: Flags::DRAFT | Flags::SEEN,
                received_at: None,
                message_id: id_of(n),
                replace: old.clone().map(|r| (r, None)),
            };
            let mut out = client.provider.apply(op(&old), retry).await.unwrap();
            if n == 102 {
                // The program does not know that it has worked.
                out = client.provider.apply(op(&old), true).await.unwrap();
            }
            assert!(out.failed.is_empty(), "{:?}", out.failed);
            let Some(RemoteRef::Uid { mailbox, .. }) = &out.created else {
                panic!("{:?}", out.created)
            };
            assert_eq!(mailbox, "[Gmail]/All Mail");
            old = out.created;
            retry = n == 102;
            {
                let w = google.world();
                let drafts: Vec<u64> = w
                    .list("[Gmail]/Drafts")
                    .into_iter()
                    .map(|(_, id)| id)
                    .collect();
                assert_eq!(drafts.len(), 1);
                assert_eq!(w.mails[&drafts[0]].raw, mail(n));
                assert!(w.list("[Gmail]/Trash").is_empty());
                assert_eq!(w.mails.len(), 31);
            }
            client.catch_up().await;
            compare(&client, &google.world());
        }
    })
    .await;
}

/// The connection is lost when messages in Spam are marked as deleted and not removed yet. The next sync takes them for
/// deleted, so nobody asks for it again.
#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_that_was_interrupted_is_finished() {
    in_time(async {
        let google = Google::new(ENGLISH);
        let lag = Lag::to(("127.0.0.1", google.port));
        let client = client(lag.port());
        let ids = fill(&mut google.world(), 0..5, &[], &[]);
        let spam = google.world().spam_folder();
        for id in &ids {
            google.world().move_to(*id, Place::Spam);
        }
        client.everything().await;
        // Another program deletes in its own time.
        google.world().mark(&spam, ids[4], true);

        lag.inject(Fault::after_text(
            Side::Client,
            "+FLAGS.SILENT (\\Deleted)\r\n",
        ));
        let op = RemoteOp::Delete {
            refs: refs(&client, 0..4),
        };
        let e = client.provider.apply(op, false).await.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Network);
        assert_eq!(lag.fired(), 1);
        // The server may still be reading.
        while !google.world().is_marked(&spam, ids[3]) {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        assert_eq!(google.world().mails.len(), 5);
        // On the web somebody changes their mind about one of them.
        google.world().mark(&spam, ids[3], false);

        client.catch_up().await;
        let there: Vec<u64> = google.world().mails.keys().copied().collect();
        assert_eq!(there, [ids[3], ids[4]]);
        let known = (0..5).filter(|n| {
            client
                .store
                .find(&id_of(*n))
                .iter()
                .any(|(_, r)| r.at.is_some())
        });
        assert_eq!(known.collect::<Vec<_>>(), [3]);
        assert_eq!(google.world().complaints, Vec::<String>::new());
    })
    .await;
}

/// Whoever sends or files a draft may leave the message where it is, with its number, and change nothing but the labels.
#[tokio::test(flavor = "multi_thread")]
async fn a_draft_that_was_sent_or_filed_meanwhile_is_not_deleted() {
    in_time(async {
        let (google, client) = setup(GERMAN);
        let ids = fill(
            &mut google.world(),
            0..6,
            &["\\Draft"],
            &["\\Draft", "\\Seen"],
        );
        client.everything().await;
        let refs = refs(&client, 0..6);
        {
            let mut w = google.world();
            w.relabel(ids[1], &["\\Sent"], &["\\Draft"]);
            w.relabel(ids[2], &["Work"], &["\\Draft"]);
            w.relabel(ids[3], &["Work"], &[]);
            w.relabel(ids[4], &["\\Sent"], &["\\Draft"]);
            w.move_to(ids[5], Place::Trash);
        }
        let conflict = |out: &OpOutcome| {
            let kinds = out.failed.iter().map(|(r, e)| (r.clone(), e.kind));
            kinds.collect::<Vec<_>>()
        };
        for retry in [false, true] {
            let op = RemoteOp::DeleteDrafts {
                mailbox: "gl:\\Draft".into(),
                drafts: refs[..4].iter().map(|r| (r.clone(), None)).collect(),
            };
            let out = client.provider.apply(op, retry).await.unwrap();
            assert_eq!(
                conflict(&out),
                [1, 2].map(|n: usize| (refs[n].clone(), ErrorKind::Conflict))
            );
            let w = google.world();
            let there = [0, 1, 2, 3].map(|n: usize| w.mails.contains_key(&ids[n]));
            assert_eq!(there, [false, true, true, false]);
            assert!(w.mails[&ids[1]].labels.contains("\\Sent"));
        }
        // The same when a new version is to take the place of the old one.
        for (n, expected) in [(4, 1), (5, 0)] {
            let message = bytes::Bytes::from(mail(100 + n));
            let op = RemoteOp::Append {
                mailbox: "gl:\\Draft".into(),
                message: &message,
                flags: Flags::DRAFT | Flags::SEEN,
                received_at: None,
                message_id: id_of(100 + n),
                replace: Some((refs[n].clone(), None)),
            };
            let out = client.provider.apply(op, false).await.unwrap();
            assert!(out.created.is_some());
            assert_eq!(conflict(&out).len(), expected, "{out:?}");
            assert_eq!(out.missing.len(), 1 - expected, "{out:?}");
            assert!(google.world().mails.contains_key(&ids[n]), "{n}");
        }
        client.catch_up().await;
        compare(&client, &google.world());
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn labels_are_made_and_changed() {
    let (google, client) = setup(ENGLISH);
    fill(
        &mut google.world(),
        0..5,
        &["\\Inbox", "Work", "Work/a", "Work/a/b"],
        &["$label1"],
    );
    client.everything().await;
    let create = |name: &str, parent: Option<&str>| RemoteOp::CreateMailbox {
        name: name.into(),
        parent: parent.map(Into::into),
        kind: MailboxKind::Label,
    };
    let m = done(&client, create("Büro", Some("gl:Work")))
        .await
        .mailbox
        .unwrap();
    assert_eq!(
        (m.remote_id.as_str(), m.path.join("|").as_str()),
        ("gl:Work/B&APw-ro", "Work|Büro")
    );
    assert_eq!(
        (m.kind, m.parent.as_deref(), m.can_rename),
        (MailboxKind::Label, Some("gl:Work"), true)
    );
    let list = client.list().await;
    assert_eq!(
        list.iter().find(|l| l.remote_id == m.remote_id),
        Some(&m),
        "the same as in the list"
    );
    // It has worked, and the answer was lost.
    assert_eq!(
        client
            .provider
            .apply(create("Büro", Some("gl:Work")), true)
            .await
            .unwrap()
            .mailbox
            .unwrap(),
        m
    );

    let rename = |parent| RemoteOp::RenameMailbox {
        mailbox: "gl:Work".into(),
        name: "Job".into(),
        parent,
    };
    let out = done(&client, rename(None)).await;
    assert_eq!(out.mailbox.unwrap().remote_id, "gl:Job");
    let renamed: BTreeSet<_> = out
        .renamed
        .iter()
        .map(|(a, b)| format!("{a} {b}"))
        .collect();
    let want = [
        "gl:Work gl:Job",
        "gl:Work/a gl:Job/a",
        "gl:Work/a/b gl:Job/a/b",
        "gl:Work/B&APw-ro gl:Job/B&APw-ro",
    ];
    assert_eq!(renamed, common::set(&want));
    let again = client.provider.apply(rename(None), true).await.unwrap();
    assert_eq!(again.renamed.len(), 4);
    client.list().await;
    client.catch_up().await;
    compare(&client, &google.world());

    let delete = |id: &str| RemoteOp::DeleteMailbox { mailbox: id.into() };
    for (id, kind) in [
        ("gl:Job", ErrorKind::Invalid),
        ("gl:\\Inbox", ErrorKind::Invalid),
        ("[Gmail]/Trash", ErrorKind::Invalid),
    ] {
        assert_eq!(
            client
                .provider
                .apply(delete(id), false)
                .await
                .unwrap_err()
                .kind,
            kind,
            "{id}"
        );
    }
    // The messages stay. They only lose the label.
    done(&client, delete("gl:Job/a/b")).await;
    done(&client, delete("gl:Job/a/b")).await;
    done(&client, delete("kw:$label1")).await;
    client.list().await;
    client.catch_up().await;
    compare(&client, &google.world());
    let w = google.world();
    assert_eq!(w.mails.len(), 5);
    assert!(
        w.mails
            .values()
            .all(|m| m.labels.len() == 3 && m.flags.is_empty())
    );
}

/// Somebody has hidden "All Mail" from IMAP. Then labels are folders, and what is deleted must
/// still not be archived instead.
#[tokio::test(flavor = "multi_thread")]
async fn without_all_mail() {
    let (google, client) = setup(ENGLISH);
    {
        let mut w = google.world();
        let all = w.all_mail();
        w.hidden.insert(all);
        fill(&mut w, 0..10, &["\\Inbox", "Work"], &[]);
    }
    client.store.lock().multi = false;
    let caps = client.provider.verify().await.unwrap();
    assert!(!caps.multi_mailbox && caps.auto_saves_sent);
    assert!(
        caps.features.iter().any(|f| f.contains("hidden from IMAP")),
        "{:?}",
        caps.features
    );
    client.everything().await;
    let show = |f: &str| client.store.rows_in(f).len();
    assert_eq!(
        (show("INBOX"), show("Work"), show("[Gmail]/Trash")),
        (10, 10, 0)
    );
    let scopes: Vec<_> = client.known_scopes().into_iter().map(|s| s.id).collect();
    assert_eq!(scopes[0], "INBOX");
    assert!(
        !scopes
            .iter()
            .any(|s| s.contains("Starred") || s.contains("Important")),
        "{scopes:?}"
    );

    let at = |f: &str, n: usize| {
        let (uid, _) = client.store.rows_in(f).into_iter().nth(n).unwrap();
        RemoteRef::Uid {
            mailbox: f.into(),
            uidvalidity: google.world().uidvalidity(f),
            uid,
        }
    };
    done(
        &client,
        RemoteOp::Delete {
            refs: vec![at("INBOX", 0)],
        },
    )
    .await;
    assert_eq!(google.world().mails.len(), 9);
    done(
        &client,
        RemoteOp::Move {
            refs: vec![at("INBOX", 1)],
            from: "INBOX".into(),
            to: "[Gmail]/Trash".into(),
        },
    )
    .await;
    client.sync_all().await;
    assert_eq!(
        (show("INBOX"), show("Work"), show("[Gmail]/Trash")),
        (8, 8, 1)
    );
    assert_eq!(google.world().complaints, Vec::<String>::new());

    // Neither is there a trash. Then nothing can be deleted for good, and nothing pretends to be.
    google.world().hidden.insert("[Gmail]/Trash".into());
    client.list().await;
    let e = client
        .provider
        .apply(
            RemoteOp::Delete {
                refs: vec![at("INBOX", 0)],
            },
            false,
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unsupported);
    assert_eq!(google.world().mails.len(), 9);
}

#[tokio::test(flavor = "multi_thread")]
async fn search() {
    let (google, client) = setup(ENGLISH);
    fill(&mut google.world(), 0..20, &["\\Inbox"], &[]);
    fill(&mut google.world(), 20..40, &["Work"], &[]);
    client.everything().await;
    let find = async |raw: &str, mailbox: Option<&str>, limit| {
        let query = RemoteQuery {
            raw: raw.into(),
            mailbox: mailbox.map(Into::into),
            ..RemoteQuery::default()
        };
        let found = client.provider.search(&query, limit).await.unwrap();
        let store = client.store.lock();
        let id = |r: &RemoteRef| {
            store.rows[&store.places[&common::store::address(r)]]
                .message_id
                .clone()
                .unwrap()
        };
        found.iter().map(id).collect::<Vec<_>>()
    };
    assert_eq!(find("number", None, 3).await, [39, 38, 37].map(id_of));
    assert_eq!(
        find("number", Some("gl:\\Inbox"), 2).await,
        [19, 18].map(id_of)
    );
    assert_eq!(
        find("\"number 25.\"", Some("gl:Work"), 10).await.len(),
        0,
        "the server takes a quote for a word"
    );
}

/// Mail is announced, and so is what leaves the inbox.
#[tokio::test(flavor = "multi_thread")]
async fn push() {
    in_time(async {
        let (google, client) = setup(ENGLISH);
        let ids = fill(&mut google.world(), 0..10, &["\\Inbox"], &[]);
        client.everything().await;
        let scopes = client.known_scopes();
        let (tx, mut rx) = tokio::sync::mpsc::channel(10);
        let provider = client.provider.clone();
        let task = tokio::spawn(async move { provider.watch(&scopes, tx).await });
        assert_eq!(rx.recv().await, Some(RemoteSignal::Listening));
        let all = Some(RemoteSignal::Changed {
            scopes: vec![ALL.into()],
        });
        fill(&mut google.world(), 10..11, &["\\Inbox"], &[]);
        assert_eq!(rx.recv().await, all);
        client.sync(ALL).await;
        compare(&client, &google.world());
        google.world().relabel(ids[4], &[], &["\\Inbox"]);
        assert_eq!(rx.recv().await, all);
        client.sync(ALL).await;
        compare(&client, &google.world());
        client.provider.close().await;
        assert_eq!(task.await.unwrap().unwrap_err().kind, ErrorKind::Cancelled);
    })
    .await;
}
