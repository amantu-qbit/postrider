//! Files that were exported, read back by a program that is not ours.

use super::*;
use crate::testing::in_time;
use bytes::Bytes;
use pr_types::api::{ExportMailboxReq, SavedPaths};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tokio::task::JoinHandle;

/// A folder that the user has chosen.
pub(super) fn chosen(b: &Bench) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    b.session.paths.allow(dir.path().to_owned());
    dir
}
fn into(b: &Bench, mailbox_id: Option<MailboxId>, dir: &Path) -> ExportMailboxReq {
    ExportMailboxReq {
        account_id: b.id,
        mailbox_id,
        path: dir.to_str().unwrap().into(),
    }
}
pub(super) async fn exported(
    b: &Bench,
    mailbox_id: Option<MailboxId>,
    dir: &TempDir,
) -> Result<Vec<String>> {
    let SavedPaths { paths } = export(&b.session, into(b, mailbox_id, dir.path())).await?;
    let inside = |p: &String| {
        Path::new(p)
            .strip_prefix(dir.path())
            .unwrap()
            .to_str()
            .unwrap()
            .replace(std::path::MAIN_SEPARATOR, "/")
    };
    Ok(paths.iter().map(inside).collect())
}
/// Everything in a folder, however deep.
fn files(dir: &Path) -> Vec<String> {
    fn walk(at: &Path, top: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(at).unwrap() {
            let path = e.unwrap().path();
            let name = path.strip_prefix(top).unwrap().to_str().unwrap();
            out.push(name.replace(std::path::MAIN_SEPARATOR, "/"));
            if path.is_dir() {
                walk(&path, top, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

/// Sender, time and text of every message, in the order of these.
fn read_back(path: &Path) -> Vec<(String, i64, Vec<u8>)> {
    const SCRIPT: &str = r"
import calendar, mailbox, re, sys, time
box = mailbox.mbox(sys.argv[1], create=False)
for key in box.iterkeys():
    _, sender, date = box.get_bytes(key, from_=True).split(b'\n', 1)[0].decode().split(' ', 2)
    at = calendar.timegm(time.strptime(date, '%a %b %d %H:%M:%S %Y'))
    print(sender, at, re.sub(rb'(?m)^>(>*From )', rb'\1', box.get_bytes(key)).hex())
";
    let out = Command::new("python3")
        .args(["-I", "-c", SCRIPT])
        .arg(path)
        .output()
        .expect("this test needs python3");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let byte = |two: &[u8]| u8::from_str_radix(std::str::from_utf8(two).unwrap(), 16).unwrap();
    let message = |line: &str| {
        let mut words = line.splitn(3, ' ');
        let (sender, at, text) = (
            words.next().unwrap(),
            words.next().unwrap(),
            words.next().unwrap(),
        );
        (
            sender.to_owned(),
            at.parse().unwrap(),
            text.as_bytes().chunks(2).map(byte).collect(),
        )
    };
    let mut all: Vec<_> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(message)
        .collect();
    all.sort();
    all
}
/// How many messages have this text in their subject, for each of these numbers.
fn times(path: &Path, numbers: std::ops::Range<usize>) -> Vec<usize> {
    let all = read_back(path);
    let mut count = std::collections::HashMap::new();
    for (.., text) in &all {
        let text = String::from_utf8_lossy(text);
        let subject = text
            .lines()
            .find_map(|l| l.strip_prefix("Subject: Letter "))
            .unwrap_or_default()
            .to_owned();
        *count.entry(subject).or_insert(0) += 1;
    }
    assert_eq!(count.values().sum::<usize>(), all.len());
    numbers
        .map(|n| count.get(&n.to_string()).copied().unwrap_or(0))
        .collect()
}

pub(super) fn odd_letters() -> Vec<Bytes> {
    // Larger than what is held in memory.
    let large = b"From the start\r\nand on it goes\r\n>From there\r\n\r\n".repeat(4_000);
    let bodies: [&[u8]; 9] = [
        b"From the beginning\r\n>From a quote\r\n>>From another\r\nfrom me\r\n From here\r\n",
        b"",
        b"no line break at the end",
        b"only\nline\nfeeds\n\nFrom here\n",
        b"\r\n\r\n\r\n",
        b"\xff\xfe\x00binary\x00\r\nFrom \xff\r\n",
        b"\rcarriage\rreturns\r",
        b"ends with From ",
        &large,
    ];
    let whole = |(n, body): (usize, &&[u8])| {
        let head = format!(
            "From: ann{n}@example.org\r\nSubject: Letter {n}\r\nMessage-ID: <odd{n}@example.org>\r\n\r\n"
        );
        [head.as_bytes(), body].concat().into()
    };
    bodies.iter().enumerate().map(whole).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_byte_of_every_message_can_be_read_back() {
    // Recently enough for a drop box to be copied to this device.
    let days_ago = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        - 1_000_000;
    for (style, drop_box) in [
        (Style::Folders, false),
        (Style::Labels, false),
        (Style::Labels, true),
    ] {
        let server = FakeServer::new(style).with(|o| o.drop_box = drop_box);
        let mut expected = Vec::new();
        for (n, letter) in odd_letters().into_iter().enumerate() {
            let at = days_ago + 100_000 * n as i64;
            server.deliver_at("INBOX", letter.clone(), at);
            let mut text = [b"Status: O\r\nX-Mozilla-Status: 0000\r\n", &letter[..]].concat();
            if !text.ends_with(b"\n") {
                text.extend(b"\r\n");
            }
            expected.push((format!("ann{n}@example.org"), at, text));
        }
        let b = Bench::new(server).await;
        if drop_box {
            // Everything is on this device, and nowhere else.
            let all = async || {
                b.session
                    .store
                    .missing_bodies(b.id, 0, 10)
                    .await
                    .unwrap()
                    .is_empty()
            };
            b.until("the messages are here", all).await;
            b.server.offline(true);
        }
        let dir = chosen(&b);
        let inbox = mailbox(&b, "INBOX").await;
        assert_eq!(
            exported(&b, Some(inbox), &dir).await.unwrap(),
            ["INBOX.mbox"],
            "{style:?}"
        );
        let there = read_back(&dir.path().join("INBOX.mbox"));
        assert_eq!(there.len(), expected.len());
        for (there, expected) in there.iter().zip(&expected) {
            assert_eq!((&there.0, there.1), (&expected.0, expected.1), "{style:?}");
            // On Windows, Python reads every line end as a simple one.
            let text = |raw: &[u8]| match String::from_utf8_lossy(raw) {
                text if cfg!(windows) => text.replace("\r\n", "\n").into_bytes(),
                _ => raw.to_vec(),
            };
            assert!(
                text(&there.2) == text(&expected.2),
                "{style:?}: the letter of {} is another one",
                there.0
            );
        }
        assert_eq!(files(dir.path()), ["INBOX.mbox"]);
        // Once more, next to the first.
        assert_eq!(
            exported(&b, Some(inbox), &dir).await.unwrap(),
            ["INBOX (1).mbox"]
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_files_of_an_account_look_like_its_mailboxes() {
    for style in BOTH {
        let server = FakeServer::new(style);
        for name in [
            "Old",
            "Old/A: b?",
            "Old/A: b?/CON",
            "Empty",
            "Empty/Not empty",
        ] {
            server.create(name);
        }
        for (n, name) in ["INBOX", "Trash", "Old", "Old/A: b?/CON", "Empty/Not empty"]
            .into_iter()
            .enumerate()
        {
            server.deliver(name, letter(n));
        }
        let mut b = Bench::new(server).await;
        if style == Style::Labels {
            let target = b.thread("Letter 0").await;
            b.act(
                target,
                Action::AddLabel {
                    mailbox_id: mailbox(&b, "Work").await,
                },
            )
            .await;
            b.settled().await;
        }
        let dir = chosen(&b);
        for folder in ["me@example.com", "me@example.com (1)"] {
            let mut paths = exported(&b, None, &dir).await.unwrap();
            paths.sort();
            let mut names = vec![
                "Empty/Not empty.mbox",
                "INBOX.mbox",
                "Old.mbox",
                "Old/A_ b_/_CON.mbox",
                "Trash.mbox",
            ];
            if style == Style::Labels {
                names.push("Work.mbox");
            }
            assert_eq!(
                paths,
                names
                    .iter()
                    .map(|n| format!("{folder}/{n}"))
                    .collect::<Vec<_>>(),
                "{style:?}"
            );
            assert_eq!(
                times(&dir.path().join(folder).join("Old/A_ b_/_CON.mbox"), 0..5),
                [0, 0, 0, 1, 0]
            );
            assert_eq!(
                times(&dir.path().join(folder).join("INBOX.mbox"), 0..5),
                [1, 0, 0, 0, 0]
            );
        }
        // What is empty leaves nothing behind.
        let empty = mailbox(&b, "Archive").await;
        let before = files(dir.path());
        assert_eq!(exported(&b, Some(empty), &dir).await.unwrap(), [""; 0]);
        assert_eq!(files(dir.path()), before);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_was_never_on_this_device_is_exported_once() {
    for style in BOTH {
        let mut b = Bench::new(with_letters(style, "Work", 40)).await;
        send_away(&mut b, "Work").await;
        // In an order that has nothing to do with their age.
        for n in 40..340 {
            b.server
                .deliver_at("Work", letter(n), LONG_AGO + (n * 7919 % 300) * 3600);
        }
        let dir = chosen(&b);
        let work = mailbox(&b, "Work").await;
        assert_eq!(exported(&b, Some(work), &dir).await.unwrap(), ["Work.mbox"]);
        let there = times(&dir.path().join("Work.mbox"), 0..340);
        assert!(
            there.iter().all(|n| *n == 1),
            "{style:?}: {:?}",
            there.iter().position(|n| *n != 1)
        );
        if style == Style::Folders {
            // It has not come to stay.
            assert_eq!(
                b.subjects(View::Mailbox { mailbox_id: work }).await.len(),
                40
            );
        }
    }
}

async fn running(
    b: &Bench,
    mailbox_id: Option<MailboxId>,
    dir: &TempDir,
    held: Call,
) -> (Arc<Notify>, JoinHandle<Result<SavedPaths>>) {
    let gate = Arc::new(Notify::new());
    b.server.fault(held, Fault::Hold(gate.clone()));
    let (s, asked) = (b.session.clone(), b.server.count(held));
    let req = into(b, mailbox_id, dir.path());
    let export = tokio::spawn(async move { export(&s, req).await });
    b.until("the server is asked", async || b.server.count(held) > asked)
        .await;
    (gate, export)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mail_that_moves_or_disappears_meanwhile_does_not_stop_it() {
    for style in BOTH {
        let mut b = Bench::new(with_letters(style, "INBOX", 9)).await;
        let dir = chosen(&b);
        let inbox = mailbox(&b, "INBOX").await;
        let (gate, export) = running(&b, Some(inbox), &dir, Call::Fetch).await;
        // Nobody has to wait for it.
        let moved = b.thread("Letter 1").await;
        b.act(moved, Action::Archive).await;
        let gone = b
            .server
            .messages("INBOX")
            .into_iter()
            .find(|m| m.subject == "Letter 2")
            .unwrap();
        b.server.delete(gone.id);
        b.settled().await;
        assert_eq!(b.server.subjects("Archive"), ["Letter 1"]);
        gate.notify_one();
        export.await.unwrap().unwrap();
        assert_eq!(
            times(&dir.path().join("INBOX.mbox"), 0..9),
            [1, 1, 0, 1, 1, 1, 1, 1, 1],
            "{style:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn broken_connections_leave_no_trace_in_the_files() {
    for style in BOTH {
        let mut b = Bench::new(with_letters(style, "Work", 3)).await;
        send_away(&mut b, "Work").await;
        for n in 3..70 {
            b.server.deliver_at("Work", letter(n), LONG_AGO + n * 60);
        }
        let large = [
            &mail("ann@example.org", "Letter 70", "")[..],
            &b"From me to you\r\n".repeat(6_000)[..],
        ]
        .concat();
        b.server.deliver_at("Work", large, LONG_AGO);
        let work = mailbox(&b, "Work").await;
        let faults = [
            Fault::Before(ErrorKind::Network),
            Fault::After(ErrorKind::Timeout),
            Fault::Before(ErrorKind::RateLimited),
            Fault::Before(ErrorKind::Protocol),
        ];
        // The first and the second request, and one in the middle of an answer. Each kind of server gets half.
        let places = [
            (Call::Search, 0),
            (Call::Fetch, 0),
            (Call::Fetch, 1),
            (Call::Raw, 0),
            (Call::Content, 0),
            (Call::Content, 2),
            (Call::Content, 60),
        ];
        for (p, (call, at)) in places.into_iter().enumerate() {
            for fault in faults
                .iter()
                .skip((p + usize::from(style == Style::Labels)) % 2)
                .step_by(2)
            {
                for _ in 0..at {
                    // These do nothing.
                    let open = Arc::new(Notify::new());
                    open.notify_one();
                    b.server.fault(call, Fault::Hold(open));
                }
                b.server.fault(call, fault.clone());
                let dir = chosen(&b);
                let what = format!("{style:?}, {call:?} {at} meets {fault:?}");
                let result = exported(&b, Some(work), &dir).await;
                b.server.heal();
                let is_protocol = matches!(fault, Fault::Before(ErrorKind::Protocol));
                if is_protocol && result.is_err() {
                    // The server does not want to, and says so.
                    if call == Call::Search {
                        assert_eq!(files(dir.path()), [""; 0], "{what}");
                    } else {
                        let there = times(&dir.path().join("Work.mbox"), 0..71);
                        assert_eq!(
                            there.iter().filter(|n| **n != 1).count(),
                            1,
                            "{what}: {there:?}"
                        );
                    }
                    continue;
                }
                assert_eq!(
                    result.unwrap_or_else(|e| panic!("{what}: {e:?}")),
                    ["Work.mbox"],
                    "{what}"
                );
                let there = times(&dir.path().join("Work.mbox"), 0..71);
                assert!(there.iter().all(|n| *n == 1), "{what}: {there:?}");
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn it_goes_on_when_the_computer_was_asleep_in_the_middle_of_it() {
    let mut b = Bench::new(with_letters(Style::Folders, "Work", 3)).await;
    send_away(&mut b, "Work").await;
    b.server.deliver_at("Work", letter(3), LONG_AGO + 60);
    let large = [
        &mail("ann@example.org", "Letter 4", "")[..],
        &b"From me to you\r\n".repeat(6_000)[..],
    ]
    .concat();
    b.server.deliver_at("Work", large, LONG_AGO);
    let work = mailbox(&b, "Work").await;
    for call in [Call::Search, Call::Fetch, Call::Raw] {
        let dir = chosen(&b);
        // This answer never comes.
        let (_gate, export) = running(&b, Some(work), &dir, call).await;
        b.account().wake();
        in_time("it goes on", export).await.unwrap().unwrap();
        assert_eq!(
            times(&dir.path().join("Work.mbox"), 0..5),
            [1; 5],
            "{call:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_a_connection_the_user_hears_what_is_missing() {
    let mut b = Bench::new(with_letters(Style::Folders, "INBOX", 3)).await;
    b.server.offline(true);
    b.until("it is noticed", async || !b.account().is_online())
        .await;
    let dir = chosen(&b);
    let inbox = mailbox(&b, "INBOX").await;
    let e = exported(&b, Some(inbox), &dir).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Network);
    assert!(
        e.message.contains("not all") || e.message.contains("Not all"),
        "{e:?}"
    );
    assert_eq!(files(dir.path()), [""; 0]);
    b.server.heal();
    b.account().sync_now();
    b.settled().await;
    assert_eq!(
        exported(&b, Some(inbox), &dir).await.unwrap(),
        ["INBOX.mbox"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_at_a_time_and_whoever_stops_it_gets_rid_of_what_is_not_complete() {
    let server = with_letters(Style::Folders, "INBOX", 2);
    server.deliver("Work", letter("at work"));
    let b = Bench::new(server).await;
    let dir = chosen(&b);
    let inbox = mailbox(&b, "INBOX").await;
    // Nothing is running.
    cancel_export(&b.session).await.unwrap();

    let (_gate, first) = running(&b, Some(inbox), &dir, Call::Content).await;
    let e = exported(&b, Some(inbox), &dir).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Conflict);
    assert_eq!(files(dir.path()).len(), 1, "it is being written");
    cancel_export(&b.session).await.unwrap();
    assert_eq!(files(dir.path()), [""; 0]);
    assert_eq!(first.await.unwrap().unwrap_err().kind, ErrorKind::Cancelled);

    // The request is dropped.
    let (_gate, second) = running(&b, Some(inbox), &dir, Call::Content).await;
    second.abort();
    b.until("everything is gone", async || files(dir.path()).is_empty())
        .await;
    let next = async || exported(&b, Some(inbox), &dir).await.is_ok();
    b.until("another one can begin", next).await;
    std::fs::remove_file(dir.path().join("INBOX.mbox")).unwrap();

    // What is complete stays, whatever happens after that.
    let (_gate, third) = running(&b, None, &dir, Call::Raw).await;
    assert_eq!(
        files(dir.path()).len(),
        3,
        "one is complete, and one is being written"
    );
    b.session.end().await.unwrap();
    let e = third.await.unwrap().unwrap_err();
    assert_eq!(e.kind, ErrorKind::Cancelled, "{e:?}");
    assert_eq!(
        files(dir.path()),
        ["me@example.com", "me@example.com/INBOX.mbox"]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn it_says_how_far_it_is() {
    let mut b = Bench::new(with_letters(Style::Folders, "INBOX", 230)).await;
    let dir = chosen(&b);
    let inbox = mailbox(&b, "INBOX").await;
    let start = Instant::now();
    exported(&b, Some(inbox), &dir).await.unwrap();
    let took = start.elapsed();
    let mut told = Vec::new();
    while let Ok(Some(e)) = tokio::time::timeout(Duration::from_millis(100), b.events.next()).await
    {
        if let AppEvent::ExportProgress { done, total, .. } = e {
            told.push((done, total));
        }
    }
    assert_eq!(told.first(), Some(&(0, 230)));
    assert!(
        told.is_sorted() && told.iter().all(|t| t.1 == 230),
        "{told:?}"
    );
    let most = took.as_micros() / b.session.pace(Duration::from_millis(250)).as_micros() + 1;
    assert!(told.len() as u128 <= most, "{} in {took:?}", told.len());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_into_a_folder_that_the_user_has_chosen() {
    let server = with_letters(Style::Folders, "INBOX", 1);
    let b = Bench::new(server).await;
    let inbox = mailbox(&b, "INBOX").await;
    let dir = tempfile::tempdir().unwrap();
    let kind = async |id, path: &Path| {
        export(&b.session, into(&b, id, path))
            .await
            .unwrap_err()
            .kind
    };
    assert_eq!(kind(Some(inbox), dir.path()).await, ErrorKind::Permission);
    b.session.paths.allow(dir.path().to_owned());
    assert_eq!(
        kind(Some(inbox), &dir.path().join("nowhere")).await,
        ErrorKind::Invalid
    );
    std::fs::write(dir.path().join("file"), "").unwrap();
    assert_eq!(
        kind(Some(inbox), &dir.path().join("file")).await,
        ErrorKind::Invalid
    );
    assert_eq!(
        kind(Some(MailboxId(999)), dir.path()).await,
        ErrorKind::NotFound
    );
    let other = b
        .add_account("you@example.com", &FakeServer::new(Style::Labels))
        .await;
    let req = ExportMailboxReq {
        account_id: other,
        ..into(&b, Some(inbox), dir.path())
    };
    assert_eq!(
        export(&b.session, req).await.unwrap_err().kind,
        ErrorKind::NotFound
    );
    assert_eq!(files(dir.path()), ["file"]);
}
