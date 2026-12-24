//! A small internet inside the test: names, certificates, web and mail servers. It is reached through
//! a SOCKS5 proxy, so the code under test uses real names and real ports. Everything that reaches a
//! server is written down.

#![allow(dead_code, reason = "every test binary uses another part of this")]

pub mod oauth;

use async_trait::async_trait;
use pr_discover::{Dns, Mx, Srv};
use pr_net::{NetContext, NetOptions, Proxy};
use pr_types::{Error, Result, api::ProxyKind};
use rcgen::{CertificateParams, DnType, IsCa, Issuer, KeyPair};
use rustls::{ServerConfig, crypto::aws_lc_rs, pki_types::PrivateKeyDer};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{
        AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
        DuplexStream,
    },
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::{Instant, sleep, sleep_until},
};
use tokio_rustls::TlsAcceptor;

pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
type Stream = BufReader<Box<dyn Io>>;

#[derive(Clone)]
pub struct World(Arc<Inner>);

struct Inner {
    issuer: Issuer<'static, KeyPair>,
    roots: Mutex<Vec<rustls::pki_types::CertificateDer<'static>>>,
    /// The last one that fits counts.
    servers: Mutex<Vec<Server>>,
    certificates: Mutex<HashMap<(String, Certificate), TlsAcceptor>>,
    records: Mutex<Vec<(String, Record)>>,
    /// What servers have heard, one entry for each request or line.
    heard: Mutex<Vec<Heard>>,
    questions: Mutex<Vec<String>>,
    /// Where somebody wanted to connect to, whether there is a server or not.
    attempts: Mutex<Vec<(String, u16)>>,
    dns: Mutex<DnsMood>,
    round_trip: Mutex<Duration>,
}

#[derive(Clone)]
struct Server {
    /// `*.example.com` stands for everything below.
    host: String,
    port: u16,
    certificate: Certificate,
    kind: Kind,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Certificate {
    Valid,
    SelfSigned,
    Expired,
    /// Valid, but for this name.
    For(String),
    /// Valid for all of these. It is the same one everywhere.
    Shared(&'static [&'static str]),
}

type Page = Arc<dyn Fn(&Request) -> Reply + Send + Sync>;

#[derive(Clone)]
enum Kind {
    Web(Page),
    Mail(Mail),
    /// Accepts and says nothing.
    Silent,
    /// Says this, without any encryption, and then nothing.
    Says(String),
    /// A real server on this port of this computer.
    Real(u16),
}

/// A mail server that knows as much as a client needs to sign in.
#[derive(Clone)]
pub struct Mail {
    pub speaks: Speaks,
    pub start_tls: bool,
    /// Without it, STARTTLS is refused.
    pub agrees: bool,
    /// What it says about signing in: capabilities for IMAP, mechanisms for the others.
    pub offers: String,
    pub accepts: Accepts,
    /// Before each answer.
    pub delay: Duration,
}

/// What happens to a name and a password or token.
type Accepts = Arc<dyn Fn(&str, &str) -> Verdict + Send + Sync>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Speaks {
    Imap,
    Pop3,
    Smtp,
    Sieve,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Yes,
    No,
    Busy,
}

impl Mail {
    pub fn new(speaks: Speaks, offers: &str) -> Self {
        let accepts = |_: &str, password: &str| {
            if password == "secret" {
                Verdict::Yes
            } else {
                Verdict::No
            }
        };
        Self {
            speaks,
            start_tls: false,
            agrees: true,
            offers: offers.to_owned(),
            accepts: Arc::new(accepts),
            delay: Duration::ZERO,
        }
    }

    pub fn start_tls(mut self) -> Self {
        self.start_tls = true;
        self
    }

    pub fn without_encryption(mut self) -> Self {
        self.start_tls = true;
        self.agrees = false;
        self
    }

    pub fn accepts(
        mut self,
        accepts: impl Fn(&str, &str) -> Verdict + Send + Sync + 'static,
    ) -> Self {
        self.accepts = Arc::new(accepts);
        self
    }

