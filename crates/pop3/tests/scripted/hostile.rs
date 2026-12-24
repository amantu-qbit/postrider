//! Servers that break the rules, by accident or on purpose.

use crate::{common::*, provider, servers, sorted};
use pr_net::{NetContext, NetOptions};
use pr_pop3::Pop3Provider;
use pr_types::{
    Credential, Error, ErrorKind, MailProvider, Priority, RemoteOp, RemoteRef, StaticCredential,
    TlsMode,
};
use std::{
    collections::BTreeSet,
    sync::Arc,
    time::{Duration, Instant},
};

async fn everything(mail: &Pop3Provider, store: &Store) -> Result<(), Error> {
    mail.verify().await?;
    sync(mail, store).await?;
    backfill(mail, store).await?;
    let first = RemoteRef::Id(store.ids().first().cloned().unwrap_or_default());
    let mut out = Vec::new();
    mail.fetch_raw(&first, Priority::Interactive, &mut out)
        .await?;
    let refs = vec![first];
    let outcome = mail.apply(RemoteOp::Discard { refs }, false).await?;
    outcome
        .failed
        .into_iter()
        .map(|(_, e)| e)
        .next()
        .map_or(Ok(()), Err)
}

/// At every step of the conversation something else goes wrong.
#[tokio::test]
async fn nonsense_at_every_step() {
    let endless = "x".repeat(100_000);
    let odds = [
        Odd::Say("250 I am a mail server\r\n".into()),
        Odd::Say("\r\n".into()),
        Odd::Say("\u{0}\u{1}\u{fffd}\r\n".into()),
        Odd::Say("-ERR no\r\n".into()),
        Odd::Say(endless.clone()),
        Odd::Last("+OK".into()),
        Odd::Last("+OK\r\n1 ".into()),
        Odd::Last(String::new()),
        Odd::Vanish,
    ];
    let steps = [
        "greeting", "CAPA", "AUTH", "STAT", "UIDL", "LIST", "RETR", "TOP", "DELE", "QUIT",
    ];
    let mut kinds = BTreeSet::new();
    for step in steps {
        for odd in &odds {
            let mut behaviour = Behaviour::default();
            behaviour.odd.push((step, odd.clone()));
            let (server, port) = Popd::listen(behaviour).await;
            let mut dice = Dice(1);
            (0..5).for_each(|n| server.deliver(message(n, &mut dice)));
            let raws = sorted(server.raws());
            let store = Store::default();
            let mail = provider(port);
            let start = Instant::now();
            let outcome = everything(&mail, &store).await;
            let taken = start.elapsed();
            let short = format!("{odd:?}").chars().take(40).collect::<String>();
            assert!(taken < Duration::from_secs(5), "{step} {short}: {taken:?}");
            if let Err(e) = &outcome {
                kinds.insert(format!("{step} {:?}", e.kind));
                assert!(!e.message.contains("xxx") && !e.message.contains("250"));
                assert!(e.detail.as_ref().is_none_or(|d| d.len() < 1000));
            }
            // Nothing that is not a message, and nothing lost.
            assert!(store.raws().iter().all(|raw| raws.contains(raw)));
            let here = store.raws();
            assert!(
                server
                    .raws()
                    .iter()
                    .chain(&here)
                    .collect::<BTreeSet<_>>()
                    .len()
                    == 5
            );
            // The same provider works when the server does. Only what was refused has to wait.
            server.change(|b| b.odd.clear());
            sync(&mail, &store).await.unwrap();
            backfill(&mail, &store).await.unwrap();
            if server.raws().iter().any(|raw| !store.raws().contains(raw)) {
                assert!(["RETR", "TOP"].contains(&step), "{step} {short}");
                let mail = provider(port);
                sync(&mail, &store).await.unwrap();
                backfill(&mail, &store).await.unwrap();
            }
            assert!(server.raws().iter().all(|raw| store.raws().contains(raw)));
        }
    }
    println!("{kinds:#?}");
}

