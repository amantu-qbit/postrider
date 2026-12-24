//! What remains of a sign-in: the right to get access tokens, for as long as the user wants it.

use super::token;
use crate::{
    address::{Address, domains_above, is_within, server_name},
    providers,
    search::hosts,
};
use async_trait::async_trait;
use pr_net::NetContext;
use pr_types::{AccountConfig, Error, OAuthProvider, Result, SignIn};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use std::fmt;
use url::Url;

/// The lasting result of a sign-in. Contains a secret, so it belongs into the store's secrets:
/// [`to_secret`](Self::to_secret) and [`from_secret`](Self::from_secret) convert it.
#[derive(Clone)]
pub struct Grant {
    pub(super) kept: Kept,
    pub(super) refresh_token: SecretString,
}

/// Everything except the token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Kept {
    pub provider: OAuthProvider,
    /// The refresh token is worth nothing with another one.
    pub client_id: String,
    pub client_secret: Option<String>,
    pub token_endpoint: String,
    pub revocation_endpoint: Option<String>,
    /// Only for those that want to hear it again. Otherwise it is what the user has agreed to, which
    /// can be less than what was asked for.
    pub scope: Option<String>,
    pub resources: Vec<String>,
    pub trusted: Trusted,
}

/// For a service without a place in the table: the servers that may get its tokens although they do
/// not carry its name.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Trusted {
    /// Those that the service lists as its own, and those that the user has agreed to.
    pub hosts: Vec<String>,
    /// The domain of the address, if the service belongs to it as well.
    pub domain: Option<String>,
}

impl Trusted {
    /// `hosts` are those that the service lists.
    pub(crate) fn new(who: &Address, provider: &OAuthProvider, hosts: Vec<String>) -> Self {
        let is_home = match provider {
            OAuthProvider::Custom { issuer } => host_of(issuer).is_some_and(|h| who.is_home(&h)),
            _ => false,
        };
        Self {
            hosts,
            domain: is_home.then(|| who.domain().to_owned()),
        }
    }
}

#[derive(Serialize)]
struct Stored<'a> {
    #[serde(flatten)]
    kept: &'a Kept,
    refresh_token: &'a str,
}

#[derive(Deserialize)]
struct Loaded {
    #[serde(flatten)]
    kept: Kept,
    refresh_token: SecretString,
}

/// Keeps a grant where the program finds it after a restart.
#[async_trait]
pub trait TokenStore: Send + Sync {
    /// Replaces the grant of the account. It has to be safe when this returns: the provider may have
    /// invalidated the previous one already.
    async fn save(&self, grant: &Grant) -> Result<()>;
}

impl Grant {
    /// For the store. Contains the refresh token.
    pub fn to_secret(&self) -> SecretString {
        let stored = Stored {
            kept: &self.kept,
            refresh_token: self.refresh_token.expose_secret(),
        };
        // Nothing in there can fail to be written.
        serde_json::to_string(&stored).unwrap_or_default().into()
    }

    /// The other way round. Fails with `Storage` if this is something else.
    pub fn from_secret(secret: &SecretString) -> Result<Self> {
        let broken = || Error::storage("The stored sign-in is damaged. Sign in again");
        let Loaded {
            kept,
            refresh_token,
        } = serde_json::from_str(secret.expose_secret()).map_err(|_| broken())?;
        let endpoints = [
            Some(&kept.token_endpoint),
            kept.revocation_endpoint.as_ref(),
        ];
        let encrypted = |e: &String| Url::parse(e).is_ok_and(|u| u.scheme() == "https");
        if !endpoints.into_iter().flatten().all(encrypted) {
            return Err(broken());
        }
        Ok(Self {
            kept,
            refresh_token,
        })
    }

    /// Who issued it.
    pub fn provider(&self) -> &OAuthProvider {
        &self.kept.provider
    }

    /// Fails with `Permission` if an access token of this grant must not go to every server in the
    /// settings. Then the user has to sign in again with the new settings.
    ///
    /// Tokens of Google, Microsoft and Fastmail go to their servers in the table and nowhere else.
    /// Those of other services go to servers under the name of the service, to those that it lists as
    /// its own, and to those that the user has agreed to. That a domain names both a service and a
    /// server is not enough: it could name the service of somebody else to get at tokens for it.
    pub fn check_hosts(&self, config: &AccountConfig) -> Result<()> {
        check_hosts(&self.kept.provider, config, &self.kept.trusted)
    }

    /// Asks for a new access token.
    pub(super) async fn refresh(
        &self,
        net: &NetContext,
    ) -> std::result::Result<token::Tokens, token::Failure> {
        let mut form = vec![
            ("grant_type", "refresh_token"),
            ("refresh_token", self.refresh_token.expose_secret()),
            ("client_id", &self.kept.client_id),
        ];
        form.extend(
            self.kept
                .client_secret
                .as_deref()
                .map(|s| ("client_secret", s)),
        );
        form.extend(self.kept.scope.as_deref().map(|s| ("scope", s)));
        form.extend(self.kept.resources.iter().map(|r| ("resource", r.as_str())));
        token::request(net, &self.kept.token_endpoint, &form).await
    }
}

