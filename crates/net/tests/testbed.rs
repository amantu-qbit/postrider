//! Signing in to real servers: Dovecot (IMAP, POP3, ManageSieve), Postfix and Stalwart.

use pr_net::{
    CertificateException, Conn, NetContext, NetOptions, Sasl, SaslOptions, Standing, http,
};
use pr_testbed::{Server, Testbed};
use pr_types::{AuthMethod, Credential, Error, ErrorKind, Result, TlsMode};
use std::time::Duration;

const PASSWORD_MECHANISMS: [(&str, AuthMethod); 5] = [
    ("PLAIN", AuthMethod::Plain),
    ("LOGIN", AuthMethod::Login),
    ("CRAM-MD5", AuthMethod::CramMd5),
    ("SCRAM-SHA-1", AuthMethod::ScramSha1),
    ("SCRAM-SHA-256", AuthMethod::ScramSha256),
];

fn context(tb: &Testbed, exceptions: Vec<CertificateException>) -> NetContext {
    let extra_roots = vec![tb.ca_der().to_vec().into()];
    NetContext::new(NetOptions {
        extra_roots,
        exceptions,
        ..NetOptions::default()
    })
    .unwrap()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Protocol {
    Imap,
    Pop3,
    Smtp,
    Sieve,
}
use Protocol::*;

/// Just enough of each protocol to sign in.
struct Client {
    protocol: Protocol,
    conn: Conn,
    /// From the last greeting or list of capabilities.
    offered: Vec<String>,
}

impl Client {
    async fn open(net: &NetContext, protocol: Protocol, port: u16, tls: TlsMode) -> Self {
        let conn = net.connect("localhost", port, tls).await.unwrap();
        let mut this = Self {
            protocol,
            conn,
            offered: Vec::new(),
        };
        // ManageSieve greets with its capabilities.
        if protocol != Sieve {
            this.line().await;
        }
        this.capabilities(false).await;
        if tls == TlsMode::StartTls {
            assert_eq!(
                this.conn.channel().unwrap_err().kind,
                ErrorKind::TlsRequired
            );
            let command = match protocol {
                Imap => "a STARTTLS\r\n",
                Pop3 => "STLS\r\n",
                Smtp | Sieve => "STARTTLS\r\n",
            };
            this.conn.send(command.as_bytes()).await.unwrap();
            let answer = this.line().await;
            assert!(
                ["a OK", "+OK", "220", "OK"]
                    .iter()
                    .any(|ok| answer.starts_with(ok)),
                "{answer}"
            );
            this.conn.start_tls("localhost").await.unwrap();
            this.capabilities(false).await;
        }
        assert!(this.conn.tls().is_some());
        this
    }

    async fn line(&mut self) -> String {
        String::from_utf8(self.conn.read_line(10_000).await.unwrap().to_vec()).unwrap()
    }

    async fn capabilities(&mut self, ask: bool) {
        let command: &[u8] = match self.protocol {
            Imap => b"a CAPABILITY\r\n",
            Pop3 => b"CAPA\r\n",
            Smtp => b"EHLO client.example\r\n",
            Sieve if ask => b"CAPABILITY\r\n",
            Sieve => b"",
        };
        self.conn.send(command).await.unwrap();
        self.offered.clear();
        loop {
            let line = self.line().await;
            let words = line
                .split_whitespace()
                .map(|w| w.trim_matches('"').to_owned());
            match self.protocol {
                Imap => self
                    .offered
                    .extend(words.filter_map(|w| Some(w.strip_prefix("AUTH=")?.to_owned()))),
                Pop3 if line.starts_with("SASL ") => self.offered.extend(words.skip(1)),
                Smtp if line.starts_with("250-AUTH ") => self.offered.extend(words.skip(1)),
                Sieve if line.starts_with("\"SASL\"") => self.offered.extend(words.skip(1)),
                _ => {}
            }
            let last = match self.protocol {
                Imap => line.starts_with("a OK"),
                Pop3 => line == ".",
                Smtp => line.starts_with("250 "),
                Sieve => line.starts_with("OK"),
            };
            if last {
                return;
            }
        }
    }

    /// Signs in with one of the mechanisms the server offers and returns its name.
    async fn sign_in(
        &mut self,
        method: AuthMethod,
        username: &str,
        credential: &Credential,
        initial_response: bool,
    ) -> Result<&'static str> {
        let result = self
            .attempt(method, username, credential, initial_response)
            .await;
        // Every process of Postfix keeps a connection to Dovecot. When Dovecot was restarted, each
        // answers 454 once, which means "try again" and not "wrong password".
        if matches!(&result, Err(e) if e.kind == ErrorKind::Network) {
            return self
                .attempt(method, username, credential, initial_response)
                .await;
        }
        result
    }

    async fn attempt(
        &mut self,
        method: AuthMethod,
        username: &str,
        credential: &Credential,
        initial_response: bool,
    ) -> Result<&'static str> {
        let options = SaslOptions {
            offered: &self.offered,
            method,
            username,
            credential,
        };
        let mut sasl = Sasl::new(&options, &self.conn.channel()?)?;
        let name = sasl.mechanism();
        let command = match self.protocol {
            Imap => format!("a AUTHENTICATE {name}"),
            Pop3 | Smtp => format!("AUTH {name}"),
            Sieve => format!("AUTHENTICATE \"{name}\""),
        };
        self.conn.queue(command.as_bytes());
        let quote = if self.protocol == Sieve { "\"" } else { "" }.as_bytes();
        if initial_response && let Some(first) = sasl.initial()? {
            self.conn
                .send_secret(&[b" ", quote, first.as_bytes(), quote, b"\r\n"])
                .await?;
        } else {
            self.conn.send(b"\r\n").await?;
        }
        loop {
            let mut line = self.line().await;
            let challenge = match self.protocol {
                Imap | Pop3 if line.starts_with("+OK") => None,
                Imap | Pop3 => line.strip_prefix('+').map(str::to_owned),
                Smtp => line.strip_prefix("334").map(str::to_owned),
                Sieve => match line.strip_prefix('{').and_then(|l| l.strip_suffix('}')) {
                    Some(length) => {
                        let length = length.trim_end_matches('+').parse().unwrap();
                        let literal = self.conn.read_bytes(length, 10_000).await?;
                        line = String::from_utf8(literal.to_vec()).unwrap();
                        assert_eq!(self.line().await, "");
                        Some(line.clone())
                    }
                    None => line
                        .strip_prefix('"')
                        .and_then(|l| l.strip_suffix('"'))
                        .map(str::to_owned),
                },
            };
            if let Some(challenge) = challenge {
                let answer = sasl.respond(challenge.as_bytes())?;
                self.conn
                    .send_secret(&[quote, answer.as_bytes(), quote, b"\r\n"])
                    .await?;
                continue;
            }
            // Only ManageSieve lets the last word of the mechanism come along with the success.
            let data = line
                .strip_prefix("OK (SASL \"")
                .and_then(|l| l.split('"').next());
            if ["a OK", "+OK", "235", "OK"]
                .iter()
                .any(|ok| line.starts_with(ok))
            {
                sasl.finish(data.map(str::as_bytes))?;
                return Ok(name);
            }
            if ["a NO", "-ERR", "535", "NO"]
                .iter()
                .any(|no| line.starts_with(no))
            {
                return Err(sasl.rejected().with_detail(line));
            }
            if line.starts_with("454") {
                return Err(Error::network("No sign-in at the moment").with_detail(line));
            }
            assert!(line.starts_with('*'), "{line}");
        }
    }

    /// Something that only works after signing in.
    async fn prove(mut self) {
        let (command, expected) = match self.protocol {
            Imap => ("b EXAMINE INBOX\r\n", "b OK"),
            Pop3 => ("STAT\r\n", "+OK 0 0"),
            Smtp => ("MAIL FROM:<>\r\n", "250"),
            Sieve => ("HAVESPACE \"x\" 1\r\n", "OK"),
        };
        self.conn.send(command.as_bytes()).await.unwrap();
        loop {
            let line = self.line().await;
            if !line.starts_with('*') {
                assert!(line.starts_with(expected), "{line}");
                return;
            }
        }
    }
}

