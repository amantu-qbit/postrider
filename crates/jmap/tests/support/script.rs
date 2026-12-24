//! A server that says whatever a test wants, for behaviour that no real server shows on request.

use base64::Engine as _;
use pr_jmap::JmapProvider;
use pr_net::{NetContext, NetOptions};
use pr_types::{Credential, StaticCredential};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// A request as it arrived.
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    pub path: String,
    pub head: String,
    pub body: Vec<u8>,
}

impl Seen {
    pub fn field(&self, name: &str) -> Option<&str> {
        let line = self.head.lines().find(|l| {
            l.split(':')
                .next()
                .is_some_and(|n| n.eq_ignore_ascii_case(name))
        })?;
        Some(line.split_once(':')?.1.trim())
    }
    /// The names of the methods called, in order.
    pub fn calls(&self) -> Vec<String> {
        let body: Value = serde_json::from_slice(&self.body).unwrap_or_default();
        let calls = body["methodCalls"].as_array().cloned().unwrap_or_default();
        calls
            .iter()
            .map(|c| c[0].as_str().unwrap().to_owned())
            .collect()
    }
}

pub enum Say {
    Json(Value),
    /// Status, further header lines, body.
    Http(u16, &'static str, Vec<u8>),
    /// These bytes, and then the connection ends.
    Raw(Vec<u8>),
    /// Nothing, without closing the connection.
    Nothing,
    /// These bytes, each part so many milliseconds after the one before. After that nothing, without
    /// closing the connection.
    Slowly(Vec<(u64, Vec<u8>)>),
    /// This, and then one space every second for ever. Nobody has to wait for it, because the clock
    /// is moved. That takes a runtime with one thread.
    Endless(Vec<u8>),
}

/// Moves the clock on. Whatever goes over the network needs real time to arrive before that.
pub async fn advance(time: Duration) {
    // Two at once would be one too many for Tokio.
    static CLOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = CLOCK.lock().await;
    tokio::time::pause();
    tokio::time::advance(time).await;
    tokio::time::resume();
}

/// The beginning of an event stream.
pub const EVENTS: &str =
    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\n\r\n";

/// The answer that turns the connection into a WebSocket.
pub fn switch_to_websocket(request: &Seen) -> Vec<u8> {
    let key = [
        request.field("sec-websocket-key").unwrap(),
        "258EAFA5-E914-47DA-95CA-C5AB0DC85B11",
    ]
    .concat();
    let hash =
        aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA1_FOR_LEGACY_USE_ONLY, key.as_bytes());
    format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Accept: {}\r\nSec-WebSocket-Protocol: jmap\r\n\r\n",
        base64::engine::general_purpose::STANDARD.encode(hash)
    )
    .into_bytes()
}

/// A message of less than 126 bytes, as a server sends it.
pub fn frame(text: &str) -> Vec<u8> {
    [&[0x81, u8::try_from(text.len()).unwrap()], text.as_bytes()].concat()
}

type Answer = dyn Fn(&Seen, u16) -> Say + Send + Sync;

