//! The web server in front: connections, signing in, sizes, compression, and what goes wrong.
//!
//! Written by hand and not with a library, because with NTLM a user is signed in on a connection,
//! and because it must be possible to break off anywhere.

use super::ntlm::{Answer as Response, Handshake, Refusal};
use super::reply::{Refused, Reply, body};
use super::soap::{self, Envelope};
use super::state::{UserId, World};
use super::xml;
use super::{Chaos, DOMAIN, Fault, Offer, Quirks, Trouble};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use flate2::Compression;
use flate2::write::GzEncoder;
use std::collections::{HashMap, HashSet};
use std::io::{self, Write as _};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, sleep_until};

const PATH: &str = "/ews/exchange.asmx";
const COOKIE: &str = "X-BackEndOverrideCookie=mailbox01~1942062522";

/// Everything that connections share.
#[derive(Default)]
pub(super) struct Shared {
    world: Mutex<World>,
    control: Mutex<Control>,
    /// Something has changed in a mailbox, or for the streams.
    news: Notify,
}

#[derive(Default)]
pub(super) struct Control {
    pub faults: Vec<Fault>,
    pub chaos: Option<Chaos>,
    pub latency: Duration,
    pub requests: Vec<String>,
    pub recorded: Option<Vec<String>>,
    pub violations: Vec<String>,
    /// Requests that are being worked on, by user, and which of them are streams.
    busy: HashMap<(UserId, bool), usize>,
    pub connections: usize,
    /// The clients' ends of the connections that are not finished with.
    pub open: HashSet<SocketAddr>,
    pub sign_ins: usize,
    /// Streams swallow what happens.
    pub deaf_streams: bool,
    /// Streams that began before this was counted up have to end.
    pub generation: usize,
}

impl Shared {
    pub fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn control(&self) -> MutexGuard<'_, Control> {
        self.control.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Changes something, and tells those who wait for news.
    pub fn change<R>(&self, change: impl FnOnce(&mut World) -> R) -> R {
        let result = change(&mut self.world());
        self.news.notify_waiters();
        result
    }

    pub fn wake(&self) {
        self.news.notify_waiters();
    }

    fn violation(&self, text: String) {
        self.control().violations.push(text);
    }

    fn quirks(&self) -> Quirks {
        self.world().quirks.clone()
    }
}

/// Counts a request as long as it lives.
struct Busy {
    shared: Arc<Shared>,
    key: (UserId, bool),
}

impl Busy {
    /// `None` if there are too many already.
    fn begin(shared: &Arc<Shared>, user: UserId, stream: bool, most: usize) -> Option<Self> {
        let key = (user, stream);
        let mut control = shared.control();
        let count = control.busy.entry(key).or_default();
        if *count >= most {
            return None;
        }
        *count += 1;
        drop(control);
        Some(Self {
            shared: shared.clone(),
            key,
        })
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        if let Some(count) = self.shared.control().busy.get_mut(&self.key) {
            *count -= 1;
        }
    }
}

/// Notes a connection as long as it lives.
struct Open {
    shared: Arc<Shared>,
    client: SocketAddr,
}

impl Open {
    fn new(shared: &Arc<Shared>, client: SocketAddr) -> Self {
        shared.control().open.insert(client);
        Self {
            shared: shared.clone(),
            client,
        }
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        self.shared.control().open.remove(&self.client);
    }
}

pub(super) async fn serve(shared: Arc<Shared>, listener: TcpListener) {
    // Stops them all when it is dropped.
    let mut connections = JoinSet::new();
    loop {
        while connections.try_join_next().is_some() {}
        let Ok((stream, client)) = listener.accept().await else {
            continue;
        };
        let _ = stream.set_nodelay(true);
        shared.control().connections += 1;
        let open = Open::new(&shared, client);
        let connection = Connection {
            stream,
            buffer: Vec::new(),
            shared: shared.clone(),
            user: None,
            handshake: None,
            served: 0,
        };
        connections.spawn(async {
            let _open = open;
            // An error means that whoever is on the other side has gone away.
            let _ = connection.run().await;
        });
    }
}

struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

