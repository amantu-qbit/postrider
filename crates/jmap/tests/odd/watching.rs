//! Announcements from servers where one of the two ways, or both, do not work.

use crate::support::scope_of;
use crate::support::script::{
    EVENTS, Say, Script, Seen, advance, frame, session_at, switch_to_websocket,
};
use crate::support::watching::{Watching, changed};
use pr_jmap::JmapProvider;
use pr_types::{Error, ErrorKind, MailProvider, RemoteSignal, SyncScope};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;

/// What the server does with somebody who wants to listen.
type Way = fn(&Seen) -> Say;

struct Server {
    script: Script,
    p: Arc<JmapProvider>,
    scope: SyncScope,
    /// The credential is not accepted any more, by nobody.
    locked_out: Arc<AtomicBool>,
}

fn empty(status: u16) -> Say {
    Say::Http(status, "", Vec::new())
}

fn answer(request: &Seen) -> Say {
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    let answers = body["methodCalls"].as_array().unwrap().iter().map(|call| {
        let inbox = json!({ "id": "P1", "name": "Inbox", "role": "inbox", "parentId": null });
        let answer = match call[0].as_str().unwrap() {
            "Mailbox/get" => json!({ "state": "m1", "list": [inbox] }),
            "Mailbox/changes" => {
                json!({ "newState": "m1", "created": [], "updated": [], "destroyed": [] })
            }
            _ => json!({ "state": "e1", "list": [] }),
        };
        json!([call[0], answer, call[2]])
    });
    Say::Json(json!({ "methodResponses": answers.collect::<Vec<_>>(), "sessionState": "s0" }))
}

impl Server {
    /// `None`: it does not say that it has this way.
    async fn new(socket: Option<Way>, events: Option<Way>) -> Self {
        let locked_out = Arc::new(AtomicBool::new(false));
        let locked = locked_out.clone();
        let script = Script::new(move |request, port| {
            if locked.load(Ordering::SeqCst) {
                return empty(401);
            }
            match (request.path.split('?').next().unwrap(), socket, events) {
                ("/session", ..) => {
                    let mut session = session_at(port);
                    if socket.is_some() {
                        let url = format!("ws://127.0.0.1:{port}/ws");
                        session["capabilities"]["urn:ietf:params:jmap:websocket"] =
                            json!({ "url": url, "supportsPush": true });
                    }
                    if events.is_none() {
                        session.as_object_mut().unwrap().remove("eventSourceUrl");
                    }
                    Say::Json(session)
                }
                ("/api", ..) => answer(request),
                ("/ws", Some(way), _) | ("/events", _, Some(way)) => way(request),
                (other, ..) => panic!("nobody has named {other}"),
            }
        })
        .await;
        let p = Arc::new(script.provider());
        let scope = scope_of(&p, &p.list_mailboxes().await.unwrap());
        Self {
            script,
            p,
            scope,
            locked_out,
        }
    }

    /// How often somebody wanted to listen there.
    fn asked(&self, path: &str) -> usize {
        self.script
            .seen()
            .iter()
            .filter(|s| s.path.starts_with(path))
            .count()
    }

    async fn watch(&self) -> Watching {
        Watching::start(&self.p, &self.scope).await
    }

    async fn fails(&self) -> Error {
        let (signals, _receiver) = mpsc::channel(16);
        self.p
            .watch(std::slice::from_ref(&self.scope), signals)
            .await
            .unwrap_err()
    }
}

/// Lets time pass. Whatever goes over the network is given a moment to arrive before that.
async fn wait(time: Duration) {
    tokio::time::sleep(Duration::from_millis(60)).await;
    advance(time).await;
}

fn change(account: &str, states: Value) -> String {
    json!({ "@type": "StateChange", "changed": { (account): states } }).to_string()
}

fn event(name: &str, data: &str) -> Vec<u8> {
    format!("event: {name}\ndata: {data}\n\n").into_bytes()
}

/// Says a moment after the beginning that there is new mail.
fn stream(_: &Seen) -> Say {
    Say::Slowly(vec![
        (0, EVENTS.into()),
        (30, event("state", &change("A1", json!({ "Email": "e2" })))),
    ])
}

fn mute(_: &Seen) -> Say {
    Say::Slowly(vec![(0, EVENTS.into())])
}