    pub fn slow(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
    pub host: String,
    pub port: u16,
    /// A request line or a command.
    pub line: String,
    /// The headers and body of a request.
    pub rest: String,
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub host: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub headers: HashMap<String, String>,
    pub body: String,
}

impl Request {
    /// The body as a form.
    pub fn form(&self) -> HashMap<String, String> {
        url::form_urlencoded::parse(self.body.as_bytes())
            .into_owned()
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
    pub delay: Duration,
    /// Hangs up before the answer.
    pub lost: bool,
}

impl Reply {
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: body.into(),
            delay: Duration::ZERO,
            lost: false,
        }
    }

    pub fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self::new(200, body)
    }

    pub fn json(status: u16, body: serde_json::Value) -> Self {
        Self::new(status, body.to_string()).with("Content-Type", "application/json")
    }

    pub fn not_found() -> Self {
        Self::new(404, "")
    }

    pub fn redirect(to: &str) -> Self {
        Self::new(302, "").with("Location", to)
    }

    pub fn sign_in(how: &str) -> Self {
        Self::new(401, "").with("WWW-Authenticate", how)
    }

    pub fn with(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.headers.push((name, value.into()));
        self
    }

    pub fn after(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub fn lost() -> Self {
        Self {
            lost: true,
            ..Self::new(500, "")
        }
    }
}

