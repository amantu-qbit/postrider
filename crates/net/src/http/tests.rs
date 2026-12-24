use super::*;
use crate::{
    CertificateException,
    context::Shared,
    testing::{Authority, FakeProxy, Identity, acceptor_with, listen, listen_on, self_signed},
};
use pr_types::ErrorKind;
use std::{
    collections::HashMap,
    net::Ipv4Addr,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, BufReader};
use tokio_rustls::TlsAcceptor;

// --- A web server ---

#[derive(Debug, Clone)]
struct Request {
    /// Method and path.
    line: String,
    /// With names in lower case.
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

/// Answers every request with whatever `respond` makes of it, and keeps a record.
#[derive(Clone)]
struct Server {
    port: u16,
    requests: Arc<Mutex<Vec<Request>>>,
    connections: Arc<AtomicUsize>,
    /// How many of them continued an earlier TLS session.
    resumed: Arc<AtomicUsize>,
}

type Respond = Arc<dyn Fn(&Request) -> Vec<u8> + Send + Sync>;

impl Server {
    async fn start(
        tls: Option<&Identity>,
        respond: impl Fn(&Request) -> Vec<u8> + Send + Sync + 'static,
    ) -> Self {
        Self::on(Ipv4Addr::LOCALHOST, tls, respond).await
    }

    async fn on(
        ip: Ipv4Addr,
        tls: Option<&Identity>,
        respond: impl Fn(&Request) -> Vec<u8> + Send + Sync + 'static,
    ) -> Self {
        let acceptor =
            tls.map(|identity| acceptor_with(identity, rustls::ALL_VERSIONS, &["http/1.1"]));
        let mut this = Self {
            port: 0,
            requests: Arc::default(),
            connections: Arc::default(),
            resumed: Arc::default(),
        };
        let respond: Respond = Arc::new(respond);
        let server = this.clone();
        this.port = listen_on(ip, move |stream| {
            let (server, acceptor, respond) = (server.clone(), acceptor.clone(), respond.clone());
            async move {
                server.connections.fetch_add(1, Ordering::Relaxed);
                server.accept(stream, acceptor, respond).await;
            }
        })
        .await;
        this
    }

    async fn accept(
        &self,
        stream: tokio::net::TcpStream,
        acceptor: Option<TlsAcceptor>,
        respond: Respond,
    ) {
        match acceptor {
            Some(acceptor) => {
                if let Ok(stream) = acceptor.accept(stream).await {
                    if stream.get_ref().1.handshake_kind() == Some(rustls::HandshakeKind::Resumed) {
                        self.resumed.fetch_add(1, Ordering::Relaxed);
                    }
                    let _ = self.serve(stream, respond).await;
                }
            }
            None => drop(self.serve(stream, respond).await),
        }
    }

    async fn serve<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: S,
        respond: Respond,
    ) -> io::Result<()> {
        let mut stream = BufReader::new(stream);
        loop {
            let mut line = String::new();
            if stream.read_line(&mut line).await? == 0 {
                return Ok(());
            }
            let mut headers = HashMap::new();
            loop {
                let mut header = String::new();
                stream.read_line(&mut header).await?;
                let Some((name, value)) = header.trim_end().split_once(": ") else {
                    break;
                };
                headers.insert(name.to_ascii_lowercase(), value.to_owned());
            }
            let mut body = vec![
                0;
                headers
                    .get("content-length")
                    .map_or(0, |n| n.parse().unwrap())
            ];
            stream.read_exact(&mut body).await?;
            let line = line.trim_end().trim_end_matches(" HTTP/1.1").to_owned();
            let request = Request {
                line,
                headers,
                body,
            };
            let response = respond(&request);
            self.requests.lock().unwrap().push(request);
            stream.write_all(&response).await?;
            stream.flush().await?;
            let head = String::from_utf8_lossy(&response);
            if !head.starts_with("HTTP/1.1") || head.contains("\r\nConnection: close\r\n") {
                return Ok(());
            }
        }
    }

    fn lines(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.line.clone())
            .collect()
    }

    fn last(&self) -> Request {
        self.requests.lock().unwrap().last().unwrap().clone()
    }

    fn connections(&self) -> usize {
        self.connections.load(Ordering::Relaxed)
    }

    fn url(&self, host: &str, path: &str) -> String {
        format!("https://{host}:{}{path}", self.port)
    }
}

/// Answers and hangs up, so that the next request needs a new connection.
fn ok_and_close(body: &str) -> Vec<u8> {
    let length = body.len();
    format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}")
        .into_bytes()
}

fn ok(body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn redirect(status: u16, to: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status} Go\r\nLocation: {to}\r\nContent-Length: 0\r\nSet-Cookie: id=1\r\n\r\n"
    )
    .into_bytes()
}

// --- A context for tests ---

struct Setup {
    roots: Vec<rustls::pki_types::CertificateDer<'static>>,
    exceptions: Vec<CertificateException>,
    proxy: Option<Proxy>,
    silence: Duration,
    names: Vec<(&'static str, Vec<IpAddr>)>,
    counts_as_global: Vec<IpAddr>,
}

impl Setup {
    fn trusting(ca: &Authority) -> Self {
        Self {
            roots: vec![ca.root.clone()],
            exceptions: Vec::new(),
            proxy: None,
            silence: Duration::from_secs(5),
            names: Vec::new(),
            counts_as_global: Vec::new(),
        }
    }

    fn name(mut self, name: &'static str, addresses: &[&str]) -> Self {
        self.names
            .push((name, addresses.iter().map(|a| a.parse().unwrap()).collect()));
        self
    }

    fn global(mut self, address: &str) -> Self {
        self.counts_as_global.push(address.parse().unwrap());
        self
    }