pub struct Script {
    pub port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Script {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Script {
    /// `answer` is given the request and the port of this server.
    pub async fn new(answer: impl Fn(&Seen, u16) -> Say + Send + Sync + 'static) -> Self {
        Self::at("127.0.0.1", answer).await
    }

    /// On another address of this machine, which to a client is another host.
    pub async fn at(ip: &str, answer: impl Fn(&Seen, u16) -> Say + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind((ip, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
        let (answer, log): (Arc<Answer>, _) = (Arc::new(answer), seen.clone());
        let task = tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let (answer, log) = (answer.clone(), log.clone());
                tokio::spawn(async move {
                    // An error is a connection that has ended.
                    let _ = serve(client, &*answer, &log, port).await;
                });
            }
        });
        Self { port, seen, task }
    }

    /// Answers the question for the session itself, and API requests with `api`, call by call.
    pub async fn jmap(
        session: impl Fn(&mut Value) + Send + Sync + 'static,
        api: impl Fn(&str, &Value) -> (String, Value) + Send + Sync + 'static,
    ) -> Self {
        Self::new(move |request, port| match request.path.as_str() {
            "/session" => {
                let mut object = session_at(port);
                session(&mut object);
                Say::Json(object)
            }
            "/api" => {
                let body: Value = serde_json::from_slice(&request.body).unwrap();
                let responses: Vec<Value> = body["methodCalls"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|call| {
                        let (name, arguments) = api(call[0].as_str().unwrap(), &call[1]);
                        json!([name, arguments, call[2]])
                    })
                    .collect();
                Say::Json(json!({ "methodResponses": responses, "sessionState": "s0" }))
            }
            _ => Say::Http(404, "", Vec::new()),
        })
        .await
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/session", self.port)
    }

    pub fn provider(&self) -> JmapProvider {
        self.provider_on(plain_net())
    }

    pub fn provider_on(&self, net: NetContext) -> JmapProvider {
        let credential = StaticCredential(Credential::Password("secret".into()));
        JmapProvider::new(
            net,
            self.url(),
            "me@example.org".into(),
            Arc::new(credential),
        )
    }
}

/// Without any trust in the testbed.
pub fn plain_net() -> NetContext {
    patient_net(Duration::from_secs(5))
}

/// The same, but it takes that long until a server that says nothing is given up.
pub fn patient_net(io_timeout: Duration) -> NetContext {
    NetContext::new(NetOptions {
        io_timeout,
        ..NetOptions::default()
    })
    .unwrap()
}

/// A session object with everything in it.
pub fn session_at(port: u16) -> Value {
    let here = |path: &str| format!("http://127.0.0.1:{port}{path}");
    json!({
        "capabilities": {
            "urn:ietf:params:jmap:core": {
                "maxSizeUpload": 50_000_000, "maxConcurrentUpload": 4, "maxSizeRequest": 10_000_000,
                "maxConcurrentRequests": 4, "maxCallsInRequest": 16, "maxObjectsInGet": 500, "maxObjectsInSet": 500,
            },
            "urn:ietf:params:jmap:mail": {},
            "urn:ietf:params:jmap:submission": {},
        },
        "accounts": { "A1": {
            "name": "me@example.org", "isPersonal": true, "isReadOnly": false,
            "accountCapabilities": { "urn:ietf:params:jmap:mail": {}, "urn:ietf:params:jmap:submission": {} },
        }},
        "primaryAccounts": { "urn:ietf:params:jmap:mail": "A1", "urn:ietf:params:jmap:submission": "A1" },
        "username": "me@example.org",
        "apiUrl": here("/api"),
        "uploadUrl": here("/upload/{accountId}/"),
        "downloadUrl": here("/download/{accountId}/{blobId}/{name}?type={type}"),
        "eventSourceUrl": here("/events?types={types}&closeafter={closeafter}&ping={ping}"),
        "state": "s0",
    })
}

/// The answer to the question for the mailboxes. A list without any is not believed.
pub fn one_mailbox() -> Value {
    let inbox = json!({ "id": "P1", "name": "Inbox", "role": "inbox", "parentId": null });
    json!({ "methodResponses": [["Mailbox/get", { "state": "1", "list": [inbox] }, "0"]] })
}

async fn serve(
    mut client: TcpStream,
    answer: &Answer,
    log: &Mutex<Vec<Seen>>,
    port: u16,
) -> std::io::Result<()> {
    loop {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(client.read_u8().await?);
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let mut words = head.split(' ');
        let mut word = || words.next().unwrap().to_owned();
        let mut request = Seen {
            method: word(),
            path: word(),
            head: head.clone(),
            body: Vec::new(),
        };
        let len = request
            .field("content-length")
            .map_or(0, |v| v.parse().unwrap());
        request.body = vec![0; len];
        client.read_exact(&mut request.body).await?;
        log.lock().unwrap().push(request.clone());
        let (status, more, body) = match answer(&request, port) {
            Say::Json(value) => (
                200,
                "Content-Type: application/json\r\n",
                value.to_string().into_bytes(),
            ),
            Say::Http(status, more, body) => (status, more, body),
            Say::Raw(bytes) => {
                client.write_all(&bytes).await?;
                return client.shutdown().await;
            }
            Say::Nothing => {
                std::future::pending::<()>().await;
                return Ok(());
            }
            Say::Slowly(parts) => {
                for (after, part) in parts {
                    tokio::time::sleep(Duration::from_millis(after)).await;
                    client.write_all(&part).await?;
                }
                // Until the client goes away.
                while client.read_u8().await.is_ok() {}
                return Ok(());
            }
            Say::Endless(head) => {
                client.write_all(&head).await?;
                loop {
                    client.write_all(b" ").await?;
                    tokio::time::sleep(Duration::from_millis(1)).await;
                    advance(Duration::from_secs(1)).await;
                }
            }
        };
        let head = format!(
            "HTTP/1.1 {status} Whatever\r\n{more}Content-Length: {}\r\n\r\n",
            body.len()
        );
        client.write_all(&[head.as_bytes(), &body].concat()).await?;
    }
}
