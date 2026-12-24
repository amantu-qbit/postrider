//! A drop box, a server for outgoing mail and one for filters, just large enough to sign in, for what real
//! servers do only in rare moments: they forget how somebody signs in, change their password, or show another
//! certificate. For services on the web there is a [`Front`], which only has the certificate.

use crate::service::Service;
use base64::{Engine as _, prelude::BASE64_STANDARD};
use rcgen::{CertificateParams, IsCa, Issuer, KeyPair, date_time_ymd};
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio_rustls::server::TlsStream;
use tokio_rustls::{TlsAcceptor, TlsConnector};

/// A certificate authority that the engine is told to trust.
pub struct Authority {
    issuer: Issuer<'static, KeyPair>,
    pub pem: Vec<u8>,
}

/// What a server shows, for `localhost`.
pub struct Identity {
    chain: Vec<CertificateDer<'static>>,
    key: Vec<u8>,
}

fn params() -> CertificateParams {
    CertificateParams::new(vec!["localhost".to_owned()]).unwrap()
}

impl Authority {
    pub fn new() -> Self {
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        // Not the name that a server has, or Windows takes that for a certificate of its own making.
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "The authority of a test");
        let key = KeyPair::generate().unwrap();
        let pem = params.self_signed(&key).unwrap().pem().into_bytes();
        Self {
            issuer: Issuer::new(params, key),
            pem,
        }
    }
    pub fn issue(&self) -> Identity {
        let key = KeyPair::generate().unwrap();
        let leaf = params()
            .signed_by(&key, &self.issuer)
            .unwrap()
            .der()
            .clone();
        Identity {
            chain: vec![leaf],
            key: key.serialize_der(),
        }
    }
    /// For the same key, and somebody has forgotten to renew it.
    pub fn expired(&self, old: &Identity) -> Identity {
        let key = KeyPair::try_from(old.key.as_slice()).unwrap();
        let mut params = params();
        (params.not_before, params.not_after) =
            (date_time_ymd(2019, 1, 1), date_time_ymd(2020, 2, 29));
        let leaf = params.signed_by(&key, &self.issuer).unwrap().der().clone();
        Identity {
            chain: vec![leaf],
            key: old.key.clone(),
        }
    }
}

pub fn self_signed() -> Identity {
    let key = KeyPair::generate().unwrap();
    Identity {
        chain: vec![params().self_signed(&key).unwrap().der().clone()],
        key: key.serialize_der(),
    }
}

pub struct Tiny {
    pub pop: u16,
    pub smtp: u16,
    pub sieve: u16,
    shared: Arc<Shared>,
}

struct Shared {
    tls: Mutex<Arc<ServerConfig>>,
    password: Mutex<String>,
    /// Where users sign in instead.
    service: Option<Service>,
    /// Sign-ins, such as `pop PLAIN`.
    seen: Mutex<Vec<String>>,
    open: AtomicUsize,
}

impl Tiny {
    /// Offers SCRAM, but does not know what it needs for it.
    pub async fn new(identity: &Identity, password: &str) -> Self {
        Self::with(identity, password, None).await
    }
    /// Takes the tokens of this service and nothing else.
    pub async fn trusting(service: &Service, identity: &Identity) -> Self {
        Self::with(identity, "", Some(service.clone())).await
    }
    async fn with(identity: &Identity, password: &str, service: Option<Service>) -> Self {
        let shared = Arc::new(Shared {
            tls: Mutex::new(config(identity)),
            password: Mutex::new(password.into()),
            service,
            seen: Mutex::default(),
            open: AtomicUsize::new(0),
        });
        Self {
            pop: listen(&shared, Kind::Pop).await,
            smtp: listen(&shared, Kind::Smtp).await,
            sieve: listen(&shared, Kind::Sieve).await,
            shared,
        }
    }
    pub fn show(&self, identity: &Identity) {
        *self.shared.tls.lock().unwrap() = config(identity);
    }
    pub fn set_password(&self, password: &str) {
        *self.shared.password.lock().unwrap() = password.into();
    }
    pub fn seen(&self) -> Vec<String> {
        std::mem::take(&mut self.shared.seen.lock().unwrap())
    }
    pub fn open(&self) -> usize {
        self.shared.open.load(Ordering::SeqCst)
    }
}

pub fn config(identity: &Identity) -> Arc<ServerConfig> {
    let key = PrivateKeyDer::try_from(identity.key.clone()).unwrap();
    let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(identity.chain.clone(), key)
        .unwrap();
    Arc::new(config)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Pop,
    Smtp,
    /// Says what it can do, and nobody has to sign in.
    Sieve,
}