    /// Several entries for one name are used up one after the other, as if DNS had changed.
    fn net(self) -> NetContext {
        let names = Mutex::new(self.names);
        let lookup: Lookup = Arc::new(move |name| {
            let mut names = names.lock().unwrap();
            let at = names.iter().position(|(n, _)| *n == name);
            let last = names.iter().filter(|(n, _)| *n == name).count() == 1;
            let found = match at {
                Some(at) if last => names[at].1.clone(),
                Some(at) => names.remove(at).1,
                None => Vec::new(),
            };
            Box::pin(async move { found.into_iter().map(|ip| SocketAddr::new(ip, 0)).collect() })
        });
        let tls = Tls::new(
            self.exceptions.into_iter().collect(),
            self.roots,
            self.proxy.is_some(),
        )
        .unwrap();
        let connect = Duration::from_secs(5);
        let rules = Rules {
            counts_as_global: self.counts_as_global,
        };
        let mut http = Clients::with(
            &tls,
            self.proxy.as_ref(),
            connect,
            self.silence,
            lookup,
            rules,
        )
        .unwrap();
        http.public_timeout = Duration::from_millis(1500);
        let shared = Shared {
            tls,
            proxy: self.proxy,
            connect_timeout: connect,
            io_timeout: self.silence,
            http,
        };
        NetContext(Arc::new(shared))
    }
}

async fn get(client: &Client, url: &str) -> Result<Response> {
    client
        .get(url)
        .bearer_auth("secret-token")
        .send()
        .await
        .map_err(error)
}

fn kind<T>(result: Result<T>) -> ErrorKind {
    match result {
        Ok(_) => panic!("must fail"),
        Err(e) => e.kind,
    }
}

const LOCAL: &str = "127.0.0.1";

// --- Redirects ---

#[tokio::test]
async fn credentials_never_reach_another_origin() {
    let ca = Authority::new();
    let identity = ca.issue(&["one.test", "two.test"]);
    let other = Server::start(Some(&identity), |_| ok("stolen")).await;
    let away = other.url("two.test", "/steal");
    let server = Server::start(Some(&identity), move |r| {
        match r.line.split(' ').nth(1).unwrap() {
            "/within" => redirect(302, "/final"),
            "/absolute" => redirect(301, &format!("https://{}/final", r.headers["host"])),
            "/moved" => redirect(307, "/final"),
            "/away" => redirect(307, &away),
            "/away-later" => redirect(302, "/away"),
            "/other-name" => redirect(
                302,
                &format!(
                    "https://two.test:{}/x",
                    r.headers["host"].split(':').nth(1).unwrap()
                ),
            ),
            "/plain" => redirect(302, "http://one.test/x"),
            _ => ok("here"),
        }
    })
    .await;
    let net = Setup::trusting(&ca)
        .name("one.test", &[LOCAL])
        .name("two.test", &[LOCAL])
        .net();
    for client in [
        net.http(),
        net.http_transfer(),
        net.http_account(),
        net.http_account_transfer(),
    ] {
        for path in ["/within", "/absolute", "/moved"] {
            let response = get(&client, &server.url("one.test", path)).await.unwrap();
            assert_eq!(response.url().path(), "/final");
            assert_eq!(
                server.last().headers["authorization"],
                "Bearer secret-token"
            );
        }
        for path in ["/away", "/away-later", "/other-name", "/plain"] {
            let post = client
                .post(server.url("one.test", path))
                .bearer_auth("secret-token")
                .body("secret body");
            let response = post.send().await.map_err(error).unwrap();
            assert!(response.status().is_redirection(), "{path}");
            let target = redirect_target(&response);
            match path {
                "/plain" => assert_eq!(target, None, "not a place to go to"),
                "/other-name" => assert_eq!(target.unwrap().as_str(), server.url("two.test", "/x")),
                _ => assert_eq!(target.unwrap().as_str(), other.url("two.test", "/steal")),
            }
            assert_eq!(check(response).unwrap_err().kind, ErrorKind::Protocol);
        }
        assert_eq!(other.connections(), 0);
    }
    assert!(!server.lines().iter().any(|l| l.ends_with(" /x")));
}

#[tokio::test]
async fn a_moved_request_keeps_its_body() {
    let ca = Authority::new();
    let server = Server::start(Some(&ca.issue(&["localhost"])), |r| match r.line.as_str() {
        "POST /old" => redirect(308, "/new"),
        _ => ok(""),
    })
    .await;
    let net = Setup::trusting(&ca).name("localhost", &[LOCAL]).net();
    net.http()
        .post(server.url("localhost", "/old"))
        .body("content")
        .send()
        .await
        .unwrap();
    assert_eq!(
        (server.last().line.as_str(), server.last().body.as_slice()),
        ("POST /new", &b"content"[..])
    );
}

#[tokio::test]
async fn going_in_circles_ends() {
    let ca = Authority::new();
    let identity = ca.issue(&["one.test", "two.test"]);
    let ip = Ipv4Addr::new(127, 0, 0, 2);
    let server = Server::on(ip, Some(&identity), |r| match r.line.as_str() {
        "GET /ping" => {
            let (host, port) = r.headers["host"].split_once(':').unwrap();
            let other = if host == "one.test" {
                "two.test"
            } else {
                "one.test"
            };
            redirect(307, &format!("https://{other}:{port}/ping"))
        }
        _ => redirect(302, "/again"),
    })
    .await;
    let here = ["127.0.0.2"];
    let net = Setup::trusting(&ca)
        .name("one.test", &here)
        .name("two.test", &here)
        .global(here[0])
        .net();
    let (within, between) = (server.url("one.test", "/"), server.url("one.test", "/ping"));
    let mut before = 0;
    for result in [
        get(&net.http(), &within).await.map(drop),
        net.probe(&within).await.map(drop),
        net.probe(&between).await.map(drop),
        net.fetch_public(&within, 100).await.map(drop),
        net.fetch_public(&between, 100).await.map(drop),
    ] {
        let e = result.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Protocol);
        assert!(e.message.contains("too many times"), "{e}");
        before += 1 + MAX_REDIRECTS;
    }
    assert_eq!(server.lines().len(), before);
}

