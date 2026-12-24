//! [`NetContext`], through which every connection is made.

use crate::{
    conn::{BoxIo, Conn, Security},
    dial,
    host::Host,
    http,
    proxy::Proxy,
    sasl::Binding,
    tls::{
        CertificateException, EXPECTED, Endpoint, Expected, SeenCertificate, Tls, TlsInfo,
        handshake_error,
    },
};
use pr_types::{Error, Result, TlsMode};
use rustls::pki_types::CertificateDer;
use std::{sync::Arc, time::Duration};
use tokio_rustls::TlsConnector;

/// How to reach the network. The defaults suit a direct connection to servers with certificates
/// from public authorities.
#[derive(Debug, Clone)]
pub struct NetOptions {
    /// Sends everything except connections to this machine through a proxy. For another proxy make
    /// a new context: whoever changes it does not want the old connections to go on.
    pub proxy: Option<Proxy>,
    /// Certificates accepted although they do not verify. Can be replaced later with
    /// [`NetContext::set_exceptions`].
    pub exceptions: Vec<CertificateException>,
    /// Certificate authorities trusted in addition to those of the operating system.
    pub extra_roots: Vec<CertificateDer<'static>>,
    /// Limit for reaching a server, and again for the TLS handshake.
    pub connect_timeout: Duration,
    /// How long a server may stay silent in the middle of an exchange. It starts anew with every
    /// byte, so large transfers over slow lines are fine.
    pub io_timeout: Duration,
}

impl Default for NetOptions {
    fn default() -> Self {
        Self {
            proxy: None,
            exceptions: Vec::new(),
            extra_roots: Vec::new(),
            connect_timeout: Duration::from_secs(20),
            io_timeout: Duration::from_secs(60),
        }
    }
}

/// Opens connections. One per program, cloned to wherever it is needed; a clone is a pointer.
///
/// All connections share one TLS configuration with the operating system's certificate
/// verification, the user's exceptions and remembered TLS sessions. The verification of Windows and
/// macOS goes online, to addresses that the certificate names. Where that must not happen, this
/// crate does it itself, with the authorities that the system trusts but without looking for
/// revoked certificates: behind a proxy, and for addresses found in messages.
///
/// It needs a tokio runtime, best the one with several threads: checking a certificate can take
/// seconds on Windows and macOS, and that runtime lets other tasks go on meanwhile. A `LocalSet`
/// inside it does not allow this, and connecting from there panics on these systems.
#[derive(Debug, Clone)]
pub struct NetContext(pub(crate) Arc<Shared>);

#[derive(Debug)]
pub(crate) struct Shared {
    pub(crate) tls: Tls,
    pub(crate) proxy: Option<Proxy>,
    pub(crate) connect_timeout: Duration,
    pub(crate) io_timeout: Duration,
    pub(crate) http: http::Clients,
}

impl NetContext {
    /// Loads the trusted certificate authorities, which on Linux reads files. Fails only for
    /// invalid options.
    pub fn new(options: NetOptions) -> Result<Self> {
        let NetOptions {
            proxy,
            exceptions,
            extra_roots,
            connect_timeout,
            io_timeout,
        } = options;
        let tls = Tls::new(
            exceptions.into_iter().collect(),
            extra_roots,
            proxy.is_some(),
        )?;
        let http = http::Clients::new(&tls, proxy.as_ref(), connect_timeout, io_timeout)?;
        Ok(Self(Arc::new(Shared {
            tls,
            proxy,
            connect_timeout,
            io_timeout,
            http,
        })))
    }

    /// Replaces the accepted certificates. Applies to every connection made from now on, open ones
    /// stay as they are.
    pub fn set_exceptions(&self, exceptions: impl IntoIterator<Item = CertificateException>) {
        self.0.tls.set_exceptions(exceptions.into_iter().collect());
    }

    /// No request made from now on uses a connection that is open already. Those that are under way
    /// go on.
    ///
    /// To be called when the computer wakes up or changes networks. The connections kept for the
    /// next request are dead then, but nothing says so: the first request would wait a minute for
    /// an answer, and a message could not be said to have been sent or not.
    pub fn forget_connections(&self) {
        self.0.http.renew();
    }

