//! Whatever is in the mailbox arrives, once, on every kind of server.

use crate::{common::*, cut, provider, servers, sorted};
use pr_types::{ErrorKind, MailProvider, RemoteOp};
use std::sync::atomic::Ordering;

#[tokio::test]
async fn everything_arrives_once() {
    for behaviour in servers() {
        println!("{:?}, {:?}", behaviour.ids, behaviour.capabilities);
        let ids = behaviour.ids;
        let (server, port) = Popd::listen(behaviour).await;
        let mut dice = Dice(1);
        let mut n = 0;
        let mut next = || {
            n += 1;
            message(n, &mut dice)
        };
        (0..70).for_each(|_| server.deliver(next()));
        let store = Store::default();
        let mail = provider(port);
        assert_eq!(sync(&mail, &store).await.unwrap(), 50);
        assert_eq!(backfill(&mail, &store).await.unwrap(), 20);
        let mut expected = sorted(server.raws());
        assert!(store.raws() == expected);

        // One and several new ones.
        for count in [1, 0, 3, 120] {
            for _ in 0..count {
                let raw = next();
                expected.push(raw.clone());
                server.deliver(raw);
            }
            assert_eq!(sync(&mail, &store).await.unwrap(), count);
        }
        expected.sort();
        assert!(store.raws() == expected);

        // Another device has deleted some, also the last one. That does not concern us.
        for (gone, count) in [
            (vec![3, 30], 0),
            (vec![0], 2),
            (vec![100], 1),
            (vec![190], 0),
        ] {
            for n in &gone {
                server.mails.lock().unwrap().remove(*n);
            }
            for _ in 0..count {
                let raw = next();
                expected.push(raw.clone());
                server.deliver(raw);
            }
            assert_eq!(sync(&mail, &store).await.unwrap(), count, "after {gone:?}");
            assert_eq!(backfill(&mail, &store).await.unwrap(), 0);
        }
        // After a start everything is compared.
        let mail = provider(port);
        assert_eq!(sync(&mail, &store).await.unwrap(), 0);
        expected.sort();
        assert!(store.raws() == expected);
        assert_eq!(store.repeated.load(Ordering::SeqCst), 0);

        // The server is replaced by another one.
        if let Ids::Moved(_) = ids {
            for epoch in 1..5 {
                server.change(|b| b.ids = Ids::Moved(epoch));
                let raw = next();
                expected.push(raw.clone());
                server.deliver(raw);
                assert_eq!(sync(&mail, &store).await.unwrap(), 1, "epoch {epoch}");
                assert_eq!(sync(&provider(port), &store).await.unwrap(), 0);
            }
            expected.sort();
            assert!(store.raws() == expected);
        }
    }
}

