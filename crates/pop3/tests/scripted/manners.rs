//! Not standing in the way: of the user's other devices, of the server, and of ourselves.

use crate::{common::*, provider, sorted};
use pr_net::{NetContext, NetOptions};
use pr_pop3::Pop3Provider;
use pr_types::{ErrorKind, MailProvider, Priority, RemoteOp, RemoteRef};
use std::{
    sync::atomic::Ordering,
    task::Poll,
    time::{Duration, Instant},
};

async fn eventually(what: &str, limit: Duration, check: impl Fn() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < limit, "{what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn the_mailbox_is_given_back() {
    let (server, port) = Popd::listen(Behaviour::default()).await;
    let mut dice = Dice(1);
    (0..80).for_each(|n| server.deliver(message(n, &mut dice)));
    let is_free = || !server.is_locked.load(Ordering::SeqCst);
    let goodbyes = || server.goodbyes.load(Ordering::SeqCst);
    let mail = provider(port);
    let store = Store::default();
    let soon = Duration::from_millis(1500);

    // One session is enough for the beginning, and it ends with the last piece of work.
    mail.verify().await.unwrap();
    sync(&mail, &store).await.unwrap();
    backfill(&mail, &store).await.unwrap();
    eventually("the session ends", soon, is_free).await;
    assert_eq!(
        (server.connections.load(Ordering::SeqCst), goodbyes()),
        (1, 1)
    );

    // Checking for new mail takes three questions and is over at once.
    server.commands();
    sync(&mail, &store).await.unwrap();
    eventually("the session ends", soon, is_free).await;
    let commands = server.commands().join(" ");
    assert_eq!(commands, "CAPA AUTH STAT UIDL UIDL QUIT");

    // After reading a message somebody may want another one, but not forever.
    let r = RemoteRef::Id(store.ids().remove(0));
    let mut out = Vec::new();
    for _ in 0..3 {
        mail.fetch_raw(&r, Priority::Interactive, &mut out)
            .await
            .unwrap();
    }
    assert!(!is_free() && goodbyes() == 2);
    eventually("the session ends", Duration::from_secs(5), is_free).await;
    assert_eq!(
        (server.connections.load(Ordering::SeqCst), goodbyes()),
        (3, 3)
    );

    // Unless there is no time for that.
    mail.verify().await.unwrap();
    mail.trim().await;
    assert!(is_free() && goodbyes() == 4);
    mail.verify().await.unwrap();
    drop(mail);
    eventually("the connection ends", soon, is_free).await;
}

/// A session that was kept has been ended by the server. Nobody has to know.
#[tokio::test]
async fn the_server_hangs_up_first() {
    let (server, port) = Popd::listen(Behaviour {
        patience: Some(Duration::from_millis(300)),
        ..Behaviour::default()
    })
    .await;
    let mut dice = Dice(1);
    (0..5).for_each(|n| server.deliver(message(n, &mut dice)));
    let mail = provider(port);
    let store = Store::default();
    let pause = || tokio::time::sleep(Duration::from_millis(400));
    mail.verify().await.unwrap();
    pause().await;
    sync(&mail, &store).await.unwrap();
    let r = RemoteRef::Id(store.ids().remove(0));
    for n in 3..6 {
        let mut out = Vec::new();
        mail.fetch_raw(&r, Priority::Interactive, &mut out)
            .await
            .unwrap();
        pause().await;
        assert_eq!(server.connections.load(Ordering::SeqCst), n);
    }
    let refs = vec![r];
    mail.apply(RemoteOp::Discard { refs }, false).await.unwrap();
    assert_eq!(server.raws().len(), 4);
}

/// The usual case: one new message, in one session with as few questions as possible.
#[tokio::test]
async fn one_new_message() {
    let (server, port) = Popd::listen(Behaviour::default()).await;
    let mut dice = Dice(1);
    (0..80).for_each(|n| server.deliver(message(n, &mut dice)));
    let mail = provider(port);
    let store = Store::default();
    sync(&mail, &store).await.unwrap();
    backfill(&mail, &store).await.unwrap();
    mail.close().await;
    server.deliver(message(100, &mut dice));
    server.commands();
    store.batches.lock().unwrap().clear();
    assert_eq!(sync(&mail, &store).await.unwrap(), 1);
    assert_eq!(*store.batches.lock().unwrap(), [1]);
    mail.close().await;
    let commands = server.commands().join(" ");
    assert_eq!(commands, "CAPA AUTH STAT UIDL UIDL RETR QUIT");
    // We have discarded some, which is no reason to have everything listed.
    let ids: Vec<_> = store.ids().into_iter().map(RemoteRef::Id).collect();
    let last = store.refs_of(&server.raws()[80]);
    let refs = ids.into_iter().filter(|r| *r != last[0]).take(30).collect();
    mail.apply(RemoteOp::Discard { refs }, false).await.unwrap();
    server.commands();
    assert_eq!(sync(&mail, &store).await.unwrap(), 0);
    mail.close().await;
    let commands = server.commands().join(" ");
    assert_eq!(commands, "CAPA AUTH STAT UIDL UIDL UIDL QUIT");
}

