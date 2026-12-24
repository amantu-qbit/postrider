//! Servers with generated certificates, on loopback. Used by the integration tests and, through a
//! `#[path]` attribute, by the unit tests.

#![allow(dead_code, reason = "every test binary uses another part of this")]

use rcgen::{CertificateParams, DnType, IsCa, Issuer, KeyPair};
use rustls::{
    ServerConfig, SupportedProtocolVersion,
    crypto::{CryptoProvider, aws_lc_rs},
    pki_types::{CertificateDer, PrivateKeyDer},
    server::{ClientHello, ResolvesServerCert},
    sign::CertifiedKey,
};
use std::{net::Ipv4Addr, sync::Arc};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::mpsc,
};
use tokio_rustls::{TlsAcceptor, server::TlsStream};

/// Small pseudo-random numbers, the same in every run.
pub struct Dice(pub u64);

impl Dice {
    pub fn below(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % n
    }
}

pub fn provider() -> Arc<CryptoProvider> {
    Arc::new(aws_lc_rs::default_provider())
}

/// A certificate authority that exists for one test.
pub struct Authority {
    issuer: Issuer<'static, KeyPair>,
    pub root: CertificateDer<'static>,
}

/// A certificate with its key.
pub struct Identity {
    pub chain: Vec<CertificateDer<'static>>,
    pub key: PrivateKeyDer<'static>,
}

impl Identity {
    fn new(chain: Vec<CertificateDer<'static>>, key: &KeyPair) -> Self {
        Self {
            chain,
            key: PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
        }
    }

