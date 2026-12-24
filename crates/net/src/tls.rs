//! Certificate verification with exceptions, and the TLS configuration everything shares.

use crate::host::Host;
use aws_lc_rs::digest;
use pr_types::{CertificateProblem, Error, ErrorKind, Result};
use rustls::{
    AlertDescription, CertificateError, CipherSuite, ClientConfig, DigitallySignedStruct,
    HandshakeKind, InvalidMessage, NamedGroup, OtherError, ProtocolVersion, RootCertStore,
    SignatureScheme,
    client::{
        ClientSessionStore, Resumption, Tls12ClientSessionValue, Tls13ClientSessionValue,
        WebPkiServerVerifier,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    crypto::{
        CryptoProvider, WebPkiSupportedAlgorithms, verify_tls12_signature, verify_tls13_signature,
    },
    pki_types::{CertificateDer, ServerName, UnixTime, pem::PemObject},
    server::ParsedCertificate,
};
use std::{
    collections::{HashSet, VecDeque},
    fmt,
    sync::{Arc, Mutex, OnceLock, PoisonError, RwLock},
    time::Duration,
};
use tokio::runtime::{Handle, RuntimeFlavor};
use x509_cert::{
    certificate::{CertificateInner, Raw},
    der::{
        self, DateTime, Decode, Reader, SliceReader,
        asn1::UintRef,
        oid::db::{
            rfc5280::{ANY_EXTENDED_KEY_USAGE, ID_KP_SERVER_AUTH},
            rfc5912::RSA_ENCRYPTION,
        },
    },
    ext::pkix::{ExtendedKeyUsage, SubjectAltName, name::GeneralName},
    spki::SubjectPublicKeyInfoOwned,
};

/// Servers whose sessions are remembered, and tickets kept for each. Two accounts rarely share a
/// server, and an account opens a handful of connections at once.
const SESSION_SERVERS: usize = 32;
const SESSION_TICKETS: usize = 4;
/// Servers whose certificate is remembered for [`NetContext::certificate_of`](crate::NetContext).
const SEEN_SERVERS: usize = 64;
/// Windows and macOS fetch whatever address a certificate names, to complete its chain or to ask
/// whether it was revoked, and they do so before anything about it is trusted.
const SYSTEM_GOES_ONLINE: bool = cfg!(any(windows, target_vendor = "apple"));
/// Signatures by smaller keys are not checked, so no connection is possible.
const SMALLEST_RSA: usize = 2048 / 8;

/// The SHA-256 of a certificate the user accepted for one server although it does not verify.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CertificateException {
    endpoint: Endpoint,
    sha256: [u8; 32],
}

impl CertificateException {
    /// Takes the values as they appear in [`CertificateProblem`]; `sha256` is 64 hex digits.
    pub fn new(host: &str, port: u16, sha256: &str) -> Result<Self> {
        let digits: Option<Vec<u8>> = sha256
            .chars()
            .map(|c| c.to_digit(16).and_then(|d| u8::try_from(d).ok()))
            .collect();
        let bytes = |digits: Vec<u8>| -> Vec<u8> {
            let pairs = digits.as_chunks().0.iter();
            pairs.map(|[high, low]| (high << 4) | low).collect()
        };
        let sha256 = digits
            .filter(|digits| digits.len() == 64)
            .and_then(|digits| <[u8; 32]>::try_from(bytes(digits)).ok())
            .ok_or_else(|| Error::invalid("A certificate fingerprint is 64 hexadecimal digits"))?;
        Ok(Self {
            endpoint: Endpoint {
                host: Host::parse(host)?,
                port,
            },
            sha256,
        })
    }
}

/// The certificate a server of an account presented most recently, from
/// [`NetContext::certificate_of`](crate::NetContext::certificate_of).
///
/// It answers what [`CertificateProblem::can_trust`] depends on: whether the server had a valid
/// certificate before, and whether a bad one is the old one that has merely expired.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenCertificate {
    /// SHA-256 in the form of [`CertificateProblem::sha256`].
    pub sha256: String,
    /// SHA-256 of the public key (SubjectPublicKeyInfo) in the same form. It stays the same when a
    /// certificate is renewed for the same key.
    pub public_key: String,
    /// What came of checking it. An exception makes no difference here.
    pub standing: Standing,
}

/// The result of checking a certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// Issued by a trusted authority for this server.
    Valid,
    /// It was valid until it expired, and nothing else is wrong with it.
    Expired,
    /// Anything else, such as self-signed or issued for another server.
    Invalid,
}

/// Reads the certificates of a PEM file, for [`NetOptions::extra_roots`](crate::NetOptions).
pub fn roots_from_pem(pem: &[u8]) -> Result<Vec<CertificateDer<'static>>> {
    let certificates: Vec<_> = CertificateDer::pem_slice_iter(pem)
        .collect::<Result<_, _>>()
        .map_err(|_| Error::invalid("The certificate file is damaged"))?;
    if certificates.is_empty() {
        return Err(Error::invalid(
            "The file contains no certificate in PEM format",
        ));
    }
    Ok(certificates)
}