/// Where the first server and Postfix listen, with TLS from the start and with STARTTLS.
fn services(tb: &Testbed) -> [(Protocol, u16, TlsMode); 7] {
    let (full, postfix) = (tb.full(), tb.postfix());
    [
        (Imap, full.imaps, TlsMode::Implicit),
        (Imap, full.imap, TlsMode::StartTls),
        (Pop3, full.pop3s, TlsMode::Implicit),
        (Pop3, full.pop3, TlsMode::StartTls),
        (Smtp, postfix.submissions, TlsMode::Implicit),
        (Smtp, postfix.submission, TlsMode::StartTls),
        (Sieve, full.sieve.unwrap(), TlsMode::StartTls),
    ]
}

fn password(secret: &str) -> Credential {
    Credential::Password(secret.into())
}

#[tokio::test]
async fn every_password_mechanism_with_every_protocol() {
    let Some(tb) = Testbed::get() else { return };
    let (net, user) = (context(&tb, Vec::new()), tb.user("net-sasl"));
    let secret = password(&user.password);
    for (protocol, port, tls) in services(&tb) {
        for (name, method) in PASSWORD_MECHANISMS {
            for initial_response in [true, false] {
                let mut client = Client::open(&net, protocol, port, tls).await;
                let used = client
                    .sign_in(method, &user.name, &secret, initial_response)
                    .await;
                assert_eq!(
                    used.map_err(|e| (e.kind, e.detail)),
                    Ok(name),
                    "{protocol:?} {tls:?}"
                );
                client.prove().await;
            }
        }
        let mut client = Client::open(&net, protocol, port, tls).await;
        let used = client
            .sign_in(AuthMethod::Auto, &user.name, &secret, true)
            .await
            .unwrap();
        assert_eq!(used, "SCRAM-SHA-256", "the strongest one offered");
    }
}