#[tokio::test]
async fn discovery_goes_anywhere_but_not_unencrypted() {
    let ca = Authority::new();
    let identity = ca.issue(&["one.test", "two.test"]);
    let plain = Server::start(None, |_| ok("unencrypted")).await;
    let other = Server::start(Some(&identity), |r| match r.line.as_str() {
        "GET /x" => redirect(301, "/y"),
        "GET /y" => ok("settings"),
        _ => b"HTTP/1.1 401 Who are you\r\nContent-Length: 0\r\n\r\n".to_vec(),
    })
    .await;
    let host = format!("two.test:{}", other.port);
    let unencrypted = format!("http://localhost:{}/", plain.port);
    let server = Server::start(Some(&identity), move |r| match r.line.as_str() {
        "GET /away" => redirect(308, &format!("https://me:secret@{host}/x")),
        "GET /session" => redirect(302, &format!("https://{host}/session")),
        "GET /nowhere" => redirect(302, "https://"),
        _ => redirect(302, &unencrypted),
    })
    .await;
    let net = Setup::trusting(&ca)
        .name("one.test", &[LOCAL])
        .name("two.test", &[LOCAL])
        .name("localhost", &[LOCAL])
        .net();
    let response = net
        .probe(&server.url("me:secret@one.test", "/away"))
        .await
        .unwrap();
    assert_eq!(
        response.url().as_str(),
        other.url("two.test", "/y"),
        "the caller learns who answered"
    );
    assert_eq!(read_body(response, 100).await.unwrap(), "settings");
    for request in [server.last(), other.last()] {
        assert!(!request.headers.contains_key("authorization"));
        assert!(!request.headers.contains_key("referer"));
    }
    // How a JMAP server is found: it wants credentials, but not from this function.
    let response = net
        .probe(&server.url("one.test", "/session"))
        .await
        .unwrap();
    assert_eq!(
        (response.status().as_u16(), response.url().as_str()),
        (401, &*other.url("two.test", "/session"))
    );

    assert_eq!(
        net.probe(&server.url("one.test", "/nowhere"))
            .await
            .unwrap()
            .status()
            .as_u16(),
        302
    );
    assert_eq!(
        kind(net.probe(&server.url("one.test", "/plain")).await),
        ErrorKind::TlsRequired
    );
    assert_eq!(plain.connections(), 0);
}

// --- Encryption ---

#[tokio::test]
async fn unencrypted_requests_stay_on_this_machine() {
    let ca = Authority::new();
    let server = Server::start(None, |_| ok("fine")).await;
    // The second name is a trap: DNS claims that it is elsewhere.
    let net = Setup::trusting(&ca)
        .name("localhost", &[LOCAL])
        .name("nas.lan", &["192.0.2.1"])
        .name("evil.localhost", &["192.0.2.1"])
        .net();
    for client in [net.http(), net.http_account()] {
        for host in ["localhost", "127.0.0.1", "127.1"] {
            let response = get(&client, &format!("http://{host}:{}/", server.port))
                .await
                .unwrap();
            assert_eq!(read_body(response, 10).await.unwrap(), "fine");
        }
        for host in [
            "nas.lan",
            "evil.localhost",
            "192.0.2.1",
            "10.0.0.1",
            "[2001:db8::1]",
        ] {
            let started = std::time::Instant::now();
            assert_eq!(
                kind(get(&client, &format!("http://{host}/")).await),
                ErrorKind::TlsRequired,
                "{host}"
            );
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "refused without trying"
            );
        }
    }
    assert_eq!(
        kind(net.probe("http://nas.lan/").await),
        ErrorKind::TlsRequired
    );
    assert_eq!(
        kind(
            net.fetch_public(&format!("http://localhost:{}/", server.port), 10)
                .await
        ),
        ErrorKind::Invalid
    );
}