/// Neither the token nor the client id is anybody's business.
impl fmt::Debug for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Grant")
            .field("provider", &self.kept.provider)
            .finish_non_exhaustive()
    }
}

/// See [`Grant::check_hosts`].
pub(super) fn check_hosts(
    provider: &OAuthProvider,
    config: &AccountConfig,
    trusted: &Trusted,
) -> Result<()> {
    if config.sign_in
        != (SignIn::Oauth {
            provider: provider.clone(),
        })
    {
        return Err(Error::permission(
            "These settings are for another way to sign in",
        ));
    }
    match strangers(provider, config, trusted).first() {
        None => Ok(()),
        Some(host) => Err(Error::permission(format!(
            "Access would be handed to {host}, which does not belong to the service where you sign in"
        ))),
    }
}

/// The servers in the settings that must not get a token of the provider.
pub(crate) fn strangers(
    provider: &OAuthProvider,
    config: &AccountConfig,
    trusted: &Trusted,
) -> Vec<String> {
    let is_allowed = |host: &str| match provider {
        OAuthProvider::Custom { issuer } => {
            is_run_by(host, issuer)
                || trusted.hosts.iter().any(|t| t == host)
                || trusted
                    .domain
                    .as_deref()
                    .is_some_and(|d| is_within(host, d))
        }
        known => providers::accepts_token_of(known, host),
    };
    let mut all = hosts(config);
    all.retain(|host| !is_allowed(host));
    all
}

/// Whether the name of a server says that it belongs to the service: it is the same one or below it,
/// or it stands beside it, as `imap.example.com` does beside `login.example.com`.
///
/// A name does not tell where a company begins: anybody can have one below `herokuapp.com`. So a
/// service speaks for the domain above only if its own name says what it is for.
fn is_run_by(host: &str, issuer: &str) -> bool {
    const PURPOSES: [&str; 26] = [
        "login",
        "auth",
        "oauth",
        "oauth2",
        "sso",
        "id",
        "idp",
        "iam",
        "oidc",
        "openid",
        "account",
        "accounts",
        "identity",
        "signin",
        "secure",
        "connect",
        "api",
        "mail",
        "webmail",
        "www",
        "jmap",
        "imap",
        "smtp",
        "mx",
        "authentik",
        "keycloak",
    ];
    let Some(service) = host_of(issuer) else {
        return false;
    };
    let has_purpose = service
        .split('.')
        .next()
        .is_some_and(|first| PURPOSES.contains(&first));
    let above = domains_above(&service).next().filter(|_| has_purpose);
    is_within(host, above.unwrap_or(&service))
}