/// What a TLS handshake settled on. `Display` gives the line shown in diagnostics, such as
/// `TLS 1.3, X25519MLKEM768, AES-256-GCM`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsInfo {
    /// `TLS 1.2` or `TLS 1.3`.
    pub version: &'static str,
    /// The key exchange group. Absent when a TLS 1.2 session was resumed.
    pub key_exchange: Option<String>,
    /// What encrypts the data, such as `AES-256-GCM`.
    pub cipher: String,
    /// The session continued an earlier one, so no certificate was presented this time.
    pub resumed: bool,
}

impl TlsInfo {
    pub(crate) fn of(c: &rustls::ClientConnection) -> Self {
        Self {
            version: match c.protocol_version() {
                Some(ProtocolVersion::TLSv1_3) => "TLS 1.3",
                Some(ProtocolVersion::TLSv1_2) => "TLS 1.2",
                _ => "TLS",
            },
            key_exchange: c
                .negotiated_key_exchange_group()
                .map(|g| format!("{:?}", g.name())),
            cipher: c
                .negotiated_cipher_suite()
                .map_or_else(String::new, |s| cipher(s.suite())),
            resumed: c.handshake_kind() == Some(HandshakeKind::Resumed),
        }
    }
}

impl fmt::Display for TlsInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.version)?;
        if let Some(group) = &self.key_exchange {
            write!(f, ", {group}")?;
        }
        if !self.cipher.is_empty() {
            write!(f, ", {}", self.cipher)?;
        }
        if self.resumed {
            f.write_str(", resumed")?;
        }
        Ok(())
    }
}

/// The part of a name like `TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384` or `TLS13_AES_256_GCM_SHA384`
/// that says how data is encrypted.
fn cipher(suite: CipherSuite) -> String {
    let name = format!("{suite:?}");
    let name = name.split_once("_WITH_").map_or(&*name, |(_, rest)| rest);
    let name = name.strip_prefix("TLS13_").unwrap_or(name);
    let name = name.rsplit_once("_SHA").map_or(name, |(rest, _)| rest);
    name.replace('_', "-")
}

/// The server a connection is meant for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Endpoint {
    pub(crate) host: Host,
    pub(crate) port: u16,
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.host)
    }
}

/// What the verifier has to know about a handshake beyond what rustls tells it.
#[derive(Debug, Clone)]
pub(crate) struct Expected {
    pub(crate) endpoint: Endpoint,
    /// The server belongs to an account, so the user's exceptions apply. They do not for sign-in
    /// services, discovery and anything a message points to.
    pub(crate) account: bool,
}

tokio::task_local! {
    /// Set while a handshake is polled.
    ///
    /// rustls tells a verifier the name of the server but not the port, and exceptions are per
    /// port. A verifier per connection would know it, but sessions can only be resumed between
    /// connections that share one verifier.
    pub(crate) static EXPECTED: Expected;
}

/// The client configurations and the verifier most of them share.
#[derive(Debug)]
pub(crate) struct Tls {
    /// For line protocols: no ALPN.
    pub(crate) text: Arc<ClientConfig>,
    /// For HTTP: offers HTTP/2 and HTTP/1.1.
    pub(crate) http: ClientConfig,
    /// For HTTP to addresses that somebody else chose.
    pub(crate) public: ClientConfig,
    http_sessions: Arc<Sessions>,
    verifier: Arc<Verifier>,
}

impl Tls {
    pub(crate) fn new(
        exceptions: HashSet<CertificateException>,
        extra_roots: Vec<CertificateDer<'static>>,
        proxied: bool,
    ) -> Result<Self> {
        // Named explicitly: with more than one provider linked, rustls refuses to choose.
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let verifier = |by: By, exceptions, extra_roots| -> Result<Arc<Verifier>> {
            let verifier = Verifier::new(by, provider.clone(), exceptions, extra_roots);
            verifier.map(Arc::new)
        };
        // Around the proxy, and from a message into the local network: neither may happen.
        let (all, public) = if !SYSTEM_GOES_ONLINE {
            let all = verifier(By::System, exceptions, extra_roots)?;
            (all.clone(), all)
        } else if proxied {
            let all = verifier(By::Us, exceptions, extra_roots)?;
            (all.clone(), all)
        } else {
            (
                verifier(By::System, exceptions, extra_roots.clone())?,
                // Exceptions are for servers of accounts.
                verifier(By::Us, HashSet::new(), extra_roots)?,
            )
        };
        let config =
            |verifier: &Arc<Verifier>, alpn: &[&[u8]], resumption| -> Result<ClientConfig> {
                let mut config = ClientConfig::builder_with_provider(provider.clone())
                    .with_safe_default_protocol_versions()
                    .map_err(|_| Error::internal("The TLS configuration was refused"))?
                    .dangerous()
                    .with_custom_certificate_verifier(verifier.clone())
                    .with_no_client_auth();
                config.alpn_protocols = alpn.iter().map(|p| p.to_vec()).collect();
                config.resumption = resumption;
                Ok(config)
            };
        let verifier = all;
        let sessions = || Arc::new(Sessions::new(verifier.clone()));
        let http_sessions = sessions();
        let http: [&[u8]; 2] = [b"h2", b"http/1.1"];
        Ok(Self {
            text: Arc::new(config(&verifier, &[], Resumption::store(sessions()))?),
            http: config(&verifier, &http, Resumption::store(http_sessions.clone()))?,
            // A session ticket tells a server who is coming back as well as a cookie does.
            public: config(&public, &http, Resumption::disabled())?,
            http_sessions,
            verifier,
        })
    }

