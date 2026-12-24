//! Reading messages, searching, and the quota, compared with what the server says itself.

mod common;

use bytes::Bytes;
use common::{Client, Setup, append, id_of, in_time, mail, on_every_server};
use pr_testbed::{
    Server, Testbed,
    generate::{Mailbox, Options},
    imap::Imap,
    lag::{Fault, Lag, Side},
    wait_until,
};
use pr_types::{transfer::TransferDecoder, *};
use std::{collections::HashMap, sync::Mutex, time::Duration};

const NOW: i64 = 1_766_400_000;

/// Keeps what `fetch_content` delivers.
#[derive(Default)]
struct Sink {
    got: Mutex<HashMap<u64, Result<RemoteContent>>>,
    /// Fails after so many.
    fail_after: Option<usize>,
}

#[async_trait::async_trait]
impl ContentSink for Sink {
    async fn content(&self, token: u64, result: Result<RemoteContent>) -> Result<()> {
        let mut got = self.got.lock().unwrap();
        assert!(
            got.insert(token, result).is_none(),
            "request {token} was answered twice"
        );
        if self.fail_after.is_some_and(|n| got.len() >= n) {
            Err(Error::storage("full"))
        } else {
            Ok(())
        }
    }
}

/// All messages of a folder, as the list shows them, the newest first.
async fn messages(
    client: &Client,
    folder: &str,
    uidvalidity: u32,
    uids: &[u32],
) -> Vec<RemoteMessage> {
    let at = |uid: &u32| RemoteRef::Uid {
        mailbox: folder.into(),
        uidvalidity,
        uid: *uid,
    };
    let refs: Vec<RemoteRef> = uids.iter().rev().map(at).collect();
    let got = client.provider.fetch_messages(&refs).await.unwrap();
    assert_eq!(
        got.iter().map(|m| &m.r#ref).collect::<Vec<_>>(),
        refs.iter().collect::<Vec<_>>()
    );
    got
}

fn uid_of(r: &RemoteRef) -> u32 {
    match r {
        RemoteRef::Uid { uid, .. } => *uid,
        RemoteRef::Id(_) => panic!("not on IMAP"),
    }
}

fn request(token: usize, m: &RemoteMessage, want_raw: bool) -> ContentRequest {
    let parts = m.parts.clone();
    ContentRequest {
        token: token as u64,
        r#ref: m.r#ref.clone(),
        parts,
        want_raw,
        max_part_bytes: 2000,
    }
}

/// A section as the independent client sees it.
fn section(other: &mut Imap, uid: u32, id: &str) -> Vec<u8> {
    let answer = other.command(&format!("UID FETCH {uid} (BODY.PEEK[{id}])"));
    let items = answer
        .iter()
        .find(|r| {
            r.get(1)
                .is_some_and(|w| w.text().eq_ignore_ascii_case("FETCH"))
        })
        .expect("an answer");
    let list = items[2].list();
    let at = list
        .iter()
        .position(|v| v.text().to_ascii_uppercase().starts_with("BODY["))
        .expect("the section");
    list[at + 1].bytes().to_vec()
}

/// Texts, parts and whole messages of all kinds, broken ones among them.
async fn every_kind_of_message(s: Setup) {
    let mailbox = Mailbox::new(Options {
        max_attachment: 300_000,
        ..Options::new(11, NOW, 400).owner(&s.user.name)
    });
    s.testbed.fill(&s.user, &mailbox);
    let mut other = s.other();
    let client = s.client();
    let folders: Vec<String> = other
        .folders()
        .into_iter()
        .filter(|f| !f.has_attribute("\\Noselect"))
        .map(|f| f.name)
        .collect();
    let (mut messages, mut texts, mut cut, mut parts) = (0, 0, 0, 0);
    for folder in folders {
        let unread = |other: &mut Imap| {
            other
                .flags(&folder)
                .values()
                .filter(|f| !f.contains("\\Seen"))
                .count()
        };
        let before = unread(&mut other);
        let all = read_texts(&client, &mut other, &folder, &mut texts, &mut cut).await;
        messages += all.len();
        // Attachments and whole messages, one after the other.
        for m in all.iter().step_by(7) {
            let uid = uid_of(&m.r#ref);
            let mut raw = Vec::new();
            let n = client
                .provider
                .fetch_raw(&m.r#ref, Priority::Interactive, &mut raw)
                .await
                .unwrap();
            assert_eq!(n, raw.len() as u64);
            assert!(raw == other.raw(&folder, uid), "message {uid}");
            for p in &m.parts {
                let mut data = Vec::new();
                let n = client
                    .provider
                    .fetch_part(&m.r#ref, p, Priority::Interactive, &mut data)
                    .await
                    .unwrap();
                assert_eq!(n, data.len() as u64);
                let theirs = section(&mut other, uid, &p.id);
                assert!(
                    data == TransferDecoder::decode(p.encoding, &theirs),
                    "message {uid} part {}",
                    p.id
                );
                parts += 1;
            }
        }
        // Nobody has marked anything as read.
        assert_eq!(unread(&mut other), before);
    }
    assert_eq!(messages, 400);
    assert!(
        texts > 300 && cut > 50 && parts > 60,
        "{texts} texts, {cut} of them cut, {parts} parts"
    );
}

async fn read_texts(
    client: &Client,
    other: &mut Imap,
    folder: &str,
    texts: &mut usize,
    cut: &mut usize,
) -> Vec<RemoteMessage> {
    let (status, uids) = (other.status(folder), other.uids(folder));
    let all = messages(client, folder, status.uidvalidity, &uids).await;
    // Read or not, with a star or without: the server's word counts, although the mailbox is only open for reading.
    let flags = other.flags(folder);
    for m in &all {
        let of_server = &flags[&uid_of(&m.r#ref)];
        for (flag, name) in [
            (Flags::SEEN, "\\Seen"),
            (Flags::FLAGGED, "\\Flagged"),
            (Flags::ANSWERED, "\\Answered"),
            (Flags::DRAFT, "\\Draft"),
        ] {
            assert!(m.flags.known.contains(flag), "{name} in {folder}");
            assert_eq!(m.flags.set.contains(flag), of_server.contains(name));
        }
    }
    let requests: Vec<_> = all
        .iter()
        .enumerate()
        .map(|(i, m)| request(i, m, false))
        .collect();
    let sink = Sink::default();
    client
        .provider
        .fetch_content(requests, Priority::Background, &sink)
        .await
        .unwrap();
    let got = sink.got.into_inner().unwrap();
    assert_eq!(got.len(), all.len());
    for (i, m) in all.iter().enumerate() {
        let uid = uid_of(&m.r#ref);
        match got[&(i as u64)].as_ref().unwrap() {
            RemoteContent::Raw(raw) => {
                assert!(m.parts.is_empty(), "message {uid} was fetched whole");
                assert!(*raw == other.raw(folder, uid));
            }
            RemoteContent::Encoded(parts) => {
                let is_text = |p: &&RemotePart| {
                    p.mime.starts_with("text/")
                        && (p.in_text || p.in_html || p.role == PartRole::Calendar)
                };
                assert_eq!(
                    parts.iter().map(|p| &p.part).collect::<Vec<_>>(),
                    m.parts.iter().filter(is_text).collect::<Vec<_>>()
                );
                for p in parts {
                    let whole = section(other, uid, &p.part.id);
                    assert!(
                        p.data == whole[..whole.len().min(2000)],
                        "message {uid} part {}",
                        p.part.id
                    );
                    assert_eq!(p.truncated, whole.len() > 2000);
                    *texts += 1;
                    *cut += usize::from(p.truncated);
                }
            }
            RemoteContent::Decoded { .. } => panic!("this server does not decode"),
        }
    }
    all
}

/// Requests from several folders at once, one of them for a message that has gone and one for a
/// mailbox that was made anew.
async fn from_several_folders(s: Setup) {
    let (a, b, c) = (
        s.with_folder("One"),
        s.with_folder("Two"),
        s.with_folder("Three"),
    );
    let mut other = s.other();
    let uids = [
        append(&mut other, &a, 0..30),
        append(&mut other, &b, 30..60),
        append(&mut other, &c, 60..70),
    ];
    let client = s.client();
    let mut all = Vec::new();
    for (folder, uids) in [&a, &b, &c].into_iter().zip(&uids) {
        all.extend(messages(&client, folder, other.status(folder).uidvalidity, uids).await);
    }
    other.expunge(&a, &uids[0][3..4]);
    other.delete(&c);
    // The minimal server uses seconds.
    std::thread::sleep(Duration::from_millis(1100));
    other.create(&c);
    append(&mut other, &c, 100..110);

    let requests: Vec<_> = all
        .iter()
        .enumerate()
        .map(|(i, m)| request(i, m, i % 3 == 0))
        .collect();
    let sink = Sink::default();
    client
        .provider
        .fetch_content(requests, Priority::Interactive, &sink)
        .await
        .unwrap();
    let got = sink.got.into_inner().unwrap();
    for (i, m) in all.iter().enumerate() {
        let RemoteRef::Uid { mailbox, uid, .. } = &m.r#ref else {
            panic!()
        };
        let result = &got[&(i as u64)];
        if *mailbox == c {
            assert_eq!(result.as_ref().unwrap_err().kind, ErrorKind::StateExpired);
        } else if *mailbox == a && *uid == uids[0][3] {
            assert_eq!(result.as_ref().unwrap_err().kind, ErrorKind::NotFound);
        } else {
            let whole = other.raw(mailbox, *uid);
            match result.as_ref().unwrap() {
                RemoteContent::Raw(raw) => assert_eq!(raw, &whole),
                RemoteContent::Encoded(parts) => {
                    assert!(whole.ends_with(&parts[0].data) && !parts[0].data.is_empty())
                }
                RemoteContent::Decoded { .. } => panic!(),
            }
        }
    }

    let gone = &all
        .iter()
        .find(|m| uid_of(&m.r#ref) == uids[0][3])
        .unwrap()
        .r#ref;
    let old = &all.last().unwrap().r#ref;
    let nowhere = RemoteRef::Uid {
        mailbox: s.folder("Nowhere"),
        uidvalidity: 1,
        uid: 1,
    };
    let mut out = Vec::new();
    for (r, kind) in [
        (gone, ErrorKind::NotFound),
        (old, ErrorKind::StateExpired),
        (&nowhere, ErrorKind::NotFound),
    ] {
        assert_eq!(
            client
                .provider
                .fetch_raw(r, Priority::Interactive, &mut out)
                .await
                .unwrap_err()
                .kind,
            kind
        );
        let part = &all[0].parts[0];
        assert_eq!(
            client
                .provider
                .fetch_part(r, part, Priority::Background, &mut out)
                .await
                .unwrap_err()
                .kind,
            kind
        );
    }
    assert!(out.is_empty());
    // What is left of a list with holes.
    let some = [
        gone.clone(),
        all[0].r#ref.clone(),
        old.clone(),
        all[40].r#ref.clone(),
    ];
    let left = client.provider.fetch_messages(&some).await.unwrap();
    assert_eq!(
        left.iter().map(|m| &m.r#ref).collect::<Vec<_>>(),
        [&all[0].r#ref, &all[40].r#ref]
    );
    assert_eq!(
        client
            .provider
            .fetch_messages(&some[2..3])
            .await
            .unwrap_err()
            .kind,
        ErrorKind::StateExpired
    );
    assert!(
        client
            .provider
            .fetch_messages(&some[..1])
            .await
            .unwrap()
            .is_empty()
    );
}

/// Someone who changes their mind, a full disk, and a connection that breaks: the next request
/// works.
async fn interrupted(s: Setup) {
    let mut other = s.other();
    let big = [mail(1), vec![b'x'; 2_000_000]].concat();
    append(&mut other, "INBOX", 10..20);
    let uid = other.append("INBOX", &big, &[], None);
    let lag = Lag::to((s.testbed.host(), s.testbed.ports(s.server()).imap_plain));
    lag.set_rtt(Duration::from_millis(10));
    let client = s.client_at("127.0.0.1", lag.port());
    let at = RemoteRef::Uid {
        mailbox: "INBOX".into(),
        uidvalidity: other.status("INBOX").uidvalidity,
        uid,
    };
    let whole = other.raw("INBOX", uid);
    let read = async |out: &mut Vec<u8>| {
        client
            .provider
            .fetch_raw(&at, Priority::Interactive, out)
            .await
    };

    for ms in [1, 15, 25, 35, 45, 60, 90] {
        let mut out = Vec::new();
        let _ = tokio::time::timeout(Duration::from_millis(ms), read(&mut out)).await;
        let mut out = Vec::new();
        read(&mut out).await.unwrap();
        assert!(out == whole);
    }
    struct Full;
    impl tokio::io::AsyncWrite for Full {
        fn poll_write(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            std::task::Poll::Ready(Err(std::io::ErrorKind::StorageFull.into()))
        }
        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }
    let e = client
        .provider
        .fetch_raw(&at, Priority::Interactive, &mut Full)
        .await
        .unwrap_err();
    assert_eq!(e.kind, ErrorKind::Storage);
    // The connection that was just given up may still be in the way.
    lag.inject(Fault::after_bytes(Side::Server, 500_000).reset().repeated());
    let mut out = Vec::new();
    let e = read(&mut out).await.unwrap_err();
    assert!(e.is_transient(), "{e}");
    lag.clear_faults();
    // The connection dies while nobody uses it.
    let mut out = Vec::new();
    read(&mut out).await.unwrap();
    lag.cut();
    let mut out = Vec::new();
    read(&mut out).await.unwrap();
    assert!(out == whole);

    // A sink that fails, and then one that does not.
    let all = messages(
        &client,
        "INBOX",
        other.status("INBOX").uidvalidity,
        &other.uids("INBOX"),
    )
    .await;
    let requests: Vec<_> = all
        .iter()
        .enumerate()
        .map(|(i, m)| request(i, m, false))
        .collect();
    let sink = Sink {
        fail_after: Some(3),
        ..Sink::default()
    };
    assert_eq!(
        client
            .provider
            .fetch_content(requests.clone(), Priority::Interactive, &sink)
            .await
            .unwrap_err()
            .kind,
        ErrorKind::Storage
    );
    let sink = Sink::default();
    client
        .provider
        .fetch_content(requests, Priority::Interactive, &sink)
        .await
        .unwrap();
    assert_eq!(
        sink.got
            .into_inner()
            .unwrap()
            .values()
            .filter(|r| r.is_ok())
            .count(),
        all.len()
    );
}

on_every_server!(every_kind_of_message, from_several_folders, interrupted);

fn letter(from: &str, to: &str, subject: &str, text: &str, n: usize) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: {to}\r\nCc: Team <team@example.org>\r\nSubject: {subject}\r\nMessage-ID: <{}>\r\n\
         Date: Mon, 21 Dec 2026 10:00:00 +0000\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Transfer-Encoding: 8bit\r\n\r\n{text}\r\n",
        id_of(n)
    )
    .into_bytes()
}

async fn searching(s: Setup) {
    let (work, old) = (s.with_folder("Work"), s.with_folder("Old"));
    let mut other = s.other();
    const DAY: i64 = 86_400;
    let put =
        |other: &mut Imap, folder: &str, n: usize, mail: Vec<u8>, flags: &[&str], days: i64| {
            other.append(folder, &mail, flags, Some(NOW - days * DAY));
            assert!(n < 1000);
        };
    let ann = "Ann Tea <ann@example.org>";
    put(
        &mut other,
        "INBOX",
        1,
        letter(
            ann,
            "me@example.com",
            "Lunch on Friday",
            "Shall we eat some Käsespätzle?",
            1,
        ),
        &[],
        1,
    );
    put(
        &mut other,
        "INBOX",
        2,
        letter(
            "bob@example.org",
            "me@example.com",
            "Re: Lunch on Friday",
            "Rather noodles.",
            2,
        ),
        &["\\Seen"],
        2,
    );
    put(
        &mut other,
        &work,
        3,
        letter(
            ann,
            "bob@example.org",
            "Budget",
            "The noodles are too expensive.",
            3,
        ),
        &["\\Seen", "\\Flagged"],
        5,
    );
    // Moved here lately, but old.
    put(
        &mut other,
        &old,
        4,
        letter(
            ann,
            "me@example.com",
            "Noodles",
            "x".repeat(20_000).as_str(),
            4,
        ),
        &["\\Seen", "Project"],
        400,
    );
    put(
        &mut other,
        &old,
        5,
        letter(
            "bob@example.org",
            "ann@example.org",
            "Deleted noodles",
            "gone",
            5,
        ),
        &["\\Deleted"],
        3,
    );

    let client = s.client();
    client.everything().await;
    let search = async |q: RemoteQuery, limit: u32| -> Result<Vec<usize>> {
        let refs = client.provider.search(&q, limit).await?;
        let messages = client.provider.fetch_messages(&refs).await?;
        assert_eq!(messages.len(), refs.len());
        let number = |m: &RemoteMessage| {
            let HeaderData::Raw(h) = &m.headers else {
                panic!()
            };
            let id = common::header(h, "Message-ID").expect("a Message-ID");
            (1..10)
                .find(|n| id == format!("<{}>", id_of(*n)) || id == id_of(*n))
                .expect("one of ours")
        };
        Ok(messages.iter().map(number).collect())
    };
    let q = RemoteQuery::default;
    let words = |w: &str| vec![w.to_owned()];
    if s.server() == Server::Stalwart {
        // It reads the texts when it has time.
        wait_until(Duration::from_secs(30), "the index is complete", || {
            other.uids(&old);
            other
                .command("UID SEARCH TEXT noodles")
                .iter()
                .any(|r| r.len() > 2)
                .then_some(())
        });
    }
    assert_eq!(
        search(
            RemoteQuery {
                text: words("noodles"),
                ..q()
            },
            50
        )
        .await
        .unwrap(),
        [2, 3, 4]
    );
    assert_eq!(
        search(
            RemoteQuery {
                text: words("noodles"),
                ..q()
            },
            2
        )
        .await
        .unwrap(),
        [2, 3]
    );
    assert_eq!(
        search(
            RemoteQuery {
                text: vec!["noodles".into(), "expensive".into()],
                ..q()
            },
            50
        )
        .await
        .unwrap(),
        [3]
    );
    assert_eq!(
        search(
            RemoteQuery {
                from: words("ann@example.org"),
                ..q()
            },
            50
        )
        .await
        .unwrap(),
        [1, 3, 4]
    );
    assert_eq!(
        search(
            RemoteQuery {
                to: words("me@example.com"),
                ..q()
            },
            50
        )
        .await
        .unwrap(),
        [1, 2, 4]
    );
    assert_eq!(
        search(
            RemoteQuery {
                subject: words("lunch"),
                unread: Some(true),
                ..q()
            },
            50
        )
        .await
        .unwrap(),
        [1]
    );
    assert_eq!(
        search(
            RemoteQuery {
                flagged: Some(true),
                ..q()
            },
            50
        )
        .await
        .unwrap(),
        [3]
    );
    assert_eq!(
        search(
            RemoteQuery {
                larger: Some(10_000),
                ..q()
            },
            50
        )
        .await
        .unwrap(),
        [4]
    );
    assert_eq!(
        search(
            RemoteQuery {
                smaller: Some(10_000),
                mailbox: Some(old.clone()),
                ..q()
            },
            50
        )
        .await
        .unwrap(),
        [0_usize; 0]
    );
    assert_eq!(
        search(
            RemoteQuery {
                text: words("Käsespätzle"),
                ..q()
            },
            50
        )
        .await
        .unwrap(),
        [1]
    );
    let time = RemoteQuery {
        since: Some(NOW - 5 * DAY),
        before: Some(NOW - DAY),
        ..q()
    };
    assert_eq!(search(time, 50).await.unwrap(), [2, 3]);
    assert_eq!(
        search(
            RemoteQuery {
                mailbox: Some(work.clone()),
                text: words("noodles"),
                ..q()
            },
            50
        )
        .await
        .unwrap(),
        [3]
    );
    // A folder that is not kept on this device, and a label.
    assert_eq!(
        search(
            RemoteQuery {
                mailbox: Some("INBOX".into()),
                ..q()
            },
            50
        )
        .await
        .unwrap(),
        [1, 2]
    );
    assert_eq!(
        search(
            RemoteQuery {
                mailbox: Some("INBOX".into()),
                ..q()
            },
            1
        )
        .await
        .unwrap()
        .len(),
        1
    );
    assert_eq!(
        search(
            RemoteQuery {
                mailbox: Some("kw:project".into()),
                ..q()
            },
            50
        )
        .await
        .unwrap(),
        [4]
    );
    assert_eq!(
        search(
            RemoteQuery {
                text: words("no such thing"),
                ..q()
            },
            50
        )
        .await
        .unwrap(),
        [0_usize; 0]
    );
    assert_eq!(
        search(
            RemoteQuery {
                text: words("noodles"),
                ..q()
            },
            0
        )
        .await
        .unwrap(),
        [0_usize; 0]
    );
    let e = search(
        RemoteQuery {
            mailbox: Some(s.folder("Nowhere")),
            ..q()
        },
        5,
    )
    .await
    .unwrap_err();
    assert_eq!(e.kind, ErrorKind::NotFound);
}

/// Searching the whole account takes the same time with many folders as with a few.
async fn searching_many_folders(s: Setup) {
    let mut other = s.other();
    for n in 0..30 {
        let folder = s.with_folder(&format!("Folder {n}"));
        append(&mut other, &folder, n * 10..n * 10 + 10);
    }
    let lag = Lag::to((s.testbed.host(), s.testbed.ports(s.server()).imap_plain));
    lag.set_rtt(Duration::from_millis(50));
    let client = s.client_at("127.0.0.1", lag.port());
    client.list().await;
    let query = RemoteQuery {
        text: vec!["number".into()],
        ..RemoteQuery::default()
    };
    let first = client.provider.search(&query, 50).await.unwrap();
    let before = lag.round_trips();
    let found = client.provider.search(&query, 50).await.unwrap();
    assert_eq!(found, first);
    assert_eq!(found.len(), 50);
    let trips = lag.round_trips() - before;
    assert!(trips <= 4, "{trips} round trips");
    let newest = client.provider.fetch_messages(&found[..1]).await.unwrap();
    assert_eq!(newest[0].received_at, 1_766_000_000 + 299 * 60);
}

on_every_server!(searching, searching_many_folders);

#[tokio::test]
async fn how_full_it_is() {
    let Some(testbed) = Testbed::get() else {
        return;
    };
    in_time(async {
        let user = testbed.user_with_quota("quota", 1_000_000);
        let s = Setup { testbed, user };
        let mail = [mail(1), Bytes::from(vec![b'x'; 200_000]).to_vec()].concat();
        s.other().append("INBOX", &mail, &[], None);
        let quota = s.client().provider.quota().await.unwrap().unwrap();
        assert!((950_000..=1_050_000).contains(&quota.limit), "{quota:?}");
        assert!((200_000..=260_000).contains(&quota.used), "{quota:?}");
    })
    .await;
}

async fn no_quota(s: Setup) {
    // Not an error, whatever the server is like.
    let quota = s.client().provider.quota().await.unwrap();
    if s.server() == Server::Minimal {
        assert_eq!(quota, None);
    }
}

on_every_server!(no_quota);