/// The servers wait a while after each failure, so these run side by side.
#[tokio::test]
async fn a_wrong_password_is_recognised() {
    let Some(tb) = Testbed::get() else { return };
    let (net, user) = (context(&tb, Vec::new()), tb.user("net-wrong"));
    let mut attempts = Vec::new();
    for (protocol, port, tls) in services(&tb) {
        for (_, method) in PASSWORD_MECHANISMS {
            let (net, name) = (net.clone(), user.name.clone());
            attempts.push(async move {
                let mut client = Client::open(&net, protocol, port, tls).await;
                let e = client
                    .sign_in(method, &name, &password("wrong"), true)
                    .await
                    .unwrap_err();
                assert_eq!(e.kind, ErrorKind::Auth, "{protocol:?} {method:?}: {e}");
                assert!(
                    !e.message.contains("wrong") && !e.message.contains(&name),
                    "{e}"
                );
            });
        }
    }
    futures_util::future::join_all(attempts).await;
}

#[tokio::test]
async fn tokens_are_accepted_until_they_expire() {
    let Some(tb) = Testbed::get() else { return };
    let (net, user) = (context(&tb, Vec::new()), tb.user("net-token"));
    let token =
        |lifetime| Credential::Bearer(tb.access_token(&user, Duration::from_secs(lifetime)).into());
    for (protocol, port, tls) in services(&tb) {
        for name in ["OAUTHBEARER", "XOAUTH2"] {
            for initial_response in [true, false] {
                let mut client = Client::open(&net, protocol, port, tls).await;
                assert!(client.offered.iter().any(|m| m == name));
                client.offered = vec![name.into()];
                let used = client
                    .sign_in(AuthMethod::Auto, &user.name, &token(600), initial_response)
                    .await;
                assert_eq!(
                    used.map_err(|e| (e.kind, e.detail)),
                    Ok(name),
                    "{protocol:?} {tls:?}"
                );
                client.prove().await;
            }
        }
    }
    futures_util::future::join_all(["OAUTHBEARER", "XOAUTH2"].map(async |name| {
        let mut client = Client::open(&net, Imap, tb.full().imaps, TlsMode::Implicit).await;
        client.offered = vec![name.into()];
        let e = client
            .sign_in(AuthMethod::Auto, &user.name, &token(0), true)
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Auth);
        assert!(e.message.contains("may have expired"), "{e}");
    }))
    .await;
}

