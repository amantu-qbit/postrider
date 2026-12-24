//! Proton Mail Bridge on this computer, played by a stand-in. What it says is taken from the source code of
//! Bridge: `internal/session` in github.com/ProtonMail/gluon for IMAP, and github.com/ProtonMail/go-smtp.

use base64::{Engine, engine::general_purpose::STANDARD};
use pr_discover::{FoundBridge, Keys, find_bridge, known, try_settings};
use pr_net::{CertificateException, NetContext, NetOptions, Proxy};
use pr_types::api::{BridgePort, ProxyKind};
use pr_types::{
    AccountConfig, AuthMethod, Credential, ErrorKind, Incoming, Outgoing, Result, ServerConfig,
    SignIn, TlsMode,
};
use rcgen::{CertificateParams, DnType, IsCa, KeyPair, SanType};
use rustls::{crypto::aws_lc_rs, pki_types::PrivateKeyDer};
use secrecy::SecretString;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

const ME: &str = "robin@proton.me";
/// Bridge makes one for each account.
const PASSWORD: &str = "x5Zq-0bTzz1mDkSe9rQpGw";

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
type Stream = BufReader<Box<dyn Io>>;

/// Lines that arrived, and whether they were encrypted.
type Heard = Arc<Mutex<Vec<(bool, String)>>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Speaks {
    Imap,
    Smtp,
}

/// `CN=127.0.0.1, OU=Proton Mail, O=Proton AG, C=CH`, signed by itself (`internal/certs/tls.go`).
fn certificate() -> TlsAcceptor {
    let mut params = CertificateParams::new(Vec::new()).unwrap();
    let name = &mut params.distinguished_name;
    name.push(DnType::CountryName, "CH");
    name.push(DnType::OrganizationName, "Proton AG");
    name.push(DnType::OrganizationalUnitName, "Proton Mail");
    name.push(DnType::CommonName, "127.0.0.1");
    params.subject_alt_names = vec![SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST))];
    params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let key = KeyPair::generate().unwrap();
    let chain = vec![params.self_signed(&key).unwrap().der().clone()];
    let key = PrivateKeyDer::try_from(key.serialize_der()).unwrap();
    let config =
        rustls::ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap();
    TlsAcceptor::from(Arc::new(config))
}

/// Starts one half of Bridge and says where it is.
async fn start(speaks: Speaks, tls: TlsMode, certificate: &TlsAcceptor, heard: &Heard) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (certificate, heard) = (certificate.clone(), heard.clone());
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (certificate, heard) = (certificate.clone(), heard.clone());
            // Whoever goes away is not a failure of the test.
            tokio::spawn(async move {
                let stream: Box<dyn Io> = match tls {
                    TlsMode::Implicit => Box::new(certificate.accept(stream).await.ok()?),
                    _ => Box::new(stream),
                };
                let secure = tls == TlsMode::Implicit;
                let mut stream = BufReader::new(stream);
                let encrypts = talk(speaks, &mut stream, secure, true, &heard).await?;
                if encrypts {
                    let stream = certificate.accept(stream.into_inner()).await.ok()?;
                    let mut stream: Stream = BufReader::new(Box::new(stream));
                    talk(speaks, &mut stream, true, false, &heard).await?;
                }
                Some(())
            });
        }
    });
    port
}

async fn say(stream: &mut Stream, text: &str) -> Option<()> {
    stream.write_all(text.as_bytes()).await.ok()?;
    stream.write_all(b"\r\n").await.ok()?;
    stream.flush().await.ok()
}

async fn hear(stream: &mut Stream, secure: bool, heard: &Heard) -> Option<String> {
    let mut line = String::new();
    let n = stream.read_line(&mut line).await.ok()?;
    let line = line.trim_end().to_owned();
    heard.lock().unwrap().push((secure, line.clone()));
    (n > 0).then_some(line)
}

fn lets_in(plain: &str) -> bool {
    let plain = STANDARD.decode(plain).unwrap_or_default();
    plain == format!("\0{ME}\0{PASSWORD}").into_bytes()
}