#[tokio::test]
async fn a_websocket_that_does_not_work() {
    let ways: [Way; 8] = [
        |_| empty(404),
        |_| empty(401),
        |_| empty(426),
        |_| empty(500),
        |_| Say::Http(200, "Content-Type: text/html\r\n", b"<html>".to_vec()),
        |_| Say::Raw(Vec::new()),
        // Not an answer to our key.
        |_| {
            Say::Raw(
                b"HTTP/1.1 101 Fine\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: AAAA\r\n\r\n"
                    .to_vec(),
            )
        },
        // Open, but it does not know how to announce anything.
        |request| {
            let error = frame(r#"{"@type":"RequestError","requestId":null,"type":"about:blank"}"#);
            Say::Slowly(vec![(0, switch_to_websocket(request)), (20, error)])
        },
    ];
    for (n, way) in ways.into_iter().enumerate() {
        let server = Server::new(Some(way), Some(stream)).await;
        for _ in 0..2 {
            let mut watching = server.watch().await;
            assert_eq!(watching.next().await, changed(&server.scope), "case {n}");
            watching.task.abort();
        }
        assert_eq!(
            (server.asked("/ws"), server.asked("/events")),
            (1, 2),
            "case {n}: the detour is taken once"
        );
    }
}

#[tokio::test]
async fn a_websocket_that_says_nothing() {
    let open: Way = |request| Say::Slowly(vec![(0, switch_to_websocket(request))]);
    let server = Server::new(Some(open), Some(stream)).await;
    let mut watching = Watching::begin(&server.p, &server.scope);
    while server.asked("/ws") == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    wait(Duration::from_secs(28)).await;
    assert!(
        watching.signals.try_recv().is_err(),
        "it claims to be listening although nobody has confirmed that"
    );
    wait(Duration::from_secs(3)).await;
    assert_eq!(watching.next().await, RemoteSignal::Listening);
    assert_eq!(watching.next().await, changed(&server.scope));
}

#[tokio::test]
async fn no_way_at_all() {
    let not_found: Way = |_| empty(404);
    let page: Way = |_| Say::Http(200, "Content-Type: text/html\r\n", b"<html>".to_vec());
    let unauthorized: Way = |_| empty(401);
    for (socket, events) in [
        (None, None),
        (Some(not_found), None),
        (None, Some(not_found)),
        (None, Some(page)),
        (Some(not_found), Some(not_found)),
        (Some(unauthorized), Some(unauthorized)),
    ] {
        let server = Server::new(socket, events).await;
        assert_eq!(server.fails().await.kind, ErrorKind::Unsupported);
    }
    // This may be better the next time.
    let broken: Way = |_| Say::Raw(Vec::new());
    let server = Server::new(Some(broken), Some(broken)).await;
    assert!(server.fails().await.is_transient());
    // Here it is not the address that does not like the sign-in.
    let server = Server::new(Some(unauthorized), Some(unauthorized)).await;
    server.locked_out.store(true, Ordering::SeqCst);
    assert_eq!(server.fails().await.kind, ErrorKind::Auth);
}

/// Something in between holds back the stream until it is complete, which is never.
#[tokio::test]
async fn an_event_stream_that_never_arrives() {
    let server = Server::new(None, Some(mute)).await;
    for _ in 0..2 {
        let watching = server.watch().await;
        wait(Duration::from_secs(80)).await;
        assert!(!watching.task.is_finished());
        wait(Duration::from_secs(20)).await;
        assert_eq!(watching.end().await.kind, ErrorKind::Timeout);
    }
    // From now on the engine asks by itself.
    assert_eq!(server.fails().await.kind, ErrorKind::Unsupported);
    assert_eq!(server.asked("/events"), 2);
}

#[tokio::test]
async fn a_server_that_speaks_more_rarely() {
    let slow: Way = |_| {
        Say::Slowly(vec![
            (0, EVENTS.into()),
            (20, event("ping", r#"{"interval":300}"#)),
        ])
    };
    let server = Server::new(None, Some(slow)).await;
    for _ in 0..3 {
        let watching = server.watch().await;
        wait(Duration::from_secs(300)).await;
        assert!(
            !watching.task.is_finished(),
            "it was told that this would take five minutes"
        );
        wait(Duration::from_secs(40)).await;
        // Here something did arrive, so the way is not given up.
        assert_eq!(watching.end().await.kind, ErrorKind::Timeout);
    }
}

#[tokio::test]
async fn what_is_worth_a_signal() {
    let way: Way = |_| {
        let mine = event(
            "state",
            &change(
                "A1",
                json!({ "Email": "e2", "Mailbox": "m1", "Thread": "t2" }),
            ),
        );
        let (first, second) = mine.split_at(20);
        Say::Slowly(vec![
            (0, EVENTS.into()),
            // Of others, and of things we do not ask for.
            (10, event("state", &change("A2", json!({ "Email": "e9" })))),
            (
                10,
                event("state", &change("A1", json!({ "ContactCard": "c9" }))),
            ),
            (10, event("news", "x")),
            // In two parts, and then once more.
            (150, first.to_vec()),
            (50, second.to_vec()),
            (50, mine.clone()),
            // It meant something.
            (150, event("state", "{\"changed\":[[")),
        ])
    };
    let server = Server::new(None, Some(way)).await;
    let mut watching = server.watch().await;
    assert_eq!(
        watching.rest().await,
        [changed(&server.scope), changed(&server.scope)]
    );
}

#[tokio::test]
async fn a_stream_that_ends() {
    let way: Way = |_| Say::Raw([EVENTS.as_bytes(), &event("ping", "{}")].concat());
    let server = Server::new(None, Some(way)).await;
    for _ in 0..4 {
        assert!(server.watch().await.end().await.is_transient());
    }
    assert_eq!(
        server.asked("/events"),
        4,
        "a way that works is not given up"
    );
}