    pub(crate) fn set_exceptions(&self, exceptions: HashSet<CertificateException>) {
        *self
            .verifier
            .exceptions
            .write()
            .unwrap_or_else(PoisonError::into_inner) = exceptions;
    }

    pub(crate) fn certificate_of(&self, endpoint: &Endpoint) -> Option<SeenCertificate> {
        let seen = self
            .verifier
            .seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        seen.iter()
            .find(|(e, _)| e == endpoint)
            .map(|(_, certificate)| certificate.clone())
    }

    pub(crate) fn http_security(&self, host: &Host) -> Option<String> {
        self.http_sessions.with(&host.server_name().ok()?, |s| {
            s.handshake.as_ref().map(TlsInfo::to_string)
        })
    }
}

/// Who checks a certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum By {
    /// The operating system, as for its other programs.
    System,
    /// This program, without asking anybody.
    Us,
}

enum Check {
    System(rustls_platform_verifier::Verifier),
    Us(Offline),
    /// The system has no list of trusted authorities at all.
    Nobody,
}

/// Checks certificates with the authorities that the system trusts, and without the network.
struct Offline {
    provider: Arc<CryptoProvider>,
    /// In addition to those of the system.
    extra: RootCertStore,
    /// Made when it is needed, because reading the authorities takes a while.
    verifier: OnceLock<Option<Arc<WebPkiServerVerifier>>>,
}

impl Offline {
    fn verifier(&self) -> Option<&WebPkiServerVerifier> {
        let make = || {
            let found = rustls_native_certs::load_native_certs();
            for error in &found.errors {
                tracing::warn!(%error, "some trusted certificate authorities are missing");
            }
            let mut roots = self.extra.clone();
            roots.add_parsable_certificates(found.certs);
            WebPkiServerVerifier::builder_with_provider(roots.into(), self.provider.clone())
                .build()
                .inspect_err(|e| tracing::warn!(error = %e, "no trusted certificate authorities"))
                .ok()
        };
        self.verifier.get_or_init(make).as_deref()
    }
}

/// Checks certificates, and applies the user's exceptions.
struct Verifier {
    check: Check,
    algorithms: WebPkiSupportedAlgorithms,
    exceptions: RwLock<HashSet<CertificateException>>,
    /// Servers that were accepted through an exception. See [`Sessions`].
    excepted: RwLock<HashSet<ServerName<'static>>>,
    /// Oldest first.
    seen: Mutex<VecDeque<(Endpoint, SeenCertificate)>>,
}

impl fmt::Debug for Verifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Verifier").finish_non_exhaustive()
    }
}

impl Verifier {
    fn new(
        by: By,
        provider: Arc<CryptoProvider>,
        exceptions: HashSet<CertificateException>,
        extra_roots: Vec<CertificateDer<'static>>,
    ) -> Result<Self> {
        let algorithms = provider.signature_verification_algorithms;
        let damaged = || Error::invalid("An additional certificate authority is damaged");
        let check = if by == By::Us {
            let mut extra = RootCertStore::empty();
            for root in extra_roots {
                extra.add(root).map_err(|_| damaged())?;
            }
            Check::Us(Offline {
                provider,
                extra,
                verifier: OnceLock::new(),
            })
        } else if extra_roots.is_empty() {
            // Without roots every connection fails with a certificate problem that says why. That
            // is easier to act on than a program that does not start.
            rustls_platform_verifier::Verifier::new(provider)
                .inspect_err(|e| tracing::warn!(error = %e, "no trusted certificate authorities"))
                .map_or(Check::Nobody, Check::System)
        } else {
            let verifier =
                rustls_platform_verifier::Verifier::new_with_extra_roots(extra_roots, provider);
            Check::System(verifier.map_err(|_| damaged())?)
        };
        Ok(Self {
            check,
            algorithms,
            exceptions: RwLock::new(exceptions),
            excepted: RwLock::default(),
            seen: Mutex::default(),
        })
    }

    fn check(
        &self,
        leaf: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let check = || {
            let verifier: Option<&dyn ServerCertVerifier> = match &self.check {
                Check::System(system) => Some(system),
                Check::Us(offline) => offline.verifier().map(|v| v as _),
                Check::Nobody => None,
            };
            verifier
                .ok_or(CertificateError::UnknownIssuer)?
                .verify_server_cert(leaf, intermediates, name, ocsp, now)
        };
        // Windows and macOS may go online to find out whether a certificate was revoked. Windows
        // gives up after ten seconds, during which nothing else could run on this thread.
        let may_block = SYSTEM_GOES_ONLINE || cfg!(test);
        let others_can_move = Handle::try_current()
            .is_ok_and(|runtime| runtime.runtime_flavor() == RuntimeFlavor::MultiThread);
        if may_block && others_can_move {
            tokio::task::block_in_place(check)
        } else {
            check()
        }
    }