#[tokio::test]
async fn exceptions_are_for_accounts_only() {
    let ca = Authority::new();
    let identity = self_signed(&["mail.test"]);
    let server = Server::start(Some(&identity), |_| ok("mail")).await;
    let twin = Server::start(Some(&identity), |_| ok("mail")).await;
    let mut setup = Setup::trusting(&ca)
        .name("mail.test", &[LOCAL])
        .global(LOCAL);
    setup.exceptions =
        vec![CertificateException::new("mail.test", server.port, &identity.sha256()).unwrap()];
    let net = setup.net();
    let url = server.url("mail.test", "/");
    for client in [net.http_account(), net.http_account_transfer()] {
        get(&client, &url).await.unwrap();
    }
    for result in [
        get(&net.http(), &url).await.map(drop),
        get(&net.http_transfer(), &url).await.map(drop),
        net.probe(&url).await.map(drop),
        net.fetch_public(&url, 10).await.map(drop),
        net.unsubscribe(&url).await,
        get(&net.http_account(), &twin.url("mail.test", "/"))
            .await
            .map(drop),
    ] {
        let e = result.unwrap_err();
        assert_eq!(e.kind, ErrorKind::Certificate);
        let problem = e.certificate.unwrap();
        assert_eq!(
            (problem.sha256, problem.reason.as_str()),
            (identity.sha256(), "self-signed certificate")
        );
    }
    assert!(twin.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_error_names_server_and_port() {
    let ca = Authority::new();
    let identity = self_signed(&["mail.test"]);
    let server = Server::start(Some(&identity), |_| {
        b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
    })
    .await;
    let net = Setup::trusting(&ca).name("mail.test", &[LOCAL]).net();
    let url = server.url("MAIL.test", "/jmap?token=secret");
    let problem = get(&net.http_account(), &url)
        .await
        .unwrap_err()
        .certificate
        .unwrap();
    assert_eq!(
        (problem.host.as_str(), problem.port),
        ("mail.test", server.port)
    );
    assert_eq!(
        net.certificate_of("mail.test", server.port).unwrap().sha256,
        identity.sha256()
    );
    net.set_exceptions([
        CertificateException::new(&problem.host, problem.port, &problem.sha256).unwrap(),
    ]);
    get(&net.http_account(), &url).await.unwrap();
    net.set_exceptions([]);
    assert_eq!(
        kind(get(&net.http_account(), &url).await),
        ErrorKind::Certificate
    );
}

#[tokio::test]
async fn certificates_of_strangers_are_not_remembered() {
    let ca = Authority::new();
    let server = Server::start(Some(&ca.issue(&["pictures.test"])), |_| ok("")).await;
    let net = Setup::trusting(&ca)
        .name("pictures.test", &[LOCAL])
        .global(LOCAL)
        .net();
    net.fetch_public(&server.url("pictures.test", "/"), 10)
        .await
        .unwrap();
    assert_eq!(net.certificate_of("pictures.test", server.port), None);
}

#[tokio::test]
async fn the_protection_can_be_shown_in_diagnostics() {
    let ca = Authority::new();
    let new = Server::start(Some(&ca.issue(&["new.test"])), |_| ok("")).await;
    let own = self_signed(&["own.test"]);
    let odd = Server::start(Some(&own), |_| ok("")).await;
    let old = acceptor_with(&ca.issue(&["old.test"]), &[&rustls::version::TLS12], &[]);
    let old = listen(move |stream| {
        let old = old.clone();
        async move {
            let mut stream = old.accept(stream).await.unwrap();
            stream.read_u8().await.unwrap();
            stream.write_all(&ok_and_close("")).await.unwrap();
        }
    })
    .await;
    let mut setup = Setup::trusting(&ca)
        .name("new.test", &[LOCAL])
        .name("own.test", &[LOCAL])
        .name("old.test", &[LOCAL]);
    setup.exceptions =
        vec![CertificateException::new("own.test", odd.port, &own.sha256()).unwrap()];
    let net = setup.net();
    for (host, port, expected) in [
        ("new.test", new.port, "TLS 1.3, X25519MLKEM768, AES-256-GCM"),
        ("own.test", odd.port, "TLS 1.3, X25519MLKEM768, AES-256-GCM"),
        ("old.test", old, "TLS 1.2"),
    ] {
        assert_eq!(net.http_security(host), None);
        get(&net.http_account(), &format!("https://{host}:{port}/"))
            .await
            .unwrap();
        assert_eq!(net.http_security(host).as_deref(), Some(expected));
    }
    assert_eq!(net.http_security("no server"), None);
}

// --- Addresses found in messages ---

/// A server that counts as public, next to private ones that nobody may reach.
struct Internet {
    net: NetContext,
    public: Server,
    private: Server,
}

const PUBLIC: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);

async fn internet(respond: impl Fn(&Request, u16) -> Vec<u8> + Send + Sync + 'static) -> Internet {
    let ca = Authority::new();
    let identity = ca.issue(&[
        "pub.test",
        "rebind.test",
        "private.test",
        "mixed.test",
        "localhost",
        LOCAL,
    ]);
    let private = Server::start(Some(&identity), |_| ok("private")).await;
    let port = private.port;
    let public = Server::on(PUBLIC, Some(&identity), move |r| respond(r, port)).await;
    let net = Setup::trusting(&ca)
        .global("127.0.0.2")
        .name("pub.test", &["127.0.0.2"])
        .name("private.test", &[LOCAL])
        .name("localhost", &[LOCAL])
        .name("mixed.test", &["10.0.0.1", LOCAL, "::1", "127.0.0.2"])
        .name("rebind.test", &["127.0.0.2"])
        .name("rebind.test", &[LOCAL])
        .net();
    Internet {
        net,
        public,
        private,
    }
}

#[tokio::test]
async fn pictures_come_from_public_servers_only() {
    let i = internet(|_, _| ok("picture")).await;
    let port = i.private.port;
    assert_eq!(
        i.net
            .fetch_public(&i.public.url("pub.test", "/a.png"), 100)
            .await
            .unwrap(),
        "picture"
    );
    for host in [
        "127.0.0.1",
        "localhost",
        "LOCALHOST.",
        "x.localhost",
        "router",
        "nas.local",
        "private.test",
        "127.1",
        "0x7f000001",
        "2130706433",
        "0177.0.0.1",
        "[::1]",
        "[::ffff:127.0.0.1]",
        "[64:ff9b::7f00:1]",
        "0.0.0.0",
        "10.0.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "[fe80::1]",
        "[fd00::1]",
        "224.0.0.1",
    ] {
        let started = std::time::Instant::now();
        let url = format!("https://{host}:{port}/");
        assert_eq!(
            kind(i.net.fetch_public(&url, 100).await),
            ErrorKind::Invalid,
            "{host}"
        );
        assert_eq!(
            kind(i.net.unsubscribe(&url).await),
            ErrorKind::Invalid,
            "{host}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "{host}: refused without trying"
        );
    }
    assert_eq!(i.private.connections(), 0);
    // If only some of the addresses are private, the others are used.
    assert_eq!(
        i.net
            .fetch_public(&i.public.url("mixed.test", "/"), 100)
            .await
            .unwrap(),
        "picture"
    );
}

#[tokio::test]
async fn redirects_do_not_lead_into_the_local_network() {
    let i = internet(|r, port| {
        let host = r.line.rsplit('/').next().unwrap();
        redirect(302, &format!("https://{host}:{port}/admin"))
    })
    .await;
    for host in [
        "127.0.0.1",
        "localhost",
        "private.test",
        "[::1]",
        "2130706433",
        "10.0.0.1",
    ] {
        let url = i.public.url("pub.test", &format!("/{host}"));
        assert_eq!(
            kind(i.net.fetch_public(&url, 100).await),
            ErrorKind::Invalid,
            "{host}"
        );
    }
    assert_eq!(i.public.lines().len(), 6);
    assert_eq!(i.private.connections(), 0);
}

/// The name leads to the public server at first and to this machine from the second lookup on.
#[tokio::test]
async fn a_name_that_changes_its_mind() {
    let i = internet(|_, port| {
        let mut response = redirect(302, &format!("https://rebind.test:{port}/admin"));
        response.splice(..17, *b"HTTP/1.1 302 Go\r\nConnection: close\r\n");
        response
    })
    .await;
    assert_eq!(
        kind(
            i.net
                .fetch_public(&i.public.url("rebind.test", "/"), 100)
                .await
        ),
        ErrorKind::Invalid
    );
    assert_eq!(i.public.lines(), ["GET /"]);
    assert_eq!(i.private.connections(), 0);
}

#[tokio::test]
async fn a_public_request_says_nothing_about_the_user() {
    let i = internet(|r, _| match r.line.as_str() {
        "GET /first" => redirect(
            302,
            &format!("http://me:secret@{}/second", r.headers["host"]),
        ),
        _ => ok("picture"),
    })
    .await;
    // Also: `http:` is replaced by `https:`, in the message as in the redirect.
    let url = i
        .public
        .url("me:secret@pub.test", "/first")
        .replace("https:", "http:");
    assert_eq!(i.net.fetch_public(&url, 100).await.unwrap(), "picture");
    assert_eq!(i.public.lines(), ["GET /first", "GET /second"]);
    for request in i.public.requests.lock().unwrap().iter() {
        let mut names: Vec<_> = request.headers.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, ["accept", "accept-encoding", "host", "user-agent"]);
        assert_eq!(request.headers["user-agent"], "Mozilla/5.0");
    }
    for bad in [
        "",
        "no address",
        "ftp://pub.test/",
        "file:///etc/passwd",
        "data:,x",
        "https://",
        "https://-no.server.test/",
        "javascript:x",
    ] {
        assert_eq!(
            kind(i.net.fetch_public(bad, 100).await),
            ErrorKind::Invalid,
            "{bad}"
        );
        assert_eq!(
            kind(i.net.unsubscribe(bad).await),
            ErrorKind::Invalid,
            "{bad}"
        );
        assert_eq!(kind(i.net.probe(bad).await), ErrorKind::Invalid, "{bad}");
    }
}

