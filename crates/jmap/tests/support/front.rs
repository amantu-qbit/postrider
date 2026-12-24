//! Stalwart in disguise. A reverse proxy on this machine that changes what the server says about
//! itself, refuses what a server with smaller limits would refuse, and answers some calls itself.
//! So the behaviour of other servers can be tried with a server behind it that really works.

use base64::Engine as _;
use pr_testbed::Testbed;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU16, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional};
use tokio::net::{TcpListener, TcpStream};

/// What a request or a call is answered with instead of the real answer.
pub enum Instead {
    /// Of the whole request.
    Http(u16, &'static str, Value),
    /// Of one call: the name and arguments of the answer.
    Answer(&'static str, Value),
    /// The same, but the server does carry it out.
    Hidden(&'static str, Value),
    /// The server carries out the request, and the answer never arrives.
    Lost,
}

type Rule = Box<dyn FnMut(&str, &mut Value) -> Option<Instead> + Send>;
type Retouch = Box<dyn Fn(&str, &mut Value) + Send + Sync>;

/// How the server is to appear.
pub struct Looks {
    /// Changes the session object.
    pub session: Box<dyn Fn(&mut Value) + Send + Sync>,
    /// Sees each call before the server does, and may change its arguments or answer in its place.
    pub rule: Mutex<Rule>,
    /// Changes an answer.
    pub retouch: Retouch,
}

impl Looks {
    /// Those of a server that has these limits.
    pub fn limited(limits: Value) -> Self {
        let session = move |s: &mut Value| {
            for (name, value) in limits.as_object().unwrap() {
                s["capabilities"]["urn:ietf:params:jmap:core"][name] = value.clone();
            }
        };
        Self {
            session: Box::new(session),
            ..Self::default()
        }
    }
}

impl Default for Looks {
    fn default() -> Self {
        Self {
            session: Box::new(|_| {}),
            rule: Mutex::new(Box::new(|_, _| None)),
            retouch: Box::new(|_, _| {}),
        }
    }
}

#[derive(Default)]
pub struct Counters {
    pub requests: AtomicUsize,
    /// Requests that broke one of the announced limits.
    pub too_much: AtomicUsize,
    under_way: AtomicUsize,
    /// The most API requests that were under way at once.
    pub at_once: AtomicUsize,
}

pub struct Front {
    pub port: u16,
    announced: Arc<AtomicU16>,
    pub counters: Arc<Counters>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Front {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Shared {
    looks: Looks,
    counters: Arc<Counters>,
    announced: Arc<AtomicU16>,
    upstream: u16,
    limits: Mutex<Value>,
}

impl Front {
    pub async fn new(tb: &Testbed, looks: Looks) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let counters = Arc::new(Counters::default());
        let announced = Arc::new(AtomicU16::new(port));
        let shared = Arc::new(Shared {
            looks,
            counters: counters.clone(),
            announced: announced.clone(),
            upstream: tb.jmap().http,
            limits: Mutex::new(Value::Null),
        });
        let task = tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let shared = shared.clone();
                tokio::spawn(async move {
                    // An error is a connection that has ended.
                    let _ = shared.serve(client).await;
                });
            }
        });
        Self {
            port,
            announced,
            counters,
            task,
        }
    }

    /// For something in front of the front: the port that the session object is to name.
    pub fn announce(&self, port: u16) {
        self.announced.store(port, Ordering::SeqCst);
    }

    pub fn url(&self) -> String {
        format!(
            "http://127.0.0.1:{}/jmap/session",
            self.announced.load(Ordering::SeqCst)
        )
    }

    pub fn requests(&self) -> usize {
        self.counters.requests.load(Ordering::SeqCst)
    }
}

/// A request or the head of a response: the lines, and the body as far as it has a length.
struct Http {
    head: String,
    body: Vec<u8>,
}

impl Http {
    /// `None` if the connection has ended.
    async fn read(from: &mut TcpStream) -> std::io::Result<Option<Self>> {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            match from.read_u8().await {
                Ok(b) => head.push(b),
                Err(_) if head.is_empty() => return Ok(None),
                Err(e) => return Err(e),
            }
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        let len: usize = field(&head, "content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let mut body = vec![0; len];
        if field(&head, "transfer-encoding").is_none() {
            from.read_exact(&mut body).await?;
        }
        Ok(Some(Self { head, body }))
    }

    fn path(&self) -> &str {
        self.head.split(' ').nth(1).unwrap()
    }
}

fn field<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    let line = head.lines().find(|l| {
        l.split(':')
            .next()
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
    })?;
    Some(line.split_once(':')?.1.trim())
}

impl Shared {
    async fn serve(&self, mut client: TcpStream) -> std::io::Result<()> {
        while let Some(request) = Http::read(&mut client).await? {
            let path = request.path().to_owned();
            if path == "/jmap/session" {
                let answer = self.fetch(&request).await?;
                let body = match serde_json::from_slice::<Value>(&answer.body) {
                    Ok(mut session) if session.is_object() => {
                        let here =
                            format!("http://127.0.0.1:{}", self.announced.load(Ordering::SeqCst));
                        let there = session["apiUrl"]
                            .as_str()
                            .unwrap()
                            .strip_suffix("/jmap/")
                            .unwrap();
                        let text = session.to_string().replace(there, &here);
                        session = serde_json::from_str(&text).unwrap();
                        // It cannot go through here.
                        session["capabilities"]
                            .as_object_mut()
                            .unwrap()
                            .remove("urn:ietf:params:jmap:websocket");
                        (self.looks.session)(&mut session);
                        *self.limits.lock().unwrap() =
                            session["capabilities"]["urn:ietf:params:jmap:core"].clone();
                        session.to_string().into_bytes()
                    }
                    _ => answer.body,
                };
                let status = answer.head.split(' ').nth(1).unwrap().parse().unwrap();
                respond(&mut client, status, "application/json", &body).await?;
            } else if path == "/jmap/" {
                if !self.answer(&mut client, request).await? {
                    return Ok(());
                }
            } else {
                // Uploads, downloads, events: as they are.
                let mut server = TcpStream::connect(("127.0.0.1", self.upstream)).await?;
                server.write_all(request.head.as_bytes()).await?;
                server.write_all(&request.body).await?;
                copy_bidirectional(&mut client, &mut server).await?;
                return Ok(());
            }
        }
        Ok(())
    }