/// `Some(true)`: it is time for the TLS handshake.
async fn talk(
    speaks: Speaks,
    stream: &mut Stream,
    secure: bool,
    greets: bool,
    heard: &Heard,
) -> Option<bool> {
    let imap = speaks == Speaks::Imap;
    if greets && imap {
        say(stream, "* OK [CAPABILITY AUTH=PLAIN ID IDLE IMAP4rev1 MOVE STARTTLS UIDPLUS UNSELECT] Proton Mail Bridge 3.21.2 - gluon session ID 1").await?;
    } else if greets {
        say(stream, "220 127.0.0.1 ESMTP Service Ready").await?;
    }
    loop {
        let line = hear(stream, secure, heard).await?;
        if imap {
            let (tag, command) = line.split_once(' ')?;
            let answer = match command.to_ascii_uppercase().as_str() {
                "STARTTLS" => {
                    say(stream, &format!("{tag} OK Begin TLS negotiation now")).await?;
                    return Some(true);
                }
                "CAPABILITY" => {
                    say(stream, "* CAPABILITY AUTH=PLAIN ID IDLE IMAP4rev1 STARTTLS").await?;
                    "OK CAPABILITY"
                }
                "AUTHENTICATE PLAIN" => {
                    say(stream, "+ ").await?;
                    if lets_in(&hear(stream, secure, heard).await?) {
                        "OK [CAPABILITY AUTH=PLAIN ID IDLE IMAP4rev1 MOVE STARTTLS UIDPLUS UNSELECT] Logged in"
                    } else {
                        "NO no such user"
                    }
                }
                _ => "BAD unknown command",
            };
            say(stream, &format!("{tag} {answer}")).await?;
        } else {
            let (command, rest) = line.split_once(' ').unwrap_or((&line, ""));
            match command.to_ascii_uppercase().as_str() {
                "EHLO" => {
                    say(stream, "250-Hello [127.0.0.1]").await?;
                    say(stream, "250-PIPELINING").await?;
                    say(stream, "250-8BITMIME").await?;
                    say(stream, "250-ENHANCEDSTATUSCODES").await?;
                    if !secure {
                        say(stream, "250-STARTTLS").await?;
                    }
                    say(stream, "250-AUTH LOGIN PLAIN").await?;
                    say(stream, "250 SIZE 26214400").await?;
                }
                "STARTTLS" => {
                    say(stream, "220 2.0.0 Ready to start TLS").await?;
                    return Some(true);
                }
                "AUTH" => {
                    let given = match rest.split_once(' ') {
                        Some((_, given)) => given.to_owned(),
                        None => {
                            say(stream, "334 ").await?;
                            hear(stream, secure, heard).await?
                        }
                    };
                    let ok = lets_in(&given);
                    let answer = if ok {
                        "235 2.0.0 Authentication succeeded"
                    } else {
                        "454 4.7.0 no such user"
                    };
                    say(stream, answer).await?;
                }
                "QUIT" => {
                    say(stream, "221 2.0.0 Goodnight and good luck").await?;
                    return None;
                }
                _ => say(stream, "502 5.5.1 Not implemented").await?,
            }
        }
    }
}

/// Something else that says this and nothing more.
async fn somebody(says: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            stream.write_all(says.as_bytes()).await.ok();
            // Left open.
            tokio::spawn(async move {
                let mut all = Vec::new();
                tokio::io::AsyncReadExt::read_to_end(&mut stream, &mut all)
                    .await
                    .ok()
            });
        }
    });
    port
}

/// Nobody listens there.
async fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().port()
}

fn net() -> NetContext {
    NetContext::new(NetOptions::default()).unwrap()
}

/// With the certificates that were accepted for these ports.
fn trusting(sha256: &str, ports: &[u16]) -> NetContext {
    let net = net();
    net.set_exceptions(
        ports
            .iter()
            .map(|port| CertificateException::new("127.0.0.1", *port, sha256).unwrap()),
    );
    net
}

fn fingerprint(found: &FoundBridge) -> String {
    let error = found.untrusted.as_ref().expect("nobody vouches for it");
    assert_eq!(error.kind, ErrorKind::Certificate);
    let c = error.certificate.as_ref().unwrap();
    assert_eq!(c.host, "127.0.0.1");
    assert!(c.subject.contains("Proton AG"));
    assert_eq!(c.subject, c.issuer);
    c.sha256.clone()
}