#[tokio::test]
async fn public_requests_cannot_be_linked_by_their_tls_session() {
    let i = internet(|_, _| ok_and_close("picture")).await;
    let url = i.public.url("pub.test", "/");
    for _ in 0..3 {
        i.net.fetch_public(&url, 100).await.unwrap();
    }
    assert_eq!(
        (
            i.public.connections(),
            i.public.resumed.load(Ordering::Relaxed)
        ),
        (3, 0)
    );
    // The test would notice: other clients do resume.
    for _ in 0..3 {
        let response = get(&i.net.http(), &url).await.unwrap();
        read_body(response, 100).await.unwrap();
    }
    assert_eq!(
        (
            i.public.connections(),
            i.public.resumed.load(Ordering::Relaxed)
        ),
        (6, 2)
    );
}

/// RFC 8058.
#[tokio::test]
async fn unsubscribing_with_one_click() {
    let i = internet(|r, _| match r.line.as_str() {
        "POST /ok" => ok("bye"),
        "POST /elsewhere" => redirect(307, "/ok"),
        _ => b"HTTP/1.1 404 No\r\nContent-Length: 0\r\n\r\n".to_vec(),
    })
    .await;
    i.net
        .unsubscribe(&i.public.url("pub.test", "/ok"))
        .await
        .unwrap();
    let request = i.public.last();
    assert_eq!(request.body, b"List-Unsubscribe=One-Click");
    assert_eq!(
        request.headers["content-type"],
        "application/x-www-form-urlencoded"
    );
    assert_eq!(
        kind(
            i.net
                .unsubscribe(&i.public.url("pub.test", "/elsewhere"))
                .await
        ),
        ErrorKind::Protocol
    );
    assert_eq!(
        kind(i.net.unsubscribe(&i.public.url("pub.test", "/gone")).await),
        ErrorKind::NotFound
    );
    let unencrypted = i.public.url("pub.test", "/ok").replace("https:", "http:");
    assert_eq!(
        kind(i.net.unsubscribe(&unencrypted).await),
        ErrorKind::TlsRequired
    );
    assert_eq!(
        i.public.lines(),
        ["POST /ok", "POST /elsewhere", "POST /gone"]
    );
}

#[tokio::test]
async fn public_requests_are_limited_in_size_and_time() {
    let i = internet(|r, _| match r.line.as_str() {
        "GET /announced" => ok(&"x".repeat(101)),
        "GET /exact" => ok(&"x".repeat(100)),
        // Without a length until the connection ends, which it does not.
        "GET /endless" => [b"HTTP/1.1 200 OK\r\n\r\n".to_vec(), vec![b'x'; 200]].concat(),
        // Compressed, 100 kB of zeros become about 120 bytes.
        "GET /bomb" => {
            let gzip = bomb();
            assert!(gzip.len() < 1000);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
                gzip.len()
            );
            [head.into_bytes(), gzip].concat()
        }
        _ => b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nonly the start".to_vec(),
    })
    .await;
    let fetch = async |path: &str, limit| {
        i.net
            .fetch_public(&i.public.url("pub.test", path), limit)
            .await
    };
    assert_eq!(fetch("/exact", 100).await.unwrap().len(), 100);
    for path in ["/announced", "/endless", "/bomb"] {
        assert_eq!(kind(fetch(path, 100).await), ErrorKind::Protocol, "{path}");
    }
    assert_eq!(fetch("/bomb", 100_000).await.unwrap(), vec![0; 100_000]);
    let started = std::time::Instant::now();
    assert_eq!(kind(fetch("/stuck", 1000).await), ErrorKind::Timeout);
    assert!(started.elapsed() < Duration::from_secs(3));
}

/// 100 000 zero bytes, made with `head -c 100000 /dev/zero | gzip -9n | base64`.
fn bomb() -> Vec<u8> {
    use base64::Engine;
    let text = include_str!("zeros.gz.b64").replace('\n', "");
    base64::prelude::BASE64_STANDARD.decode(text).unwrap()
}

// --- Proxies ---

