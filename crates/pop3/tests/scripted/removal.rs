//! Deleting on the server: exactly what was asked for, or nothing.

use crate::{common::*, provider, servers, sorted};
use pr_types::{ErrorKind, MailProvider, RemoteOp, RemoteRef};

/// A server with some messages, and a store that has them.
async fn filled(behaviour: Behaviour, count: usize) -> (std::sync::Arc<Popd>, u16, Store) {
    let (server, port) = Popd::listen(behaviour).await;
    let mut dice = Dice(3);
    (0..count).for_each(|n| server.deliver(message(n, &mut dice)));
    let store = Store::default();
    let mail = provider(port);
    sync(&mail, &store).await.unwrap();
    backfill(&mail, &store).await.unwrap();
    mail.close().await;
    server.commands();
    (server, port, store)
}

#[tokio::test]
async fn deletes_what_was_asked_for_and_nothing_else() {
    for behaviour in servers() {
        println!("{:?}, {:?}", behaviour.ids, behaviour.capabilities);
        let (server, port, store) = filled(behaviour, 60).await;
        let raws = server.raws();
        let chosen: Vec<_> = raws.iter().step_by(7).cloned().collect();
        let mut left: Vec<_> = raws
            .iter()
            .filter(|r| !chosen.contains(r))
            .cloned()
            .collect();
        let refs: Vec<_> = chosen.iter().flat_map(|raw| store.refs_of(raw)).collect();
        assert_eq!(refs.len(), chosen.len());
        let mail = provider(port);
        for op in [
            RemoteOp::Discard { refs: refs.clone() },
            // Again. They are gone, which is what was asked for.
            RemoteOp::Delete { refs: refs.clone() },
        ] {
            let outcome = mail.apply(op, true).await.unwrap();
            assert!(outcome.failed.is_empty() && outcome.missing.is_empty());
            assert!(server.raws() == left);
        }
        // Numbers and perhaps ids have changed. One that is there and one that is not.
        let gone = left.remove(20);
        let mut refs = store.refs_of(&gone);
        refs.extend(store.refs_of(&chosen[3]));
        let outcome = mail.apply(RemoteOp::Delete { refs }, false).await.unwrap();
        assert!(outcome.failed.is_empty() && outcome.missing.is_empty());
        assert!(server.raws() == left);
        // All of that does not concern the store.
        assert_eq!(sync(&mail, &store).await.unwrap(), 0);
        assert!(store.raws() == sorted(raws));
    }
}

/// An id that belongs to another message by now is the worst that can happen.
#[tokio::test]
async fn the_wrong_message_is_never_deleted() {
    let behaviour = Behaviour {
        ids: Ids::Numbers,
        ..Behaviour::default()
    };
    let (server, port, store) = filled(behaviour, 5).await;
    let raws = server.raws();
    let refs = store.refs_of(&raws[1]);
    // Another device deletes it, so that its number goes to the next one.
    server.mails.lock().unwrap().remove(1);
    let left = server.raws();
    for mail in [provider(port), provider(port)] {
        let refs = refs.clone();
        let outcome = mail.apply(RemoteOp::Delete { refs }, false).await.unwrap();
        assert!(outcome.failed.is_empty());
        assert!(server.raws() == left);
    }
}

/// The connection breaks after every single byte. Until QUIT has arrived nothing is deleted, and
/// afterwards everything is, whether we learn about it or not.
#[tokio::test]
async fn interrupted_anywhere() {
    let every = std::env::var("POSTRIDER_EVERY_BYTE").is_ok();
    let step = if every { 1 } else { 7 };
    let (mut nothing, mut unknown, mut done) = (0, 0, 0);
    for side in [Side::Client, Side::Server] {
        let mut at = 0;
        loop {
            let (server, port, store) = filled(Behaviour::default(), 6).await;
            let raws = server.raws();
            let refs: Vec<_> = [&raws[0], &raws[4]]
                .into_iter()
                .flat_map(|raw| store.refs_of(raw))
                .collect();
            let left = [&raws[1..4], &raws[5..]].concat();
            server.change(|b| b.cut = Some((side, at)));
            let mail = provider(port);
            let op = RemoteOp::Discard { refs: refs.clone() };
            let outcome = mail.apply(op, false).await;
            let quit = server.count("QUIT") > 0;
            server.change(|b| b.cut = None);
            match &outcome {
                Ok(_) => assert!(quit && server.raws() == left),
                Err(e) => {
                    assert_eq!(e.kind, ErrorKind::Network, "{side:?} {at}: {e:?}");
                    assert!(server.raws() == if quit { left.clone() } else { raws });
                    *(if quit { &mut unknown } else { &mut nothing }) += 1;
                }
            }
            // Repeating it always helps.
            let op = RemoteOp::Discard { refs };
            let again = mail.apply(op, true).await.unwrap();
            assert!(again.failed.is_empty() && again.missing.is_empty());
            assert!(server.raws() == left, "{side:?} {at}");
            if outcome.is_ok() {
                done += 1;
                break;
            }
            at += step;
        }
    }
    println!("nothing deleted {nothing}, deleted without an answer {unknown}, done {done}");
    assert!(nothing > 50 && unknown > 0 && done == 2);
}

#[tokio::test]
async fn refusals() {
    let (server, port, store) = filled(Behaviour::default(), 4).await;
    let raws = server.raws();
    let refs: Vec<_> = raws.iter().flat_map(|raw| store.refs_of(raw)).collect();
    // Some are refused. The others are gone.
    let no = Odd::Say("-ERR [SYS/PERM] not that one\r\n".into());
    server.change(|b| b.odd = vec![("DELE 2", no)]);
    let mail = provider(port);
    let op = RemoteOp::Delete { refs: refs.clone() };
    let outcome = mail.apply(op, false).await.unwrap();
    assert_eq!(outcome.failed.len(), 1);
    assert_eq!(outcome.failed[0].0, store.refs_of(&raws[1])[0]);
    assert_eq!(outcome.failed[0].1.kind, ErrorKind::Permission);
    // The server could not write the mailbox.
    let no = Odd::Say("-ERR [SYS/TEMP] some deleted messages not removed\r\n".into());
    server.change(|b| b.odd = vec![("QUIT", no)]);
    let op = RemoteOp::Delete { refs: refs.clone() };
    let error = mail.apply(op, false).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Network);
    // What is not an address, or none of ours, is not on the server.
    server.change(|b| b.odd = Vec::new());
    let strange = [
        RemoteRef::Id("nonsense".into()),
        RemoteRef::Uid {
            mailbox: "INBOX".into(),
            uidvalidity: 1,
            uid: 1,
        },
    ];
    let op = RemoteOp::Delete {
        refs: strange.to_vec(),
    };
    let before = server.raws();
    assert_eq!(mail.apply(op, false).await.unwrap().missing, strange);
    assert!(server.raws() == before);
}

#[tokio::test]
async fn everything_else_is_for_the_store() {
    let (server, port, store) = filled(Behaviour::default(), 1).await;
    let refs: Vec<_> = server
        .raws()
        .iter()
        .flat_map(|raw| store.refs_of(raw))
        .collect();
    let mail = provider(port);
    let op = RemoteOp::Move {
        refs,
        from: "INBOX".into(),
        to: "Trash".into(),
    };
    let error = mail.apply(op, false).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Unsupported);
    // Nothing to do is not worth a connection.
    let nothing = RemoteOp::Discard { refs: Vec::new() };
    mail.apply(nothing, false).await.unwrap();
    assert_eq!(server.commands(), Vec::<String>::new());
}