#[derive(Clone, Debug)]
enum Record {
    Mx(Mx),
    Srv(Srv),
    Txt(String),
    Cname(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DnsMood {
    Answers,
    /// After web and mail servers have had their say.
    Slow,
    Hangs,
    /// Nobody can be asked.
    Fails,
    /// Like the one of the system: it does not use the proxy.
    GoesAroundProxy,
}

impl World {
    pub fn new() -> Self {
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params
            .distinguished_name
            .push(DnType::CommonName, "Test Authority");
        params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let key = KeyPair::generate().unwrap();
        let root = params.self_signed(&key).unwrap().der().clone();
        Self(Arc::new(Inner {
            issuer: Issuer::new(params, key),
            roots: Mutex::new(vec![root]),
            servers: Mutex::default(),
            certificates: Mutex::default(),
            records: Mutex::default(),
            heard: Mutex::default(),
            questions: Mutex::default(),
            attempts: Mutex::default(),
            dns: Mutex::new(DnsMood::Answers),
            round_trip: Mutex::default(),
        }))
    }

    /// Connections that all lead into this world.
    pub async fn net(&self) -> NetContext {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let world = self.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let world = world.clone();
                // A client that goes away is not a failure of the test.
                tokio::spawn(async move { world.proxy(stream).await.ok() });
            }
        });
        NetContext::new(NetOptions {
            proxy: Some(Proxy::new(ProxyKind::Socks5, "127.0.0.1", port).unwrap()),
            extra_roots: self.0.roots.lock().unwrap().clone(),
            ..NetOptions::default()
        })
        .unwrap()
    }

    // Setting it up

    fn add(&self, host: &str, port: u16, kind: Kind) -> &Self {
        let server = Server {
            host: host.to_owned(),
            port,
            certificate: Certificate::Valid,
            kind,
        };
        self.0.servers.lock().unwrap().push(server);
        self
    }

    pub fn web(
        &self,
        host: &str,
        page: impl Fn(&Request) -> Reply + Send + Sync + 'static,
    ) -> &Self {
        self.add(host, 443, Kind::Web(Arc::new(page)))
    }

    /// One page, and "404 Not Found" for all others.
    pub fn page(&self, host: &str, path: &str, body: &str) -> &Self {
        let (path, body) = (path.to_owned(), body.to_owned());
        self.web(host, move |r| {
            if r.path == path {
                Reply::ok(body.clone())
            } else {
                Reply::not_found()
            }
        })
    }

    pub fn mail(&self, host: &str, port: u16, mail: Mail) -> &Self {
        self.add(host, port, Kind::Mail(mail))
    }

    /// IMAP and SMTP on the usual ports.
    pub fn mailbox(&self, imap: &str, smtp: &str) -> &Self {
        self.mail(
            imap,
            993,
            Mail::new(Speaks::Imap, "IMAP4rev1 AUTH=PLAIN IDLE"),
        );
        self.mail(smtp, 465, Mail::new(Speaks::Smtp, "PLAIN LOGIN"))
    }

    pub fn silent(&self, host: &str, port: u16) -> &Self {
        self.add(host, port, Kind::Silent)
    }

    pub fn says(&self, host: &str, port: u16, text: &str) -> &Self {
        self.add(host, port, Kind::Says(text.to_owned()))
    }

    /// A real server that runs on another port of this computer.
    pub fn real(&self, host: &str, port: u16, is_at: u16) -> &Self {
        self.add(host, port, Kind::Real(is_at))
    }

    /// Another authority whose certificates count.
    pub fn trust(&self, root: &[u8]) -> &Self {
        self.0.roots.lock().unwrap().push(root.to_vec().into());
        self
    }

    /// Changes the certificate of the server added last.
    pub fn with_certificate(&self, certificate: Certificate) -> &Self {
        self.0
            .servers
            .lock()
            .unwrap()
            .last_mut()
            .unwrap()
            .certificate = certificate;
        self
    }

    pub fn mx(&self, domain: &str, preference: u16, host: &str) -> &Self {
        self.record(
            domain,
            Record::Mx(Mx {
                preference,
                host: host.to_owned(),
            }),
        )
    }

    pub fn srv(&self, name: &str, priority: u16, host: &str, port: u16) -> &Self {
        self.record(
            name,
            Record::Srv(Srv {
                priority,
                weight: 0,
                port,
                host: host.to_owned(),
            }),
        )
    }

    pub fn txt(&self, name: &str, text: &str) -> &Self {
        self.record(name, Record::Txt(text.to_owned()))
    }

    pub fn cname(&self, name: &str, target: &str) -> &Self {
        self.record(name, Record::Cname(target.to_owned()))
    }

    fn record(&self, name: &str, record: Record) -> &Self {
        self.0
            .records
            .lock()
            .unwrap()
            .push((name.to_owned(), record));
        self
    }

    /// Everything is as far away as if a question and its answer took this long. Looking up a name and
    /// connecting are such questions.
    pub fn far_away(&self, round_trip: Duration) -> &Self {
        *self.0.round_trip.lock().unwrap() = round_trip;
        self
    }

    pub fn dns_mood(&self, mood: DnsMood) -> &Self {
        *self.0.dns.lock().unwrap() = mood;
        self
    }

    // Looking at it afterwards

    pub fn heard(&self) -> Vec<Heard> {
        self.0.heard.lock().unwrap().clone()
    }

    /// Everything that reached servers outside `domain`, in one text.
    pub fn heard_outside(&self, domain: &str) -> String {
        let below = format!(".{domain}");
        let outside = |h: &&Heard| h.host != domain && !h.host.ends_with(&below);
        self.heard()
            .iter()
            .filter(outside)
            .map(|h| format!("{h:?}\n"))
            .collect()
    }

    pub fn questions(&self) -> Vec<String> {
        self.0.questions.lock().unwrap().clone()
    }

    pub fn attempts(&self) -> Vec<(String, u16)> {
        self.0.attempts.lock().unwrap().clone()
    }

    pub fn forget(&self) {
        self.0.heard.lock().unwrap().clear();
        self.0.attempts.lock().unwrap().clear();
        self.0.questions.lock().unwrap().clear();
    }

    // Running it

    /// SOCKS5 without a login.
    async fn proxy(&self, mut stream: TcpStream) -> std::io::Result<()> {
        let mut head = [0; 2];
        stream.read_exact(&mut head).await?;
        let mut methods = vec![0; head[1].into()];
        stream.read_exact(&mut methods).await?;
        stream.write_all(&[5, 0]).await?;
        let mut request = [0; 4];
        stream.read_exact(&mut request).await?;
        assert_eq!(
            request[3], 3,
            "names must not be looked up before they reach the proxy"
        );
        let length = stream.read_u8().await?;
        let mut host = vec![0; length.into()];
        stream.read_exact(&mut host).await?;
        let host = String::from_utf8(host).unwrap();
        let port = stream.read_u16().await?;
        self.0.attempts.lock().unwrap().push((host.clone(), port));
        let fits = |s: &Server| match s.host.strip_prefix('*') {
            Some(below) => host.ends_with(below),
            None => s.host == host,
        };
        let found = {
            let servers = self.0.servers.lock().unwrap();
            let found = servers
                .iter()
                .rev()
                .find(|s| fits(s) && s.port == port)
                .cloned();
            found.ok_or_else(|| servers.iter().any(fits))
        };
        let round_trip = *self.0.round_trip.lock().unwrap();
        let trips = if matches!(found, Err(false)) { 1 } else { 2 };
        sleep(round_trip * trips).await;
        let answer = match found {
            Ok(_) => 0,
            // The port is closed, or there is no such name.
            Err(true) => 5,
            Err(false) => 4,
        };
        stream
            .write_all(&[5, answer, 0, 1, 0, 0, 0, 0, 0, 0])
            .await?;
        if let Ok(server) = found {
            let stream: Box<dyn Io> = if round_trip.is_zero() {
                Box::new(stream)
            } else {
                Box::new(delayed(stream, round_trip / 2))
            };
            self.serve(stream, &host, &server).await?;
        }
        Ok(())
    }

    async fn serve(&self, stream: Box<dyn Io>, host: &str, server: &Server) -> std::io::Result<()> {
        let tls = async |stream: Box<dyn Io>| -> std::io::Result<Stream> {
            let stream: Box<dyn Io> = Box::new(
                self.acceptor(host, &server.certificate)
                    .accept(stream)
                    .await?,
            );
            Ok(BufReader::new(stream))
        };
        match &server.kind {
            Kind::Web(page) => {
                let mut stream = tls(stream).await?;
                while self.answer(&mut stream, host, server.port, page).await? {}
            }
            Kind::Mail(mail) => {
                let mut stream = if mail.start_tls {
                    let mut plain: Stream = BufReader::new(stream);
                    if !self.before_tls(&mut plain, host, server.port, mail).await? {
                        return Ok(());
                    }
                    tls(plain.into_inner()).await?
                } else {
                    tls(stream).await?
                };
                self.talk(&mut stream, host, server.port, mail).await?;
            }
            Kind::Real(port) => {
                let (mut stream, mut server) =
                    (stream, TcpStream::connect(("127.0.0.1", *port)).await?);
                tokio::io::copy_bidirectional(&mut stream, &mut server).await?;
            }
            Kind::Silent => std::future::pending().await,
            Kind::Says(text) => {
                let mut stream = stream;
                stream.write_all(text.as_bytes()).await?;
                std::future::pending::<()>().await;
            }
        }
        Ok(())
    }

    fn acceptor(&self, host: &str, certificate: &Certificate) -> TlsAcceptor {
        let mut made = self.0.certificates.lock().unwrap();
        let make = || {
            let names = match certificate {
                Certificate::For(name) => vec![name.clone()],
                Certificate::Shared(names) => names.iter().map(|n| (*n).to_owned()).collect(),
                _ => vec![host.to_owned()],
            };
            let mut params = CertificateParams::new(names).unwrap();
            if *certificate == Certificate::Expired {
                params.not_before = rcgen::date_time_ymd(2020, 1, 1);
                params.not_after = rcgen::date_time_ymd(2021, 1, 1);
            }
            let key = KeyPair::generate().unwrap();
            let leaf = match certificate {
                Certificate::SelfSigned => params.self_signed(&key),
                _ => params.signed_by(&key, &self.0.issuer),
            };
            let config =
                ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
                    .with_safe_default_protocol_versions()
                    .unwrap()
                    .with_no_client_auth()
                    .with_single_cert(
                        vec![leaf.unwrap().der().clone()],
                        PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
                    );
            TlsAcceptor::from(Arc::new(config.unwrap()))
        };
        let owner = if matches!(certificate, Certificate::Shared(_)) {
            ""
        } else {
            host
        };
        made.entry((owner.to_owned(), certificate.clone()))
            .or_insert_with(make)
            .clone()
    }

    fn write_down(&self, host: &str, port: u16, line: &str, rest: &str) {
        let heard = Heard {
            host: host.to_owned(),
            port,
            line: line.to_owned(),
            rest: rest.to_owned(),
        };
        self.0.heard.lock().unwrap().push(heard);
    }

    /// One request. `false` when there are no more.
    async fn answer(
        &self,
        stream: &mut Stream,
        host: &str,
        port: u16,
        page: &Page,
    ) -> std::io::Result<bool> {
        let Some(first) = line(stream).await? else {
            return Ok(false);
        };
        let (mut headers, mut head) = (HashMap::new(), String::new());
        while let Some(text) = line(stream).await?.filter(|l| !l.is_empty()) {
            let (name, value) = text.split_once(':').unwrap();
            headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
            head.push_str(&format!("{text}\n"));
        }
        let length = headers
            .get("content-length")
            .map_or(0, |l| l.parse().unwrap());
        let mut body = vec![0; length];
        stream.read_exact(&mut body).await?;
        let body = String::from_utf8(body).unwrap();
        self.write_down(host, port, &first, &format!("{head}\n{body}"));
        let mut words = first.split(' ');
        let (method, target) = (words.next().unwrap(), words.next().unwrap());
        let url = url::Url::parse(&format!("https://{host}{target}")).unwrap();
        let reply = page(&Request {
            method: method.to_owned(),
            host: host.to_owned(),
            path: url.path().to_owned(),
            query: url.query_pairs().into_owned().collect(),
            headers,
            body,
        });
        sleep(reply.delay).await;
        if reply.lost {
            return Ok(false);
        }
        let mut answer = format!(
            "HTTP/1.1 {} X\r\nContent-Length: {}\r\n",
            reply.status,
            reply.body.len()
        );
        for (name, value) in &reply.headers {
            answer.push_str(&format!("{name}: {value}\r\n"));
        }
        answer.push_str("\r\n");
        stream.write_all(answer.as_bytes()).await?;
        stream.write_all(&reply.body).await?;
        stream.flush().await?;
        Ok(true)
    }

    /// Up to the point where encryption starts. `false` if it never does. What is said until then may
    /// come from anybody, and here it does.
    async fn before_tls(
        &self,
        stream: &mut Stream,
        host: &str,
        port: u16,
        mail: &Mail,
    ) -> std::io::Result<bool> {
        let forged = Mail {
            offers: "IMAP4rev1 LOGINDISABLED AUTH=XOAUTH2 XOAUTH2".into(),
            ..mail.clone()
        };
        sleep(mail.delay).await;
        stream.write_all(forged.greeting(false).as_bytes()).await?;
        while let Some(text) = line(stream).await? {
            self.write_down(host, port, &text, "");
            let (yes, no) = match mail.speaks {
                Speaks::Imap => ("a OK go\r\n", "a BAD no\r\n"),
                Speaks::Pop3 => ("+OK go\r\n", "-ERR no\r\n"),
                Speaks::Smtp => ("220 go\r\n", "502 no\r\n"),
                Speaks::Sieve => ("OK\r\n", "NO\r\n"),
            };
            if text.contains("STARTTLS") || text == "STLS" {
                stream
                    .write_all(if mail.agrees { yes } else { no }.as_bytes())
                    .await?;
                if mail.agrees {
                    return Ok(true);
                }
            } else {
                stream.write_all(forged.reply(&text).as_bytes()).await?;
            }
        }
        Ok(false)
    }

    async fn talk(
        &self,
        stream: &mut Stream,
        host: &str,
        port: u16,
        mail: &Mail,
    ) -> std::io::Result<()> {
        // After STARTTLS there is a new greeting only with ManageSieve.
        if !mail.start_tls || mail.speaks == Speaks::Sieve {
            sleep(mail.delay).await;
            stream.write_all(mail.greeting(true).as_bytes()).await?;
        }
        let mut user = String::new();
        while let Some(text) = line(stream).await? {
            self.write_down(host, port, &text, "");
            sleep(mail.delay).await;
            let upper = text.to_ascii_uppercase();
            let ask = if mail.speaks == Speaks::Smtp {
                "334 \r\n"
            } else {
                "+ \r\n"
            };
            let login = if upper.contains("AUTH PLAIN") || upper.contains("AUTHENTICATE PLAIN") {
                stream.write_all(ask.as_bytes()).await?;
                let answer = line(stream).await?.unwrap_or_default();
                let answer = String::from_utf8(base64(&answer)).unwrap();
                let mut parts = answer.split('\0').skip(1).map(str::to_owned);
                Some((parts.next().unwrap(), parts.next().unwrap()))
            } else if upper.contains("AUTH XOAUTH2") || upper.contains("AUTHENTICATE XOAUTH2") {
                stream.write_all(ask.as_bytes()).await?;
                let answer = line(stream).await?.unwrap_or_default();
                let answer = String::from_utf8(base64(&answer)).unwrap();
                let (user, token) = answer.split_once('\u{1}').unwrap();
                let token = token
                    .trim_start_matches("auth=Bearer ")
                    .trim_end_matches('\u{1}');
                Some((
                    user.trim_start_matches("user=").to_owned(),
                    token.to_owned(),
                ))
            } else if let Some(name) = text.strip_prefix("USER ") {
                name.clone_into(&mut user);
                stream.write_all(b"+OK\r\n").await?;
                continue;
            } else {
                text.strip_prefix("PASS ")
                    .map(|password| (user.clone(), password.to_owned()))
            };
            let answer = match login {
                Some((user, password)) => {
                    self.write_down(host, port, "signs in", &format!("{user} {password}"));
                    mail.verdict((mail.accepts)(&user, &password)).to_owned()
                }
                None => mail.reply(&text),
            };
            stream.write_all(answer.as_bytes()).await?;
            if upper.contains("QUIT") || upper.contains("LOGOUT") {
                break;
            }
        }
        Ok(())
    }
}