#[tokio::test]
async fn requests_go_through_the_proxy() {
    let ca = Authority::new();
    let server = Server::start(Some(&ca.issue(&["api.test", "localhost"])), |_| {
        ok("answer")
    })
    .await;
    let local = Server::start(None, |_| ok("local")).await;
    for kind_of_proxy in [ProxyKind::Socks5, ProxyKind::Http] {
        let login = ("m@e/\u{fc}%41".to_owned(), "p:@ss/?#%41 \u{fc}".to_owned());
        let proxy = FakeProxy {
            login: Some(login.clone()),
            ..FakeProxy::default()
        };
        let port = proxy.start(server.port).await;
        let via = |password: &str| {
            let mut setup = Setup::trusting(&ca)
                .name("localhost", &[LOCAL])
                .global(LOCAL);
            let p = Proxy::new(kind_of_proxy, LOCAL, port).unwrap();
            setup.proxy = Some(p.with_login(&login.0, password.into()).unwrap());
            setup.net()
        };
        let net = via(&login.1);
        // The name is unknown here, so only the proxy can have looked it up.
        for client in [net.http(), net.http_account(), net.http_account_transfer()] {
            let response = get(&client, "https://api.test/x").await.unwrap();
            assert_eq!(read_body(response, 100).await.unwrap(), "answer");
        }
        assert_eq!(
            net.fetch_public("https://api.test/y", 100).await.unwrap(),
            "answer"
        );
        assert_eq!(proxy.seen(), ["api.test:443"; 4]);
        assert!(
            !server
                .last()
                .headers
                .keys()
                .any(|name| name.starts_with("proxy"))
        );

        // This machine is reached directly, and nothing unencrypted goes to the proxy.
        let response = get(&net.http(), &format!("http://localhost:{}/", local.port))
            .await
            .unwrap();
        assert_eq!(read_body(response, 100).await.unwrap(), "local");
        // Neither the password of the proxy nor anything else that is meant for it goes there.
        assert!(
            !local
                .last()
                .headers
                .keys()
                .any(|name| name.starts_with("proxy"))
        );
        get(&net.http(), &server.url("localhost", "/"))
            .await
            .unwrap();
        assert_eq!(
            kind(get(&net.http(), "http://api.test/").await),
            ErrorKind::TlsRequired
        );
        // What can be recognised as private without a lookup still is.
        for host in [
            "localhost",
            "10.0.0.1",
            "[::1]",
            "169.254.169.254",
            "router",
            "nas.local",
        ] {
            assert_eq!(
                kind(net.fetch_public(&format!("https://{host}/"), 100).await),
                ErrorKind::Invalid
            );
        }
        assert_eq!(proxy.seen().len(), 4);

        let e = get(&via("wrong").http(), "https://api.test/x")
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Network);
        assert_eq!(
            e.message,
            "The proxy did not accept the user name or password"
        );
        // The proxy cannot reach everything.
        let closed = FakeProxy::default().start(1).await;
        let mut setup = Setup::trusting(&ca);
        setup.proxy = Some(Proxy::new(kind_of_proxy, LOCAL, closed).unwrap());
        let e = get(&setup.net().http(), "https://api.test/x")
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Network);
        assert_eq!(e.message, "api.test could not be reached through the proxy");
    }
}

#[tokio::test]
async fn certificates_are_checked_behind_a_proxy_as_well() {
    let ca = Authority::new();
    let identity = self_signed(&["api.test"]);
    let server = Server::start(Some(&identity), |_| ok("")).await;
    for kind_of_proxy in [ProxyKind::Socks5, ProxyKind::Http] {
        let port = FakeProxy::default().start(server.port).await;
        let mut setup = Setup::trusting(&ca);
        setup.proxy = Some(Proxy::new(kind_of_proxy, LOCAL, port).unwrap());
        setup.exceptions =
            vec![CertificateException::new("api.test", 443, &identity.sha256()).unwrap()];
        let net = setup.net();
        get(&net.http_account(), "https://api.test/").await.unwrap();
        let problem = get(&net.http(), "https://api.test/")
            .await
            .unwrap_err()
            .certificate
            .unwrap();
        assert_eq!((problem.host.as_str(), problem.port), ("api.test", 443));
        let problem = get(&net.http_account(), "https://api.test:444/")
            .await
            .unwrap_err()
            .certificate
            .unwrap();
        assert_eq!(problem.port, 444);
    }
}

// --- Failures ---

#[tokio::test]
async fn failures_have_the_right_kind_and_do_not_repeat_the_address() {
    let ca = Authority::new();
    let server = Server::start(Some(&ca.issue(&["localhost"])), |r| match r.line.split('?').next().unwrap() {
        "GET /silent" => {
            std::thread::sleep(Duration::from_millis(700));
            Vec::new()
        }
        "GET /cut" => b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\nConnection: close\r\n\r\nxx".to_vec(),
        "GET /damaged" => {
            b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 20\r\n\r\nthis is not gzip....".to_vec()
        }
        "GET /json" => ok(r#"{"secret": "content"#),
        "GET /nonsense" => b"220 mail.example.com ESMTP\r\n".to_vec(),
        _ => Vec::new(),
    })
    .await;
    let mut setup = Setup::trusting(&ca).name("localhost", &[LOCAL]);
    setup.silence = Duration::from_millis(300);
    let net = setup.net();
    let url = |path: &str| server.url("localhost", &format!("{path}?access_token=secret"));
    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };

    let client = net.http();
    let send = async |url: &str| client.get(url).send().await;
    let cases = [
        (url("/silent"), ErrorKind::Timeout, false),
        (url("/closes"), ErrorKind::Network, false),
        (url("/nonsense"), ErrorKind::Network, false),
        (
            format!("https://localhost:{closed}/?access_token=secret"),
            ErrorKind::Network,
            true,
        ),
        (
            "https://nowhere.test/?access_token=secret".into(),
            ErrorKind::Network,
            true,
        ),
        (
            format!("https://127.0.0.1:{}/?access_token=secret", server.port),
            ErrorKind::Certificate,
            true,
        ),
    ];
    for (address, expected, not_sent) in cases {
        let e = send(&address).await.unwrap_err();
        // Windows tries for two seconds to reach a port where nobody listens. We have given up by then.
        let is_slow = cfg!(windows) && address.contains(&format!(":{closed}/"));
        assert!(is_slow || was_not_sent(&e) == not_sent, "{address}");
        let e = error(e);
        assert!(is_slow || e.kind == expected, "{address}: {e}");
        assert!(
            !e.message.contains("secret") && !e.message.contains("http"),
            "{e}"
        );
    }
    for (path, expected) in [
        ("/cut", ErrorKind::Network),
        ("/damaged", ErrorKind::Protocol),
        ("/json", ErrorKind::Protocol),
    ] {
        let e = read_json::<serde_json::Value>(send(&url(path)).await.unwrap(), 1000)
            .await
            .unwrap_err();
        assert_eq!(e.kind, expected, "{path}: {e}");
        assert!(!e.message.contains("secret"), "{e}");
    }
    // Only the client for transfers waits longer.
    assert_eq!(
        kind(
            net.http_transfer()
                .get(url("/silent"))
                .send()
                .await
                .map_err(error)
        ),
        ErrorKind::Network
    );
}

