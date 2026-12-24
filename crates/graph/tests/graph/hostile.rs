//! A server that does not keep to any rules, or somebody in between who has changed its answers.

use crate::client::*;
use async_trait::async_trait;
use bytes::Bytes;
use pr_graph::mock::GraphServer;
use pr_types::*;
use rand::rngs::StdRng;
use rand::{RngExt, SeedableRng};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

/// What the client gets instead of `answer`.
type Change = dyn Fn(&str, Bytes) -> Answer + Send + Sync;

enum Answer {
    /// With the status that the server gave.
    Body(Bytes),
    Status(u16, &'static str, Bytes),
    /// The connection ends after the head and this.
    Broken(Bytes),
}

/// Sits between the client and the server.
struct Between {
    url: String,
    task: JoinHandle<()>,
}

impl Drop for Between {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn between(
    server: &GraphServer,
    change: impl Fn(&str, Bytes) -> Answer + Send + Sync + 'static,
) -> Between {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1.0", listener.local_addr().unwrap());
    let (to, change): (_, Arc<Change>) = (server.url(), Arc::new(change));
    let own = url.clone();
    let task = tokio::spawn(async move {
        let mut all = tokio::task::JoinSet::new();
        while let Ok((stream, _)) = listener.accept().await {
            all.spawn(pass_on(stream, own.clone(), to.clone(), change.clone()));
            while all.try_join_next().is_some() {}
        }
    });
    Between { url, task }
}

/// The head of a request and its body.
async fn read(stream: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut data = Vec::new();
    let end = loop {
        if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        if stream.read_buf(&mut data).await.ok()? == 0 {
            return None;
        }
    };
    let head = String::from_utf8(data[..end].to_vec()).unwrap();
    let length = |l: &str| {
        l.to_ascii_lowercase()
            .strip_prefix("content-length:")
            .map(|n| n.trim().parse::<usize>().unwrap())
    };
    let length = head.lines().find_map(length).unwrap_or(0);
    while data.len() < end + length {
        if stream.read_buf(&mut data).await.ok()? == 0 {
            return None;
        }
    }
    Some((head, data[end..].to_vec()))
}

async fn pass_on(
    mut stream: TcpStream,
    own: String,
    to: String,
    change: Arc<Change>,
) -> Option<()> {
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    loop {
        let (head, body) = read(&mut stream).await?;
        let mut lines = head.lines();
        let mut first = lines.next()?.split(' ');
        let (method, target) = (first.next()?, first.next()?);
        let url = to.strip_suffix("/v1.0")?.to_owned() + target;
        let mut request = http.request(method.parse().unwrap(), url).body(body);
        for (name, value) in lines.filter_map(|l| l.split_once(':')) {
            if !matches!(
                name.to_ascii_lowercase().as_str(),
                "host" | "content-length" | "accept-encoding" | "connection"
            ) {
                request = request.header(name, value.trim());
            }
        }
        let answer = request.send().await.ok()?;
        let status = answer.status().as_u16();
        let after = answer
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let kind = answer
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("text/plain")
            .to_owned();
        let body = answer.bytes().await.ok()?;
        // Links lead back here.
        let body = match std::str::from_utf8(&body) {
            Ok(text) => text.replace(&to, &own).into(),
            Err(_) => body,
        };
        let (status, extra, body, broken) = match change(&format!("{method} {target}"), body) {
            Answer::Body(body) => (status, String::new(), body, false),
            Answer::Status(status, extra, body) => (status, extra.to_owned(), body, false),
            Answer::Broken(body) => (status, String::new(), body, true),
        };
        let after = after
            .map(|a| format!("Retry-After: {a}\r\n"))
            .unwrap_or_default();
        let length = body.len() + if broken { 1000 } else { 0 };
        let head = format!(
            "HTTP/1.1 {status} X\r\n{extra}{after}Content-Type: {kind}\r\nContent-Length: {length}\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).await.ok()?;
        stream.write_all(&body).await.ok()?;
        if broken {
            return None;
        }
    }
}

/// A place that nobody may ask for anything.
async fn elsewhere() -> (String, Arc<Mutex<usize>>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let visits = Arc::new(Mutex::new(0));
    let count = visits.clone();
    let task = tokio::spawn(async move {
        while listener.accept().await.is_ok() {
            *count.lock().unwrap() += 1;
        }
    });
    (url, visits, task)
}

struct Nowhere;

/// Keeps what it gets.
#[derive(Default)]
struct Contents(Mutex<Vec<Result<RemoteContent>>>);

#[async_trait]
impl ContentSink for Contents {
    async fn content(&self, _: u64, content: Result<RemoteContent>) -> Result<()> {
        self.0.lock().unwrap().push(content);
        Ok(())
    }
}

#[async_trait]
impl ContentSink for Nowhere {
    async fn content(&self, _: u64, _: Result<RemoteContent>) -> Result<()> {
        Ok(())
    }
}

/// Uses everything there is once. What comes out does not matter, but it has to come out.
async fn use_everything(client: &Client) {
    let g = &client.graph;
    let _ = client.list().await;
    let scopes = client.scopes();
    let inbox = client.mailbox.folder("inbox");
    for scope in scopes.iter().filter(|s| s.id == inbox) {
        let _ = client.sync_once(scope).await;
        let _ = client.backfill_once(scope).await;
        let _ = client.sync_once(scope).await;
    }
    let _ = client.poll().await;
    let some: Vec<String> = client
        .mailbox
        .messages("inbox")
        .into_iter()
        .take(3)
        .map(|m| m.id)
        .collect();
    let refs: Vec<RemoteRef> = some.into_iter().map(RemoteRef::Id).collect();
    let found = g.fetch_messages(&refs).await.unwrap_or_default();
    let mut requests = Vec::new();
    for (m, token) in found.iter().zip(0..) {
        for p in &m.parts {
            let _ = g
                .fetch_part(&m.r#ref, p, Priority::Interactive, &mut tokio::io::sink())
                .await;
        }
        let (r#ref, parts) = (m.r#ref.clone(), m.parts.clone());
        requests.push(ContentRequest {
            token,
            r#ref,
            parts,
            want_raw: token % 2 == 0,
            max_part_bytes: 1 << 20,
        });
    }
    let _ = g
        .fetch_content(requests, Priority::Interactive, &Nowhere)
        .await;
    let words = RemoteQuery {
        text: vec!["message".into()],
        ..RemoteQuery::default()
    };
    let _ = tokio::join!(g.search(&words, 10), g.vacation(), g.identities());
}

/// Whatever can happen has to happen within this time.
const PATIENCE: Duration = Duration::from_secs(60);

#[tokio::test]
async fn a_link_that_leads_away_is_not_followed() {
    let (server, client) = inbox_with(120).await;
    let (away, visits, task) = elsewhere().await;
    // Everything that looks like an address of this server leads somewhere else.
    let to = away.clone();
    let proxy = between(&server, move |_, body| {
        let text = String::from_utf8_lossy(&body).into_owned();
        let mut out = String::new();
        let mut rest = text.as_str();
        while let Some(at) = rest.find("http://127.0.0.1:") {
            let (before, link) = rest.split_at(at);
            out += before;
            out += &to;
            rest = &link["http://127.0.0.1:".len()..];
            rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        }
        Answer::Body((out + rest).into())
    })
    .await;
    let victim = Client::at(&proxy.url, &client.mailbox);
    tokio::time::timeout(PATIENCE, use_everything(&victim))
        .await
        .expect("it ends");
    // Sending the client away does not work either.
    let to = format!("Location: {away}/v1.0/me\r\n").leak();
    let proxy = between(&server, |_, _| Answer::Status(302, to, Bytes::new())).await;
    let victim = Client::at(&proxy.url, &client.mailbox);
    tokio::time::timeout(PATIENCE, use_everything(&victim))
        .await
        .expect("it ends");
    assert_eq!(*visits.lock().unwrap(), 0);
    task.abort();
}

#[tokio::test]
async fn lists_without_an_end() {
    let (server, client) = inbox_with(5).await;
    // Every page has the same one after it.
    let proxy = between(&server, |request, body| {
        let Ok(mut json) = serde_json::from_slice::<Value>(&body) else {
            return Answer::Body(body);
        };
        let link = |url: &str| json!(url);
        let endless = |json: &mut Value, target: &str| {
            if json["value"].is_array() {
                json.as_object_mut().unwrap().remove("@odata.deltaLink");
                json["@odata.nextLink"] = link(target);
            }
        };
        let own = |path: &str| format!("OWN{path}");
        if let Some(all) = json["responses"].as_array_mut() {
            for one in all {
                endless(&mut one["body"], &own("/me/mailFolders?$top=250"));
            }
        } else {
            let target = request.split_once("/v1.0").unwrap().1.to_owned();
            endless(&mut json, &own(&target));
        }
        Answer::Body(json.to_string().into())
    })
    .await;
    // `OWN` is not an address, so this shows first that such links are refused, and then
    // what happens if they are valid.
    let victim = Client::at(&proxy.url, &client.mailbox);
    tokio::time::timeout(PATIENCE, use_everything(&victim))
        .await
        .expect("it ends");
    let own = Arc::new(Mutex::new(String::new()));
    let base = own.clone();
    let proxy = between(&server, move |request, body| {
        let Ok(mut json) = serde_json::from_slice::<Value>(&body) else {
            return Answer::Body(body);
        };
        let base = base.lock().unwrap().clone();
        let endless = |json: &mut Value, target: &str| {
            if json["value"].is_array() {
                json.as_object_mut().unwrap().remove("@odata.deltaLink");
                json["@odata.nextLink"] = json!(format!("{base}{target}"));
            }
        };
        match json["responses"].as_array_mut() {
            Some(all) => all
                .iter_mut()
                .for_each(|one| endless(&mut one["body"], "/me/mailFolders?$top=250")),
            None => endless(&mut json, request.split_once("/v1.0").unwrap().1),
        }
        Answer::Body(json.to_string().into())
    })
    .await;
    *own.lock().unwrap() = proxy.url.clone();
    let victim = Client::at(&proxy.url, &client.mailbox);
    tokio::time::timeout(PATIENCE, use_everything(&victim))
        .await
        .expect("it ends");
}

#[tokio::test]
async fn answers_that_make_no_sense() {
    let (server, client) = inbox_with(3).await;
    let deep =
        |open: &str, close: &str| format!("{}{}", open.repeat(200_000), close.repeat(200_000));
    let answers: Vec<String> = vec![
        String::new(),
        "null".into(),
        "[]".into(),
        "{}".into(),
        "<html>Sign in to the hotel</html>".into(),
        "{\"value\":".into(),
        "{\"value\":[{},null,7,\"x\",[]]}".into(),
        "{\"value\":[{\"id\":\"\"},{\"id\":null},{\"id\":\"../../x\"}],\"@odata.deltaLink\":\"\"}".into(),
        "{\"value\":{},\"responses\":{}}".into(),
        "{\"responses\":[]}".into(),
        "{\"responses\":[{\"id\":\"99\",\"status\":200},{\"id\":\"1\",\"status\":-5},{\"id\":\"1\"},{\"status\":99999}]}".into(),
        "{\"responses\":[{\"id\":\"1\",\"status\":200,\"body\":\"x\"},{\"id\":\"1\",\"status\":200,\"body\":{}}]}".into(),
        "{\"error\":{\"code\":7,\"message\":[],\"innerError\":\"x\"}}".into(),
        format!("{{\"value\":{}}}", deep("[", "]")),
        format!("{{\"value\":[{{\"id\":\"a\",\"subject\":{}}}]}}", deep("{\"a\":", "}")),
        format!("{{\"error\":{}}}", deep("{\"innerError\":", "}")),
        format!("{{\"body\":{{\"content\":{}}}}}", deep("[", "]")),
        "{\"body\":{\"content\":\"\\ud800\\u12\"}}".into(),
        "{\"id\":\"a\",\"uploadUrl\":\"https://evil.example/\",\"receivedDateTime\":\"99999999-99-99T99:99:99Z\"}".into(),
        "\u{0}".repeat(100_000),
    ];
    // Most of the time is spent with waiting before the next attempt.
    let all = answers
        .iter()
        .flat_map(|a| [200, 400, 404, 500].map(|status| (status, a.clone())));
    let all = all.map(async |(status, answer)| {
        let body = Bytes::from(answer.clone());
        let proxy = between(&server, move |_, _| {
            Answer::Status(status, "", body.clone())
        })
        .await;
        let victim = Client::at(&proxy.url, &client.mailbox);
        let done = tokio::time::timeout(2 * PATIENCE, use_everything(&victim)).await;
        done.unwrap_or_else(|_| panic!("{status} {:?} is never done with", answer.get(..60)));
    });
    futures_util::future::join_all(all).await;
}

#[tokio::test]
async fn an_answer_without_an_end() {
    let (server, client) = inbox_with(3).await;
    let long: Bytes = format!("{{\"value\":[{}", "{\"id\":\"a\"},".repeat(6_000_000)).into();
    let proxy = between(&server, move |_, _| Answer::Broken(long.clone())).await;
    let victim = Client::at(&proxy.url, &client.mailbox);
    let e = tokio::time::timeout(PATIENCE, victim.list())
        .await
        .expect("it ends")
        .unwrap_err();
    assert!(
        matches!(e.kind, ErrorKind::Protocol | ErrorKind::Network),
        "{e:?}"
    );
}

type Spoil = fn(&mut Value);

/// What a list can look like when something is wrong with it.
const SPOILT: &[(&str, Spoil)] = &[
    ("nothing at all", |json| *json = json!({})),
    ("no list", |json| {
        drop(json.as_object_mut().unwrap().remove("value"))
    }),
    ("null", |json| json["value"] = Value::Null),
    ("something else", |json| json["value"] = json!({ "a": 1 })),
    ("a number in the list", |json| {
        json["value"]
            .as_array_mut()
            .unwrap()
            .first_mut()
            .into_iter()
            .for_each(|one| *one = json!(7));
    }),
    ("somebody without a name", |json| {
        let first = json["value"].as_array_mut().unwrap().first_mut();
        first
            .into_iter()
            .for_each(|one| drop(one.as_object_mut().unwrap().remove("id")));
    }),
    ("an empty list", |json| json["value"] = json!([])),
    ("the end after the first page", |json| {
        json.as_object_mut().unwrap().remove("@odata.nextLink");
        json["value"].as_array_mut().unwrap().truncate(1);
    }),
];

/// Never removes a message because of an answer that is not complete, however plausible it looks.
#[tokio::test]
async fn incomplete_answers_remove_nothing() {
    let all = SPOILT.iter().map(async |(what, spoil)| {
        let (server, client) = inbox_with(0).await;
        for n in 0..260 {
            client
                .mailbox
                .store(["inbox", "archive"][n % 2], mail(n), NOON - 60 * n as i64);
        }
        let on = Arc::new(Mutex::new(false));
        let is_on = on.clone();
        let proxy = between(&server, move |_, body| {
            let json = serde_json::from_slice::<Value>(&body);
            let Some(mut json) = json.ok().filter(|_| *is_on.lock().unwrap()) else {
                return Answer::Body(body);
            };
            // A list of folders that is short but looks complete cannot be told from a true one.
            let spoil = |json: &mut Value| {
                let folders = json["value"][0]["displayName"].is_string();
                if json["value"].is_array() && !(folders && *what == "the end after the first page")
                {
                    spoil(json);
                }
            };
            match json["responses"].as_array_mut() {
                Some(all) => all.iter_mut().for_each(|one| spoil(&mut one["body"])),
                None => spoil(&mut json),
            }
            Answer::Body(json.to_string().into())
        })
        .await;
        let victim = Client::at(&proxy.url, &client.mailbox);
        victim.settle().await.unwrap();
        victim.assert_same();
        *on.lock().unwrap() = true;
        for round in 0..3 {
            let _ = victim.list().await;
            let _ = victim.poll().await;
            for scope in victim.scopes() {
                let _ = victim.backfill_once(&scope).await;
                let _ = victim.sync_once(&scope).await;
            }
            victim.advance(24 * 3600);
            let _ = victim.poll().await;
            client.mailbox.expire_links();
            let _ = victim.poll().await;
            let lost = victim.rows().values().filter(|r| r.at.is_empty()).count();
            assert_eq!(lost, 0, "{what}, round {round}");
        }
        *on.lock().unwrap() = false;
        victim.advance(48 * 3600);
        victim.settle().await.unwrap();
        victim.poll().await.unwrap();
        victim.settle().await.unwrap();
        victim.assert_same();
    });
    futures_util::future::join_all(all).await;
}

/// The store would keep an empty text and never ask for it again.
#[tokio::test]
async fn an_answer_without_the_text_is_not_an_empty_text() {
    let (server, client) = inbox_with(3).await;
    client
        .mailbox
        .store("inbox", mail(9) + &"long text ".repeat(200_000), NOON + 5);
    let refs: Vec<RemoteRef> = client
        .mailbox
        .messages("inbox")
        .into_iter()
        .map(|m| RemoteRef::Id(m.id))
        .collect();
    let messages = client.graph.fetch_messages(&refs).await.unwrap();
    let request = |(token, m): (u64, &RemoteMessage)| ContentRequest {
        token,
        r#ref: m.r#ref.clone(),
        parts: m.parts.clone(),
        want_raw: false,
        max_part_bytes: 4 << 20,
    };
    let spoilt: [fn(&mut Value); 2] = [
        |m| drop(m.as_object_mut().unwrap().remove("body")),
        |m| m["body"] = json!("x"),
    ];
    for spoil in spoilt {
        let proxy = between(&server, move |_, body| {
            let Ok(mut json) = serde_json::from_slice::<Value>(&body) else {
                return Answer::Body(body);
            };
            match json["responses"].as_array_mut() {
                Some(all) => all.iter_mut().for_each(|one| spoil(&mut one["body"])),
                None => spoil(&mut json),
            }
            Answer::Body(json.to_string().into())
        })
        .await;
        let victim = Client::at(&proxy.url, &client.mailbox);
        let contents = Contents::default();
        let requests = (0..).zip(&messages).map(request).collect();
        victim
            .graph
            .fetch_content(requests, Priority::Interactive, &contents)
            .await
            .unwrap();
        let contents = contents.0.into_inner().unwrap();
        assert_eq!(contents.len(), 4);
        assert!(
            contents
                .iter()
                .all(|c| c.as_ref().is_err_and(|e| e.kind == ErrorKind::Protocol)),
            "{contents:?}"
        );
        for m in &messages {
            let mut out = tokio::io::sink();
            let e = victim
                .graph
                .fetch_part(&m.r#ref, &m.parts[0], Priority::Interactive, &mut out)
                .await
                .unwrap_err();
            assert_eq!(e.kind, ErrorKind::Protocol);
        }
    }
}

/// Answers with random damage. In the end everything is as it is on the server.
#[tokio::test]
async fn damaged_answers() {
    futures_util::future::join_all((0..6).map(damaged)).await;
}

async fn damaged(seed: u64) {
    {
        let (server, client) = inbox_with(150).await;
        for n in 0..5 {
            client
                .mailbox
                .set_categories(&client.mailbox.messages("inbox")[n].id, &["Red category"]);
        }
        let rng = Mutex::new(StdRng::seed_from_u64(seed));
        let damage = Arc::new(Mutex::new(true));
        let on = damage.clone();
        let proxy = between(&server, move |_, body| {
            let mut rng = rng.lock().unwrap();
            if !*on.lock().unwrap() || body.is_empty() || rng.random_ratio(1, 2) {
                return Answer::Body(body);
            }
            let at = rng.random_range(0..body.len());
            let to = rng.random_range(at..body.len());
            let mut data = body.to_vec();
            match rng.random_range(0..6) {
                0 => return Answer::Broken(body.slice(..at)),
                1 => data.truncate(at),
                2 => drop(data.drain(at..to)),
                3 => data[at] = rng.random(),
                4 => data.extend_from_within(at..to),
                _ => data
                    .splice(
                        at..at,
                        b"\"}]{".iter().copied().take(rng.random_range(1..4)),
                    )
                    .for_each(drop),
            }
            Answer::Body(data.into())
        })
        .await;
        let victim = Client::at(&proxy.url, &client.mailbox);
        for _ in 0..4 {
            tokio::time::timeout(PATIENCE, use_everything(&victim))
                .await
                .expect("it ends");
        }
        *damage.lock().unwrap() = false;
        // Damage inside of a text is no damage to a parser, so everything is compared once more.
        client.mailbox.expire_links();
        victim.settle().await.unwrap();
        victim.poll().await.unwrap();
        victim.settle().await.unwrap();
        victim.assert_same();
    }
}
