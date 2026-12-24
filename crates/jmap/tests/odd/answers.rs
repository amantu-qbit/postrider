//! Answers to requests that are errors, incomplete, or no JMAP at all.

use crate::support::script::{Say, Script, one_mailbox, patient_net, session_at};
use bytes::Bytes;
use pr_types::{
    ErrorKind, Flags, MailProvider, PartRole, Priority, RemoteOp, RemotePart, RemoteRef,
    TransferEncoding,
};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const JSON: &str = "Content-Type: application/json\r\n";
const PROBLEM: &str = "Content-Type: application/problem+json\r\n";

pub fn attachment() -> RemotePart {
    RemotePart {
        id: "b1".into(),
        mime: "image/png".into(),
        charset: None,
        encoding: TransferEncoding::Identity,
        name: None,
        size: 5,
        content_id: None,
        role: PartRole::Attachment,
        in_text: false,
        in_html: false,
    }
}

/// A server that gives this answer to every API request.
async fn always(say: impl Fn(usize) -> Say + Send + Sync + 'static) -> Script {
    let count = AtomicUsize::new(0);
    Script::new(move |request, port| match request.path.as_str() {
        "/session" => Say::Json(session_at(port)),
        _ => say(count.fetch_add(1, Ordering::SeqCst)),
    })
    .await
}

#[tokio::test]
async fn errors_of_the_whole_request() {
    use ErrorKind::{Network, Permission, Protocol, Quota, RateLimited, Unsupported};
    let limit = |name: &str| {
        json!({ "type": "urn:ietf:params:jmap:error:limit", "limit": name }).to_string()
    };
    let cases: Vec<(u16, &'static str, String, ErrorKind, Option<u64>)> = vec![
        (
            429,
            "Retry-After: 7\r\n",
            String::new(),
            RateLimited,
            Some(7),
        ),
        (
            503,
            "Retry-After: 120\r\n",
            "busy".into(),
            RateLimited,
            Some(120),
        ),
        (503, "", String::new(), Network, None),
        (500, "", "<html>".into(), Network, None),
        (
            403,
            PROBLEM,
            r#"{"type":"about:blank","detail":"no"}"#.into(),
            Permission,
            None,
        ),
        (400, PROBLEM, limit("maxSizeRequest"), Quota, None),
        (400, PROBLEM, limit("maxCallsInRequest"), Protocol, None),
        (
            400,
            PROBLEM,
            r#"{"type":"urn:ietf:params:jmap:error:unknownCapability"}"#.into(),
            Unsupported,
            None,
        ),
        (400, PROBLEM, "{".into(), Protocol, None),
        (404, "", String::new(), Protocol, None),
        (200, JSON, String::new(), Protocol, None),
        (
            200,
            "Content-Type: text/html\r\n",
            "<html>Welcome to the hotel</html>".into(),
            Protocol,
            None,
        ),
        (
            200,
            JSON,
            r#"{"methodResponses":[]}"#.into(),
            Protocol,
            None,
        ),
        (
            200,
            JSON,
            r#"{"methodResponses":[["error",{"type":"serverUnavailable"},"0"]]}"#.into(),
            Network,
            None,
        ),
        (
            200,
            JSON,
            r#"{"methodResponses":[["error",{"type":"accountNotFound"},"0"]]}"#.into(),
            Permission,
            None,
        ),
        (
            200,
            JSON,
            r#"{"methodResponses":[["error",null,"0"]]}"#.into(),
            Protocol,
            None,
        ),
        (
            200,
            JSON,
            r#"{"methodResponses":[["Mailbox/get",{"list":[]},"7"]]}"#.into(),
            Protocol,
            None,
        ),
        (
            200,
            JSON,
            format!("{}{}", "[".repeat(2_000_000), "]".repeat(2_000_000)),
            Protocol,
            None,
        ),
    ];
    for (status, head, body, kind, retry_after) in cases {
        let answer = body.clone().into_bytes();
        let s = always(move |_| Say::Http(status, head, answer.clone())).await;
        let error = s.provider().list_mailboxes().await.unwrap_err();
        let what = format!("{status} {}", &body[..body.len().min(60)]);
        assert_eq!(error.kind, kind, "{what}: {error:?}");
        assert_eq!(
            error.retry_after,
            retry_after.map(Duration::from_secs),
            "{what}"
        );
        assert!(
            !error.message.contains("hotel") && !error.message.contains("example"),
            "{error}"
        );
        assert!(
            s.seen().len() <= 3,
            "{what}: asked {} times",
            s.seen().len()
        );
    }
}