async fn listen(shared: &Arc<Shared>, kind: Kind) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let shared = shared.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let shared = shared.clone();
            tokio::spawn(async move {
                shared.open.fetch_add(1, Ordering::SeqCst);
                let _ = serve(&shared, stream, kind).await;
                shared.open.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    port
}

async fn serve(shared: &Shared, stream: TcpStream, kind: Kind) -> std::io::Result<()> {
    let acceptor = TlsAcceptor::from(shared.tls.lock().unwrap().clone());
    let mut io = BufReader::new(acceptor.accept(stream).await?);
    let greeting = match kind {
        Kind::Pop => "+OK ready",
        Kind::Smtp => "220 localhost ESMTP",
        Kind::Sieve => "\"SIEVE\" \"fileinto\"\r\n\"SASL\" \"PLAIN\"\r\nOK",
    };
    say(&mut io, greeting).await?;
    let is_pop = kind == Kind::Pop;
    loop {
        let Some(line) = hear(&mut io).await? else {
            return Ok(());
        };
        let command = line.to_ascii_uppercase();
        let ways = if shared.service.is_some() {
            "XOAUTH2"
        } else {
            "SCRAM-SHA-256 PLAIN"
        };
        let answer = if let Some(rest) = command.strip_prefix("AUTH ") {
            let mechanism = rest.split(' ').next().unwrap_or_default().to_owned();
            let is_right = sign_in(shared, &mut io, &mechanism, &line, is_pop).await?;
            shared.seen.lock().unwrap().push(format!(
                "{} {mechanism}",
                if is_pop { "pop" } else { "smtp" }
            ));
            match (is_right, is_pop) {
                (true, true) => "+OK".into(),
                (false, true) => "-ERR [AUTH] who are you?".into(),
                (true, false) => "235 2.7.0 welcome".into(),
                (false, false) => "535 5.7.8 who are you?".into(),
            }
        } else {
            match (is_pop, command.split(' ').next().unwrap_or_default()) {
                (true, "CAPA") => format!("+OK\r\nSASL {ways}\r\nUIDL\r\nTOP\r\nRESP-CODES\r\n."),
                (true, "STAT") => "+OK 0 0".into(),
                (true, "LIST" | "UIDL") => "+OK\r\n.".into(),
                (true, _) => "+OK".into(),
                (false, "EHLO") => format!("250-localhost\r\n250-SIZE 1000000\r\n250 AUTH {ways}"),
                (false, "QUIT") => "221 bye".into(),
                (false, _) => "250 ok".into(),
            }
        };
        say(&mut io, &answer).await?;
        if command == "QUIT" {
            return io.get_mut().shutdown().await;
        }
    }
}

/// Whether somebody may come in. For SCRAM nobody is known here.
async fn sign_in(
    shared: &Shared,
    io: &mut BufReader<TlsStream<TcpStream>>,
    mechanism: &str,
    command: &str,
    is_pop: bool,
) -> std::io::Result<bool> {
    let sent = match command.split(' ').nth(2) {
        Some(sent) => sent.to_owned(),
        None => {
            say(io, if is_pop { "+ " } else { "334 " }).await?;
            hear(io).await?.unwrap_or_default()
        }
    };
    let sent =
        String::from_utf8(BASE64_STANDARD.decode(sent).unwrap_or_default()).unwrap_or_default();
    if let Some(service) = &shared.service {
        // user=anna^Aauth=Bearer token^A^A
        let token = sent
            .split('\x01')
            .find_map(|part| part.strip_prefix("auth=Bearer "));
        return Ok(mechanism == "XOAUTH2" && token.is_some_and(|t| service.is_valid(t)));
    }
    // The password is what comes last in PLAIN.
    Ok(
        mechanism == "PLAIN"
            && sent.rsplit('\0').next() == Some(&**shared.password.lock().unwrap()),
    )
}

async fn say(io: &mut BufReader<TlsStream<TcpStream>>, line: &str) -> std::io::Result<()> {
    io.get_mut()
        .write_all(format!("{line}\r\n").as_bytes())
        .await?;
    io.get_mut().flush().await
}

async fn hear(io: &mut BufReader<TlsStream<TcpStream>>) -> std::io::Result<Option<String>> {
    let mut line = String::new();
    let n = io.read_line(&mut line).await?;
    Ok((n > 0).then(|| line.trim_end().to_owned()))
}

/// A certificate in front of a server on the web that everything is passed on to.
pub struct Front {
    pub port: u16,
    _tasks: JoinSet<()>,
}

impl Front {
    /// `ca` has signed the certificate of the server at `port`.
    pub async fn new(identity: &Identity, port: u16, ca: &[u8]) -> Self {
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(ca.to_vec())).unwrap();
        let there = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let there = TlsConnector::from(Arc::new(there));
        let here = TlsAcceptor::from(config(identity));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut front = Self {
            port: listener.local_addr().unwrap().port(),
            _tasks: JoinSet::new(),
        };
        front._tasks.spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (here, there) = (here.clone(), there.clone());
                tokio::spawn(async move {
                    let mut a = here.accept(stream).await?;
                    let server = TcpStream::connect(("127.0.0.1", port)).await?;
                    let name = ServerName::try_from("localhost").unwrap();
                    let mut b = there.connect(name, server).await?;
                    tokio::io::copy_bidirectional(&mut a, &mut b).await
                });
            }
        });
        front
    }
}