struct Page {
    status: u16,
    headers: Vec<(&'static str, String)>,
    kind: &'static str,
    body: Vec<u8>,
}

impl Page {
    fn new(status: u16, kind: &'static str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            kind,
            body: body.into(),
        }
    }

    /// What a web server or a proxy says without asking Exchange.
    fn html(status: u16) -> Self {
        let text = format!(
            "<!DOCTYPE html><html><head><title>{status}</title></head><body><h1>{status}</h1></body></html>"
        );
        Self::new(status, "text/html; charset=us-ascii", text)
    }

    fn with(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }
}

struct Connection {
    stream: TcpStream,
    buffer: Vec<u8>,
    shared: Arc<Shared>,
    /// Who has signed in on this connection.
    user: Option<UserId>,
    handshake: Option<Handshake>,
    served: usize,
}

/// Whether a connection goes on after a request.
#[derive(PartialEq, Eq)]
enum Next {
    Request,
    Close,
}

impl Connection {
    async fn run(mut self) -> io::Result<()> {
        while let Some(request) = self.read().await? {
            self.served += 1;
            if self.answer(request).await? == Next::Close {
                break;
            }
        }
        self.stream.shutdown().await
    }

    /// The next request, or `None` if there is none.
    async fn read(&mut self) -> io::Result<Option<Request>> {
        loop {
            let mut headers = [httparse::EMPTY_HEADER; 64];
            let mut head = httparse::Request::new(&mut headers);
            let parsed = head.parse(&self.buffer).map_err(io::Error::other)?;
            if let httparse::Status::Complete(length) = parsed {
                let headers: Vec<(String, String)> = head
                    .headers
                    .iter()
                    .map(|h| {
                        (
                            h.name.to_owned(),
                            String::from_utf8_lossy(h.value).into_owned(),
                        )
                    })
                    .collect();
                let mut request = Request {
                    method: head.method.unwrap_or_default().to_owned(),
                    target: head.path.unwrap_or_default().to_owned(),
                    headers,
                    body: Vec::new(),
                };
                self.buffer.drain(..length);
                let Some(size) = request
                    .get("content-length")
                    .and_then(|n| n.parse::<usize>().ok())
                else {
                    self.shared
                        .violation("a request without Content-Length".into());
                    self.send(Page::html(411), true, None).await?;
                    return Ok(None);
                };
                if size > self.shared.quirks().max_request_size {
                    // This is how IIS says that a request is too long. It does not wait for it.
                    self.send(Page::html(404), true, None).await?;
                    self.drain(size).await;
                    return Ok(None);
                }
                self.buffer.reserve(size.saturating_sub(self.buffer.len()));
                while self.buffer.len() < size {
                    if self.stream.read_buf(&mut self.buffer).await? == 0 {
                        return Ok(None);
                    }
                }
                let rest = self.buffer.split_off(size);
                request.body = std::mem::replace(&mut self.buffer, rest);
                return Ok(Some(request));
            }
            if self.buffer.len() > 64 * 1024 {
                self.send(Page::html(400), true, None).await?;
                return Ok(None);
            }
            if self.stream.read_buf(&mut self.buffer).await? == 0 {
                return Ok(None);
            }
        }
    }

    /// Swallows what is still coming, so that the answer is not lost with the connection.
    async fn drain(&mut self, mut left: usize) {
        let mut chunk = vec![0; 64 * 1024];
        while left > 0 {
            match self.stream.read(&mut chunk).await {
                Ok(n) if n > 0 => left = left.saturating_sub(n),
                _ => return,
            }
        }
    }