impl Mail {
    fn greeting(&self, encrypted: bool) -> String {
        match self.speaks {
            Speaks::Imap => "* OK ready\r\n".into(),
            Speaks::Pop3 => "+OK ready\r\n".into(),
            Speaks::Smtp => "220 mail ESMTP\r\n".into(),
            Speaks::Sieve => {
                let more = if encrypted { "" } else { "\"STARTTLS\"\r\n" };
                format!(
                    "\"IMPLEMENTATION\" \"x\"\r\n\"SASL\" \"{}\"\r\n{more}OK\r\n",
                    self.offers
                )
            }
        }
    }

    fn reply(&self, command: &str) -> String {
        let command = command.to_ascii_uppercase();
        let tag = command
            .split(' ')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        match self.speaks {
            Speaks::Imap if command.contains("CAPABILITY") => {
                format!("* CAPABILITY {}\r\n{tag} OK done\r\n", self.offers)
            }
            Speaks::Imap if command.contains("LOGOUT") => format!("* BYE\r\n{tag} OK\r\n"),
            Speaks::Imap => format!("{tag} NO what\r\n"),
            Speaks::Pop3 if command == "CAPA" => {
                format!("+OK\r\nSASL {}\r\nUSER\r\n.\r\n", self.offers)
            }
            Speaks::Pop3 if command == "QUIT" => "+OK\r\n".into(),
            Speaks::Pop3 => "-ERR what\r\n".into(),
            Speaks::Smtp if command.starts_with("EHLO") && self.offers.is_empty() => {
                "250 mail\r\n".into()
            }
            Speaks::Smtp if command.starts_with("EHLO") => {
                format!("250-mail\r\n250 AUTH {}\r\n", self.offers)
            }
            Speaks::Smtp if command == "QUIT" => "221 bye\r\n".into(),
            Speaks::Smtp => "535 what\r\n".into(),
            Speaks::Sieve => "NO\r\n".into(),
        }
    }

