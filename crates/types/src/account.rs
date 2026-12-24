//! How an account connects. There are no secrets in here, so it can be handed to the UI. It does
//! not belong in logs, because user names are addresses.

use crate::Result;
use async_trait::async_trait;
use secrecy::SecretString;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TlsMode {
    /// TLS from the first byte (993, 995, 465).
    Implicit,
    /// Upgrade with STARTTLS/STLS. If the server does not offer it the connection fails; it is
    /// never continued in clear text.
    StartTls,
    /// No TLS. Only for a server on this very machine that offers no STARTTLS. Where it does, as
    /// with Proton Mail Bridge, use that with an exception for its certificate: on a shared computer
    /// somebody else could be listening on the port.
    None,
}

/// How to prove who we are. `Auto` picks the strongest mechanism the server offers that fits the
/// credential, and never sends a password in clear text over an unencrypted connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    #[default]
    Auto,
    Plain,
    Login,
    CramMd5,
    ScramSha1,
    ScramSha256,
    /// OAUTHBEARER or XOAUTH2, whichever the server offers.
    OAuth2,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub tls: TlsMode,
    pub username: String,
    #[serde(default)]
    pub auth: AuthMethod,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "protocol", rename_all = "snake_case")]
pub enum Incoming {
    Imap {
        server: ServerConfig,
    },
    Pop3 {
        server: ServerConfig,
        /// Days to keep a downloaded message on the server. `None` keeps it until it is deleted
        /// here, `Some(0)` removes it right after download.
        keep_days: Option<u32>,
    },
    Jmap {
        /// The session resource, e.g. `https://api.fastmail.com/jmap/session`.
        session_url: String,
        username: String,
    },
    /// Microsoft 365 and Outlook.com through Microsoft Graph.
    Graph,
    /// On-premises Exchange through Exchange Web Services.
    Ews {
        /// e.g. `https://mail.example.com/EWS/Exchange.asmx`
        url: String,
        username: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "protocol", rename_all = "snake_case")]
pub enum Outgoing {
    Smtp {
        server: ServerConfig,
    },
    /// JMAP, Graph and EWS send through the same connection they read from.
    SameAsIncoming,
}

/// Whose OAuth endpoints and client id to use.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OAuthProvider {
    Google,
    Microsoft,
    Yahoo,
    Fastmail,
    /// Endpoints come from the metadata of the issuer (RFC 8414): an `https:` address under the
    /// domain of the account, or one the user has confirmed.
    Custom {
        issuer: String,
    },
}

/// What the account signs in with. The secret itself lives in the vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SignIn {
    Password,
    /// The provider refuses the normal password and issues others for single apps.
    AppPassword,
    /// Handed to the server as a bearer token.
    ApiToken,
    Oauth {
        provider: OAuthProvider,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AccountConfig {
    pub incoming: Incoming,
    pub outgoing: Outgoing,
    /// ManageSieve, for filters and the vacation responder on IMAP servers.
    pub sieve: Option<ServerConfig>,
    pub sign_in: SignIn,
}

/// A secret that is valid at the moment it is handed out.
#[derive(Clone)]
pub enum Credential {
    Password(SecretString),
    /// An OAuth access token or API token.
    Bearer(SecretString),
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Password(_) => "Password(…)",
            Self::Bearer(_) => "Bearer(…)",
        })
    }
}

/// Supplies credentials to protocol crates on demand, so that they never store one and OAuth
/// refresh stays in one place.
#[async_trait]
pub trait CredentialSource: Send + Sync {
    /// A credential that is valid right now. Refreshes OAuth tokens when they are about to expire.
    async fn credential(&self) -> Result<Credential>;
    /// The server rejected the last credential. The next call must not return the same cached
    /// access token.
    async fn invalidate(&self);
}

/// Fixed password. For tests and for checking what the user just typed.
pub struct StaticCredential(pub Credential);

#[async_trait]
impl CredentialSource for StaticCredential {
    async fn credential(&self) -> Result<Credential> {
        Ok(self.0.clone())
    }
    async fn invalidate(&self) {}
}