async fn sign_in(
    net: &NetContext,
    imap: BridgePort,
    smtp: BridgePort,
    password: &str,
) -> Result<AccountConfig> {
    let server = |at: BridgePort| ServerConfig {
        host: "127.0.0.1".into(),
        port: at.port,
        tls: at.tls,
        username: ME.into(),
        auth: AuthMethod::Auto,
    };
    let config = AccountConfig {
        incoming: Incoming::Imap {
            server: server(imap),
        },
        outgoing: Outgoing::Smtp {
            server: server(smtp),
        },
        sieve: None,
        sign_in: SignIn::Password,
    };
    let key = Credential::Password(SecretString::from(password));
    let keys = Keys {
        incoming: &key,
        outgoing: None,
    };
    let worked = try_settings(net, ME, &config, Some(keys)).await?;
    assert_eq!(worked, config, "there is nothing to correct");
    Ok(worked)
}

/// What was sent that nobody may see, in whatever form.
fn secrets(heard: &Heard) -> Vec<(bool, String)> {
    let all = heard.lock().unwrap();
    let mut all: Vec<_> = all.clone();
    all.retain(|(_, line)| {
        let last = line.rsplit(' ').next().unwrap_or_default();
        let plain = STANDARD.decode(last).unwrap_or_default();
        line.contains(PASSWORD) || plain.starts_with(b"\0")
    });
    all
}

const MODES: [TlsMode; 2] = [TlsMode::StartTls, TlsMode::Implicit];

#[tokio::test]
async fn finds_it_however_it_encrypts_and_signs_in_once_its_certificate_is_accepted() {
    for imap_tls in MODES {
        for smtp_tls in MODES {
            let (heard, own) = (Heard::default(), certificate());
            let imap = start(Speaks::Imap, imap_tls, &own, &heard).await;
            let smtp = start(Speaks::Smtp, smtp_tls, &own, &heard).await;
            let found = find_bridge(&net(), Some(imap), Some(smtp)).await;
            let here = |port, tls| Some(BridgePort { port, tls });
            assert_eq!(found.search.imap, here(imap, imap_tls));
            assert_eq!(found.search.smtp, here(smtp, smtp_tls));
            assert_eq!(found.search.other, None);
            let sha256 = fingerprint(&found);
            assert_eq!(secrets(&heard), []);

            let (imap, smtp) = (
                found.search.imap.clone().unwrap(),
                found.search.smtp.clone().unwrap(),
            );
            // Not before the certificate was accepted.
            let error = sign_in(&net(), imap.clone(), smtp.clone(), PASSWORD)
                .await
                .unwrap_err();
            assert_eq!(error.kind, ErrorKind::Certificate);
            assert_eq!(secrets(&heard), []);

            let net = trusting(&sha256, &[imap.port, smtp.port]);
            let again = find_bridge(&net, Some(imap.port), Some(smtp.port)).await;
            assert!(again.untrusted.is_none(), "it was accepted before");
            assert_eq!(again.search, found.search);
            sign_in(&net, imap, smtp, PASSWORD).await.unwrap();
            let sent = secrets(&heard);
            assert_eq!(sent.len(), 2, "once for each server: {sent:?}");
            assert!(sent.iter().all(|(secure, _)| *secure));
        }
    }
}

#[tokio::test]
async fn sends_no_password_to_another_certificate_than_the_accepted_one() {
    let heard = Heard::default();
    let (own, others) = (certificate(), certificate());
    let imap = start(Speaks::Imap, TlsMode::StartTls, &own, &heard).await;
    let smtp = start(Speaks::Smtp, TlsMode::StartTls, &own, &heard).await;
    let old = find_bridge(&net(), Some(imap), Some(smtp)).await;
    // Set up anew, or somebody else.
    let imap = start(Speaks::Imap, TlsMode::StartTls, &others, &heard).await;
    let smtp = start(Speaks::Smtp, TlsMode::StartTls, &others, &heard).await;
    let net = trusting(&fingerprint(&old), &[imap, smtp]);
    let found = find_bridge(&net, Some(imap), Some(smtp)).await;
    assert_ne!(fingerprint(&found), fingerprint(&old));
    let (imap, smtp) = (
        found.search.imap.clone().unwrap(),
        found.search.smtp.clone().unwrap(),
    );
    let error = sign_in(&net, imap, smtp, PASSWORD).await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Certificate);
    assert_eq!(secrets(&heard), []);
}