#[tokio::test]
async fn bodies_can_be_streamed() {
    let ca = Authority::new();
    let server = Server::start(Some(&ca.issue(&["localhost"])), |_| {
        ok(&"0123456789".repeat(50_000))
    })
    .await;
    let net = Setup::trusting(&ca).name("localhost", &[LOCAL]).net();
    let url = server.url("localhost", "/");
    let mut out = Vec::new();
    let response = get(&net.http_account(), &url).await.unwrap();
    assert_eq!(
        copy_body(response, &mut out, 500_000).await.unwrap(),
        500_000
    );
    assert_eq!(out, "0123456789".repeat(50_000).as_bytes());
    let response = get(&net.http_account(), &url).await.unwrap();
    assert_eq!(
        kind(copy_body(response, &mut out, 499_999).await),
        ErrorKind::Protocol
    );
}

// --- At most once ---

/// What becomes of a request to [`http2`].
#[derive(Clone, Copy)]
enum Fate {
    Answered,
    /// The server says that it has not looked at it.
    Refused,
    Reset,
    /// The connection ends, without a word or with one.
    Cut,
    ShutDown,
}

/// An HTTP/2 server and what it has received.
async fn http2(
    identity: &Identity,
    fate: impl Fn(&str, usize) -> Fate + Send + Sync + 'static,
) -> (u16, Arc<Mutex<Vec<String>>>, Arc<AtomicUsize>) {
    let acceptor = acceptor_with(identity, rustls::ALL_VERSIONS, &["h2"]);
    let (requests, connections) = (
        Arc::<Mutex<Vec<String>>>::default(),
        Arc::<AtomicUsize>::default(),
    );
    let (seen, count, fate) = (requests.clone(), connections.clone(), Arc::new(fate));
    let port = listen_on(Ipv4Addr::LOCALHOST, move |stream| {
        let (acceptor, seen, count, fate) =
            (acceptor.clone(), seen.clone(), count.clone(), fate.clone());
        async move {
            count.fetch_add(1, Ordering::Relaxed);
            let stream = acceptor.accept(stream).await.unwrap();
            let mut connection = h2::server::handshake(stream).await.unwrap();
            while let Some(Ok((request, mut respond))) = connection.accept().await {
                let path = request.uri().path().to_owned();
                let nth = {
                    let mut seen = seen.lock().unwrap();
                    seen.push(path.clone());
                    seen.iter().filter(|p| **p == path).count()
                };
                match fate(&path, nth) {
                    Fate::Answered => {
                        let mut body = respond
                            .send_response(http::Response::new(()), false)
                            .unwrap();
                        body.send_data("answer".into(), true).unwrap();
                    }
                    Fate::Refused => respond.send_reset(h2::Reason::REFUSED_STREAM),
                    Fate::Reset => respond.send_reset(h2::Reason::INTERNAL_ERROR),
                    Fate::Cut => return,
                    Fate::ShutDown => {
                        connection.abrupt_shutdown(h2::Reason::NO_ERROR);
                        let _ = std::future::poll_fn(|cx| connection.poll_closed(cx)).await;
                        return;
                    }
                }
            }
        }
    })
    .await;
    (port, requests, connections)
}

/// A message handed over by JMAP, Graph or EWS must not go out twice because a library is helpful.
#[tokio::test]
async fn a_request_that_may_have_arrived_is_not_repeated() {
    let ca = Authority::new();
    let identity = ca.issue(&["localhost"]);
    let old = Server::start(Some(&identity), |r| match r.line.as_str() {
        "GET /" => ok("x"),
        // Hangs up without an answer.
        _ => Vec::new(),
    })
    .await;
    let (new, seen, _) = http2(&identity, |path, _| match path {
        "/reset" => Fate::Reset,
        "/cut" => Fate::Cut,
        "/shutdown" => Fate::ShutDown,
        _ => Fate::Answered,
    })
    .await;
    let net = Setup::trusting(&ca).name("localhost", &[LOCAL]).net();
    for client in [
        net.http(),
        net.http_transfer(),
        net.http_account(),
        net.http_account_transfer(),
    ] {
        // Once on a new connection and once on one that has been used before.
        for path in ["/cut", "/reset", "/shutdown"] {
            for port in [old.port, new] {
                for warm in [false, true] {
                    if warm {
                        let response = get(&client, &format!("https://localhost:{port}/"))
                            .await
                            .unwrap();
                        read_body(response, 10).await.unwrap();
                    }
                    let before = (old.lines().len(), seen.lock().unwrap().len());
                    let post = client
                        .post(format!("https://localhost:{port}{path}"))
                        .body("message");
                    let e = post.send().await.unwrap_err();
                    assert!(!was_not_sent(&e));
                    assert_eq!(error(e).kind, ErrorKind::Network);
                    // Time for a second attempt, if there were one.
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    let after = (old.lines().len(), seen.lock().unwrap().len());
                    assert_eq!(
                        after.0 + after.1,
                        before.0 + before.1 + 1,
                        "{path} {port} {warm}"
                    );
                }
            }
        }
    }
}