    fn verdict(&self, verdict: Verdict) -> &'static str {
        match (self.speaks, verdict) {
            (Speaks::Imap, Verdict::Yes) => "c OK in\r\n",
            (Speaks::Imap, Verdict::No) => "c NO [AUTHENTICATIONFAILED] no\r\n",
            (Speaks::Imap, Verdict::Busy) => "c NO [UNAVAILABLE] later\r\n",
            (Speaks::Pop3, Verdict::Yes) => "+OK in\r\n",
            (Speaks::Pop3, Verdict::No) => "-ERR [AUTH] no\r\n",
            (Speaks::Pop3, Verdict::Busy) => "-ERR [SYS/TEMP] later\r\n",
            (_, Verdict::Yes) => "235 in\r\n",
            (_, Verdict::No) => "535 no\r\n",
            (_, Verdict::Busy) => "454 later\r\n",
        }
    }
}

/// The same connection, on which everything arrives this much later.
fn delayed(stream: TcpStream, by: Duration) -> DuplexStream {
    async fn carry(
        mut from: impl AsyncRead + Unpin,
        mut to: impl AsyncWrite + Unpin,
        by: Duration,
    ) -> std::io::Result<()> {
        let (send, mut on_its_way) = mpsc::unbounded_channel();
        let reading = async move {
            let mut chunk = vec![0; 16 * 1024];
            while let Ok(n @ 1..) = from.read(&mut chunk).await {
                if send
                    .send((Instant::now() + by, chunk[..n].to_vec()))
                    .is_err()
                {
                    break;
                }
            }
        };
        let writing = async move {
            while let Some((arrives, data)) = on_its_way.recv().await {
                sleep_until(arrives).await;
                to.write_all(&data).await?;
            }
            to.shutdown().await
        };
        tokio::join!(reading, writing).1
    }
    let (near, far) = tokio::io::duplex(64 * 1024);
    let (from_client, to_client) = stream.into_split();
    let (from_server, to_server) = tokio::io::split(near);
    tokio::spawn(carry(from_client, to_server, by));
    tokio::spawn(carry(from_server, to_client, by));
    far
}

