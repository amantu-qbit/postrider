//! One error type for every crate, plus the projection of it that crosses to the UI.

use serde::{Deserialize, Serialize};
use std::fmt;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// What went wrong, in terms the engine can act on.
///
/// The engine decides between "retry later", "ask the user" and "give up" from the kind alone, so
/// protocol crates must map server responses precisely. When unsure, prefer `Protocol`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// Wrong password, revoked token, app password required. Needs the user.
    Auth,
    /// Could not reach the server, or the connection dropped. Transient.
    Network,
    /// The server did not answer in time. Transient.
    Timeout,
    /// The TLS certificate was not accepted. See [`Error::certificate`]. Needs the user.
    Certificate,
    /// TLS is unavailable or was refused although the account requires it. Never downgraded.
    TlsRequired,
    /// The server asked us to slow down. See [`Error::retry_after`]. Transient.
    RateLimited,
    /// Mailbox full, message too large, or a similar limit.
    Quota,
    /// The object does not exist (any more).
    NotFound,
    /// The server understood and refused.
    Permission,
    /// The server lacks this feature.
    Unsupported,
    /// From `sync`: the state is no longer valid (delta token expired, unreadable) and the scope has
    /// to be synced from scratch. From `apply` and `fetch_*`: the UIDVALIDITY in a `ref` is not the
    /// current one, and nothing was done.
    StateExpired,
    /// The connection dropped after a message was handed over but before the server confirmed it.
    /// Retrying could send it twice, so only the user may decide.
    Uncertain,
    /// The server sent something we could not understand.
    Protocol,
    /// The caller supplied something invalid.
    Invalid,
    /// It was changed elsewhere in the meantime. Nothing was written.
    Conflict,
    /// The local store is locked and needs the passphrase.
    Locked,
    /// Decryption, signature or key problem.
    Crypto,
    /// Local database or file problem.
    Storage,
    /// The operation was cancelled on purpose.
    Cancelled,
    /// A bug on our side.
    Internal,
}

impl ErrorKind {
    /// Worth retrying automatically with backoff.
    pub fn is_transient(self) -> bool {
        matches!(self, Self::Network | Self::Timeout | Self::RateLimited)
    }

    /// Nothing will improve until the user does something.
    pub fn needs_user(self) -> bool {
        matches!(
            self,
            Self::Auth | Self::Certificate | Self::TlsRequired | Self::Uncertain | Self::Locked
        )
    }
}

/// Facts about a certificate that failed verification, so the user can decide about an exception.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CertificateProblem {
    pub host: String,
    pub port: u16,
    /// Lower-case hex SHA-256 of the DER leaf certificate. An exception pins exactly this value.
    pub sha256: String,
    pub subject: String,
    pub issuer: String,
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub not_after: i64,
    /// Human-readable reason, e.g. "self-signed certificate". In our words; `subject` and `issuer`
    /// are the words of whoever answered.
    pub reason: String,
    /// An exception can be made. The engine decides: never for providers we know, nor for a server
    /// that had a valid certificate before, unless it is the same key and has only expired. `pr-net`
    /// leaves it `false`.
    #[serde(default)]
    pub can_trust: bool,
}

/// Which of an account's servers an error is about, so the UI can mark the right field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ServerPart {
    Incoming,
    Outgoing,
    /// ManageSieve.
    Filters,
}

