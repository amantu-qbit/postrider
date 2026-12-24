//! Announcements of the server.

use crate::support::front::{Front, Looks};
use crate::support::raw::Raw;
use crate::support::store::Store;
use crate::support::watching::{Watching, changed};
use crate::support::{look, mail, net, password, provider, provider_at, user};
use pr_jmap::JmapProvider;
use pr_testbed::Testbed;
use pr_testbed::lag::Lag;
use pr_types::{Flags, MailProvider, RemoteOp, RemoteRef, RemoteSignal};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::time::timeout;

/// The whole of it, however the server announces changes.
async fn announcements(tb: &Testbed, p: Arc<JmapProvider>, user: &pr_testbed::User) {
    let raw = Raw::new(tb, user).await;
    let store = Store::default();
    let scope = look(&p, &store).await;
    let mut watching = Watching::start(&p, &scope).await;
    assert_eq!(watching.rest().await, [], "nothing has happened");

    // New mail, which must not look like a change of the mailboxes.
    let mut slowest = Duration::ZERO;
    for n in 0..5 {
        let start = Instant::now();
        tb.deliver(user, &mail(&format!("New {n}"), ""));
        let delivered = start.elapsed();
        assert_eq!(watching.next().await, changed(&scope));
        slowest = slowest.max(start.elapsed().saturating_sub(delivered));
        assert!(watching.rest().await.iter().all(|s| *s == changed(&scope)));
    }
    println!("announced within {slowest:?} of the end of the delivery");
    let id = raw.everything().await.into_keys().next().unwrap();
    raw.update(&id, json!({ "keywords/$flagged": true })).await;
    assert_eq!(watching.next().await, changed(&scope));

    // Changes to mailboxes themselves.
    let work = raw.create_mailbox("Work", None).await;
    let signals = async |watching: &mut Watching| {
        let mut all = vec![watching.next().await];
        all.extend(watching.rest().await);
        all
    };
    assert!(
        signals(&mut watching)
            .await
            .contains(&RemoteSignal::MailboxesChanged)
    );
    p.list_mailboxes().await.unwrap();
    raw.call(
        "Mailbox/set",
        json!({ "update": { (work.as_str()): { "name": "Play" } } }),
    )
    .await;
    assert!(
        signals(&mut watching)
            .await
            .contains(&RemoteSignal::MailboxesChanged)
    );
    p.list_mailboxes().await.unwrap();
    let op = RemoteOp::Copy {
        refs: vec![RemoteRef::Id(id.clone())],
        to: work.clone(),
    };
    p.apply(op, false).await.unwrap();
    let all = signals(&mut watching).await;
    assert!(
        all.contains(&changed(&scope)) && !all.contains(&RemoteSignal::MailboxesChanged),
        "{all:?}"
    );

    // A thousand changes while nobody listens are a few signals, and none is lost.
    for n in 0..60 {
        let flag = if n % 2 == 0 { json!(null) } else { json!(true) };
        raw.update(&id, json!({ "keywords/$flagged": flag })).await;
    }
    assert!(watching.signals.len() <= 16);
    let all = signals(&mut watching).await;
    assert!(all.iter().all(|s| *s == changed(&scope)));
    let op = RemoteOp::SetFlags {
        refs: vec![RemoteRef::Id(id)],
        add: Flags::ANSWERED,
        remove: Flags::empty(),
    };
    p.apply(op, false).await.unwrap();
    assert_eq!(watching.next().await, changed(&scope));

    // Nobody wants to know any more.
    drop(watching.signals);
    timeout(Duration::from_secs(5), watching.task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn over_a_websocket() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jws");
    announcements(&tb, Arc::new(provider(&tb, &user)), &user).await;
}

/// A server with nothing else, so that it is certain which way was taken.
#[tokio::test(flavor = "multi_thread")]
async fn over_nothing_but_a_websocket() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jwsonly");
    let address = format!("ws://127.0.0.1:{}/jmap/ws", tb.jmap().http);
    let session = move |s: &mut serde_json::Value| {
        s["eventSourceUrl"] = "".into();
        s["capabilities"]["urn:ietf:params:jmap:websocket"] =
            json!({ "url": address, "supportsPush": true });
    };
    let front = Front::new(
        &tb,
        Looks {
            session: Box::new(session),
            ..Looks::default()
        },
    )
    .await;
    let p = JmapProvider::new(net(&tb), front.url(), user.name.clone(), password(&user));
    announcements(&tb, Arc::new(p), &user).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn over_an_event_stream() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jes");
    let front = Front::new(&tb, Looks::default()).await;
    let p = JmapProvider::new(net(&tb), front.url(), user.name.clone(), password(&user));
    announcements(&tb, Arc::new(p), &user).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_connection_is_reported() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jwslost");
    let lag = Lag::to((tb.host(), tb.jmap().https_any_port));
    let p = Arc::new(provider_at(&tb, &user, lag.port(), Duration::from_secs(5)));
    let store = Store::default();
    let scope = look(&p, &store).await;
    for _ in 0..2 {
        let mut watching = Watching::start(&p, &scope).await;
        tb.deliver(&user, &mail("x", ""));
        assert_eq!(watching.next().await, changed(&scope));
        lag.cut();
        let start = Instant::now();
        assert!(watching.end().await.is_transient());
        assert!(start.elapsed() < Duration::from_secs(1));
    }
    lag.set_online(false);
    let (tx, _signals) = mpsc::channel(1);
    assert!(
        p.watch(std::slice::from_ref(&scope), tx)
            .await
            .unwrap_err()
            .is_transient()
    );
}