fn listed() -> Vec<u8> {
    one_mailbox().to_string().into_bytes()
}

/// The limit on simultaneous requests is one for all devices of the user, so it is reached without
/// anybody doing something wrong.
#[tokio::test]
async fn a_server_that_is_busy_for_a_moment() {
    let busy =
        json!({ "type": "urn:ietf:params:jmap:error:limit", "limit": "maxConcurrentRequests" })
            .to_string();
    let say = busy.clone();
    let s = always(move |n| match n {
        0..3 => Say::Http(400, PROBLEM, say.clone().into_bytes()),
        _ => Say::Http(200, JSON, listed()),
    })
    .await;
    s.provider().list_mailboxes().await.unwrap();
    // And if it goes on, that is an answer, too.
    let s = always(move |_| Say::Http(400, PROBLEM, busy.clone().into_bytes())).await;
    let start = Instant::now();
    let error = s.provider().list_mailboxes().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::RateLimited);
    assert!(error.retry_after.is_some() && start.elapsed() < Duration::from_secs(10));
}

/// Stalwart takes a thousand uploads or 50 MB within an hour, and answers like this after that.
#[tokio::test]
async fn an_upload_that_has_to_wait_for_the_next_hour() {
    let refused = |wait: &'static str| async move {
        let s = Script::new(move |request, port| match request.path.split('/').nth(1) {
            Some("session") => Say::Json(session_at(port)),
            Some("upload") => Say::Http(
                429,
                wait,
                br#"{"type":"about:blank","status":429,"title":"Quota exceeded"}"#.to_vec(),
            ),
            _ => Say::Http(500, "", Vec::new()),
        })
        .await;
        let op = RemoteOp::Append {
            mailbox: "P1".into(),
            message: &Bytes::from_static(b"hello"),
            flags: Flags::empty(),
            received_at: None,
            message_id: "x@y".into(),
            replace: None,
        };
        s.provider().apply(op, false).await.unwrap_err()
    };
    let e = refused("Retry-After: 1988\r\nContent-Type: application/problem+json\r\n").await;
    assert_eq!(e.kind, ErrorKind::RateLimited);
    assert_eq!(e.retry_after, Some(Duration::from_secs(1988)));
    assert_eq!(e.message, "The mail server takes no more mail for now");
    let e = refused("Retry-After: 2\r\nContent-Type: application/problem+json\r\n").await;
    assert_eq!(e.retry_after, Some(Duration::from_secs(2)));
    assert_eq!(e.message, "The server asks to slow down");
}