    pub fn leaf(&self) -> &CertificateDer<'static> {
        &self.chain[0]
    }

    /// Lower-case hex, computed without the code under test.
    pub fn sha256(&self) -> String {
        let digest = ::aws_lc_rs::digest::digest(&::aws_lc_rs::digest::SHA256, self.leaf());
        digest.as_ref().iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl Clone for Identity {
    fn clone(&self) -> Self {
        Self {
            chain: self.chain.clone(),
            key: self.key.clone_key(),
        }
    }
}

fn params(names: &[&str]) -> CertificateParams {
    let mut params =
        CertificateParams::new(names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>()).unwrap();
    params.distinguished_name.push(
        DnType::CommonName,
        names.first().copied().unwrap_or("nameless"),
    );
    params
}

impl Authority {
    pub fn new() -> Self {
        let mut params = params(&[]);
        params
            .distinguished_name
            .push(DnType::CommonName, "Test Authority");
        params
            .distinguished_name
            .push(DnType::OrganizationName, "Postrider");
        params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let key = KeyPair::generate().unwrap();
        let root = params.self_signed(&key).unwrap().der().clone();
        Self {
            issuer: Issuer::new(params, key),
            root,
        }
    }

    pub fn issue(&self, names: &[&str]) -> Identity {
        self.issue_with(names, |_| {})
    }

    /// Another certificate for the key of an existing one.
    pub fn renew(
        &self,
        old: &Identity,
        names: &[&str],
        change: impl FnOnce(&mut CertificateParams),
    ) -> Identity {
        let mut params = params(names);
        change(&mut params);
        let key = KeyPair::try_from(old.key.secret_der()).unwrap();
        let leaf = params.signed_by(&key, &self.issuer).unwrap().der().clone();
        Identity::new(vec![leaf], &key)
    }

    pub fn issue_with(
        &self,
        names: &[&str],
        change: impl FnOnce(&mut CertificateParams),
    ) -> Identity {
        let mut params = params(names);
        change(&mut params);
        let key = KeyPair::generate().unwrap();
        let leaf = params.signed_by(&key, &self.issuer).unwrap().der().clone();
        Identity::new(vec![leaf], &key)
    }
}

pub fn self_signed(names: &[&str]) -> Identity {
    self_signed_with(names, |_| {})
}

pub fn self_signed_with(names: &[&str], change: impl FnOnce(&mut CertificateParams)) -> Identity {
    let mut params = params(names);
    change(&mut params);
    let key = KeyPair::generate().unwrap();
    Identity::new(vec![params.self_signed(&key).unwrap().der().clone()], &key)
}

/// Presents whatever it is given, also a certificate whose key it does not have.
#[derive(Debug)]
struct Present(Arc<CertifiedKey>);

impl ResolvesServerCert for Present {
    fn resolve(&self, _: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        Some(self.0.clone())
    }
}

pub fn acceptor(identity: &Identity) -> TlsAcceptor {
    acceptor_with(identity, rustls::ALL_VERSIONS, &[])
}

pub fn acceptor_with(
    identity: &Identity,
    versions: &[&'static SupportedProtocolVersion],
    alpn: &[&str],
) -> TlsAcceptor {
    let key = provider()
        .key_provider
        .load_private_key(identity.key.clone_key())
        .unwrap();
    let certified = Arc::new(CertifiedKey::new(identity.chain.clone(), key));
    let mut config = ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(versions)
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(Arc::new(Present(certified)));
    config.alpn_protocols = alpn.iter().map(|p| p.as_bytes().to_vec()).collect();
    TlsAcceptor::from(Arc::new(config))
}

/// Accepts connections on 127.0.0.1 until the test ends and hands each to `serve`. Returns the port.
pub async fn listen<F>(serve: impl Fn(TcpStream) -> F + Send + 'static) -> u16
where
    F: Future<Output = ()> + Send + 'static,
{
    listen_on(Ipv4Addr::LOCALHOST, serve).await
}

pub async fn listen_on<F>(ip: Ipv4Addr, serve: impl Fn(TcpStream) -> F + Send + 'static) -> u16
where
    F: Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind((ip, 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(serve(stream));
        }
    });
    port
}

/// Plays the script, one line of input per answer, and then hands over everything else that arrives
/// until the client hangs up.
pub async fn record(script: &'static [&'static str]) -> (u16, mpsc::UnboundedReceiver<Vec<u8>>) {
    let (tell, told) = mpsc::unbounded_channel();
    let port = listen(move |stream| {
        let tell = tell.clone();
        async move {
            let mut stream = BufReader::new(stream);
            let (greeting, answers) = script.split_first().unwrap();
            stream
                .get_mut()
                .write_all(greeting.as_bytes())
                .await
                .unwrap();
            for answer in answers {
                stream.read_until(b'\n', &mut Vec::new()).await.unwrap();
                stream.get_mut().write_all(answer.as_bytes()).await.unwrap();
            }
            let mut rest = Vec::new();
            let _ = stream.read_to_end(&mut rest).await;
            let _ = tell.send(rest);
        }
    })
    .await;
    (port, told)
}

/// A line server behind TLS: greets with `hello` and then repeats every line.
pub async fn echo_tls(acceptor: TlsAcceptor) -> u16 {
    listen(move |stream| {
        let acceptor = acceptor.clone();
        async move {
            if let Ok(stream) = acceptor.accept(stream).await {
                echo(stream).await;
            }
        }
    })
    .await
}

pub async fn echo<S: AsyncRead + AsyncWrite + Unpin>(stream: S) {
    let mut stream = BufReader::new(stream);
    let mut line = b"hello\r\n".to_vec();
    while stream.get_mut().write_all(&line).await.is_ok() && stream.get_mut().flush().await.is_ok()
    {
        line.clear();
        if !matches!(stream.read_until(b'\n', &mut line).await, Ok(1..)) {
            break;
        }
    }
}

pub type TlsServer = TlsStream<TcpStream>;

/// A proxy that keeps a record of where it was asked to go and leads everything to `target`,
/// whatever the name. Speaks SOCKS5, or HTTP if the first byte says so.
#[derive(Clone, Default)]
pub struct FakeProxy {
    pub login: Option<(String, String)>,
    pub requests: Arc<std::sync::Mutex<Vec<String>>>,
}

impl FakeProxy {
    pub async fn start(&self, target: u16) -> u16 {
        let this = self.clone();
        listen(move |stream| this.clone().serve(stream, target)).await
    }

    pub fn seen(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    async fn serve(self, mut client: TcpStream, target: u16) {
        let mut first = [0; 1];
        client.peek(&mut first).await.unwrap();
        if first == *b"C" {
            return self.serve_http(client, target).await;
        }
        assert_eq!(client.read_u8().await.unwrap(), 5);
        let mut methods = vec![0; usize::from(client.read_u8().await.unwrap())];
        client.read_exact(&mut methods).await.unwrap();
        if let Some((username, password)) = &self.login {
            if !methods.contains(&2) {
                client.write_all(b"\x05\xff").await.unwrap();
                return;
            }
            client.write_all(b"\x05\x02").await.unwrap();
            assert_eq!(client.read_u8().await.unwrap(), 1);
            let mut given = Vec::new();
            for _ in 0..2 {
                let mut part = vec![0; usize::from(client.read_u8().await.unwrap())];
                client.read_exact(&mut part).await.unwrap();
                given.push(String::from_utf8(part).unwrap());
            }
            let right = given == [username.clone(), password.clone()];
            client.write_all(&[1, u8::from(!right)]).await.unwrap();
            if !right {
                return;
            }
        } else {
            client.write_all(b"\x05\x00").await.unwrap();
        }
        let mut head = [0; 4];
        client.read_exact(&mut head).await.unwrap();
        assert_eq!(head[..3], [5, 1, 0]);
        let host = match head[3] {
            1 => Ipv4Addr::from(client.read_u32().await.unwrap()).to_string(),
            3 => {
                let mut name = vec![0; usize::from(client.read_u8().await.unwrap())];
                client.read_exact(&mut name).await.unwrap();
                String::from_utf8(name).unwrap()
            }
            4 => std::net::Ipv6Addr::from(client.read_u128().await.unwrap()).to_string(),
            other => panic!("address type {other}"),
        };
        let port = client.read_u16().await.unwrap();
        self.requests.lock().unwrap().push(format!("{host}:{port}"));
        let Ok(mut server) = TcpStream::connect(("127.0.0.1", target)).await else {
            client
                .write_all(b"\x05\x05\x00\x01\0\0\0\0\0\0")
                .await
                .unwrap();
            return;
        };
        client
            .write_all(b"\x05\x00\x00\x01\0\0\0\0\0\0")
            .await
            .unwrap();
        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
    }

    async fn serve_http(self, mut client: TcpStream, target: u16) {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(client.read_u8().await.unwrap());
        }
        let head = String::from_utf8(head).unwrap();
        let line = head.lines().next().unwrap();
        let name = line
            .strip_prefix("CONNECT ")
            .and_then(|l| l.strip_suffix(" HTTP/1.1"))
            .unwrap();
        assert!(
            head.contains(&format!("\r\nHost: {name}\r\n"))
                || head.contains(&format!("\r\nhost: {name}\r\n"))
        );
        let given = head.lines().find_map(|l| {
            let (name, value) = l.split_once(": ")?;
            name.eq_ignore_ascii_case("proxy-authorization")
                .then(|| value.to_owned())
        });
        let wanted = self.login.as_ref().map(|(username, password)| {
            let login = format!("{username}:{password}");
            format!(
                "Basic {}",
                base64::Engine::encode(&base64::prelude::BASE64_STANDARD, login)
            )
        });
        if wanted.is_some() && given != wanted {
            client
                .write_all(b"HTTP/1.1 407 No\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
            return;
        }
        self.requests.lock().unwrap().push(name.to_owned());
        let Ok(mut server) = TcpStream::connect(("127.0.0.1", target)).await else {
            client
                .write_all(b"HTTP/1.1 502 Bad Gateway\r\n\r\n")
                .await
                .unwrap();
            return;
        };
        client.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
    }
}