async fn line(stream: &mut Stream) -> std::io::Result<Option<String>> {
    let mut text = String::new();
    let n = stream.read_line(&mut text).await?;
    Ok((n > 0).then(|| text.trim_end_matches(['\r', '\n']).to_owned()))
}

fn base64(text: &str) -> Vec<u8> {
    use ::base64::{Engine as _, prelude::BASE64_STANDARD};
    BASE64_STANDARD.decode(text).unwrap()
}

#[async_trait]
impl Dns for World {
    async fn mx(&self, domain: &str) -> Result<Vec<Mx>> {
        let found = self.look_up("MX", domain).await?;
        Ok(found
            .into_iter()
            .filter_map(|r| {
                if let Record::Mx(mx) = r {
                    Some(mx)
                } else {
                    None
                }
            })
            .collect())
    }

    async fn srv(&self, name: &str) -> Result<Vec<Srv>> {
        let found = self.look_up("SRV", name).await?;
        Ok(found
            .into_iter()
            .filter_map(|r| {
                if let Record::Srv(srv) = r {
                    Some(srv)
                } else {
                    None
                }
            })
            .collect())
    }

    async fn txt(&self, name: &str) -> Result<Vec<String>> {
        let found = self.look_up("TXT", name).await?;
        Ok(found
            .into_iter()
            .filter_map(|r| {
                if let Record::Txt(txt) = r {
                    Some(txt)
                } else {
                    None
                }
            })
            .collect())
    }