    /// Writes an answer, or only so many bytes of it.
    async fn send(&mut self, page: Page, close: bool, cut: Option<usize>) -> io::Result<Next> {
        let quirks = self.shared.quirks();
        let last = quirks
            .requests_per_connection
            .is_some_and(|n| self.served >= n.max(1));
        let close = close || last;
        let mut out = self.head(&page, close);
        if page.body.len() > 4096 && !quirks.no_chunks {
            out += "Transfer-Encoding: chunked\r\n\r\n";
            let mut out = out.into_bytes();
            // Uneven, so that a character or a tag ends up in two of them.
            for chunk in page.body.chunks(8191) {
                write!(out, "{:x}\r\n", chunk.len())?;
                out.extend_from_slice(chunk);
                out.extend_from_slice(b"\r\n");
            }
            out.extend_from_slice(b"0\r\n\r\n");
            self.write(&out, cut).await?;
        } else {
            out += &format!("Content-Length: {}\r\n\r\n", page.body.len());
            self.write(&[out.as_bytes(), &page.body].concat(), cut)
                .await?;
        }
        Ok(if close || cut.is_some() {
            Next::Close
        } else {
            Next::Request
        })
    }

    async fn write(&mut self, bytes: &[u8], cut: Option<usize>) -> io::Result<()> {
        let end = cut.unwrap_or(bytes.len()).min(bytes.len());
        self.stream.write_all(&bytes[..end]).await?;
        self.stream.flush().await
    }

    fn head(&self, page: &Page, close: bool) -> String {
        let millis = u64::try_from(self.shared.world().now()).unwrap_or_default();
        let date = httpdate::fmt_http_date(UNIX_EPOCH + Duration::from_millis(millis));
        let mut head = format!(
            "HTTP/1.1 {} Something\r\nCache-Control: private\r\nContent-Type: {}\r\nServer: Microsoft-IIS/10.0\r\nDate: {date}\r\n",
            page.status, page.kind
        );
        for (name, value) in &page.headers {
            head += &format!("{name}: {value}\r\n");
        }
        if close {
            head += "Connection: close\r\n";
        }
        head
    }

    async fn answer(&mut self, request: Request) -> io::Result<Next> {
        let quirks = self.shared.quirks();
        if !request.target.eq_ignore_ascii_case(PATH) {
            return self.send(Page::html(404), false, None).await;
        }
        if request.method != "POST" || request.get("host").is_none() {
            self.shared
                .violation(format!("{} instead of POST, or no Host", request.method));
            return self.send(Page::html(400), true, None).await;
        }
        let user = match self.sign_in(&request, &quirks) {
            Ok(user) => {
                if request.get("authorization").is_some() {
                    self.shared.control().sign_ins += 1;
                }
                user
            }
            Err(page) => return self.send(page, false, None).await,
        };
        if quirks.forgets_sign_in {
            self.user = None;
        }
        let envelope = match soap::read(&request.body) {
            Ok(envelope) => envelope,
            Err(what) => {
                self.shared.violation(what.clone());
                return self
                    .fault(&Refused::new("ErrorInvalidRequest", &what), &quirks)
                    .await;
            }
        };
        let trouble = self.note(&request, &envelope);
        let latency = self.shared.control().latency;
        if !latency.is_zero() {
            sleep(latency).await;
        }

        let shared = self.shared.clone();
        let is_stream = envelope.operation() == "GetStreamingEvents";
        let most = if is_stream {
            quirks.max_streams
        } else {
            quirks.max_requests
        };
        let Some(_busy) = Busy::begin(&shared, user, is_stream, most) else {
            shared.violation("too many requests at the same time".into());
            return self
                .fault(
                    &Refused::new("ErrorExceededConnectionCount", "Too many."),
                    &quirks,
                )
                .await;
        };
        let page = |status, code: &str, back_off: Option<u64>| {
            if code.is_empty() {
                let page = Page::html(status);
                return match back_off {
                    Some(wait) => page.with("Retry-After", wait.div_ceil(1000).to_string()),
                    None => page,
                };
            }
            let values = back_off.map(|wait| ("BackOffMilliseconds", wait.to_string()));
            let refused = Refused {
                values: values.into_iter().collect(),
                ..Refused::new(code, "Something is wrong.")
            };
            Page {
                status,
                ..fault_page(&refused, &quirks)
            }
        };
        let mut items = None;
        let mut cut = None;
        let mut instead = None;
        match trouble {
            Some(Trouble::Hold(until)) => until.notified().await,
            Some(Trouble::BreakBefore) => return Ok(Next::Close),
            Some(Trouble::Refuse {
                status,
                code,
                back_off,
            }) => {
                return self.send(page(status, &code, back_off), false, None).await;
            }
            Some(Trouble::RefuseAfter {
                status,
                code,
                back_off,
            }) => instead = Some(page(status, &code, back_off)),
            Some(Trouble::RefuseItems { code, from }) => items = Some((code, from)),
            Some(Trouble::BreakAfter) => cut = Some(0),
            Some(Trouble::BreakWithin(bytes)) => cut = Some(bytes),
            None => {}
        }

        let outcome = envelope.check(&quirks).and_then(|()| {
            shared.change(|world| soap::operate(world, user, &envelope.request, items.as_ref()))
        });
        let reply = match outcome {
            Ok(reply) => reply,
            Err(refused) => {
                if refused.code == "ErrorSchemaValidation" {
                    shared.violation(format!("{}: {}", envelope.operation(), refused.text));
                }
                return self.fault(&refused, &quirks).await;
            }
        };
        if let Some(page) = instead {
            return self.send(page, false, None).await;
        }
        let Reply::Stream {
            subscriptions,
            minutes,
        } = reply
        else {
            let text = xml::envelope(quirks.version, &body(envelope.operation(), &reply));
            return self
                .send(compressed(text, &request, &quirks), false, cut)
                .await;
        };
        let known = request
            .get("cookie")
            .is_some_and(|cookies| cookies.contains(COOKIE));
        if quirks.several_servers && !known {
            shared.violation("the notifications are not asked for where they are".into());
        }
        self.stream(user, &subscriptions, Duration::from_secs(minutes * 60), cut)
            .await
    }