/// What can happen to an account in a year, in random order, with connections that break anywhere.
/// Whatever the server had in a session that was completed is here afterwards, exactly once.
/// `POSTRIDER_ROUNDS` and `POSTRIDER_SEED` are there for looking further.
#[tokio::test]
async fn a_random_life() {
    let number = |name: &str| std::env::var(name).ok().and_then(|n| n.parse().ok());
    let mut dice = Dice(number("POSTRIDER_SEED").unwrap_or(7));
    let (mut broken, mut worked) = (0, 0);
    for round in 0..number("POSTRIDER_ROUNDS").unwrap_or(120) {
        let behaviours = servers();
        let behaviour = behaviours[dice.below(behaviours.len())].clone();
        let ids = behaviour.ids;
        let mut story = vec![format!(
            "round {round}: {ids:?} {:?}",
            behaviour.capabilities
        )];
        let (server, port) = Popd::listen(behaviour).await;
        let store = Store::default();
        let mut mail = provider(port);
        let mut epoch = 0;
        let mut delivered: Vec<Vec<u8>> = Vec::new();
        for _ in 0..25 {
            match dice.below(10) {
                9 => {
                    let mut bad = Vec::new();
                    if dice.below(2) == 0 && !delivered.is_empty() {
                        bad.extend((0..=dice.below(3)).map(|_| dice.below(delivered.len())));
                    }
                    story.push(format!("cannot be read: {bad:?}"));
                    let mut way = || match dice.below(3) {
                        0 => Odd::Vanish,
                        1 => Odd::Say("-ERR it is damaged\r\n".into()),
                        _ => Odd::Last("+OK\r\nSubject: half of".into()),
                    };
                    let bad = bad.into_iter().map(|n| (n, way())).collect();
                    server.change(|b| b.bad = bad);
                    // Whoever has tried in vain does not do it again for an hour.
                    mail = provider(port);
                }
                0..3 => {
                    let count = dice.below(6) + 1;
                    story.push(format!("{count} arrive"));
                    for _ in 0..count {
                        let raw = message(delivered.len(), &mut dice);
                        delivered.push(raw.clone());
                        server.deliver(raw);
                    }
                }
                3 => {
                    let mut mails = server.mails.lock().unwrap();
                    let start = dice.below(mails.len() + 1);
                    let end = (start + dice.below(4)).min(mails.len());
                    story.push(format!("{start}..{end} of {} are deleted", mails.len()));
                    mails.drain(start..end);
                }
                4 => {
                    story.push("restart".into());
                    mail = provider(port);
                }
                5 if matches!(ids, Ids::Moved(_)) => {
                    story.push("new ids".into());
                    epoch += 1;
                    server.change(|b| b.ids = Ids::Moved(epoch));
                }
                5 => {
                    // Discards some that are here. They stay here.
                    let before = server.raws();
                    let chosen: Vec<_> = before.iter().filter(|_| dice.below(3) == 0).collect();
                    let refs: Vec<_> = chosen.iter().flat_map(|raw| store.refs_of(raw)).collect();
                    let is_chosen =
                        |raw: &Vec<u8>| store.refs_of(raw).iter().any(|r| refs.contains(r));
                    let expected: Vec<_> =
                        before.iter().filter(|r| !is_chosen(r)).cloned().collect();
                    let cut = cut(&server, &mut dice);
                    // What happens to messages that cannot be read is another story, and whoever
                    // has met one does not look at it again for an hour.
                    if !std::mem::take(&mut server.now.lock().unwrap().bad).is_empty() {
                        mail = provider(port);
                    }
                    let op = RemoteOp::Discard { refs: refs.clone() };
                    let outcome = mail.apply(op, false).await;
                    server.change(|b| b.cut = None);
                    let after = server.raws();
                    let kind = outcome.as_ref().map_err(|e| e.kind).map(drop);
                    story.push(format!("discard {}, {cut:?}: {kind:?}", refs.len()));
                    match outcome {
                        Ok(outcome) => {
                            worked += 1;
                            assert!(outcome.failed.is_empty() && outcome.missing.is_empty());
                            assert!(after == expected, "not deleted: {story:#?}");
                        }
                        Err(e) => {
                            broken += 1;
                            assert_eq!(e.kind, ErrorKind::Network, "{story:#?} {e:?}");
                            assert!(after == before || after == expected, "{story:#?}");
                        }
                    }
                }
                _ => {
                    let bad = server.now.lock().unwrap().bad.clone();
                    let mut there = server.raws();
                    there.retain(|raw| bad.keys().all(|n| delivered[*n] != *raw));
                    let cut = cut(&server, &mut dice);
                    let outcome = async {
                        sync(&mail, &store).await?;
                        backfill(&mail, &store).await
                    };
                    let outcome = outcome.await;
                    server.change(|b| b.cut = None);
                    let kind = outcome.as_ref().map_err(|e| e.kind);
                    let state = store
                        .state
                        .lock()
                        .unwrap()
                        .clone()
                        .map_or(Vec::new(), |s| s.0);
                    let state = String::from_utf8_lossy(&state);
                    story.push(format!("sync {}, {cut:?}: {kind:?} {state}", there.len()));
                    // Nothing incomplete, and nothing twice.
                    let here = store.raws();
                    assert!(here.is_sorted_by(|a, b| a < b), "twice: {story:#?}");
                    assert!(here.iter().all(|raw| delivered.contains(raw)), "{story:#?}");
                    match outcome {
                        Ok(_) => {
                            worked += 1;
                            let is_here = |raw| here.contains(raw);
                            assert!(there.iter().all(is_here), "missing: {story:#?}");
                        }
                        Err(e) => {
                            broken += 1;
                            assert_eq!(e.kind, ErrorKind::Network, "{story:#?} {e:?}");
                        }
                    }
                }
            }
        }
        let there = server.raws();
        server.change(|b| b.bad.clear());
        let mail = provider(port);
        sync(&mail, &store).await.unwrap();
        backfill(&mail, &store).await.unwrap();
        let here = store.raws();
        assert!(here.is_sorted_by(|a, b| a < b), "twice: {story:#?}");
        assert!(
            there.iter().all(|raw| here.contains(raw)),
            "missing: {story:#?}"
        );
    }
    println!("{worked} worked, {broken} were interrupted");
    assert!(worked > 300 && broken > 300);
}