/// Stalwart counts everything that is under way: uploads, downloads, and the session object.
#[tokio::test]
async fn busy_with_something_other_than_questions() {
    let count = AtomicUsize::new(0);
    let s = Script::new(move |request, port| {
        let n = count.fetch_add(1, Ordering::SeqCst);
        if n % 3 < 2 {
            let limit = json!({ "type": "urn:ietf:params:jmap:error:limit", "limit": "maxConcurrentRequests" });
            return Say::Http(400, PROBLEM, limit.to_string().into_bytes());
        }
        match request.path.split('/').nth(1).unwrap() {
            "session" => Say::Json(session_at(port)),
            "upload" => Say::Json(json!({ "accountId": "A1", "blobId": "b1", "type": "x/y", "size": 5 })),
            "download" => Say::Http(200, "", b"12345".to_vec()),
            _ => Say::Json(json!({ "methodResponses": [
                ["Email/import", { "created": { "new": { "id": "m1", "blobId": "b1", "size": 5 } }, "newState": "2" }, "0"]
            ] })),
        }
    })
    .await;
    let p = s.provider();
    let part = RemotePart {
        id: "b1".into(),
        size: 5,
        ..attachment()
    };
    let mut out = Vec::new();
    let id = RemoteRef::Id("m1".into());
    assert_eq!(
        p.fetch_part(&id, &part, Priority::Interactive, &mut out)
            .await
            .unwrap(),
        5
    );
    assert_eq!((out.as_slice(), s.seen().len()), (b"12345".as_slice(), 6));
    let draft = RemoteOp::Append {
        mailbox: "P1".into(),
        message: &Bytes::from_static(b"hello"),
        flags: Flags::DRAFT,
        received_at: None,
        message_id: "x@y".into(),
        replace: None,
    };
    // What becomes of it does not matter here, only that the upload was not given up.
    drop(p.apply(draft, false).await);
    let uploads = s
        .seen()
        .iter()
        .filter(|r| r.path.starts_with("/upload/"))
        .count();
    assert_eq!(uploads, 3);
    assert!(s.seen().iter().any(|r| r.path == "/api"));
}