    /// Remembers a request and finds out what is to happen to it.
    fn note(&self, request: &Request, envelope: &Envelope) -> Option<Trouble> {
        let operation = envelope.operation();
        let mut control = self.shared.control();
        control.requests.push(operation.to_owned());
        if let Some(recorded) = &mut control.recorded {
            recorded.push(String::from_utf8_lossy(&request.body).into_owned());
        }
        let action =
            format!("\"http://schemas.microsoft.com/exchange/services/2006/messages/{operation}\"");
        let kind = request.get("content-type").unwrap_or_default();
        if request.get("soapaction") != Some(&action) || !kind.starts_with("text/xml") {
            control.violations.push(format!(
                "{operation} has the wrong SOAPAction or Content-Type"
            ));
        }
        control.trouble(operation)
    }

    async fn fault(&mut self, refused: &Refused, quirks: &Quirks) -> io::Result<Next> {
        self.send(fault_page(refused, quirks), false, None).await
    }

    /// Who asks, or the answer that says how to sign in.
    fn sign_in(&mut self, request: &Request, quirks: &Quirks) -> Result<UserId, Page> {
        let offers = || {
            let page = Page::html(401);
            quirks.offers.iter().fold(page, |page, offer| {
                page.with("WWW-Authenticate", offer.field())
            })
        };
        let Some((scheme, value)) = request
            .get("authorization")
            .map(|a| a.split_once(' ').unwrap_or((a, "")))
        else {
            return self.user.ok_or_else(offers);
        };
        self.user = None;
        let offered = quirks
            .offers
            .iter()
            .any(|offer| offer.field().split(' ').next() == Some(scheme));
        if !offered {
            return Err(offers());
        }
        match scheme {
            "NTLM" => {
                let message = BASE64.decode(value).unwrap_or_default();
                match self.handshake.take() {
                    None => {
                        let nonce = rand::random::<u64>().to_be_bytes();
                        let now = u64::try_from(self.shared.world().now()).unwrap_or_default();
                        let time = (now + 11_644_473_600_000) * 10_000;
                        match Handshake::begin(&message, DOMAIN, "MAIL01", nonce, time) {
                            Ok(handshake) => {
                                let challenge =
                                    format!("NTLM {}", BASE64.encode(&handshake.challenge));
                                self.handshake = Some(handshake);
                                Err(Page::html(401).with("WWW-Authenticate", challenge))
                            }
                            Err(refusal) => {
                                self.shared.violation(format!("NTLM: {refusal:?}"));
                                Err(offers())
                            }
                        }
                    }
                    Some(handshake) => {
                        let user = self.verify(&handshake, &message, request, quirks);
                        self.user = user;
                        user.ok_or_else(offers)
                    }
                }
            }
            "Basic" => {
                let text =
                    String::from_utf8(BASE64.decode(value).unwrap_or_default()).unwrap_or_default();
                let (name, password) = text.split_once(':').unwrap_or_default();
                let (domain, name) = name.split_once('\\').unwrap_or(("", name));
                let mut world = self.shared.world();
                let user = world.user_by_name(domain, name).ok_or_else(offers)?;
                let u = &mut world.users[user];
                let right = u.password == password;
                u.count(right, quirks.lockout)
                    .then_some(user)
                    .ok_or_else(offers)
            }
            "Bearer" => {
                let world = self.shared.world();
                world
                    .users
                    .iter()
                    .position(|user| user.token == value)
                    .ok_or_else(offers)
            }
            _ => Err(offers()),
        }
    }