/// The user opens a message while a thousand others are being fetched.
#[tokio::test]
async fn nobody_waits_for_the_background() {
    let (server, port) = Popd::listen(Behaviour {
        pause: Duration::from_millis(3),
        ..Behaviour::default()
    })
    .await;
    let mut dice = Dice(1);
    (0..1000).for_each(|n| server.deliver(message(n, &mut dice)));
    let mail = provider(port);
    let store = Store::default();
    sync(&mail, &store).await.unwrap();
    let r = RemoteRef::Id(store.ids().remove(0));
    let reading = async {
        let mut waits = Vec::new();
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_millis(400)).await;
            let (start, before) = (Instant::now(), server.count("RETR"));
            let mut out = Vec::new();
            mail.fetch_raw(&r, Priority::Interactive, &mut out)
                .await
                .unwrap();
            waits.push((server.count("RETR") - before, start.elapsed()));
        }
        waits
    };
    let (waits, added) = tokio::join!(reading, backfill(&mail, &store));
    println!("so many messages were in the way, and for so long: {waits:?}");
    // Not more than what has been asked for already.
    assert!(
        waits.iter().all(|(messages, _)| *messages <= 101),
        "{waits:?}"
    );
    assert_eq!(added.unwrap(), 950);
    assert!(store.raws() == sorted(server.raws()));
    // All of that in the same session.
    assert_eq!(server.connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn servers_that_are_busy() {
    for (said, kind, wait) in [
        ("[IN-USE] locked by another session", ErrorKind::Network, 30),
        (
            "[LOGIN-DELAY] minimum time between mail checks",
            ErrorKind::RateLimited,
            900,
        ),
        ("[SYS/TEMP] try again", ErrorKind::Network, 0),
        ("[AUTH] wrong password", ErrorKind::Auth, 0),
        ("[SYS/PERM] not for you", ErrorKind::Permission, 0),
    ] {
        let mut behaviour = Behaviour {
            capabilities: Some(vec!["TOP", "UIDL", "SASL PLAIN", "LOGIN-DELAY 900"]),
            ..Behaviour::default()
        };
        behaviour
            .odd
            .push(("AUTH", Odd::Say(format!("-ERR {said}\r\n"))));
        let (server, port) = Popd::listen(behaviour).await;
        let mail = provider(port);
        let error = mail.verify().await.unwrap_err();
        assert_eq!((error.kind, error.detail.as_deref()), (kind, Some(said)));
        let wait = (wait > 0).then(|| Duration::from_secs(wait));
        assert_eq!(error.retry_after, wait, "{said}");
        // It works later on, and then we know how often we may come.
        server.change(|b| b.odd.clear());
        mail.verify().await.unwrap();
        let scopes = mail.scopes(&mail.list_mailboxes().await.unwrap());
        assert_eq!(scopes[0].poll, Some(Duration::from_secs(900)));
        // Another session would not be let in, so this one has to do.
        let store = Store::default();
        sync(&mail, &store).await.unwrap();
        mail.verify().await.unwrap();
        sync(&mail, &store).await.unwrap();
    }
}

/// `EXPIRE 0`: whatever has been read is gone after QUIT.
#[tokio::test]
async fn servers_that_delete_by_themselves() {
    for top in [true, false] {
        let mut capabilities = vec!["UIDL", "SASL PLAIN", "PIPELINING", "EXPIRE 0"];
        capabilities.extend(top.then_some("TOP"));
        let (server, port) = Popd::listen(Behaviour {
            capabilities: Some(capabilities),
            expires: true,
            top,
            ..Behaviour::default()
        })
        .await;
        let mut dice = Dice(1);
        (0..60).for_each(|n| server.deliver(message(n, &mut dice)));
        let mut large = message(60, &mut dice);
        large.extend(b"0123456789\r\n".repeat(400_000));
        server.deliver(large.clone());
        let raws = server.raws();
        let mail = provider(port);

        // If it cannot be stored, it has to stay where it is.
        let store = Store::default();
        store.is_full.store(true, Ordering::SeqCst);
        let error = sync(&mail, &store).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Storage);
        mail.close().await;
        assert!(server.raws() == raws);

        store.is_full.store(false, Ordering::SeqCst);
        sync(&mail, &store).await.unwrap();
        backfill(&mail, &store).await.unwrap();
        assert_eq!(store.len(), 61);
        // The large one has not been stored, only read.
        let r = {
            let rows = store.rows.lock().unwrap();
            let large = rows.values().find(|m| m.content.is_none()).unwrap();
            large.r#ref.clone()
        };
        let mut out = Vec::new();
        mail.fetch_raw(&r, Priority::Interactive, &mut out)
            .await
            .unwrap();
        assert!(out == large);
        mail.close().await;
        assert!(server.raws().contains(&large));
        // Now it has.
        let refs = vec![r];
        let outcome = mail.apply(RemoteOp::Discard { refs }, false).await;
        let left = server.raws().len();
        match top {
            true => assert!(outcome.unwrap().failed.is_empty() && left == 0),
            // To find it, others would have to be read, and would be gone, too.
            false => assert_eq!(outcome.unwrap_err().kind, ErrorKind::Unsupported),
        }
        assert!(
            raws.iter()
                .all(|raw| store.raws().iter().any(|r| raw.starts_with(r)))
        );
    }
}