/// Whatever happens in the background, the user gets an answer.
#[tokio::test]
async fn the_user_does_not_wait_for_bulk_work() {
    let s = Script::new(
        |request, port| match request.path.split('/').nth(1).unwrap() {
            "session" => Say::Json(session_at(port)),
            "download" => Say::Nothing,
            _ if request.calls() == ["Mailbox/get"] => Say::Http(200, JSON, listed()),
            _ => Say::Nothing,
        },
    )
    .await;
    let p = Arc::new(s.provider());
    p.list_mailboxes().await.unwrap();
    let mut bulk = Vec::new();
    for n in 0..6 {
        let p = p.clone();
        bulk.push(tokio::spawn(async move {
            let r = RemoteRef::Id(format!("m{n}"));
            let mut out = Vec::new();
            if n % 2 == 0 {
                p.fetch_part(&r, &attachment(), Priority::Background, &mut out)
                    .await
                    .map(drop)
            } else {
                p.fetch_raw(&r, Priority::Background, &mut out)
                    .await
                    .map(drop)
            }
        }));
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let waiting = s.seen().len();
    let asked = tokio::time::timeout(Duration::from_secs(2), p.list_mailboxes()).await;
    asked.expect("the user waits for bulk work").unwrap();
    assert_eq!(s.seen().len(), waiting + 1);
    assert!(
        (3..=6).contains(&waiting),
        "{waiting} requests, one of them for the session and one for the mailboxes"
    );
    bulk.iter().for_each(tokio::task::JoinHandle::abort);
}

#[tokio::test]
async fn connections_that_break() {
    let list = one_mailbox().to_string();
    let whole = format!(
        "HTTP/1.1 200 OK\r\n{JSON}Content-Length: {}\r\n\r\n{list}",
        list.len()
    );
    // Once is nothing special: the server closes connections that have not been used for a while.
    for cut in [0, 20, whole.len() - 1] {
        let whole = whole.clone();
        let s = always(move |n| {
            Say::Raw(whole.as_bytes()[..if n == 0 { cut } else { whole.len() }].to_vec())
        })
        .await;
        assert!(
            s.provider().list_mailboxes().await.is_ok(),
            "after {cut} bytes"
        );
    }
    for cut in [0, 20, whole.len() - 1] {
        let whole = whole.clone();
        let s = always(move |_| Say::Raw(whole.as_bytes()[..cut].to_vec())).await;
        assert_eq!(
            s.provider().list_mailboxes().await.unwrap_err().kind,
            ErrorKind::Network,
            "after {cut} bytes"
        );
        assert_eq!(s.seen().len(), 3);
    }
    // Silence.
    let s = always(|_| Say::Nothing).await;
    let start = Instant::now();
    assert_eq!(
        s.provider().list_mailboxes().await.unwrap_err().kind,
        ErrorKind::Timeout
    );
    assert!(start.elapsed() < Duration::from_secs(12));
}

/// Reading a request that nobody waits for any more goes on on the side of the server. The provider
/// does not mind.
#[tokio::test]
async fn abandoned_requests_do_not_block() {
    let mute = Arc::new(AtomicBool::new(true));
    let is_mute = mute.clone();
    let s = always(move |_| {
        if is_mute.load(Ordering::SeqCst) {
            Say::Nothing
        } else {
            Say::Http(200, JSON, listed())
        }
    })
    .await;
    let p = s.provider();
    for _ in 0..20 {
        let asked = tokio::time::timeout(Duration::from_millis(20), p.list_mailboxes()).await;
        assert!(asked.is_err());
    }
    mute.store(false, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(2), p.list_mailboxes())
        .await
        .unwrap()
        .unwrap();
}

/// An answer has to mention every message (RFC 8620, 5.1). When it does not, it is asked again.
#[tokio::test]
async fn answers_that_leave_something_out() {
    let s = Script::jmap(
        |_| {},
        |_, arguments| {
            let ids = arguments["ids"].as_array().unwrap();
            let there = |id: &&Value| *id != "m4";
            let list: Vec<Value> = ids
                .iter()
                .filter(there)
                .take(3)
                .map(|id| json!({ "id": id }))
                .collect();
            ("Email/get".into(), json!({ "state": "1", "list": list }))
        },
    )
    .await;
    let refs: Vec<RemoteRef> = (0..10).map(|n| RemoteRef::Id(format!("m{n}"))).collect();
    let messages = s.provider().fetch_messages(&refs).await.unwrap();
    assert_eq!(messages.len(), 9);
    assert!(
        messages.iter().all(|m| m.received_at > 1_700_000_000),
        "not in 1970"
    );
    assert_eq!(s.seen().iter().filter(|r| r.path == "/api").count(), 4);
}

/// A mailbox that is missing in the list counts as deleted, together with its mail. So nothing is
/// better than a list that may not be complete. And it has an end in any case.
#[tokio::test]
async fn mailboxes_that_do_not_fit_into_one_answer() {
    /// `there`: which mailboxes there are when the server is asked for the n-th time, and the state.
    async fn ask(
        there: fn(u64) -> (Vec<u64>, u64),
        odd: fn(&mut Value),
    ) -> (Result<usize, ErrorKind>, usize) {
        // The number of the question, and what its first half has found.
        let memory = Mutex::new((0, Vec::new()));
        let s = Script::jmap(
            |session| {
                session["capabilities"]["urn:ietf:params:jmap:core"]["maxObjectsInGet"] = 10.into()
            },
            move |method, arguments| {
                let (n, found) = &mut *memory.lock().unwrap();
                let (all, state) = there(*n);
                if let Some(position) = arguments["position"].as_u64() {
                    let page = all.iter().skip(usize::try_from(position).unwrap()).take(10);
                    *found = page.map(|n| format!("P{n:03}")).collect::<Vec<_>>();
                    return (method.to_owned(), json!({ "ids": found }));
                }
                if arguments["#ids"].is_null() {
                    return ("error".to_owned(), json!({ "type": "requestTooLarge" }));
                }
                *n += 1;
                let list: Vec<Value> = found
                    .iter()
                    .map(|id| json!({ "id": id, "name": id }))
                    .collect();
                let mut answer =
                    json!({ "state": state.to_string(), "list": list, "notFound": [] });
                odd(&mut answer);
                (method.to_owned(), answer)
            },
        )
        .await;
        let result = s.provider().list_mailboxes().await;
        (result.map(|l| l.len()).map_err(|e| e.kind), s.seen().len())
    }
    let nothing: fn(&mut Value) = |_| {};
    // The session, all at once, three lists and an empty one.
    assert_eq!(ask(|_| ((0..25).collect(), 1), nothing).await, (Ok(25), 6));
    // One of the first is deleted after the first list, so the second begins one too late.
    let one_less = |n| {
        if n == 0 {
            ((0..25).collect(), 1)
        } else {
            ((0..25).filter(|n| *n != 3).collect(), 2)
        }
    };
    assert_eq!(ask(one_less, nothing).await, (Ok(24), 8));
    // Or after the last one that has something in it.
    let one_less = |n| {
        if n < 3 {
            ((0..31).collect(), 1)
        } else {
            ((0..31).filter(|n| *n != 3).collect(), 2)
        }
    };
    assert_eq!(ask(one_less, nothing).await, (Ok(30), 10));
    // Not all that are listed are described.
    let forgets: fn(&mut Value) = |answer| drop(answer["list"].as_array_mut().unwrap().pop());
    assert_eq!(
        ask(|_| ((0..25).collect(), 1), forgets).await.0,
        Err(ErrorKind::Protocol)
    );
    let deleted: fn(&mut Value) = |answer| {
        let one = answer["list"].as_array_mut().unwrap().pop();
        answer["notFound"] = one.iter().map(|m| m["id"].clone()).collect();
    };
    assert_eq!(ask(|_| ((0..25).collect(), 1), deleted).await, (Ok(22), 6));
    // A list without an end, and one that changes all the time.
    for (state, n) in [
        (ask(|n| ((0..20 * (n + 1)).collect(), 1), nothing).await),
        (ask(|n| ((0..25).collect(), n), nothing).await),
    ] {
        assert_eq!(state, Err(ErrorKind::Protocol));
        assert!(n < 210, "{n} requests");
    }
}

/// Never silent for long, and never finished either.
#[tokio::test]
async fn answers_that_arrive_a_byte_at_a_time() {
    fn drip() -> Say {
        let head = format!("HTTP/1.1 200 OK\r\n{JSON}Content-Length: 900000\r\n\r\n");
        Say::Endless(head.into_bytes())
    }
    let provider = |s: &Script| s.provider_on(patient_net(Duration::from_secs(60)));
    let give_up = Duration::from_secs(3600);
    for dripping in ["/session", "/api"] {
        let s = Script::new(move |request, port| match request.path.as_str() {
            path if path == dripping => drip(),
            _ => Say::Json(session_at(port)),
        })
        .await;
        let asked = tokio::time::timeout(give_up, provider(&s).list_mailboxes()).await;
        assert_eq!(
            asked.expect("it goes on for ever").unwrap_err().kind,
            ErrorKind::Timeout,
            "{dripping}"
        );
        assert_eq!(s.seen().iter().filter(|r| r.path == dripping).count(), 1);
    }
    // It may be the connection, and then less at once is the way to get anywhere.
    let s = Script::new(|request, port| {
        if request.path == "/session" {
            return Say::Json(session_at(port));
        }
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let ids = body["methodCalls"][0][1]["ids"].as_array().unwrap().clone();
        if ids.len() > 2 {
            return drip();
        }
        let list: Vec<Value> = ids
            .iter()
            .map(|id| json!({ "id": id, "mailboxIds": { "P1": true } }))
            .collect();
        Say::Json(
            json!({ "methodResponses": [["Email/get", { "state": "1", "list": list }, "0"]] }),
        )
    })
    .await;
    let refs: Vec<RemoteRef> = (0..6).map(|n| RemoteRef::Id(format!("m{n}"))).collect();
    let messages = tokio::time::timeout(give_up, provider(&s).fetch_messages(&refs)).await;
    assert_eq!(messages.expect("it goes on for ever").unwrap().len(), 6);
}