    fn has_authorities(&self) -> bool {
        match &self.check {
            Check::System(_) => true,
            Check::Us(offline) => offline.verifier().is_some(),
            Check::Nobody => false,
        }
    }

    fn remember(
        &self,
        endpoint: Endpoint,
        leaf: &CertificateDer<'_>,
        key: &ParsedCertificate<'_>,
        standing: Standing,
    ) {
        let certificate = SeenCertificate {
            sha256: hex(&sha256(leaf)),
            public_key: hex(&sha256(&key.subject_public_key_info())),
            standing,
        };
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        seen.retain(|(e, _)| *e != endpoint);
        if seen.len() >= SEEN_SERVERS {
            seen.pop_front();
        }
        seen.push_back((endpoint, certificate));
    }

    /// Everything that is wrong with the certificate, not only what was noticed first: accepting
    /// an expired certificate is one decision, accepting one for another name is another.
    fn problem(
        &self,
        endpoint: &Endpoint,
        leaf: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        now: UnixTime,
        first: rustls::Error,
    ) -> (CertificateProblem, Standing) {
        let facts = Facts::read(leaf);
        let mut reasons = Vec::new();
        // A date in the way hides whether the chain is any good. Ask again as of a time when the
        // certificate was valid, as close to now as possible, because intermediates change too.
        let as_of = |seconds| {
            // The system check of Windows cannot count any further.
            const YEAR_2184: u64 = 6_750_000_000;
            if cfg!(windows) && seconds > YEAR_2184 {
                return None;
            }
            let then = UnixTime::since_unix_epoch(Duration::from_secs(seconds));
            self.check(leaf, intermediates, name, &[], then).err()
        };
        let period = facts.period(now);
        let remaining = match period {
            Period::Current => Some(first),
            Period::Over => {
                reasons.push(format!("expired on {}", date(facts.not_after)));
                as_of(facts.not_after)
            }
            Period::NotYet => {
                reasons.push(format!("not valid before {}", date(facts.not_before)));
                as_of(facts.not_before)
            }
        };
        let wrong_name = ParsedCertificate::try_from(leaf)
            .and_then(|parsed| rustls::client::verify_server_name(&parsed, name))
            .is_err();
        let only_expired =
            period == Period::Over && remaining.is_none() && !wrong_name && !facts.wrong_purpose;
        match remaining {
            Some(rustls::Error::InvalidCertificate(e)) => match e {
                CertificateError::NotValidForName
                | CertificateError::NotValidForNameContext { .. }
                    if wrong_name => {}
                CertificateError::UnknownIssuer if !self.has_authorities() => {
                    reasons.insert(
                        0,
                        "this computer has no list of trusted certificate authorities".into(),
                    );
                }
                CertificateError::UnknownIssuer if facts.self_signed => {
                    reasons.insert(0, "self-signed certificate".into());
                }
                CertificateError::UnknownIssuer => {
                    reasons.insert(
                        0,
                        "issued by an authority this computer does not trust".into(),
                    );
                }
                CertificateError::Revoked => reasons.insert(0, "revoked by its issuer".into()),
                CertificateError::Expired
                | CertificateError::ExpiredContext { .. }
                | CertificateError::NotValidYet
                | CertificateError::NotValidYetContext { .. } => {
                    reasons.push("a certificate in its chain is expired or not valid yet".into());
                }
                _ if facts.self_signed => reasons.insert(0, "self-signed certificate".into()),
                _ if facts.wrong_purpose => {}
                _ => reasons.push("the certificate chain is not valid".into()),
            },
            Some(_) => reasons.push("it could not be checked".into()),
            None => {}
        }
        if facts.wrong_purpose {
            reasons.push("not meant for servers".into());
        }
        if wrong_name {
            reasons.push(facts.issued_for());
        }
        let problem = CertificateProblem {
            host: endpoint.host.to_string(),
            port: endpoint.port,
            sha256: hex(&facts.sha256),
            subject: facts.subject,
            issuer: facts.issuer,
            not_after: i64::try_from(facts.not_after).unwrap_or(i64::MAX),
            reason: reasons.join("; "),
            can_trust: false,
        };
        (
            problem,
            if only_expired {
                Standing::Expired
            } else {
                Standing::Invalid
            },
        )
    }
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let checked = self.check(leaf, intermediates, name, ocsp, now);
        // rustls uses the same parser to check the handshake signature, so with a certificate it
        // cannot read the connection fails whatever is decided here, and so it does with a key that
        // is too short. No use offering an exception.
        let Ok(parsed) = ParsedCertificate::try_from(leaf) else {
            return checked;
        };
        if has_short_key(leaf) {
            return Err(CertificateError::BadSignature.into());
        }
        // Without knowing which server this is there can be no exception for it.
        let expected = EXPECTED.try_with(Clone::clone).ok();
        let Some(Expected { endpoint, account }) = expected
            .filter(|e| e.endpoint.host.server_name().ok().as_ref() == Some(&name.to_owned()))
        else {
            return checked;
        };
        let error = match checked {
            Ok(verified) => {
                if account {
                    self.remember(endpoint, leaf, &parsed, Standing::Valid);
                }
                return Ok(verified);
            }
            Err(e) => e,
        };
        let (problem, standing) = self.problem(&endpoint, leaf, intermediates, name, now, error);
        if account {
            self.remember(endpoint.clone(), leaf, &parsed, standing);
            let wanted = CertificateException {
                endpoint,
                sha256: sha256(leaf),
            };
            if self
                .exceptions
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&wanted)
            {
                self.excepted
                    .write()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(name.to_owned());
                return Ok(ServerCertVerified::assertion());
            }
        }
        Err(CertificateError::Other(OtherError(Arc::new(Rejected(problem)))).into())
    }

    // The signature proves that the server holds the key of the certificate. That is checked for
    // excepted certificates like for any other: the fingerprint alone could be replayed by anyone.
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

