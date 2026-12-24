//! Where and how each provider signs its users in.
//!
//! The endpoints of Google and Microsoft are written down here. Everybody else is asked for them.

use super::metadata::{self, Metadata};
use crate::address::server_name;
use pr_net::NetContext;
use pr_types::{
    AccountConfig, Error, Incoming, OAuthProvider, Outgoing, Result, SignIn,
    api::{OAuthClient, OAuthProviderInfo},
};
use url::Url;

const FASTMAIL: &str = "https://api.fastmail.com";

/// Everything about a provider that signing in for one set of settings takes.
#[derive(Debug, Clone)]
pub(super) struct Service {
    /// The host in the name of the issuer.
    pub host: String,
    pub authorize: String,
    pub token: String,
    pub revoke: Option<String>,
    pub userinfo: Option<String>,
    /// Where a program can introduce itself.
    pub register: Option<String>,
    /// How the provider calls itself.
    pub issuers: Issuers,
    /// Its name is part of every answer, so one without it is not from there.
    pub names_itself: bool,
    pub scope: String,
    /// Further parameters for the page in the browser.
    pub extra: &'static [(&'static str, &'static str)],
    /// The servers that the token is for (RFC 8707).
    pub resources: Vec<String>,
    /// Servers that the provider lists as its own.
    pub hosts: Vec<String>,
    /// The name of this computer in the address that the browser returns to, and what comes after the
    /// port. It has to be written in the same way as where the client id is registered.
    pub returns_to: (&'static str, &'static str),
    /// It wants to hear the scope again with every refresh.
    pub repeats_scope: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Issuers {
    /// One of these.
    Named(Vec<String>),
    /// Microsoft has one for each organisation.
    Microsoft,
}

impl Issuers {
    pub(super) fn accept(&self, name: &str) -> bool {
        match self {
            Self::Named(names) => names.iter().any(|n| n == name),
            Self::Microsoft => {
                let organisation = name.strip_prefix("https://login.microsoftonline.com/");
                organisation
                    .and_then(|o| o.strip_suffix("/v2.0"))
                    .is_some_and(|o| !o.is_empty() && !o.contains('/'))
            }
        }
    }
}

/// The provider in the settings.
pub(super) fn provider(config: &AccountConfig) -> Result<&OAuthProvider> {
    match &config.sign_in {
        SignIn::Oauth { provider } => Ok(provider),
        _ => Err(Error::invalid(
            "These settings are for signing in with a password",
        )),
    }
}

/// For those with a public issuer this asks the provider, for the others it takes no time.
pub(super) async fn service(net: &NetContext, config: &AccountConfig) -> Result<Service> {
    match provider(config)? {
        OAuthProvider::Google => google(config),
        OAuthProvider::Microsoft => microsoft(config),
        // It wants the address to return to with its port, registered in advance and not on this
        // computer, and approves each program that wants to read mail.
        OAuthProvider::Yahoo => Err(Error::unsupported(
            "Yahoo does not let programs like this one sign in through the browser. Create an app password in your Yahoo account and use that instead",
        )),
        OAuthProvider::Fastmail => {
            let metadata = metadata::fetch(net, FASTMAIL).await?;
            Ok(Service {
                scope: fastmail_scope(config),
                // Nobody has to be careful with a service whose name is built in.
                register: metadata.registration_endpoint.clone(),
                ..custom(metadata, FASTMAIL, config)
            })
        }
        OAuthProvider::Custom { issuer } => {
            Ok(custom(metadata::fetch(net, issuer).await?, issuer, config))
        }
    }
}

/// The same for access to calendars, and to nothing else.
pub(super) async fn for_calendars(net: &NetContext, config: &AccountConfig) -> Result<Service> {
    let provider = provider(config)?;
    let scope = crate::calendars::scope(provider)?.to_owned();
    let service = match provider {
        OAuthProvider::Google => google_service(),
        OAuthProvider::Microsoft => microsoft(config)?,
        _ => service(net, config).await?,
    };
    Ok(Service { scope, ..service })
}

fn google(config: &AccountConfig) -> Result<Service> {
    if !matches!(
        config.incoming,
        Incoming::Imap { .. } | Incoming::Pop3 { .. }
    ) {
        return Err(Error::unsupported(
            "Google offers mail over IMAP and POP3 only",
        ));
    }
    Ok(google_service())
}

/// <https://developers.google.com/identity/protocols/oauth2/native-app>
fn google_service() -> Service {
    Service {
        host: "accounts.google.com".into(),
        authorize: "https://accounts.google.com/o/oauth2/v2/auth".into(),
        token: "https://oauth2.googleapis.com/token".into(),
        revoke: Some("https://oauth2.googleapis.com/revoke".into()),
        userinfo: None,
        register: None,
        // The second is from before OpenID Connect, and still in use.
        issuers: Issuers::Named(vec![
            "https://accounts.google.com".into(),
            "accounts.google.com".into(),
        ]),
        names_itself: false,
        scope: "https://mail.google.com/ openid email".into(),
        // There is a refresh token only with the first, and for a user who has been here before only
        // with the second.
        extra: &[("access_type", "offline"), ("prompt", "consent")],
        resources: Vec::new(),
        hosts: Vec::new(),
        returns_to: ("127.0.0.1", ""),
        repeats_scope: false,
    }
}

/// <https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-auth-code-flow>
fn microsoft(config: &AccountConfig) -> Result<Service> {
    // A token is for one of the two, never for both.
    let scope = match (&config.incoming, &config.outgoing) {
        (Incoming::Graph, Outgoing::SameAsIncoming) => {
            "https://graph.microsoft.com/User.Read https://graph.microsoft.com/Mail.ReadWrite \
             https://graph.microsoft.com/Mail.Send https://graph.microsoft.com/MailboxSettings.ReadWrite"
        }
        (Incoming::Imap { .. }, _) => {
            "https://outlook.office.com/IMAP.AccessAsUser.All https://outlook.office.com/SMTP.Send"
        }
        (Incoming::Pop3 { .. }, _) => {
            "https://outlook.office.com/POP.AccessAsUser.All https://outlook.office.com/SMTP.Send"
        }
        (Incoming::Graph, Outgoing::Smtp { .. }) => {
            return Err(Error::unsupported(
                "With Microsoft Graph, mail is also sent through it",
            ));
        }
        (Incoming::Ews { .. }, _) => {
            return Err(Error::unsupported(
                "Mailboxes at Microsoft can be used with Microsoft Graph or IMAP. Exchange servers of a company take a password",
            ));
        }
        (Incoming::Jmap { .. }, _) => {
            return Err(Error::unsupported("Microsoft does not offer JMAP"));
        }
    };
    Ok(Service {
        host: "login.microsoftonline.com".into(),
        authorize: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize".into(),
        token: "https://login.microsoftonline.com/common/oauth2/v2.0/token".into(),
        // Users take access back at https://microsoft.com/consent.
        revoke: None,
        userinfo: None,
        register: None,
        issuers: Issuers::Microsoft,
        names_itself: false,
        scope: format!("{scope} offline_access openid email profile"),
        extra: &[],
        resources: Vec::new(),
        hosts: Vec::new(),
        // Any port will do with this name, but not with the number.
        returns_to: ("localhost", ""),
        repeats_scope: true,
    })
}

/// <https://www.fastmail.com/dev/>
fn fastmail_scope(config: &AccountConfig) -> String {
    let scopes: &[&str] = match &config.incoming {
        Incoming::Imap { .. } => &[
            "https://www.fastmail.com/dev/protocol-imap",
            "https://www.fastmail.com/dev/protocol-smtp",
        ],
        Incoming::Pop3 { .. } => &[
            "https://www.fastmail.com/dev/protocol-pop",
            "https://www.fastmail.com/dev/protocol-smtp",
        ],
        _ => &[
            "urn:ietf:params:jmap:core",
            "urn:ietf:params:jmap:mail",
            "urn:ietf:params:jmap:submission",
            "urn:ietf:params:jmap:vacationresponse",
        ],
    };
    scopes.join(" ")
}

/// A service that follows the profile for open public clients (draft-ietf-mailmaint-oauth-public), or
/// comes close.
fn custom(metadata: Metadata, issuer: &str, config: &AccountConfig) -> Service {
    let mail_hosts = crate::search::hosts(config);
    let is_ours =
        |resource: &&String| resource_host(resource).is_some_and(|h| mail_hosts.contains(&h));
    Service {
        host: host_of(issuer),
        scope: custom_scope(&metadata.scopes_supported),
        resources: metadata
            .protected_resources
            .iter()
            .filter(is_ours)
            .take(16)
            .cloned()
            .collect(),
        hosts: resource_hosts(&metadata),
        register: metadata.registration().map(str::to_owned),
        authorize: metadata.authorization_endpoint,
        token: metadata.token_endpoint,
        revoke: metadata.revocation_endpoint,
        userinfo: metadata.userinfo_endpoint,
        issuers: Issuers::Named(vec![metadata.issuer, issuer.to_owned()]),
        names_itself: metadata.authorization_response_iss_parameter_supported,
        extra: &[],
        returns_to: ("127.0.0.1", "/"),
        repeats_scope: false,
    }
}

/// The name that [`hosts`](crate::hosts) has for it as well.
fn host_of(issuer: &str) -> String {
    let url = Url::parse(issuer).ok();
    let host = url.as_ref().and_then(Url::host_str).unwrap_or_default();
    server_name(host).unwrap_or_else(|| host.to_owned())
}

/// The servers that the service lists as its own.
pub(crate) fn resource_hosts(metadata: &Metadata) -> Vec<String> {
    metadata
        .protected_resources
        .iter()
        .filter_map(|r| resource_host(r))
        .take(100)
        .collect()
}

/// A web address, or for other protocols only the name of the server.
fn resource_host(resource: &str) -> Option<String> {
    match Url::parse(resource) {
        Ok(url) if url.has_host() => server_name(url.host_str()?),
        _ => server_name(resource),
    }
}

/// What to ask for: mail, and nothing else that the service has.
fn custom_scope(offered: &[String]) -> String {
    const MAIL: &str = "urn:ietf:params:oauth:scope:mail";
    // The first is that of the profile. The short names are what people choose who write their own.
    const WANTED: [&str; 9] = [
        MAIL,
        "urn:ietf:params:jmap:core",
        "urn:ietf:params:jmap:mail",
        "urn:ietf:params:jmap:submission",
        "urn:ietf:params:jmap:vacationresponse",
        "mail",
        "openid",
        "email",
        // Without it some give access only for an hour.
        "offline_access",
    ];
    if offered.is_empty() {
        return format!("{MAIL} offline_access");
    }
    let scopes: Vec<_> = WANTED
        .into_iter()
        .filter(|w| offered.iter().any(|o| o == w))
        .collect();
    scopes.join(" ")
}

/// The providers that sign their users in through the browser, for a page where settings are entered
/// by hand and for the one where client ids are.
///
/// `clients` are all client ids there are. Yahoo is missing, because it lets no such program do it.
pub fn oauth_providers(clients: &[OAuthClient]) -> Vec<OAuthProviderInfo> {
    let info =
        |provider: OAuthProvider, name: &str, redirect_uri: Option<&str>, guide: Option<&str>| {
            OAuthProviderInfo {
                name: name.to_owned(),
                // Without a guide there is nothing to register.
                available: guide.is_none() || clients.iter().any(|c| c.provider == provider),
                redirect_uri: redirect_uri.map(str::to_owned),
                guide_url: guide.map(str::to_owned),
                provider,
            }
        };
    vec![
        info(
            OAuthProvider::Google,
            "Google",
            // Its "desktop apps" may return to any port of this machine without saying so.
            None,
            Some("https://support.google.com/cloud/answer/15549257"),
        ),
        info(
            OAuthProvider::Microsoft,
            "Microsoft",
            Some("http://localhost"),
            Some(
                "https://learn.microsoft.com/en-us/entra/identity-platform/quickstart-register-app",
            ),
        ),
        info(OAuthProvider::Fastmail, "Fastmail", None, None),
    ]
}

/// The client ids that this build brings along. They come from the environment while it is compiled:
/// `POSTRIDER_GOOGLE_CLIENT_ID`, `POSTRIDER_GOOGLE_CLIENT_SECRET` and `POSTRIDER_MICROSOFT_CLIENT_ID`.
pub fn shipped_clients() -> Vec<OAuthClient> {
    let client = |provider, id: Option<&str>, secret: Option<&str>| {
        let id = id.filter(|id| !id.is_empty())?;
        let client_secret = secret.filter(|s| !s.is_empty()).map(str::to_owned);
        Some(OAuthClient {
            provider,
            client_id: id.to_owned(),
            client_secret,
        })
    };
    let google = (
        option_env!("POSTRIDER_GOOGLE_CLIENT_ID"),
        option_env!("POSTRIDER_GOOGLE_CLIENT_SECRET"),
    );
    [
        client(OAuthProvider::Google, google.0, google.1),
        client(
            OAuthProvider::Microsoft,
            option_env!("POSTRIDER_MICROSOFT_CLIENT_ID"),
            None,
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::{AuthMethod, ServerConfig, TlsMode};

    fn with(incoming: Incoming) -> AccountConfig {
        AccountConfig {
            incoming,
            outgoing: Outgoing::SameAsIncoming,
            sieve: None,
            sign_in: SignIn::Oauth {
                provider: OAuthProvider::Microsoft,
            },
        }
    }

    fn imap(host: &str) -> Incoming {
        let server = ServerConfig {
            host: host.into(),
            port: 993,
            tls: TlsMode::Implicit,
            username: String::new(),
            auth: AuthMethod::Auto,
        };
        Incoming::Imap { server }
    }

    #[test]
    fn a_token_from_microsoft_is_for_one_of_its_services() {
        let scope = |incoming| microsoft(&with(incoming)).unwrap().scope;
        let (graph, mail) = (scope(Incoming::Graph), scope(imap("outlook.office365.com")));
        assert!(
            graph.contains("graph.microsoft.com/Mail.Send") && !graph.contains("outlook.office")
        );
        assert!(mail.contains("outlook.office.com/SMTP.Send") && !mail.contains("graph.microsoft"));
        assert!(
            [graph, mail]
                .iter()
                .all(|s| s.contains("offline_access") && !s.contains("  "))
        );
        assert!(
            microsoft(&with(Incoming::Ews {
                url: String::new(),
                username: String::new()
            }))
            .is_err()
        );
    }

    #[test]
    fn every_organisation_at_microsoft_has_a_name_of_its_own() {
        let accept = |name: &str| Issuers::Microsoft.accept(name);
        assert!(accept(
            "https://login.microsoftonline.com/9188040d-6c67-4c5b-b112-36a304b66dad/v2.0"
        ));
        for bad in [
            "https://login.microsoftonline.com/v2.0",
            "https://login.microsoftonline.com//v2.0",
            "https://login.microsoftonline.com.evil.test/x/v2.0",
            "https://login.microsoftonline.com/a/b/v2.0",
            "https://sts.windows.net/x/",
        ] {
            assert!(!accept(bad), "{bad}");
        }
    }

    #[test]
    fn only_access_to_mail_is_asked_for() {
        let all = [
            "openid",
            "offline_access",
            "urn:ietf:params:oauth:scope:contacts",
            "urn:ietf:params:oauth:scope:mail",
        ];
        let scope = custom_scope(&all.map(str::to_owned));
        assert_eq!(
            scope,
            "urn:ietf:params:oauth:scope:mail openid offline_access"
        );
        assert_eq!(
            custom_scope(&[]),
            "urn:ietf:params:oauth:scope:mail offline_access"
        );
    }

    #[test]
    fn a_token_is_for_the_servers_of_the_account() {
        let metadata = Metadata {
            issuer: "https://login.a.test".into(),
            protected_resources: [
                "https://jmap.a.test/",
                "mail.a.test",
                "https://files.a.test",
                "%%",
            ]
            .map(str::to_owned)
            .into(),
            ..Metadata::default()
        };
        let service = custom(metadata, "https://login.a.test", &with(imap("Mail.a.test")));
        assert_eq!(service.resources, ["mail.a.test"]);
        assert_eq!(
            service.hosts,
            ["jmap.a.test", "mail.a.test", "files.a.test"]
        );
    }

    #[test]
    fn providers_without_a_client_id_are_marked() {
        let client = |provider| OAuthClient {
            provider,
            client_id: "x".into(),
            client_secret: None,
        };
        let available = |clients: &[OAuthClient]| {
            oauth_providers(clients)
                .iter()
                .map(|p| p.available)
                .collect::<Vec<_>>()
        };
        assert_eq!(available(&[]), [false, false, true]);
        assert_eq!(
            available(&[client(OAuthProvider::Microsoft)]),
            [false, true, true]
        );
    }
}