    /// Asks the server. The answer has a length or ends with the connection.
    async fn fetch(&self, request: &Http) -> std::io::Result<Http> {
        let mut server = TcpStream::connect(("127.0.0.1", self.upstream)).await?;
        let mut head = String::new();
        for line in request.head.trim_end().lines() {
            let name = line.split(':').next().unwrap().to_ascii_lowercase();
            if !["connection", "content-length", "accept-encoding"].contains(&name.as_str()) {
                head.push_str(line);
                head.push_str("\r\n");
            }
        }
        head.push_str(&format!(
            "Connection: close\r\nContent-Length: {}\r\n\r\n",
            request.body.len()
        ));
        server.write_all(head.as_bytes()).await?;
        server.write_all(&request.body).await?;
        let Some(mut answer) = Http::read(&mut server).await? else {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        };
        if field(&answer.head, "content-length").is_none() {
            let mut rest = Vec::new();
            server.read_to_end(&mut rest).await?;
            answer.body = if field(&answer.head, "transfer-encoding").is_some() {
                unchunk(&rest)
            } else {
                rest
            };
        }
        Ok(answer)
    }

    /// An API request. Returns whether the connection goes on.
    async fn answer(&self, client: &mut TcpStream, mut request: Http) -> std::io::Result<bool> {
        self.counters.requests.fetch_add(1, Ordering::SeqCst);
        let under_way = self.counters.under_way.fetch_add(1, Ordering::SeqCst) + 1;
        self.counters.at_once.fetch_max(under_way, Ordering::SeqCst);
        let outcome = self.really_answer(&mut request).await;
        // Before it is written, because the client may ask the next question the moment it has it.
        self.counters.under_way.fetch_sub(1, Ordering::SeqCst);
        let Some((status, kind, body)) = outcome? else {
            return Ok(false);
        };
        respond(client, status, kind, &body).await?;
        Ok(true)
    }

