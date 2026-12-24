//! Notifications over connections that do not live up to what one would like them to do.

mod support;

use pr_ews::mock::{EwsServer, Fault, Mailbox, Trouble};
use pr_types::*;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::client::Client;
use support::*;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

async fn start() -> (EwsServer, Mailbox, Arc<Client>) {
    let server = EwsServer::start().await;
    let anna = server.user("anna@example.org");
    let client = Client::new(&mock::user(&server, "anna")).await;
    (server, anna, Arc::new(client))
}

/// What the engine does with signals, and nothing else: it never looks on its own account.
fn follow(client: &Arc<Client>) -> JoinHandle<()> {
    let client = client.clone();
    tokio::spawn(async move {
        loop {
            let (sender, mut signals) = mpsc::channel(16);
            let work = async {
                while let Some(signal) = signals.recv().await {
                    let scopes = match signal {
                        RemoteSignal::Listening => {
                            let known = client.store.lock().states.clone();
                            let ask: Vec<_> = client
                                .scopes
                                .iter()
                                .map(|s| (s.clone(), known.get(&s.id).cloned()))
                                .collect();
                            client.provider.changed(&ask).await.unwrap()
                        }
                        RemoteSignal::Changed { scopes } => scopes,
                        RemoteSignal::MailboxesChanged => Vec::new(),
                    };
                    for id in scopes {
                        client
                            .store
                            .sync(&client.provider, client.scope(&id))
                            .await
                            .unwrap();
                    }
                }
            };
            let (end, ()) = tokio::join!(client.provider.watch(&client.scopes, sender), work);
            let error = end.unwrap_err();
            assert!(error.is_transient(), "{error:?}");
        }
    })
}

async fn wait(what: &str, is: impl Fn() -> bool) {
    let begun = Instant::now();
    while !is() {
        assert!(begun.elapsed() < LONG, "it never came true that {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn wait_for(server: &EwsServer, operation: &str) {
    wait(operation, || {
        server.requests().iter().any(|asked| asked == operation)
    })
    .await;
}

#[tokio::test]
async fn nothing_is_missed_however_often_it_breaks() {
    let (server, anna, client) = start().await;
    server.quirks(|q| {
        q.stream_length = Some(Duration::from_millis(40));
        q.heartbeat = Duration::from_millis(7);
    });
    let engine = follow(&client);
    let mut expected = BTreeSet::new();
    let mut last = String::new();
    for n in 0..150u64 {
        let subject = format!("mess {n:03}");
        last = anna.deliver(simple(&subject));
        expected.insert(subject);
        match n % 13 {
            3 => server.cut_streams(),
            5 => {
                // Written to a connection that leads nowhere.
                server.swallow_events(true);
                anna.deliver(simple(&format!("lost {n:03}")));
                expected.insert(format!("lost {n:03}"));
                tokio::time::sleep(Duration::from_millis(3)).await;
                server.swallow_events(false);
                server.cut_streams();
            }
            7 => anna.lose_subscriptions(),
            9 => server.fail(Fault::new("GetStreamingEvents", Trouble::BreakWithin(700))),
            11 => server.fail(Fault::new("Subscribe", Trouble::BreakAfter)),
            _ => {}
        }
        tokio::time::sleep(Duration::from_micros(n * 1931 % 9000)).await;
    }
    anna.set_flagged(&last, true);
    let inbox = anna.folder("inbox");
    wait("everything is there", || {
        client
            .store
            .subjects(&inbox)
            .into_iter()
            .collect::<BTreeSet<_>>()
            == expected
            && client.row("mess 149").flags.contains(Flags::FLAGGED)
    })
    .await;
    assert!(!engine.is_finished());
    engine.abort();
    mock::check_only(&server);
}

#[tokio::test]
async fn servers_without_notifications_are_polled() {
    let (server, _, client) = start().await;
    let watch = || async {
        let (sender, _signals) = mpsc::channel(16);
        client
            .provider
            .watch(&client.scopes, sender)
            .await
            .unwrap_err()
    };
    for code in [
        "ErrorInvalidSubscriptionRequest",
        "ErrorAccessDenied",
        "ErrorInvalidOperation",
    ] {
        let items = Trouble::RefuseItems {
            code: code.into(),
            from: 0,
        };
        for fault in [
            Fault::code("Subscribe", code),
            Fault::new("Subscribe", items),
        ] {
            server.fail(fault);
            assert_eq!(watch().await.kind, ErrorKind::Unsupported, "{code}");
        }
    }
    // Something that passes with time is no reason to give up.
    server.fail(Fault::throttled("Subscribe", 100));
    assert_eq!(watch().await.kind, ErrorKind::RateLimited);
    server.quirks(|q| q.max_streams = 0);
    assert_eq!(watch().await.kind, ErrorKind::RateLimited);
    server.violations();
}

/// Some proxies collect an answer until it is complete, which takes half an hour here.
#[tokio::test]
async fn streams_that_do_not_get_through() {
    let (server, _, client) = start().await;
    server.quirks(|q| q.streams_held_back = true);
    server.requests();
    let (sender, mut signals) = mpsc::channel(16);
    let watching = {
        let client = client.clone();
        tokio::spawn(async move { client.provider.watch(&client.scopes, sender).await })
    };
    wait_for(&server, "GetStreamingEvents").await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(61)).await;
    tokio::time::resume();
    assert_eq!(
        watching.await.unwrap().unwrap_err().kind,
        ErrorKind::Unsupported
    );
    assert_eq!(signals.recv().await, None, "it was never really listening");
}

/// The connection is dead, but neither side has been told.
#[tokio::test]
async fn silence_is_not_mistaken_for_peace() {
    let (server, anna, client) = start().await;
    server.requests();
    let engine = follow(&client);
    wait_for(&server, "GetStreamingEvents").await;
    // Shows that somebody listens. The event of a message may come after the message.
    anna.deliver(simple("heard"));
    wait("a message is heard of", || {
        client.store.row("heard").is_some()
    })
    .await;
    while !server.requests().is_empty() {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    server.swallow_events(true);
    anna.deliver(simple("unheard"));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(client.store.row("unheard").is_none());
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(121)).await;
    tokio::time::resume();
    server.swallow_events(false);
    wait("the message is found", || {
        client.store.row("unheard").is_some()
    })
    .await;
    engine.abort();
    mock::check_only(&server);
}

#[tokio::test]
async fn whoever_stops_listening_can_begin_again() {
    let (server, anna, client) = start().await;
    for _ in 0..5 {
        let (sender, mut signals) = mpsc::channel(16);
        {
            let watch = client.provider.watch(&client.scopes, sender);
            tokio::select! {
                end = watch => panic!("{end:?}"),
                signal = signals.recv() => assert_eq!(signal, Some(RemoteSignal::Listening)),
            }
        }
    }
    // Nobody is interested any more, which the next event shows.
    let (sender, signals) = mpsc::channel(16);
    drop(signals);
    client.provider.watch(&client.scopes, sender).await.unwrap();

    // A client that does not keep up holds nothing back but its own signals.
    let (sender, mut signals) = mpsc::channel(1);
    let watch = client.provider.watch(&client.scopes, sender);
    let slow = async {
        assert_eq!(signals.recv().await, Some(RemoteSignal::Listening));
        for n in 0..50 {
            anna.deliver(simple(&format!("m {n}")));
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        while !matches!(signals.recv().await, Some(RemoteSignal::Changed { .. })) {}
    };
    tokio::select! {
        end = watch => panic!("{end:?}"),
        heard = tokio::time::timeout(LONG, slow) => heard.unwrap(),
    }
    mock::check_only(&server);
}