#[derive(Clone)]
pub struct Error {
    pub kind: ErrorKind,
    /// In our own words. Safe to show and to log: no credentials, addresses or content.
    pub message: String,
    /// The server's words, for the user only. Not part of `Debug` or `Display`, because servers
    /// like to repeat addresses.
    pub detail: Option<String>,
    pub retry_after: Option<std::time::Duration>,
    /// With `Certificate`. `None` if the certificate is so damaged or outdated that not even an
    /// exception would help.
    pub certificate: Option<Box<CertificateProblem>>,
    pub server: Option<ServerPart>,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            detail: None,
            retry_after: None,
            certificate: None,
            server: None,
        }
    }
    /// Add what the server said. Shortened, and stripped of control characters.
    pub fn with_detail(mut self, said: impl AsRef<str>) -> Self {
        let said: String = said
            .as_ref()
            .chars()
            .filter(|c| !c.is_control())
            .take(500)
            .collect();
        let said = said.trim();
        self.detail = (!said.is_empty()).then(|| said.to_owned());
        self
    }
    /// Say which server it was. Protocol crates do not know; the engine adds it.
    pub fn at(mut self, server: ServerPart) -> Self {
        self.server = Some(server);
        self
    }
    pub fn with_retry_after(mut self, d: std::time::Duration) -> Self {
        self.retry_after = Some(d);
        self
    }
    /// Prefix the message with what was being attempted, keeping the kind.
    pub fn context(mut self, what: impl fmt::Display) -> Self {
        self.message = format!("{what}: {}", self.message);
        self
    }
    pub fn certificate(problem: CertificateProblem) -> Self {
        Self {
            kind: ErrorKind::Certificate,
            message: format!(
                "The certificate of {} was not accepted: {}",
                problem.host, problem.reason
            ),
            detail: None,
            retry_after: None,
            certificate: Some(Box::new(problem)),
            server: None,
        }
    }
    pub fn is_transient(&self) -> bool {
        self.kind.is_transient()
    }
}

macro_rules! ctor {
    ($($f:ident => $k:ident),* $(,)?) => { impl Error { $(
        pub fn $f(message: impl Into<String>) -> Self { Self::new(ErrorKind::$k, message) }
    )* } };
}
ctor! {
    auth => Auth, network => Network, timeout => Timeout, tls_required => TlsRequired,
    rate_limited => RateLimited, quota => Quota, not_found => NotFound, permission => Permission,
    unsupported => Unsupported, state_expired => StateExpired, uncertain => Uncertain,
    protocol => Protocol, invalid => Invalid, conflict => Conflict, locked => Locked, crypto => Crypto,
    storage => Storage, cancelled => Cancelled, internal => Internal,
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.message)?;
        if self.detail.is_some() {
            f.write_str(" (the server gave a reason)")?;
        }
        Ok(())
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind as K;
        let kind = match e.kind() {
            K::TimedOut => ErrorKind::Timeout,
            K::ConnectionRefused
            | K::ConnectionReset
            | K::ConnectionAborted
            | K::NotConnected
            | K::BrokenPipe
            | K::UnexpectedEof
            | K::HostUnreachable
            | K::NetworkUnreachable
            | K::NetworkDown
            | K::AddrNotAvailable => ErrorKind::Network,
            K::PermissionDenied | K::NotFound | K::StorageFull | K::ReadOnlyFilesystem => {
                ErrorKind::Storage
            }
            _ => ErrorKind::Network,
        };
        Self::new(kind, e.to_string())
    }
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        // serde_json messages can quote input. Report only the position.
        Self::new(
            ErrorKind::Protocol,
            format!("invalid JSON at line {} column {}", e.line(), e.column()),
        )
    }
}

/// The error shape the UI receives, from every RPC and in events. Not for logs; see
/// [`Error::detail`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ApiError {
    pub kind: ErrorKind,
    /// What happened, in words for the user. One sentence has no full stop, so that the UI can go on
    /// after it; several are written as usual.
    pub message: String,
    /// What the server said about it.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub detail: Option<String>,
    /// With `Certificate`. If it is missing then, not even an exception would help.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub certificate: Option<Box<CertificateProblem>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub server: Option<ServerPart>,
}

impl From<Error> for ApiError {
    fn from(e: Error) -> Self {
        Self {
            kind: e.kind,
            message: e.message,
            detail: e.detail,
            certificate: e.certificate,
            server: e.server,
        }
    }
}