/// Whether the certificate has an RSA key that signatures are not checked with.
fn has_short_key(leaf: &CertificateDer<'_>) -> bool {
    let modulus = |key: &SubjectPublicKeyInfoOwned| -> der::Result<usize> {
        let mut reader = SliceReader::new(key.subject_public_key.raw_bytes())?;
        reader.sequence(|numbers| {
            let modulus = UintRef::decode(numbers)?;
            UintRef::decode(numbers)?;
            Ok::<_, der::Error>(modulus.as_bytes().len())
        })
    };
    CertificateInner::<Raw>::from_der(leaf).is_ok_and(|cert| {
        let key = cert.tbs_certificate().subject_public_key_info();
        key.algorithm.oid == RSA_ENCRYPTION && modulus(key).is_ok_and(|len| len < SMALLEST_RSA)
    })
}

fn sha256(der: &[u8]) -> [u8; 32] {
    let mut out = [0; 32];
    out.copy_from_slice(digest::digest(&digest::SHA256, der).as_ref());
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Carries the problem through rustls, tokio-rustls and reqwest to [`handshake_error`].
#[derive(Debug)]
struct Rejected(CertificateProblem);

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("certificate not accepted")
    }
}
impl std::error::Error for Rejected {}

/// Turns a failed handshake into what the user can do about it.
pub(crate) fn handshake_error(error: &rustls::Error, endpoint: &Endpoint) -> Error {
    use AlertDescription as Alert;
    let host = &endpoint.host;
    match error {
        rustls::Error::InvalidCertificate(CertificateError::Other(OtherError(inner)))
            if inner.is::<Rejected>() =>
        {
            match inner.downcast_ref::<Rejected>() {
                Some(Rejected(problem)) => Error::certificate(problem.clone()),
                None => Error::internal("lost certificate problem"),
            }
        }
        // No details, because an exception would not help: see `verify_server_cert`.
        rustls::Error::InvalidCertificate(_)
        | rustls::Error::NoCertificatesPresented
        | rustls::Error::InvalidCertRevocationList(_)
        | rustls::Error::UnsupportedNameType => Error::new(
            ErrorKind::Certificate,
            format!(
                "{host} has a damaged or outdated certificate that cannot be used for a secure connection"
            ),
        ),
        rustls::Error::PeerIncompatible(_)
        | rustls::Error::AlertReceived(
            Alert::HandshakeFailure
            | Alert::ProtocolVersion
            | Alert::InsufficientSecurity
            | Alert::NoApplicationProtocol,
        ) => Error::tls_required(format!("{host} only offers outdated encryption")),
        rustls::Error::InvalidMessage(InvalidMessage::InvalidContentType) => {
            Error::tls_required(format!(
                "{host} does not use TLS from the start on port {}. It may expect STARTTLS",
                endpoint.port
            ))
        }
        rustls::Error::AlertReceived(_) => {
            Error::protocol(format!("{host} refused to set up a secure connection"))
        }
        _ => Error::protocol(format!("The secure connection to {host} failed")),
    }
}

/// The error for a connection that failed after the handshake.
pub(crate) fn broken(error: &rustls::Error, host: impl fmt::Display) -> Error {
    match error {
        // With TLS 1.3 servers only say this once the client believes to be done.
        rustls::Error::AlertReceived(AlertDescription::CertificateRequired) => Error::unsupported(
            format!("{host} requires a client certificate, which is not supported"),
        ),
        _ => Error::network(format!("The secure connection to {host} broke")),
    }
}