/// Lists that contradict themselves, each other and the mailbox.
#[tokio::test]
async fn lists_that_lie() {
    let many: String = (1..=3000).map(|n| format!("{n} id{n}\r\n")).collect();
    for (when, said, is_error) in [
        ("STAT", "+OK 4294967295 1\r\n".to_owned(), true),
        ("STAT", "+OK -1 5\r\n".into(), true),
        ("STAT", "+OK\r\n".into(), true),
        ("STAT", "+OK many messages\r\n".into(), true),
        ("STAT", "+OK 3 99999999999999999999999999\r\n".into(), false),
        ("STAT", "+OK 2 5\r\n".into(), false),
        ("STAT", "+OK 900 5\r\n".into(), false),
        ("UIDL", "+OK\r\n.\r\n".into(), false),
        ("UIDL", format!("+OK\r\n{many}.\r\n"), false),
        (
            "UIDL",
            "+OK\r\n0 a\r\n-1 b\r\n99999999999 c\r\nx y\r\n\r\n 1  a \r\n2\r\n.\r\n".into(),
            false,
        ),
        (
            "UIDL",
            "+OK\r\n1 a\r\n1 b\r\n1 c\r\n3 a\r\n2 a\r\n.\r\n".into(),
            false,
        ),
        (
            "LIST",
            "+OK\r\n1 -5\r\n2 99999999999999999999\r\n3\r\n4 4\r\n.\r\n".into(),
            false,
        ),
        ("LIST", "+OK\r\n1 1\r\n2 1\r\n3 1\r\n.\r\n".into(), false),
        (
            "LIST",
            "+OK\r\n1 5000000\r\n2 4294967295\r\n3 4294967296\r\n.\r\n".into(),
            false,
        ),
    ] {
        let mut behaviour = Behaviour::default();
        behaviour.odd.push((when, Odd::Say(said.clone())));
        let (server, port) = Popd::listen(behaviour).await;
        let mut dice = Dice(1);
        (0..3).for_each(|n| server.deliver(message(n, &mut dice)));
        let raws = sorted(server.raws());
        let store = Store::default();
        let mail = provider(port);
        let outcome = async {
            sync(&mail, &store).await?;
            backfill(&mail, &store).await
        };
        let short: String = said.chars().take(60).collect();
        match outcome.await {
            Err(e) => {
                assert!(is_error, "{when} {short:?}: {e:?}");
                assert_eq!(e.kind, ErrorKind::Protocol);
            }
            Ok(_) => assert!(!is_error, "{when} {short:?}"),
        }
        // When the server has come to its senses, so does the store.
        server.change(|b| b.odd.clear());
        let mail = provider(port);
        sync(&mail, &store).await.unwrap();
        backfill(&mail, &store).await.unwrap();
        let here = store.raws();
        // Some may have come without their content, because of the size.
        let is_here = |raw: &Vec<u8>| here.iter().any(|h| raw.starts_with(h) && h.len() > 100);
        assert!(raws.iter().all(is_here), "{when} {short:?}");
    }
}