    async fn cname(&self, name: &str) -> Result<Option<String>> {
        let found = self.look_up("CNAME", name).await?;
        Ok(found.into_iter().find_map(|r| {
            if let Record::Cname(target) = r {
                Some(target)
            } else {
                None
            }
        }))
    }

    fn goes_around_proxy(&self) -> bool {
        *self.0.dns.lock().unwrap() == DnsMood::GoesAroundProxy
    }
}

impl World {
    async fn look_up(&self, kind: &str, name: &str) -> Result<Vec<Record>> {
        self.0
            .questions
            .lock()
            .unwrap()
            .push(format!("{kind} {name}"));
        let mood = *self.0.dns.lock().unwrap();
        let round_trip = *self.0.round_trip.lock().unwrap();
        sleep(round_trip).await;
        if mood == DnsMood::Slow {
            sleep(Duration::from_millis(200)).await;
        }
        match mood {
            DnsMood::Hangs => std::future::pending().await,
            DnsMood::Fails => Err(Error::network("nobody there")),
            DnsMood::Answers | DnsMood::Slow | DnsMood::GoesAroundProxy => {
                let records = self.0.records.lock().unwrap();
                Ok(records
                    .iter()
                    .filter(|(n, _)| n == name)
                    .map(|(_, r)| r.clone())
                    .collect())
            }
        }
    }
}