    /// Whether connections go through a proxy. Then nothing may go around it, not even a DNS lookup:
    /// it would tell the local network, or whoever Tor is meant to keep out, where the mail is.
    pub fn uses_proxy(&self) -> bool {
        self.0.proxy.is_some()
    }

    /// The certificate this server presented the last time one was checked, whether it was accepted
    /// or not. Known for the last 64 servers reached with [`connect`](Self::connect) or
    /// [`http_account`](Self::http_account) since the program started.
    ///
    /// For deciding about exceptions: after a success with [`Standing::Valid`](crate::Standing),
    /// `public_key` is what to keep. After a failure it tells whether this is the same key and has
    /// only expired.
    pub fn certificate_of(&self, host: &str, port: u16) -> Option<SeenCertificate> {
        self.0.tls.certificate_of(&Endpoint {
            host: Host::parse(host).ok()?,
            port,
        })
    }

    /// How the latest HTTP connection to this server was protected, for diagnostics: `TLS 1.3,
    /// X25519MLKEM768, AES-256-GCM`, or just `TLS 1.2`, of which no more is known. `None` if there
    /// was none since the program started, and for a server with TLS 1.2 that does not resume
    /// sessions. For line protocols see [`Conn::security`].
    pub fn http_security(&self, host: &str) -> Option<String> {
        self.0.tls.http_security(&Host::parse(host).ok()?)
    }

    /// Connects to a server that speaks a line protocol.
    ///
    /// * [`TlsMode::Implicit`] returns after the TLS handshake.
    /// * [`TlsMode::StartTls`] returns an unencrypted connection. It refuses to send credentials
    ///   until [`Conn::start_tls`] has succeeded.
    /// * [`TlsMode::None`] works only when the server runs on this machine, judged by the address
    ///   connected to, and fails with [`TlsRequired`](pr_types::ErrorKind::TlsRequired) otherwise.
    ///   With a proxy it has to be `localhost` or a loopback address, as no other name is looked up
    ///   here.
    ///
    /// A certificate that does not verify fails with
    /// [`Certificate`](pr_types::ErrorKind::Certificate) and everything the user needs to decide
    /// about an exception.
    pub async fn connect(&self, host: &str, port: u16, tls: TlsMode) -> Result<Conn> {
        if port == 0 {
            return Err(Error::invalid("0 is not a valid port"));
        }
        let endpoint = Endpoint {
            host: Host::parse(host)?,
            port,
        };
        let stream: BoxIo = Box::new(dial::dial(&self.0, &endpoint, tls == TlsMode::None).await?);
        let (io, security) = match tls {
            TlsMode::Implicit => self.handshake(stream, &endpoint).await?,
            TlsMode::StartTls => (stream, Security::StartTlsPending),
            TlsMode::None => (stream, Security::ThisMachine),
        };
        tracing::debug!(port, ?security, "connected");
        Ok(Conn::new(
            io,
            endpoint,
            security,
            Some(self.clone()),
            self.0.io_timeout,
        ))
    }

    pub(crate) async fn handshake(
        &self,
        io: BoxIo,
        endpoint: &Endpoint,
    ) -> Result<(BoxIo, Security)> {
        let connector = TlsConnector::from(self.0.tls.text.clone());
        let expected = Expected {
            endpoint: endpoint.clone(),
            account: true,
        };
        let handshake = EXPECTED.scope(
            expected,
            connector.connect(endpoint.host.server_name()?, io),
        );
        let stream = tokio::time::timeout(self.0.connect_timeout, handshake)
            .await
            .map_err(|_| {
                Error::timeout(format!(
                    "{} did not answer on port {}. The port may expect another kind of encryption",
                    endpoint.host, endpoint.port
                ))
            })?
            .map_err(|e| {
                match e
                    .get_ref()
                    .and_then(|inner| inner.downcast_ref::<rustls::Error>())
                {
                    Some(tls) => handshake_error(tls, endpoint),
                    None => Error::network(format!(
                        "{} closed the connection while encryption was being set up",
                        endpoint.host
                    )),
                }
            })?;
        let (_, session) = stream.get_ref();
        let security = Security::Tls(Box::new((TlsInfo::of(session), Binding::of(session))));
        Ok((Box::new(stream), security))
    }
}