/// What a certificate says about itself.
struct Facts {
    sha256: [u8; 32],
    subject: String,
    issuer: String,
    self_signed: bool,
    /// Restricted to purposes that do not include identifying a server.
    wrong_purpose: bool,
    /// Seconds since 1970. `not_before` 0 and `not_after` 0 when the certificate is unreadable.
    not_before: u64,
    not_after: u64,
    names: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Period {
    Current,
    Over,
    NotYet,
}

impl Facts {
    fn read(der: &CertificateDer<'_>) -> Self {
        let sha256 = sha256(der);
        // Unlike the default profile this one accepts odd serial numbers, which old devices with
        // self-signed certificates have.
        let Ok(cert) = CertificateInner::<Raw>::from_der(der) else {
            return Self {
                sha256,
                subject: "unreadable".into(),
                issuer: "unreadable".into(),
                self_signed: false,
                wrong_purpose: false,
                not_before: 0,
                not_after: 0,
                names: Vec::new(),
            };
        };
        let tbs = cert.tbs_certificate();
        let names: Vec<String> = match tbs.get_extension::<SubjectAltName>() {
            Ok(Some((_, SubjectAltName(names)))) => names
                .iter()
                .filter_map(|name| match name {
                    // Only what is a server name. Any other text would be the server's words in a
                    // sentence that is ours.
                    GeneralName::DnsName(name) => {
                        is_server_name(name.as_str()).then(|| name.to_string())
                    }
                    GeneralName::IpAddress(ip) => ip_literal(ip.as_bytes()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let subject = displayable(&tbs.subject().to_string());
        Self {
            sha256,
            // A subject is optional when there are alternative names.
            subject: match names.first() {
                Some(name) if subject.is_empty() => name.clone(),
                _ => subject,
            },
            issuer: displayable(&tbs.issuer().to_string()),
            self_signed: tbs.issuer() == tbs.subject(),
            wrong_purpose: matches!(
                tbs.get_extension::<ExtendedKeyUsage>(),
                Ok(Some((_, ExtendedKeyUsage(purposes))))
                    if !purposes.contains(&ID_KP_SERVER_AUTH) && !purposes.contains(&ANY_EXTENDED_KEY_USAGE)
            ),
            not_before: tbs.validity().not_before.to_unix_duration().as_secs(),
            not_after: tbs.validity().not_after.to_unix_duration().as_secs(),
            names,
        }
    }

    fn period(&self, now: UnixTime) -> Period {
        let now = now.as_secs();
        if self.not_after != 0 && now > self.not_after {
            Period::Over
        } else if self.not_after != 0 && now < self.not_before {
            Period::NotYet
        } else {
            Period::Current
        }
    }

    fn issued_for(&self) -> String {
        const SHOWN: usize = 3;
        if self.names.is_empty() {
            return "it does not say which server it is for".into();
        }
        let shown = self.names.get(..SHOWN).unwrap_or(&self.names).join(", ");
        match self.names.len().saturating_sub(SHOWN) {
            0 => format!("issued for {shown}"),
            more => format!("issued for {shown} and {more} more"),
        }
    }
}

fn is_server_name(name: &str) -> bool {
    let bare = name.strip_prefix("*.").unwrap_or(name);
    matches!(ServerName::try_from(bare), Ok(ServerName::DnsName(_)))
}

fn ip_literal(bytes: &[u8]) -> Option<String> {
    <[u8; 4]>::try_from(bytes)
        .map(|b| std::net::Ipv4Addr::from(b).to_string())
        .or_else(|_| <[u8; 16]>::try_from(bytes).map(|b| std::net::Ipv6Addr::from(b).to_string()))
        .ok()
}

fn date(unix: u64) -> String {
    match DateTime::from_unix_duration(Duration::from_secs(unix)) {
        Ok(d) => format!("{:04}-{:02}-{:02}", d.year(), d.month(), d.day()),
        Err(_) => "an unknown date".into(),
    }
}

/// The text goes into the dialog in which the user decides whether to trust the server, and the
/// server wrote it: no control characters, nothing that reorders or hides text, no walls of text.
fn displayable(s: &str) -> String {
    const MAX: usize = 200;
    let mut out: String = s
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| match c {
            '\u{ad}'
            | '\u{61c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0000}'..='\u{e007f}' => char::REPLACEMENT_CHARACTER,
            c => c,
        })
        .take(MAX + 1)
        .collect();
    if out.chars().count() > MAX {
        out.pop();
        out.push('…');
    }
    out
}

/// Remembers sessions, so that reconnecting costs one round trip less and no certificate check.
///
/// A resumed session skips verification. That is fine for a server that verified, but a server
/// accepted through an exception must be checked every time: the user may have withdrawn the
/// exception, and it covers one port while sessions are found by name alone.
struct Sessions {
    verifier: Arc<Verifier>,
    /// Least recently used first. A few dozen entries at most, so a list beats a map.
    servers: Mutex<VecDeque<(ServerName<'static>, Session)>>,
}

#[derive(Default)]
struct Session {
    /// The connections of the HTTP client are out of reach, but this much rustls tells about them.
    handshake: Option<TlsInfo>,
    group: Option<NamedGroup>,
    tls12: Option<Tls12ClientSessionValue>,
    tls13: VecDeque<Tls13ClientSessionValue>,
}

impl Sessions {
    fn new(verifier: Arc<Verifier>) -> Self {
        Self {
            verifier,
            servers: Mutex::default(),
        }
    }

    fn resumable(&self, name: &ServerName<'_>) -> bool {
        !self
            .verifier
            .excepted
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&name.to_owned())
    }

    fn update(&self, name: ServerName<'static>, change: impl FnOnce(&mut Session)) {
        let mut servers = self.servers.lock().unwrap_or_else(PoisonError::into_inner);
        let known = servers
            .iter()
            .position(|(n, _)| *n == name)
            .and_then(|at| servers.remove(at));
        let (name, mut session) = known.unwrap_or_else(|| (name, Session::default()));
        change(&mut session);
        if servers.len() >= SESSION_SERVERS {
            servers.pop_front();
        }
        servers.push_back((name, session));
    }

    fn with<T>(
        &self,
        name: &ServerName<'_>,
        read: impl FnOnce(&mut Session) -> Option<T>,
    ) -> Option<T> {
        let mut servers = self.servers.lock().unwrap_or_else(PoisonError::into_inner);
        servers
            .iter_mut()
            .find(|(n, _)| n == name)
            .and_then(|(_, session)| read(session))
    }
}

impl fmt::Debug for Sessions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sessions").finish_non_exhaustive()
    }
}

impl ClientSessionStore for Sessions {
    fn set_kx_hint(&self, name: ServerName<'static>, group: NamedGroup) {
        self.update(name, |s| {
            s.group = Some(group);
            // Only called for TLS 1.3.
            s.handshake = Some(TlsInfo {
                version: "TLS 1.3",
                key_exchange: Some(format!("{group:?}")),
                cipher: String::new(),
                resumed: false,
            });
        });
    }