/// The announced size decides how a message is fetched, but it may be wrong.
#[tokio::test]
async fn sizes_that_lie() {
    let (server, port) = Popd::listen(Behaviour::default()).await;
    let mut dice = Dice(1);
    server.deliver(message(0, &mut dice));
    let mut huge = message(1, &mut dice);
    (0..100_000).for_each(|n| huge.extend(format!("{n:0>78}\r\n").into_bytes()));
    server.deliver(huge.clone());
    server.deliver(message(2, &mut dice));
    server.deliver(message(3, &mut dice));
    server.change(|b| b.lies = [(2, 10), (3, 900_000_000), (4, 0)].into());
    let raws = server.raws();
    let store = Store::default();
    let mail = provider(port);
    sync(&mail, &store).await.unwrap();
    backfill(&mail, &store).await.unwrap();
    assert_eq!(store.len(), 4);
    assert!(
        raws.iter()
            .step_by(3)
            .all(|raw| store.refs_of(raw).len() == 1)
    );
    // The two whose size is wrong came without content, and are read later.
    let without: Vec<_> = {
        let rows = store.rows.lock().unwrap();
        let without = rows.values().filter(|m| m.content.is_none());
        without.map(|m| m.r#ref.clone()).collect()
    };
    let mut whole = Vec::new();
    for r in &without {
        let mut out = Vec::new();
        mail.fetch_raw(r, Priority::Background, &mut out)
            .await
            .unwrap();
        whole.push(out);
    }
    whole.sort();
    assert!(whole == sorted(raws[1..3].to_vec()));
}

/// Messages that the server cannot read, whatever it does then. All others arrive all the same, and
/// these as soon as they can be read.
#[tokio::test]
async fn one_bad_message_does_not_stop_the_others() {
    let ways = [
        Odd::Vanish,
        Odd::Say("-ERR it is damaged\r\n".into()),
        Odd::Say("-ERR [SYS/TEMP] try again later\r\n".into()),
        Odd::Last("+OK\r\nSubject: half of".into()),
    ];
    let bad = [3, 40, 41, 108, 119];
    for (n, behaviour) in servers().into_iter().enumerate() {
        let way = &ways[n % ways.len()];
        println!("{way:?}, {:?}, {:?}", behaviour.ids, behaviour.capabilities);
        let (server, port) = Popd::listen(behaviour).await;
        let mut dice = Dice(5);
        (0..120).for_each(|n| server.deliver(message(n, &mut dice)));
        server.change(|b| b.bad = bad.iter().map(|n| (*n, way.clone())).collect());
        let mut readable = server.raws();
        bad.iter().rev().for_each(|n| drop(readable.remove(*n)));
        let store = Store::default();
        let mail = provider(port);
        let attempt = async || {
            sync(&mail, &store).await?;
            backfill(&mail, &store).await
        };
        let mut attempts = 1;
        while let Err(e) = attempt().await {
            attempts += 1;
            // On macOS a connection sometimes stays silent that the other side has closed. Then it takes a while longer.
            let is_silent = cfg!(target_os = "macos") && e.kind == ErrorKind::Timeout;
            assert!(
                attempts < 25 && (e.kind == ErrorKind::Network || is_silent),
                "{e:?}"
            );
        }
        assert!(store.raws() == sorted(readable));
        // From now on they are not in the way.
        server.deliver(message(120, &mut dice));
        assert_eq!(sync(&mail, &store).await.unwrap(), 1);
        // The server is repaired. It takes an hour until we notice, or a start of the program.
        server.change(|b| b.bad.clear());
        let mail = provider(port);
        let added = sync(&mail, &store).await.unwrap();
        assert_eq!(added + backfill(&mail, &store).await.unwrap(), 5);
        assert!(store.raws() == sorted(server.raws()));
    }
}

/// Whoever remembers how many messages are here must not count one that is not.
#[tokio::test]
async fn a_refused_message_is_not_forgotten() {
    for behaviour in servers() {
        println!("{:?}, {:?}", behaviour.ids, behaviour.capabilities);
        let (server, port) = Popd::listen(behaviour).await;
        let mut dice = Dice(5);
        let mut all: Vec<_> = (0..14).map(|n| message(n, &mut dice)).collect();
        let mut arrive = |count: usize| all.drain(..count).for_each(|raw| server.deliver(raw));
        let no = Odd::Say("-ERR it is damaged\r\n".into());
        server.change(|b| b.bad = [(3, no)].into());
        let store = Store::default();
        let everything = async |mail: &Pop3Provider| {
            sync(mail, &store).await.unwrap();
            backfill(mail, &store).await.unwrap();
        };
        arrive(7);
        everything(&provider(port)).await;
        // Others are looked at again, because the last ones have disappeared.
        server.mails.lock().unwrap().truncate(5);
        arrive(3);
        everything(&provider(port)).await;
        server.change(|b| b.bad.clear());
        arrive(4);
        everything(&provider(port)).await;
        assert!(
            server
                .raws()
                .iter()
                .all(|raw| store.refs_of(raw).len() == 1)
        );
        assert_eq!(store.len(), 14);
    }
}

/// Everything is compared once an hour. An attempt that did not get to the end does not count.
#[tokio::test]
async fn an_interrupted_comparison_is_repeated() {
    let mut interrupted = 0;
    for behaviour in servers() {
        println!("{:?}, {:?}", behaviour.ids, behaviour.capabilities);
        for cut in (100..2500).step_by(300) {
            let (server, port) = Popd::listen(behaviour.clone()).await;
            let mut dice = Dice(9);
            (0..9).for_each(|n| server.deliver(message(n, &mut dice)));
            let no = Odd::Say("-ERR it is damaged\r\n".into());
            server.change(|b| b.bad = [(2, no)].into());
            let store = Store::default();
            let mail = provider(port);
            sync(&mail, &store).await.unwrap();
            backfill(&mail, &store).await.unwrap();
            assert_eq!(store.len(), 8);
            let mail = provider(port);
            server.change(|b| {
                b.bad.clear();
                b.cut = Some((Side::Server, cut));
            });
            interrupted += usize::from(sync(&mail, &store).await.is_err());
            server.change(|b| b.cut = None);
            sync(&mail, &store).await.unwrap();
            backfill(&mail, &store).await.unwrap();
            assert_eq!(store.len(), 9, "after {cut} bytes");
        }
    }
    assert!(interrupted > 20, "{interrupted}");
}

/// A message that was fetched and cannot be read any more. It is not gone, so nobody may say so.
#[tokio::test]
async fn a_message_that_cannot_be_looked_at_is_not_gone() {
    for behaviour in servers() {
        println!("{:?}, {:?}", behaviour.ids, behaviour.capabilities);
        let (server, port) = Popd::listen(behaviour).await;
        let mut dice = Dice(5);
        (0..20).for_each(|n| server.deliver(message(n, &mut dice)));
        let store = Store::default();
        let mail = provider(port);
        sync(&mail, &store).await.unwrap();
        let raws = server.raws();
        let refs = [&raws[7], &raws[8]].map(|raw| store.refs_of(raw).remove(0));
        let no = Odd::Say("-ERR it is damaged\r\n".into());
        server.change(|b| b.bad = [(7, no)].into());
        mail.close().await;
        let op = RemoteOp::Discard {
            refs: refs.to_vec(),
        };
        let outcome = mail.apply(op, false).await.unwrap();
        assert!(outcome.missing.is_empty());
        let [(r, error)] = outcome.failed.as_slice() else {
            panic!("{outcome:?}");
        };
        assert_eq!((r, error.kind), (&refs[0], ErrorKind::Permission));
        assert!(server.raws() == [&raws[..8], &raws[9..]].concat());
        let mut out = Vec::new();
        let error = mail.fetch_raw(&refs[0], Priority::Interactive, &mut out);
        assert_eq!(error.await.unwrap_err().kind, ErrorKind::Permission);
    }
}

/// A message that never ends does not fill the memory.
#[tokio::test]
async fn a_message_without_end() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                stream.write_all(b"+OK\r\n").await?;
                let mut seen = Vec::new();
                loop {
                    if stream.read_buf(&mut seen).await? == 0 {
                        return Ok(());
                    }
                    while let Some(end) = seen.iter().position(|b| *b == b'\n') {
                        let line: Vec<u8> = seen.drain(..=end).collect();
                        let answer: &[u8] = match &line[..4] {
                            b"STAT" => b"+OK 1 100\r\n",
                            b"UIDL" => b"+OK\r\n1 a\r\n.\r\n",
                            b"LIST" => b"+OK\r\n1 100\r\n.\r\n",
                            b"RETR" => {
                                stream.write_all(b"+OK\r\n").await?;
                                loop {
                                    stream.write_all(&[b'x'; 10_000]).await?;
                                }
                            }
                            _ => b"-ERR\r\n",
                        };
                        let answer = match &line[..4] {
                            b"USER" | b"PASS" | b"QUIT" => b"+OK\r\n",
                            _ => answer,
                        };
                        stream.write_all(answer).await?;
                    }
                }
                #[allow(unreachable_code)]
                std::io::Result::Ok(())
            });
        }
    });
    let store = Store::default();
    let mail = provider(port);
    // It is a message without content then, because more than that is not known.
    assert_eq!(sync(&mail, &store).await.unwrap(), 1);
    let row = store.rows.lock().unwrap().values().next().unwrap().clone();
    assert!(row.content.is_none() && row.size > 4 * 1024 * 1024);
}