#[tokio::test]
async fn a_wrong_password_is_tried_once() {
    let (heard, own) = (Heard::default(), certificate());
    let imap = start(Speaks::Imap, TlsMode::StartTls, &own, &heard).await;
    let smtp = start(Speaks::Smtp, TlsMode::StartTls, &own, &heard).await;
    let found = find_bridge(&net(), Some(imap), Some(smtp)).await;
    let net = trusting(&fingerprint(&found), &[imap, smtp]);
    let (imap, smtp) = (
        found.search.imap.clone().unwrap(),
        found.search.smtp.clone().unwrap(),
    );
    let error = sign_in(&net, imap, smtp, "wrong").await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Auth);
    // Bridge counts them.
    assert_eq!(secrets(&heard).len(), 1);
}

#[tokio::test]
async fn says_what_else_is_there() {
    let heard = Heard::default();
    let nobody = free_port().await;
    let found = find_bridge(&net(), Some(nobody), Some(nobody)).await;
    assert_eq!(found.search.imap, None);
    assert_eq!(found.search.other, None);
    assert!(found.untrusted.is_none());

    for (says, name) in [
        (
            "* OK [CAPABILITY IMAP4REV1 AUTH=LOGIN] IMAP4rev1 DavMail 6.2.2 server ready\r\n",
            Some("DavMail"),
        ),
        (
            "* OK [CAPABILITY IMAP4rev1 STARTTLS] Dovecot ready.\r\n",
            None,
        ),
        ("HTTP/1.1 400 Bad Request\r\n\r\n", None),
    ] {
        let port = somebody(says).await;
        let smtp = start(Speaks::Smtp, TlsMode::StartTls, &certificate(), &heard).await;
        let found = find_bridge(&net(), Some(port), Some(smtp)).await;
        assert_eq!(
            (found.search.imap, found.search.smtp),
            (None, None),
            "{says}"
        );
        let other = found.search.other.unwrap();
        assert_eq!((other.port, other.name.as_deref()), (port, name));
    }
}

#[tokio::test]
async fn takes_no_other_server_for_the_one_that_sends() {
    let (heard, own) = (Heard::default(), certificate());
    let imap = start(Speaks::Imap, TlsMode::StartTls, &own, &heard).await;
    let smtp = start(Speaks::Smtp, TlsMode::StartTls, &certificate(), &heard).await;
    let found = find_bridge(&net(), Some(imap), Some(smtp)).await;
    assert_eq!(found.search.imap.map(|p| p.port), Some(imap));
    assert_eq!(found.search.smtp, None);
}

/// It never leaves this computer, so a proxy has nothing to do with it.
#[tokio::test]
async fn finds_it_without_the_proxy() {
    let (heard, own) = (Heard::default(), certificate());
    let imap = start(Speaks::Imap, TlsMode::StartTls, &own, &heard).await;
    let smtp = start(Speaks::Smtp, TlsMode::StartTls, &own, &heard).await;
    let proxy = Proxy::new(ProxyKind::Socks5, "127.0.0.1", free_port().await).unwrap();
    let net = NetContext::new(NetOptions {
        proxy: Some(proxy),
        ..NetOptions::default()
    })
    .unwrap();
    let found = find_bridge(&net, Some(imap), Some(smtp)).await;
    assert!(found.search.imap.is_some() && found.search.smtp.is_some());
}

#[test]
fn the_usual_ports_are_known_as_proton() {
    let at = |port| ServerConfig {
        host: "127.0.0.1".into(),
        port,
        tls: TlsMode::StartTls,
        username: ME.into(),
        auth: AuthMethod::Auto,
    };
    let config = AccountConfig {
        incoming: Incoming::Imap { server: at(1143) },
        outgoing: Outgoing::Smtp { server: at(1025) },
        sieve: None,
        sign_in: SignIn::Password,
    };
    assert_eq!(known(&config).map(|p| p.name()), Some("Proton Mail"));
}