    fn kx_hint(&self, name: &ServerName<'_>) -> Option<NamedGroup> {
        self.with(name, |s| s.group)
    }

    fn set_tls12_session(&self, name: ServerName<'static>, value: Tls12ClientSessionValue) {
        let value = self.resumable(&name).then_some(value);
        self.update(name, |s| {
            s.tls12 = value;
            s.handshake = Some(TlsInfo {
                version: "TLS 1.2",
                key_exchange: None,
                cipher: String::new(),
                resumed: false,
            });
        });
    }

    fn tls12_session(&self, name: &ServerName<'_>) -> Option<Tls12ClientSessionValue> {
        if self.resumable(name) {
            self.with(name, |s| s.tls12.clone())
        } else {
            None
        }
    }

    fn remove_tls12_session(&self, name: &ServerName<'static>) {
        self.with(name, |s| s.tls12.take());
    }

    fn insert_tls13_ticket(&self, name: ServerName<'static>, value: Tls13ClientSessionValue) {
        let cipher = cipher(value.suite().common.suite);
        let value = self.resumable(&name).then_some(value);
        self.update(name, |s| {
            if s.tls13.len() >= SESSION_TICKETS {
                s.tls13.pop_front();
            }
            s.tls13.extend(value);
            if let Some(handshake) = &mut s.handshake {
                handshake.cipher = cipher;
            }
        });
    }

    fn take_tls13_ticket(&self, name: &ServerName<'static>) -> Option<Tls13ClientSessionValue> {
        // The newest lives longest. Each is used once, so that connections cannot be linked.
        if self.resumable(name) {
            self.with(name, |s| s.tls13.pop_back())
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        NetContext, NetOptions,
        testing::{Authority, Dice, Identity, acceptor, echo_tls, provider, self_signed},
    };
    use pr_types::TlsMode;

    /// Anybody can send anything as a certificate, before we know who it is.
    #[test]
    fn damaged_certificates_are_neither_accepted_nor_harmful() {
        let ca = Authority::new();
        let good = ca.issue_with(&["mail.test", "*.mail.test", "127.0.0.1"], |p| {
            p.distinguished_name
                .push(rcgen::DnType::OrganizationName, "Größe + \"Co\"; <Ltd>, #1");
            p.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];
        });
        let good = good.leaf().to_vec();
        let roots = vec![ca.root.clone()];
        // macOS forgives damage outside of what was signed. The handshake does not, which reads the key by itself.
        let by = if cfg!(target_os = "linux") {
            By::System
        } else {
            By::Us
        };
        let verifier = Verifier::new(by, provider(), HashSet::new(), roots).unwrap();
        let verify = |der: Vec<u8>| {
            let expected = Expected {
                endpoint: Endpoint {
                    host: Host::parse("mail.test").unwrap(),
                    port: 993,
                },
                account: true,
            };
            let name = expected.endpoint.host.server_name().unwrap();
            let der = CertificateDer::from(der);
            EXPECTED.sync_scope(expected, || {
                verifier.verify_server_cert(&der, &[], &name, &[], UnixTime::now())
            })
        };
        verify(good.clone()).unwrap();

        let mut dice = Dice(3);
        let mut described = 0;
        for _ in 0..5000 {
            let mut der = good.clone();
            for _ in 0..=dice.below(3) {
                let at = dice.below(der.len() + 1);
                let value = dice.below(256) as u8;
                let end = (at + usize::from(value % 9)).min(der.len());
                match (dice.below(6), der.get_mut(at)) {
                    (0 | 1, Some(byte)) => *byte = value,
                    (2, Some(byte)) => *byte ^= 1 << (value % 8),
                    (3, _) => der.truncate(at),
                    (4, _) => drop(der.drain(at..end)),
                    _ => der.insert(at, value),
                }
            }
            if der == good {
                continue;
            }
            let error = verify(der).unwrap_err();
            let rustls::Error::InvalidCertificate(CertificateError::Other(OtherError(inner))) =
                &error
            else {
                continue;
            };
            let Some(Rejected(problem)) = inner.downcast_ref() else {
                continue;
            };
            described += 1;
            for text in [&problem.subject, &problem.issuer, &problem.reason] {
                assert!(text.chars().count() < 500, "{text:?}");
                assert!(!text.contains(char::is_control), "{text:?}");
            }
            assert!(!problem.reason.is_empty());
        }
        assert!(described > 500, "only {described} were read at all");
    }