    /// Status, content type and body. `None` if the answer is to be lost.
    async fn really_answer(
        &self,
        request: &mut Http,
    ) -> std::io::Result<Option<(u16, &'static str, Vec<u8>)>> {
        let limits = self.limits.lock().unwrap().clone();
        let limit = |name: &str| limits[name].as_u64().unwrap_or(u64::MAX) as usize;
        let mut body: Value = serde_json::from_slice(&request.body).unwrap();
        let calls = body["methodCalls"].as_array_mut().unwrap();
        for name in ["maxSizeRequest", "maxCallsInRequest"] {
            let have = if name == "maxSizeRequest" {
                request.body.len()
            } else {
                calls.len()
            };
            if have > limit(name) {
                self.counters.too_much.fetch_add(1, Ordering::SeqCst);
                println!("{name}: {have} in a request of {} calls", calls.len());
                let problem = json!({ "type": "urn:ietf:params:jmap:error:limit", "limit": name, "status": 400 });
                return Ok(Some((
                    400,
                    "application/problem+json",
                    problem.to_string().into_bytes(),
                )));
            }
        }
        let mut ours: Vec<(usize, Value)> = Vec::new();
        let mut lost = false;
        for (n, call) in calls.iter_mut().enumerate() {
            let [method, arguments, id] = call.as_array_mut().unwrap().as_mut_slice() else {
                panic!()
            };
            let method = method.as_str().unwrap().to_owned();
            let count = |names: &[&str]| -> usize {
                let of = |v: &Value| {
                    v.as_array()
                        .map(Vec::len)
                        .or(v.as_object().map(serde_json::Map::len))
                        .unwrap_or(0)
                };
                names.iter().map(|n| of(&arguments[*n])).sum()
            };
            let too_large = method.ends_with("/get") && count(&["ids"]) > limit("maxObjectsInGet")
                || count(&["create", "update", "destroy", "emails"]) > limit("maxObjectsInSet");
            if too_large {
                self.counters.too_much.fetch_add(1, Ordering::SeqCst);
                println!("too many objects for {method}");
                ours.push((n, json!(["error", { "type": "requestTooLarge" }, id])));
                *arguments = json!({});
                continue;
            }
            let instead = (self.looks.rule.lock().unwrap())(&method, arguments);
            match instead {
                Some(Instead::Http(status, kind, body)) => {
                    return Ok(Some((status, kind, body.to_string().into_bytes())));
                }
                Some(Instead::Answer(name, answer)) => {
                    ours.push((n, json!([name, answer, id])));
                    // The server must not carry it out.
                    *arguments = json!({});
                }
                Some(Instead::Hidden(name, answer)) => ours.push((n, json!([name, answer, id]))),
                Some(Instead::Lost) => lost = true,
                None => {}
            }
        }
        request.body = body.to_string().into_bytes();
        let answer = self.fetch(request).await?;
        if lost {
            return Ok(None);
        }
        let status: u16 = answer.head.split(' ').nth(1).unwrap().parse().unwrap();
        let mut body = answer.body;
        if status == 200 {
            let mut reply: Value = serde_json::from_slice(&body).unwrap();
            let responses = reply["methodResponses"].as_array_mut().unwrap();
            for (n, answer) in ours {
                let id = answer[2].clone();
                match responses.iter_mut().find(|r| r[2] == id) {
                    Some(place) => *place = answer,
                    None => responses.insert(n.min(responses.len()), answer),
                }
            }
            for response in responses {
                let name = response[0].as_str().unwrap().to_owned();
                // Whoever asks for all of something can get more than there may be in an answer.
                if let Some(list) = response[1]["list"]
                    .as_array()
                    .filter(|l| l.len() > limit("maxObjectsInGet"))
                {
                    println!("{name}: {} objects in an answer", list.len());
                    *response = json!(["error", { "type": "requestTooLarge" }, response[2]]);
                    continue;
                }
                (self.looks.retouch)(&name, &mut response[1]);
            }
            body = reply.to_string().into_bytes();
        }
        Ok(Some((status, "application/json", body)))
    }
}

async fn respond(to: &mut TcpStream, status: u16, kind: &str, body: &[u8]) -> std::io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status} Whatever\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    to.write_all(&[head.as_bytes(), body].concat()).await
}

fn unchunk(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let end = data.windows(2).position(|w| w == b"\r\n").unwrap();
        let len = usize::from_str_radix(
            std::str::from_utf8(&data[..end])
                .unwrap()
                .split(';')
                .next()
                .unwrap(),
            16,
        )
        .unwrap();
        if len == 0 {
            return out;
        }
        out.extend_from_slice(&data[end + 2..end + 2 + len]);
        data = &data[end + 4 + len..];
    }
}

/// The value of `Authorization` for a name and password.
pub fn basic(name: &str, password: &str) -> String {
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{name}:{password}"))
    )
}