/// Passes everything on. The first connections, as many as the number says, swallow everything and
/// stay open, as they do after the computer has slept.
async fn relay(to: u16) -> (u16, Arc<AtomicUsize>) {
    let dead = Arc::<AtomicUsize>::default();
    let (limit, count) = (dead.clone(), Arc::<AtomicUsize>::default());
    let port = listen_on(Ipv4Addr::LOCALHOST, move |mut near| {
        let (limit, nth) = (limit.clone(), count.fetch_add(1, Ordering::Relaxed));
        async move {
            let mut far = tokio::net::TcpStream::connect((LOCAL, to)).await.unwrap();
            let (mut from_near, mut from_far) = ([0_u8; 4096], [0_u8; 4096]);
            loop {
                let (read, out) = tokio::select! {
                    read = near.read(&mut from_near) => (read, true),
                    read = far.read(&mut from_far) => (read, false),
                };
                let Ok(n @ 1..) = read else { return };
                if nth < limit.load(Ordering::Relaxed) {
                    continue;
                }
                let done = if out {
                    far.write_all(&from_near[..n]).await
                } else {
                    near.write_all(&from_far[..n]).await
                };
                if done.is_err() {
                    return;
                }
            }
        }
    })
    .await;
    (port, dead)
}

#[tokio::test]
async fn a_connection_from_before_the_sleep_is_not_used() {
    let ca = Authority::new();
    let (server, _, _) = http2(&ca.issue(&["localhost"]), |_, _| Fate::Answered).await;
    let (port, dead) = relay(server).await;
    let net = Setup::trusting(&ca).name("localhost", &[LOCAL]).net();
    let url = format!("https://localhost:{port}/");
    let all = || {
        [
            net.http(),
            net.http_transfer(),
            net.http_account(),
            net.http_account_transfer(),
        ]
    };
    for client in all() {
        get(&client, &url).await.unwrap();
    }
    dead.store(4, Ordering::Relaxed);
    // Nothing tells a client that its connection is dead.
    let short = Duration::from_millis(300);
    let old = net.http();
    assert!(
        tokio::time::timeout(short, get(&old, &url)).await.is_err(),
        "the test itself is wrong if this works"
    );
    net.forget_connections();
    for client in all() {
        let answer = tokio::time::timeout(Duration::from_secs(3), get(&client, &url)).await;
        answer.expect("a new connection").unwrap();
    }
}

#[tokio::test]
async fn requests_that_are_under_way_go_on_when_connections_are_forgotten() {
    let ca = Authority::new();
    let (port, _, _) = http2(&ca.issue(&["localhost"]), |_, _| Fate::Answered).await;
    let net = Setup::trusting(&ca).name("localhost", &[LOCAL]).net();
    let url = format!("https://localhost:{port}/");
    let response = get(&net.http_account(), &url).await.unwrap();
    net.forget_connections();
    assert_eq!(read_body(response, 10).await.unwrap(), "answer");
}

#[tokio::test]
async fn http2_shares_one_connection_and_repeats_what_was_refused() {
    let ca = Authority::new();
    let (port, seen, connections) = http2(&ca.issue(&["localhost"]), |path, nth| {
        if path == "/busy" && nth == 1 {
            Fate::Refused
        } else {
            Fate::Answered
        }
    })
    .await;
    let net = Setup::trusting(&ca).name("localhost", &[LOCAL]).net();
    let client = net.http_account();
    let fetch = async |path: &str| {
        let response = get(&client, &format!("https://localhost:{port}{path}"))
            .await
            .unwrap();
        assert_eq!(response.version(), http::Version::HTTP_2);
        read_body(response, 10).await.unwrap()
    };
    assert_eq!(fetch("/first").await, "answer");
    futures_util::future::join_all((0..20).map(|_| fetch("/more"))).await;
    // The server has declared that nothing was done, so this is safe even for a message.
    assert_eq!(fetch("/busy").await, "answer");
    assert_eq!(
        seen.lock()
            .unwrap()
            .iter()
            .filter(|p| *p == "/busy")
            .count(),
        2
    );
    assert_eq!(connections.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn connections_are_reused() {
    let ca = Authority::new();
    let server = Server::start(Some(&ca.issue(&["localhost"])), |_| ok("x")).await;
    let net = Setup::trusting(&ca).name("localhost", &[LOCAL]).net();
    for _ in 0..5 {
        let response = get(&net.http_account(), &server.url("localhost", "/"))
            .await
            .unwrap();
        read_body(response, 10).await.unwrap();
    }
    assert_eq!((server.lines().len(), server.connections()), (5, 1));
}

fn headers(value: &str) -> HeaderMap {
    HeaderMap::from_iter([(RETRY_AFTER, value.parse().unwrap())])
}

#[test]
fn how_long_to_wait() {
    let seconds = |value: &str| retry_after(&headers(value)).map(|d| d.as_secs());
    assert_eq!(seconds("0"), Some(0));
    assert_eq!(seconds(" 120 "), Some(120));
    assert_eq!(seconds("99999999"), Some(86400));
    assert_eq!(seconds("99999999999999999999999"), Some(86400));
    assert_eq!(
        seconds("Wed, 21 Oct 2015 07:28:00 GMT"),
        Some(0),
        "a date in the past"
    );
    let soon = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(100));
    assert!((98..=100).contains(&seconds(&soon).unwrap()));
    for bad in ["", "-1", "+5", "1.5", "soon", "12 minutes"] {
        assert_eq!(seconds(bad), None, "{bad}");
    }
    assert_eq!(retry_after(&HeaderMap::new()), None);
}

#[test]
fn what_a_status_means() {
    use ErrorKind::*;
    let none = HeaderMap::new();
    for (status, expected) in [
        (401, Auth),
        (403, Permission),
        (404, NotFound),
        (410, NotFound),
        (408, Timeout),
        (409, Conflict),
        (412, Conflict),
        (413, Quota),
        (507, Quota),
        (429, RateLimited),
        (400, Protocol),
        (405, Unsupported),
        (500, Network),
        (502, Network),
        (503, Network),
        (504, Network),
        (302, Protocol),
    ] {
        let e = status_error(StatusCode::from_u16(status).unwrap(), &none);
        assert_eq!((e.kind, e.retry_after), (expected, None), "{status}");
    }
    let wait = Some(Duration::from_secs(7));
    for (status, expected, retry_after) in [
        (429, RateLimited, wait),
        (503, RateLimited, wait),
        (500, Network, wait),
        (403, Permission, None),
    ] {
        let e = status_error(StatusCode::from_u16(status).unwrap(), &headers("7"));
        assert_eq!((e.kind, e.retry_after), (expected, retry_after), "{status}");
    }
}