#[tokio::test]
async fn stalwart_and_a_minimal_dovecot() {
    let Some(tb) = Testbed::get() else { return };
    let net = context(&tb, Vec::new());
    for (server, port) in [
        (Server::Stalwart, tb.stalwart().imaps),
        (Server::Minimal, tb.minimal().imaps),
    ] {
        let user = tb.user_on(server, "net-other");
        let mut client = Client::open(&net, Imap, port, TlsMode::Implicit).await;
        let secret = password(&user.password);
        // The second one has no SASL-IR.
        let initial_response = server == Server::Stalwart;
        let used = client
            .sign_in(AuthMethod::Auto, &user.name, &secret, initial_response)
            .await
            .unwrap();
        assert_eq!(used, "PLAIN");
        client.prove().await;
        let mut client = Client::open(&net, Imap, port, TlsMode::Implicit).await;
        let e = client
            .sign_in(AuthMethod::ScramSha256, &user.name, &secret, true)
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Unsupported);
    }
}

#[tokio::test]
async fn servers_with_bad_certificates() {
    let Some(tb) = Testbed::get() else { return };
    let bad = tb.bad_tls();
    let net = context(&tb, Vec::new());
    for (port, reason, standing) in [
        (
            bad.self_signed,
            "self-signed certificate",
            Standing::Invalid,
        ),
        (bad.expired, "expired on 2020-", Standing::Expired),
        (
            bad.wrong_host,
            "issued for mail.elsewhere.test",
            Standing::Invalid,
        ),
    ] {
        let e = net
            .connect("localhost", port, TlsMode::Implicit)
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Certificate);
        let problem = e.certificate.unwrap();
        assert!(problem.reason.starts_with(reason), "{}", problem.reason);
        assert_eq!((problem.host.as_str(), problem.port), ("localhost", port));
        assert_eq!(
            net.certificate_of("localhost", port).unwrap().standing,
            standing
        );

        let exception =
            CertificateException::new(&problem.host, problem.port, &problem.sha256).unwrap();
        net.set_exceptions([exception]);
        let mut conn = net
            .connect("localhost", port, TlsMode::Implicit)
            .await
            .unwrap();
        assert!(conn.read_line(1000).await.unwrap().starts_with(b"* OK"));
        net.set_exceptions([]);
        let e = net
            .connect("localhost", port, TlsMode::Implicit)
            .await
            .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Certificate);
    }
}

#[tokio::test]
async fn unencrypted_only_on_this_machine_and_never_instead_of_starttls() {
    let Some(tb) = Testbed::get() else { return };
    let net = context(&tb, Vec::new());
    let user = tb.user("net-plain");
    let mut client = Client {
        protocol: Imap,
        conn: net
            .connect("localhost", tb.full().imap_plain, TlsMode::None)
            .await
            .unwrap(),
        offered: vec!["PLAIN".into()],
    };
    client.line().await;
    client
        .sign_in(
            AuthMethod::Auto,
            &user.name,
            &password(&user.password),
            true,
        )
        .await
        .unwrap();
    client.prove().await;

    let port = tb.full().imap_no_starttls.unwrap();
    let mut conn = net
        .connect("localhost", port, TlsMode::StartTls)
        .await
        .unwrap();
    conn.read_line(1000).await.unwrap();
    assert_eq!(conn.channel().unwrap_err().kind, ErrorKind::TlsRequired);
    assert_eq!(
        conn.send(b"a LOGIN x y\r\n").await.unwrap_err().kind,
        ErrorKind::Internal
    );
}

#[tokio::test]
async fn jmap_over_https() {
    let Some(tb) = Testbed::get() else { return };
    let net = context(&tb, Vec::new());
    let user = tb.user_on(Server::Stalwart, "net-jmap");
    let url = &tb.jmap().session_url;
    let sign_in = async |password: &str| {
        net.http_account()
            .get(url)
            .basic_auth(&user.name, Some(password))
            .send()
            .await
            .unwrap()
    };
    assert_eq!(
        http::check(sign_in("wrong").await).unwrap_err().kind,
        ErrorKind::Auth
    );
    let response = http::check(sign_in(&user.password).await).unwrap();
    let session: serde_json::Value = http::read_json(response, 100_000).await.unwrap();
    assert_eq!(session["username"], *user.name);

    // How the address of the session is found without a password.
    let well_known = format!("https://localhost:{}/.well-known/jmap", tb.jmap().https);
    let response = net.probe(&well_known).await.unwrap();
    assert_eq!(
        (response.url().path(), response.status().as_u16()),
        ("/jmap/session", 200)
    );
}