fn host_of(url: &str) -> Option<String> {
    server_name(Url::parse(url).ok()?.host_str()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::{AuthMethod, ErrorKind, Incoming, Outgoing, ServerConfig, TlsMode};

    fn config(
        provider: OAuthProvider,
        imap: &str,
        smtp: &str,
        sieve: Option<&str>,
    ) -> AccountConfig {
        let server = |host: &str| ServerConfig {
            host: host.into(),
            port: 993,
            tls: TlsMode::Implicit,
            username: String::new(),
            auth: AuthMethod::Auto,
        };
        AccountConfig {
            incoming: Incoming::Imap {
                server: server(imap),
            },
            outgoing: Outgoing::Smtp {
                server: server(smtp),
            },
            sieve: sieve.map(server),
            sign_in: SignIn::Oauth { provider },
        }
    }

    fn service(issuer: &str) -> OAuthProvider {
        OAuthProvider::Custom {
            issuer: issuer.into(),
        }
    }

    /// For jo@example.com.
    fn check(provider: OAuthProvider, imap: &str, smtp: &str, listed: &[&str]) -> Result<()> {
        let who = Address::parse("jo@example.com").unwrap();
        let listed = listed.iter().map(|t| (*t).to_owned()).collect();
        check_hosts(
            &provider,
            &config(provider.clone(), imap, smtp, None),
            &Trusted::new(&who, &provider, listed),
        )
    }

    #[test]
    fn tokens_of_the_large_providers_stay_with_them() {
        use OAuthProvider::{Google, Microsoft};
        check(Google, "imap.gmail.com", "smtp.gmail.com", &[]).unwrap();
        check(Google, "IMAP.gmail.com.", "smtp.gmail.com", &[]).unwrap();
        check(
            Microsoft,
            "outlook.office365.com",
            "smtp.office365.com",
            &[],
        )
        .unwrap();
        for (provider, imap, smtp) in [
            (Google, "imap.gmail.com", "smtp.evil.test"),
            (Google, "imap.gmail.com.evil.test", "smtp.gmail.com"),
            (Google, "evil.gmail.com", "smtp.gmail.com"),
            (Google, "outlook.office365.com", "smtp.office365.com"),
            (Google, "imap.example.com", "smtp.example.com"),
            (Google, "localhost", "localhost"),
            (Microsoft, "imap.gmail.com", "smtp.gmail.com"),
        ] {
            // Not even if the user agrees.
            let e = check(
                provider,
                imap,
                smtp,
                &["smtp.evil.test", "localhost", "evil.gmail.com"],
            )
            .unwrap_err();
            assert_eq!(e.kind, ErrorKind::Permission, "{imap} {smtp}");
        }
    }

    #[test]
    fn tokens_of_a_service_go_to_servers_under_its_name() {
        for (issuer, imap, smtp) in [
            (
                "https://login.hoster.net/realm",
                "mail.hoster.net",
                "login.hoster.net",
            ),
            ("https://hoster.net", "hoster.net", "a.b.hoster.net"),
            (
                "https://auth.hoster.co.uk",
                "imap.hoster.co.uk",
                "hoster.co.uk",
            ),
            (
                "https://customer.idp.net",
                "customer.idp.net",
                "mail.customer.idp.net",
            ),
        ] {
            check(service(issuer), imap, smtp, &[]).unwrap();
        }
        for (issuer, imap) in [
            ("https://login.hoster.net", "mail.evilhoster.net"),
            ("https://login.hoster.net", "hoster.net.evil.test"),
            // Everybody can have a name below these.
            ("https://hoster.net", "evil.net"),
            ("https://hoster.co.uk", "evil.co.uk"),
            ("https://login.co.uk", "evil.co.uk"),
            ("https://customer.idp.net", "evil.idp.net"),
            // What the domain of the address says does not count: it could name the service of
            // somebody else to get at tokens for it.
            ("https://login.hoster.net", "imap.example.com"),
            ("not an address", "not an address"),
        ] {
            let good = "ok.test";
            assert!(
                check(service(issuer), imap, good, &[good]).is_err(),
                "{issuer} {imap}"
            );
        }
    }

    #[test]
    fn other_servers_need_a_reason() {
        let listed = ["imap.example.com", "smtp.example.com"];
        check(
            service("https://login.hoster.net"),
            listed[0],
            listed[1],
            &listed,
        )
        .unwrap();
        // By their exact names.
        assert!(
            check(
                service("https://login.hoster.net"),
                "x.imap.example.com",
                listed[1],
                &listed
            )
            .is_err()
        );
        // Service and servers are all in the domain of the address.
        check(
            service("https://customer.example.com"),
            listed[0],
            listed[1],
            &[],
        )
        .unwrap();
        assert!(
            check(
                service("https://customer.example.com"),
                "imap.example.org",
                listed[1],
                &[]
            )
            .is_err()
        );
    }

    #[test]
    fn every_server_of_the_account_is_checked() {
        let provider = service("https://login.hoster.net");
        let with = |sieve| config(provider.clone(), "a.hoster.net", "b.hoster.net", sieve);
        let nobody = Trusted::default();
        check_hosts(&provider, &with(Some("c.hoster.net")), &nobody).unwrap();
        assert!(check_hosts(&provider, &with(Some("evil.test")), &nobody).is_err());
        let mut other = with(None);
        other.sign_in = SignIn::Password;
        assert!(check_hosts(&provider, &other, &nobody).is_err());
        assert!(check_hosts(&service("https://login.other.net"), &with(None), &nobody).is_err());
    }

    #[test]
    fn a_grant_survives_the_store_and_does_not_show_itself() {
        let kept = Kept {
            provider: service("https://login.test"),
            client_id: "client".into(),
            client_secret: None,
            token_endpoint: "https://login.test/token".into(),
            revocation_endpoint: None,
            scope: None,
            resources: vec!["mail.test".into()],
            trusted: Trusted {
                hosts: vec!["mail.test".into()],
                domain: None,
            },
        };
        let grant = Grant {
            kept,
            refresh_token: "s3cret \"\\ \u{e9}".into(),
        };
        let again = Grant::from_secret(&grant.to_secret()).unwrap();
        assert_eq!(again.kept, grant.kept);
        assert_eq!(
            again.refresh_token.expose_secret(),
            grant.refresh_token.expose_secret()
        );
        assert!(!format!("{grant:?}").contains("s3cret"));
        for bad in ["", "{}", "s3cret"] {
            let e = Grant::from_secret(&bad.into()).unwrap_err();
            assert!(e.kind == ErrorKind::Storage && !e.message.contains("s3cret"));
        }
        let unencrypted = grant
            .to_secret()
            .expose_secret()
            .replace("https://login.test/token", "http://login.test/token");
        assert!(Grant::from_secret(&unencrypted.into()).is_err());
    }
}
