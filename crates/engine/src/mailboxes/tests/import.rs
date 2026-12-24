//! Mail that comes from files.

use super::export::{chosen, exported, odd_letters};
use super::*;
use pr_types::Flags;
use pr_types::api::{ImportMailReq, ImportMailRes};
use std::path::{Path, PathBuf};
use std::time::Duration;

async fn imported(b: &Bench, mailbox_id: MailboxId, files: &[PathBuf]) -> Result<ImportMailRes> {
    files.iter().for_each(|f| b.session.paths.allow(f.clone()));
    let paths = files
        .iter()
        .map(|f| f.to_str().unwrap().to_owned())
        .collect();
    import(&b.session, ImportMailReq { mailbox_id, paths }).await
}
fn counts(imported: u32, present: u32, refused: u32) -> impl Fn(&ImportMailRes) -> bool {
    move |r| (r.imported, r.present, r.refused) == (imported, present, refused)
}
/// A file as other programs write it, with letters that came long ago.
fn file(dir: &Path, name: &str, letters: std::ops::Range<i64>) -> PathBuf {
    let one = |n| {
        let date = "Date: Mon, 6 Jan 2020 10:00:00 +0000";
        format!(
            "From - Mon Jan  6 10:00:00 2020\nMessage-ID: <file{n}@example.org>\nSubject: Letter {n}\n{date}\nStatus: O\n\ntext {n}\n\n"
        )
    };
    let path = dir.join(name);
    std::fs::write(&path, letters.map(one).collect::<String>()).unwrap();
    path
}
/// How often each of these letters is in a mailbox of the server.
fn times(b: &Bench, mailbox: &str, letters: std::ops::Range<i64>) -> Vec<usize> {
    let there = b.server.subjects(mailbox);
    letters
        .map(|n| {
            there
                .iter()
                .filter(|s| **s == format!("Letter {n}"))
                .count()
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_exported_comes_back_byte_for_byte() {
    for style in BOTH {
        let server = FakeServer::new(style);
        let marks = [
            Flags::empty(),
            Flags::SEEN,
            Flags::FLAGGED,
            Flags::SEEN | Flags::ANSWERED,
        ];
        let mut expected = Vec::new();
        for (n, letter) in odd_letters().into_iter().enumerate() {
            let flags = marks[n % marks.len()];
            let id = server.deliver_at("INBOX", letter.clone(), LONG_AGO + 1000 * n as i64);
            server.flag(id, flags, Flags::empty());
            // On a server, all lines end in the same way.
            let mut text = String::from_utf8_lossy(&letter)
                .replace("\r\n", "\n")
                .replace('\n', "\r\n");
            if !text.ends_with('\n') {
                text += "\r\n";
            }
            expected.push((text, flags));
        }
        let mut b = Bench::new(server).await;
        let dir = chosen(&b);
        exported(&b, Some(mailbox(&b, "INBOX").await), &dir)
            .await
            .unwrap();
        let files = [dir.path().join("INBOX.mbox")];

        let work = mailbox(&b, "Work").await;
        let n = expected.len();
        let res = imported(&b, work, &files).await.unwrap();
        assert!(counts(n as u32, 0, 0)(&res), "{style:?}: {res:?}");
        let raw = |m: &crate::testing::server::Seen| {
            (
                String::from_utf8_lossy(&b.server.raw(m.id).unwrap()).into_owned(),
                m.flags,
            )
        };
        let mut there: Vec<_> = b.server.messages("Work").iter().map(raw).collect();
        there.sort_by_key(|(text, _)| text.clone());
        expected.sort_by_key(|(text, _)| text.clone());
        assert_eq!(there.len(), n);
        for (there, expected) in there.iter().zip(&expected) {
            assert!(
                there.0 == expected.0,
                "{style:?}: {:?} has become {:?}",
                expected.0,
                there.0
            );
            assert_eq!(there.1, expected.1, "{style:?}: {}", there.0);
        }
        // It shows up by itself, with its date, and nobody calls it new.
        b.until("the list is complete", async || {
            shown(&b, work).await.len() == n
        })
        .await;
        let rows = b.list(View::Mailbox { mailbox_id: work }).await;
        assert!(
            rows.iter()
                .all(|r| (LONG_AGO..LONG_AGO + 10_000).contains(&r.date)),
            "{style:?}"
        );
        while let Ok(Some(e)) =
            tokio::time::timeout(Duration::from_millis(100), b.events.next()).await
        {
            assert!(!matches!(e, AppEvent::Notify { .. }), "{e:?}");
        }
        // The same files once more: everything is there.
        let res = imported(&b, work, &files).await.unwrap();
        assert!(counts(0, n as u32, 0)(&res), "{style:?}: {res:?}");
        assert_eq!(b.server.messages("Work").len(), n);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_drop_box_keeps_it_on_this_device() {
    let server = FakeServer::drop_box();
    server.deliver("INBOX", letter(0));
    let b = Bench::drop_box(server, None).await;
    b.session.begin().await.unwrap();
    let dir = tempfile::tempdir().unwrap();
    let archive = async || {
        let all = b.session.store.mailboxes().await.unwrap();
        all.iter()
            .find(|m| m.role == Some(MailboxRole::Archive))
            .map(|m| m.id)
    };
    b.until("the folders of this device are there", async || {
        archive().await.is_some()
    })
    .await;
    let archive = archive().await.unwrap();
    let files = [file(dir.path(), "old", 1..4)];
    b.server.offline(true);
    let res = imported(&b, archive, &files).await.unwrap();
    assert!(counts(3, 0, 0)(&res), "{res:?}");
    assert_eq!(shown(&b, archive).await.len(), 3);
    assert_eq!(
        b.list(View::Mailbox {
            mailbox_id: archive
        })
        .await
        .iter()
        .filter(|r| r.unread_count > 0)
        .count(),
        3
    );
    let res = imported(&b, archive, &files).await.unwrap();
    assert!(counts(0, 3, 0)(&res), "{res:?}");
    b.server.heal();
    b.account().sync_now();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        shown(&b, archive).await.len(),
        3,
        "the server has nothing to say about it"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_import_that_was_stopped_goes_on_where_it_was() {
    for style in BOTH {
        let b = Bench::new(FakeServer::new(style)).await;
        let dir = tempfile::tempdir().unwrap();
        let files = [
            file(dir.path(), "a.mbox", 0..5),
            file(dir.path(), "b.mbox", 5..8),
        ];
        let work = mailbox(&b, "Work").await;
        // Nothing is running.
        cancel_import(&b.session).await.unwrap();

        // The first three pass.
        for _ in 0..3 {
            let open = Arc::new(Notify::new());
            open.notify_one();
            b.server.fault(Call::Apply, Fault::Hold(open));
        }
        b.server
            .fault(Call::Apply, Fault::Hold(Arc::new(Notify::new())));
        let (s, asked) = (b.session.clone(), b.server.count(Call::Apply));
        files.iter().for_each(|f| s.paths.allow(f.clone()));
        let paths = files
            .iter()
            .map(|f| f.to_str().unwrap().to_owned())
            .collect();
        let running = tokio::spawn(async move {
            import(
                &s,
                ImportMailReq {
                    mailbox_id: work,
                    paths,
                },
            )
            .await
        });
        b.until("it is at the fourth", async || {
            b.server.count(Call::Apply) == asked + 4
        })
        .await;
        // One at a time.
        assert_eq!(
            imported(&b, work, &files).await.unwrap_err().kind,
            ErrorKind::Conflict
        );
        cancel_import(&b.session).await.unwrap();
        let e = running.await.unwrap().unwrap_err();
        assert_eq!(e.kind, ErrorKind::Cancelled);
        assert!(
            e.message.contains("3 messages have been imported"),
            "{}",
            e.message
        );
        b.server.heal();

        let res = imported(&b, work, &files).await.unwrap();
        // Those that no sync has brought yet are found by the server, and count as imported again.
        assert!(
            res.imported + res.present == 8 && res.imported >= 5 && res.refused == 0,
            "{style:?}: {res:?}"
        );
        assert_eq!(times(&b, "Work", 0..8), [1; 8], "{style:?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_connection_that_breaks_neither_loses_nor_doubles_a_message() {
    for style in BOTH {
        for (n, fault) in [
            Fault::Before(ErrorKind::Network),
            Fault::After(ErrorKind::Network),
            Fault::After(ErrorKind::Timeout),
            Fault::Before(ErrorKind::RateLimited),
        ]
        .into_iter()
        .enumerate()
        {
            let b = Bench::new(FakeServer::new(style)).await;
            let dir = tempfile::tempdir().unwrap();
            let work = mailbox(&b, "Work").await;
            for _ in 0..n {
                let open = Arc::new(Notify::new());
                open.notify_one();
                b.server.fault(Call::Apply, Fault::Hold(open));
            }
            b.server.fault(Call::Apply, fault.clone());
            b.server.fault(Call::Apply, fault.clone());
            let res = imported(&b, work, &[file(dir.path(), "a", 0..6)]).await;
            let what = format!("{style:?}, {fault:?}");
            assert!(
                counts(6, 0, 0)(&res.unwrap_or_else(|e| panic!("{what}: {e:?}"))),
                "{what}"
            );
            assert_eq!(times(&b, "Work", 0..6), [1; 6], "{what}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_server_refuses_does_not_stop_the_rest() {
    let b = Bench::new(FakeServer::new(Style::Folders)).await;
    let dir = tempfile::tempdir().unwrap();
    let work = mailbox(&b, "Work").await;
    let files = [file(dir.path(), "a", 0..4)];
    b.server
        .fault(Call::Apply, Fault::Before(ErrorKind::Invalid));
    let res = imported(&b, work, &files).await.unwrap();
    assert!(counts(3, 0, 1)(&res), "{res:?}");
    assert!(res.reason.is_some());
    assert_eq!(times(&b, "Work", 0..4), [0, 1, 1, 1]);
    // It gives up if the server refuses everything.
    for _ in 0..40 {
        b.server
            .fault(Call::Apply, Fault::Before(ErrorKind::Invalid));
    }
    let e = imported(&b, work, &[file(dir.path(), "b", 10..60)])
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid);
    assert!(b.server.count(Call::Apply) < 30);
}

/// Some servers take a thousand messages within an hour, and say when they take more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_that_wants_a_pause_gets_it_and_the_user_hears_why_nothing_moves() {
    let mut b = Bench::new(FakeServer::new(Style::Labels)).await;
    let dir = tempfile::tempdir().unwrap();
    let work = mailbox(&b, "Work").await;
    let pass = || {
        let open = Arc::new(Notify::new());
        open.notify_one();
        b.server.fault(Call::Apply, Fault::Hold(open));
    };
    (0..2).for_each(|_| pass());
    b.server
        .fault(Call::Apply, Fault::Later(Duration::from_secs(400)));
    let asked = b.server.count(Call::Apply);
    let (start, now) = (std::time::Instant::now(), b.session.now());
    let res = imported(&b, work, &[file(dir.path(), "a", 0..5)])
        .await
        .unwrap();
    assert!(counts(5, 0, 0)(&res), "{res:?}");
    assert_eq!(times(&b, "Work", 0..5), [1; 5]);
    // It was not asked in between.
    assert_eq!(b.server.count(Call::Apply), asked + 6);
    assert!(start.elapsed() >= b.session.pace(Duration::from_secs(400)));
    let mut told = Vec::new();
    while let Ok(Some(e)) = tokio::time::timeout(Duration::from_millis(100), b.events.next()).await
    {
        if let AppEvent::ImportProgress { done, waits, .. } = e {
            told.push((done, waits));
        }
    }
    let waits: Vec<_> = told
        .iter()
        .filter_map(|(done, w)| Some((*done, w.clone()?)))
        .collect();
    let [(2, w)] = waits.as_slice() else {
        panic!("{told:?}")
    };
    assert_eq!(w.why.kind, ErrorKind::RateLimited);
    assert!(
        w.until.is_some_and(|t| (now + 400..now + 500).contains(&t)),
        "{w:?}"
    );
    assert_eq!(
        told.last().map(|(done, w)| (*done, w.is_none())),
        Some((5, true))
    );

    // The computer sleeps for so long that the hour is over.
    b.server
        .fault(Call::Apply, Fault::Later(Duration::from_secs(6000)));
    let (start, asked) = (std::time::Instant::now(), b.server.count(Call::Apply));
    let (paths, sleep) = ([file(dir.path(), "c", 20..22)], async {
        b.until("it has been told to wait", async || {
            b.server.count(Call::Apply) > asked
        })
        .await;
        b.session.pass_time(7000);
    });
    let (res, ()) = tokio::join!(imported(&b, work, &paths), sleep);
    assert!(counts(2, 0, 0)(&res.unwrap()));
    assert!(start.elapsed() < b.session.pace(Duration::from_secs(6000)));

    // Nobody waits until tomorrow. What has been imported stays, and it does not try the others.
    pass();
    b.server
        .fault(Call::Apply, Fault::Later(Duration::from_secs(20 * 60 * 60)));
    let asked = b.server.count(Call::Apply);
    let e = imported(&b, work, &[file(dir.path(), "b", 10..15)])
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::RateLimited);
    assert!(
        e.message.contains("One message has been imported"),
        "{}",
        e.message
    );
    assert_eq!(b.server.count(Call::Apply), asked + 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_files_that_were_chosen_and_have_mail_and_only_where_mail_can_be() {
    let b = Bench::new(FakeServer::new(Style::Folders)).await;
    let dir = tempfile::tempdir().unwrap();
    let work = mailbox(&b, "Work").await;
    let good = file(dir.path(), "good", 0..2);
    let req = |mailbox_id, path: &Path| ImportMailReq {
        mailbox_id,
        paths: vec![path.to_str().unwrap().to_owned()],
    };
    let kind = async |req| import(&b.session, req).await.unwrap_err().kind;
    assert_eq!(kind(req(work, &good)).await, ErrorKind::Permission);
    assert_eq!(
        kind(ImportMailReq {
            mailbox_id: work,
            paths: Vec::new()
        })
        .await,
        ErrorKind::Invalid
    );

    let picture = dir.path().join("picture.mbox");
    std::fs::write(&picture, b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").unwrap();
    let e = imported(&b, work, std::slice::from_ref(&picture))
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Invalid, "{e:?}");
    // The others are imported all the same.
    let res = imported(&b, work, &[picture, good.clone()]).await.unwrap();
    assert!(counts(2, 0, 1)(&res), "{res:?}");
    assert!(
        res.reason
            .unwrap()
            .starts_with("There is no mail in one of the files")
    );

    // Here a label is only a mark on mail that is in a folder.
    let label = make(&b, "Marked", None, LABEL).await.unwrap();
    assert_eq!(
        imported(&b, label.id, std::slice::from_ref(&good))
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Invalid
    );
    assert_eq!(
        imported(&b, MailboxId(999), std::slice::from_ref(&good))
            .await
            .unwrap_err()
            .kind,
        ErrorKind::NotFound
    );
    let missing = dir.path().join("missing");
    assert_eq!(
        imported(&b, work, &[missing]).await.unwrap_err().kind,
        ErrorKind::Storage
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn single_messages_can_be_imported_as_well_and_it_says_how_far_it_is() {
    let mut b = Bench::new(FakeServer::new(Style::Labels)).await;
    let dir = tempfile::tempdir().unwrap();
    let work = mailbox(&b, "Work").await;
    let one = |n: usize| {
        let path = dir.path().join(format!("{n}.eml"));
        std::fs::write(
            &path,
            format!("From: ann@example.org\nSubject: Letter {n}\n\n>From me\n"),
        )
        .unwrap();
        path
    };
    let files: Vec<_> = (0..30).map(one).collect();
    let res = imported(&b, work, &files).await.unwrap();
    assert!(counts(30, 0, 0)(&res), "{res:?}");
    assert_eq!(times(&b, "Work", 0..30), [1; 30]);
    let mut told = Vec::new();
    while let Ok(Some(e)) = tokio::time::timeout(Duration::from_millis(100), b.events.next()).await
    {
        if let AppEvent::ImportProgress { done, total, .. } = e {
            told.push((done, total));
        }
    }
    assert_eq!(
        (told.first(), told.last()),
        (Some(&(0, 0)), Some(&(30, 30))),
        "{told:?}"
    );
    assert!(told.is_sorted(), "{told:?}");
}