/// Polls a future that many times and drops it.
async fn give_up_after<T>(polls: usize, future: impl Future<Output = T>) -> Option<T> {
    let mut future = Box::pin(future);
    let mut left = polls;
    std::future::poll_fn(move |cx| {
        if left == 0 {
            return Poll::Ready(None);
        }
        left -= 1;
        future.as_mut().poll(cx).map(Some)
    })
    .await
}

/// A view is closed, the program ends, the engine loses patience: every future is dropped at some
/// point. The provider goes on as if nothing had been.
#[tokio::test]
async fn dropped_at_any_point() {
    let (server, port) = Popd::listen(Behaviour {
        // So that there are many points.
        split: true,
        ..Behaviour::default()
    })
    .await;
    let mut dice = Dice(1);
    (0..8).for_each(|n| server.deliver(message(n, &mut dice)));
    let mail = provider(port);
    let mut finished = [0; 4];
    let every = std::env::var("POSTRIDER_EVERY_BYTE").is_ok();
    let step = if every { 1 } else { 43 };
    for polls in (1..3500).step_by(step) {
        let store = Store::default();
        let part = give_up_after(polls, sync(&mail, &store)).await;
        finished[0] += usize::from(part.is_some());
        let part = give_up_after(polls, backfill(&mail, &store)).await;
        finished[1] += usize::from(part.is_some());
        sync(&mail, &store).await.unwrap();
        backfill(&mail, &store).await.unwrap();
        assert!(store.raws() == sorted(server.raws()), "after {polls} polls");

        let raw = server.raws().remove(3);
        let r = store.refs_of(&raw).remove(0);
        let mut out = Vec::new();
        let reading = mail.fetch_raw(&r, Priority::Interactive, &mut out);
        let part = give_up_after(polls, reading).await;
        finished[2] += usize::from(part.is_some());
        let mut out = Vec::new();
        mail.fetch_raw(&r, Priority::Interactive, &mut out)
            .await
            .unwrap();
        assert!(out == raw);

        // Deleting is all or nothing, too.
        let refs = vec![r];
        let op = RemoteOp::Discard { refs: refs.clone() };
        let part = give_up_after(polls, mail.apply(op, false)).await;
        finished[3] += usize::from(part.is_some());
        mail.apply(RemoteOp::Discard { refs }, true).await.unwrap();
        assert!(server.raws().len() == 7 && !server.raws().contains(&raw));
        server.deliver(raw);
    }
    println!("finished {finished:?} of {}", 3500 / step);
    let some = 1..3500 / step;
    assert!(finished.iter().all(|n| some.contains(n)), "{finished:?}");
}

#[tokio::test]
async fn cancelled() {
    let (server, port) = Popd::listen(Behaviour::default()).await;
    let mut dice = Dice(1);
    (0..300).for_each(|n| server.deliver(message(n, &mut dice)));
    let mail = provider(port);
    let store = Store::default();
    store.is_cancelled.store(true, Ordering::SeqCst);
    let error = sync(&mail, &store).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Cancelled);
    store.is_cancelled.store(false, Ordering::SeqCst);
    sync(&mail, &store).await.unwrap();
    backfill(&mail, &store).await.unwrap();
    assert!(store.raws() == sorted(server.raws()));
    let (done, total) = *store.progress.lock().unwrap();
    assert_eq!((done, total), (300, Some(300)));
}

/// An expired token is replaced once, and not again.
#[tokio::test]
async fn tokens() {
    for (tokens, is_fine, connections) in [
        (&["good"][..], true, 1),
        (&["old", "good"], true, 2),
        (&["old", "older", "good"], false, 2),
        (&["old"], false, 1),
    ] {
        let (server, port) = Popd::listen(Behaviour::default()).await;
        let net = NetContext::new(NetOptions::default()).unwrap();
        let mail = Pop3Provider::new(net, plain(port), Tokens::new(tokens));
        match mail.verify().await {
            Ok(caps) => assert!(is_fine && caps.drop_box && !caps.keywords),
            Err(e) => assert!(!is_fine && e.kind == ErrorKind::Auth, "{e:?}"),
        }
        assert_eq!(server.connections.load(Ordering::SeqCst), connections);
    }
}