    fn verify(
        &self,
        handshake: &Handshake,
        message: &[u8],
        request: &Request,
        quirks: &Quirks,
    ) -> Option<UserId> {
        let verdict = || -> Result<Option<UserId>, Refusal> {
            let answer: Response<'_> = Handshake::answer(message)?;
            let host = request.get("host").unwrap_or_default();
            let host = host.rsplit_once(':').map_or(host, |(host, _)| host);
            let mut world = self.shared.world();
            let Some(user) = world.user_by_name(&answer.domain, &answer.user) else {
                return Ok(None);
            };
            let u = &mut world.users[user];
            let verdict = handshake.verify(&answer, &u.password, host, &quirks.protection);
            let accepted = u.count(verdict != Err(Refusal::Password), quirks.lockout);
            verdict.map(|()| accepted.then_some(user))
        };
        verdict().unwrap_or_else(|refusal| {
            if let Refusal::Violation(what) = refusal {
                self.shared.violation(format!("NTLM: {what}"));
            }
            None
        })
    }

    /// Tells what happens until the time is over, the client goes away or somebody stops it.
    async fn stream(
        &mut self,
        user: UserId,
        subscriptions: &[String],
        length: Duration,
        cut: Option<usize>,
    ) -> io::Result<Next> {
        let (shared, quirks) = (self.shared.clone(), self.shared.quirks());
        let generation = shared.control().generation;
        let end = Instant::now() + quirks.stream_length.unwrap_or(length).min(length);
        let document = |content: &str| {
            let message = super::reply::message("GetStreamingEvents", &Ok(content.to_owned()));
            let answer = xml::answer(
                "GetStreamingEventsResponse",
                &format!("<m:ResponseMessages>{message}</m:ResponseMessages>"),
            );
            let text = xml::envelope(quirks.version, &answer);
            format!("{:x}\r\n{text}\r\n", text.len())
        };
        let status = |status: &str| {
            document(&format!(
                "<m:ConnectionStatus>{status}</m:ConnectionStatus>"
            ))
        };
        let head = self.head(&Page::new(200, "text/xml; charset=utf-8", ""), false)
            + "Transfer-Encoding: chunked\r\n\r\n";
        if !quirks.streams_held_back {
            self.write((head + &status("OK")).as_bytes(), cut).await?;
        }
        if cut.is_some() {
            return Ok(Next::Close);
        }
        let mut heartbeat = Instant::now() + quirks.heartbeat;
        loop {
            // Before looking, so that nothing falls in between.
            let news = shared.news.notified();
            tokio::pin!(news);
            news.as_mut().enable();
            let (over, deaf) = {
                let control = shared.control();
                (control.generation != generation, control.deaf_streams)
            };
            if over {
                return Ok(Next::Close);
            }
            let events = shared.world().users[user].take_events(subscriptions);
            match events {
                Err(lost) => {
                    let refused = Refused::new(
                        "ErrorSubscriptionNotFound",
                        "The specified subscription was not found.",
                    );
                    let message = super::reply::message("GetStreamingEvents", &Err(refused));
                    let ids = format!(
                        "<m:ErrorSubscriptionIds><t:SubscriptionId>{lost}</t:SubscriptionId></m:ErrorSubscriptionIds>"
                    );
                    let end = "</m:GetStreamingEventsResponseMessage>";
                    let message = message.replace(end, &format!("{ids}{end}"));
                    let answer = xml::answer(
                        "GetStreamingEventsResponse",
                        &format!("<m:ResponseMessages>{message}</m:ResponseMessages>"),
                    );
                    let text = xml::envelope(quirks.version, &answer);
                    let last = format!("{:x}\r\n{text}\r\n0\r\n\r\n", text.len());
                    self.write(last.as_bytes(), None).await?;
                    return Ok(Next::Request);
                }
                Ok(events) if events.is_empty() || deaf || quirks.streams_held_back => {}
                Ok(events) => {
                    self.write(
                        document(&format!("<m:Notifications>{events}</m:Notifications>"))
                            .as_bytes(),
                        None,
                    )
                    .await?;
                    heartbeat = Instant::now() + quirks.heartbeat;
                    continue;
                }
            }
            tokio::select! {
                () = &mut news => {}
                () = sleep_until(end) => {
                    self.write((status("Closed") + "0\r\n\r\n").as_bytes(), None).await?;
                    return Ok(Next::Request);
                }
                () = sleep_until(heartbeat) => {
                    if !deaf && !quirks.streams_held_back {
                        self.write(status("OK").as_bytes(), None).await?;
                    }
                    heartbeat = Instant::now() + quirks.heartbeat;
                }
                read = self.stream.read_buf(&mut self.buffer) => {
                    if read? == 0 {
                        return Ok(Next::Close);
                    }
                }
            }
        }
    }
}