/// Whatever is said before the encryption begins could have been said by anybody.
#[tokio::test]
async fn nothing_is_smuggled_in_before_the_encryption() {
    for (when, said) in [
        ("STLS", "+OK begin\r\n+OK\r\n+OK\r\n+OK\r\n"),
        ("STLS", "+OK begin\r\n-"),
        ("STLS", "-ERR not today\r\n"),
        ("CAPA", "+OK\r\nUSER\r\nSASL PLAIN\r\n.\r\n"),
        ("CAPA", "-ERR what?\r\n"),
        ("greeting", "+OK ready\r\n+OK\r\nSTLS\r\n.\r\n"),
    ] {
        let mut behaviour = Behaviour {
            capabilities: Some(vec!["STLS", "TOP", "UIDL"]),
            ..Behaviour::default()
        };
        behaviour.odd.push((when, Odd::Say(said.into())));
        let (server, port) = Popd::listen(behaviour).await;
        let net = NetContext::new(NetOptions::default()).unwrap();
        let mut config = plain(port);
        config.tls = TlsMode::StartTls;
        let password = Credential::Password("good".into());
        let mail = Pop3Provider::new(net, config, Arc::new(StaticCredential(password)));
        let error = mail.verify().await.unwrap_err();
        let expected = [ErrorKind::TlsRequired, ErrorKind::Protocol];
        assert!(expected.contains(&error.kind), "{said:?}: {error:?}");
        let commands = server.commands();
        let is_harmless = |c: &String| ["CAPA", "STLS", "QUIT"].contains(&c.as_str());
        assert!(commands.iter().all(is_harmless), "{commands:?}");
    }
}