    /// Windows and macOS go online for what they check, so there it is done here behind a proxy.
    #[test]
    fn our_own_check_agrees_with_the_one_of_the_system() {
        let ca = Authority::new();
        let mut checks = Vec::new();
        for by in [By::System, By::Us] {
            let roots = vec![ca.root.clone()];
            let verifier = Verifier::new(by, provider(), HashSet::new(), roots).unwrap();
            let verify = |identity: &Identity, name: &'static str, now: UnixTime| {
                let name = ServerName::try_from(name).unwrap();
                match verifier.verify_server_cert(identity.leaf(), &[], &name, &[], now) {
                    Ok(_) => "accepted".to_owned(),
                    // Its details depend on who checks, and nobody sees them.
                    Err(rustls::Error::InvalidCertificate(e)) => format!("{e:?}")
                        .split([' ', '{', '('])
                        .next()
                        .unwrap()
                        .replace("Context", ""),
                    Err(e) => panic!("{e}"),
                }
            };
            let now = UnixTime::now();
            let good = ca.issue(&["mail.test"]);
            let old = ca.issue_with(&["mail.test"], |p| {
                p.not_after = rcgen::date_time_ymd(2020, 1, 1)
            });
            checks.push([
                verify(&good, "mail.test", now),
                verify(&good, "imap.test", now),
                verify(&old, "mail.test", now),
                verify(&Authority::new().issue(&["mail.test"]), "mail.test", now),
                verify(&self_signed(&["mail.test"]), "mail.test", now),
            ]);
            assert!(verifier.has_authorities());
        }
        if cfg!(target_os = "linux") {
            assert_eq!(checks[0], checks[1]);
        } else {
            // Windows and macOS have reasons of their own. We say what is wrong by looking ourselves.
            let accepted = |all: &[String; 5]| all.each_ref().map(|c| c == "accepted");
            assert_eq!(accepted(&checks[0]), accepted(&checks[1]));
        }
        // The other authority has the same name, so only the signature tells them apart.
        let expected = [
            "accepted",
            "NotValidForName",
            "Expired",
            "BadSignature",
            "UnknownIssuer",
        ];
        assert_eq!(checks[1], expected);
    }

    #[test]
    fn a_damaged_authority_is_refused_whoever_checks() {
        for by in [By::System, By::Us] {
            let roots = vec![CertificateDer::from(vec![1, 2, 3])];
            let e = Verifier::new(by, provider(), HashSet::new(), roots).map(drop);
            assert_eq!(e.unwrap_err().kind, ErrorKind::Invalid);
        }
    }

    /// The way certificates are checked on Windows and macOS: on a runtime with several threads the
    /// other tasks move elsewhere, and the check still knows which server it is about.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_check_that_may_take_long() {
        let ca = Authority::new();
        let options = NetOptions {
            extra_roots: vec![ca.root.clone()],
            ..NetOptions::default()
        };
        let net = NetContext::new(options).unwrap();
        let good = echo_tls(acceptor(&ca.issue(&["localhost"]))).await;
        let bad = echo_tls(acceptor(&self_signed(&["localhost"]))).await;
        // On a worker thread, and in `block_on`, where this code runs.
        for spawned in [true, false] {
            let net = net.clone();
            let both = async move {
                let mut conn = net
                    .connect("localhost", good, TlsMode::Implicit)
                    .await
                    .unwrap();
                assert_eq!(conn.read_line(10).await.unwrap(), "hello");
                net.connect("localhost", bad, TlsMode::Implicit)
                    .await
                    .unwrap_err()
            };
            let e = if spawned {
                tokio::spawn(both).await.unwrap()
            } else {
                both.await
            };
            assert_eq!(e.kind, ErrorKind::Certificate);
            assert_eq!(e.certificate.unwrap().port, bad);
        }
    }
}