impl Control {
    /// What is to happen to the next request of this kind.
    fn trouble(&mut self, operation: &str) -> Option<Trouble> {
        let fits = |fault: &Fault| fault.operation.is_empty() || fault.operation == operation;
        for at in 0..self.faults.len() {
            let fault = &mut self.faults[at];
            if !fits(fault) {
                continue;
            }
            if fault.skip > 0 {
                fault.skip -= 1;
                continue;
            }
            fault.times -= 1;
            let trouble = fault.trouble.clone();
            if fault.times == 0 {
                self.faults.remove(at);
            }
            return Some(trouble);
        }
        self.chaos.as_mut().and_then(Chaos::next)
    }
}

impl Offer {
    fn field(self) -> &'static str {
        match self {
            Self::Negotiate => "Negotiate",
            Self::Ntlm => "NTLM",
            Self::Basic => "Basic realm=\"mail.example.org\"",
            Self::Bearer => {
                "Bearer client_id=\"00000002-0000-0ff1-ce00-000000000000\", trusted_issuers=\"00000001-0000-0000-c000-\
                 000000000000@*\", token_types=\"app_asserted_user_v1 service_asserted_app_v1\""
            }
        }
    }
}

fn fault_page(refused: &Refused, quirks: &Quirks) -> Page {
    let values: Vec<(&str, &str)> = refused
        .values
        .iter()
        .map(|(name, value)| (*name, value.as_str()))
        .collect();
    let text = xml::envelope(
        quirks.version,
        &xml::fault(&refused.code, &refused.text, &values),
    );
    Page::new(500, "text/xml; charset=utf-8", text)
}

/// The answer to a request, smaller if the client likes it.
fn compressed(text: String, request: &Request, quirks: &Quirks) -> Page {
    let mut page = Page::new(200, "text/xml; charset=utf-8", text);
    if request.get("x-preferserveraffinity") == Some("true") {
        page = page.with("Set-Cookie", format!("{COOKIE}; path=/; HttpOnly"));
    }
    let wanted = request
        .get("accept-encoding")
        .is_some_and(|all| all.contains("gzip"));
    if wanted && !quirks.no_gzip && page.body.len() > 1024 {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        if encoder.write_all(&page.body).is_ok()
            && let Ok(body) = encoder.finish()
        {
            page.body = body;
            return page.with("Content-Encoding", "gzip");
        }
    }
    page
}
