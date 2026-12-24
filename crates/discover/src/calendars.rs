//! Where the calendars of a mail account are.
//!
//! Nobody signs in here. What comes out is an address; whether the password of the mail account may go
//! there is for the caller to decide, and for the user if it is another server than that of the mail.

use crate::address::{Address, server_name};
use crate::dns::Dns;
use crate::providers::{self, Provider};
use crate::search;
use futures_util::StreamExt as _;
use futures_util::stream::FuturesOrdered;
use pr_net::NetContext;
use pr_types::{
    AccountConfig, CalendarServer, Error, Incoming, OAuthProvider, Outgoing, Result, SignIn,
};
use std::time::Duration;
use tokio::time::timeout;
use url::Url;

/// For one server. All of them are asked at once.
const LIMIT: Duration = Duration::from_secs(6);

/// What is known about the calendars of an account without asking anybody.
#[derive(Debug, Clone, PartialEq)]
pub enum Calendars {
    /// At this server, with the user name and password of the account.
    At(CalendarServer),
    /// There, after a sign-in of its own in the browser.
    SignIn(OAuthProvider, CalendarServer),
    /// The mail server may have them as well (JMAP).
    AtMailServer(CalendarServer),
    /// They have to be looked for with [`find_calendars`].
    Unknown,
    /// There are none for other programs, and why.
    None(&'static str),
}

/// Everything from the table and the settings.
pub fn known_calendars(email: &str, config: &AccountConfig) -> Calendars {
    let provider = providers::known(config).or_else(|| {
        let who = Address::parse(email).ok()?;
        providers::by_domain(who.domain())
    });
    let at = |url: &str| CalendarServer::CalDav {
        url: url.to_owned(),
        username: user_name(email, config),
    };
    let by_browser = match &config.sign_in {
        SignIn::Oauth { provider } => Some(provider),
        _ => None,
    };
    let name = provider.map(Provider::name);
    if name == Some("Google") || by_browser == Some(&OAuthProvider::Google) {
        return Calendars::SignIn(OAuthProvider::Google, google(email));
    }
    if config.incoming == Incoming::Graph
        || by_browser == Some(&OAuthProvider::Microsoft)
        || matches!(name, Some("Outlook.com" | "Microsoft 365"))
    {
        return Calendars::SignIn(OAuthProvider::Microsoft, CalendarServer::Graph);
    }
    if by_browser == Some(&OAuthProvider::Fastmail) {
        return Calendars::SignIn(OAuthProvider::Fastmail, at(FASTMAIL));
    }
    match name {
        Some("Proton Mail") => {
            return Calendars::None(
                "Proton does not let other programs use its calendar. Proton Mail Bridge is for mail only",
            );
        }
        Some("Tuta" | "HEY") => {
            return Calendars::None("This provider does not let other programs use its calendar");
        }
        _ => {}
    }
    if let Some(url) = name.and_then(|n| in_table(n, config)) {
        return Calendars::At(at(&url));
    }
    match &config.incoming {
        Incoming::Jmap {
            session_url,
            username,
        } => Calendars::AtMailServer(CalendarServer::Jmap {
            session_url: session_url.clone(),
            username: username.clone(),
        }),
        Incoming::Ews { .. } => {
            Calendars::None("Calendars on Exchange servers of a company cannot be shown yet")
        }
        _ => Calendars::Unknown,
    }
}

const FASTMAIL: &str = "https://caldav.fastmail.com/";
/// Google has nothing at the well-known place, and takes tokens only.
pub(crate) const GOOGLE_HOST: &str = "apidata.googleusercontent.com";

fn google(email: &str) -> CalendarServer {
    let mut url = Url::parse(&format!("https://{GOOGLE_HOST}/")).ok();
    if let Some(mut path) = url.as_mut().and_then(|u| u.path_segments_mut().ok()) {
        path.pop_if_empty().extend(["caldav", "v2", email, "user"]);
    }
    CalendarServer::CalDav {
        url: url.map(String::from).unwrap_or_default(),
        username: email.to_owned(),
    }
}

/// From the help pages of the providers, looked up in December 2026.
fn in_table(name: &str, config: &AccountConfig) -> Option<String> {
    let url = match name {
        "iCloud" => "https://caldav.icloud.com/",
        "Fastmail" => FASTMAIL,
        "Yahoo Mail" => "https://caldav.calendar.yahoo.com/",
        "AOL" => "https://caldav.calendar.aol.com/",
        "mailbox.org" => "https://dav.mailbox.org/",
        "Posteo" => "https://posteo.de:8443/",
        "GMX" => "https://caldav.gmx.net/",
        "WEB.DE" => "https://caldav.web.de/",
        "Yandex Mail" => "https://caldav.yandex.ru/",
        "Zoho Mail" => {
            // One for each region, as for mail.
            let host = search::hosts(config).into_iter().next()?;
            let (_, top) = host.split_once(".zoho.")?;
            return Some(format!("https://calendar.zoho.{top}/"));
        }
        _ => return None,
    };
    Some(url.to_owned())
}

/// The name the account signs in with.
fn user_name(email: &str, config: &AccountConfig) -> String {
    let name = match &config.incoming {
        Incoming::Imap { server } | Incoming::Pop3 { server, .. } => &server.username,
        Incoming::Jmap { username, .. } | Incoming::Ews { username, .. } => username,
        Incoming::Graph => "",
    };
    match name.trim() {
        "" => email.to_owned(),
        name => name.to_owned(),
    }
}

/// Looks for a CalDAV server: at the server of the mail, then where the domain of the address says, then
/// at the usual names. `None` if none of them has calendars.
///
/// Nobody hears who is asking. `mail_hosts`: the servers of the account.
pub async fn find_calendars(
    net: &NetContext,
    dns: &dyn Dns,
    email: &str,
    config: &AccountConfig,
) -> Result<Option<CalendarServer>> {
    let who = Address::parse(email)?;
    let domain = who.domain();
    let mut hosts: Vec<String> = search::hosts(config);
    hosts.retain(|h| !crate::providers::is_loopback(h));
    hosts.truncate(1);
    if !(net.uses_proxy() && dns.goes_around_proxy())
        && let Ok(mut found) = dns.srv(&format!("_caldavs._tcp.{domain}")).await
    {
        found.sort_by_key(|s| s.priority);
        let named = found
            .into_iter()
            .filter(|s| !s.host.is_empty() && s.host != ".");
        hosts.extend(named.take(2).map(|s| match s.port {
            443 => s.host,
            port => format!("{}:{port}", s.host),
        }));
    }
    hosts.extend(["", "caldav.", "dav.", "cloud."].map(|name| format!("{name}{domain}")));
    let mut seen = Vec::new();
    hosts.retain(|h| {
        let is_new = !seen.contains(h);
        seen.push(h.clone());
        is_new
    });
    let mut asking: FuturesOrdered<_> = hosts
        .iter()
        .map(|h| async { timeout(LIMIT, visit(net, h)).await.ok().flatten() })
        .collect();
    let mut found = None;
    // The first in this order that has any, not the first to answer.
    while let (None, Some(next)) = (&found, asking.next().await) {
        found = next;
    }
    Ok(found.map(|url| CalendarServer::CalDav {
        url,
        username: user_name(email, config),
    }))
}

/// Where the calendars of this server are, if it has any (RFC 6764, 5).
async fn visit(net: &NetContext, host: &str) -> Option<String> {
    let asked = Url::parse(&format!("https://{host}/.well-known/caldav")).ok()?;
    let answer = net.probe(asked.as_str()).await.ok()?;
    let has = |name: &str, part: &str| {
        answer
            .headers()
            .get_all(name)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|v| v.to_ascii_lowercase().contains(part))
    };
    let mut url = answer.url().clone();
    server_name(url.host_str()?)?;
    let moved = url != asked;
    // Many web servers have a page for every address, so it takes more than an answer.
    let is_it = has("dav", "calendar-access")
        || match answer.status().as_u16() {
            401 => has("www-authenticate", ""),
            405 | 207 => moved,
            _ => false,
        };
    if !is_it {
        return None;
    }
    if !moved {
        url.set_path("/");
    }
    url.set_query(None);
    url.set_fragment(None);
    Some(url.into())
}

/// The settings that stand for the calendars of an account when signing in through the browser: which
/// provider, and which server gets the token.
pub fn calendar_config(provider: OAuthProvider, server: &CalendarServer) -> AccountConfig {
    let incoming = match server {
        CalendarServer::CalDav { url, username }
        | CalendarServer::Jmap {
            session_url: url,
            username,
        } => Incoming::Jmap {
            session_url: url.clone(),
            username: username.clone(),
        },
        CalendarServer::Graph => Incoming::Graph,
    };
    AccountConfig {
        incoming,
        outgoing: Outgoing::SameAsIncoming,
        sieve: None,
        sign_in: SignIn::Oauth { provider },
    }
}

/// What to ask the user for, and nothing about mail.
pub(crate) fn scope(provider: &OAuthProvider) -> Result<&'static str> {
    Ok(match provider {
        OAuthProvider::Google => "https://www.googleapis.com/auth/calendar openid email",
        OAuthProvider::Microsoft => {
            "https://graph.microsoft.com/User.Read https://graph.microsoft.com/Calendars.ReadWrite \
             offline_access openid email profile"
        }
        OAuthProvider::Fastmail => "https://www.fastmail.com/dev/protocol-caldav",
        OAuthProvider::Yahoo | OAuthProvider::Custom { .. } => {
            return Err(Error::unsupported(
                "This provider does not offer a sign-in for calendars",
            ));
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::{AuthMethod, ServerConfig, TlsMode};

    fn imap(host: &str, sign_in: SignIn) -> AccountConfig {
        AccountConfig {
            incoming: Incoming::Imap {
                server: ServerConfig {
                    host: host.into(),
                    port: 993,
                    tls: TlsMode::Implicit,
                    username: "me@example.org".into(),
                    auth: AuthMethod::Auto,
                },
            },
            outgoing: Outgoing::SameAsIncoming,
            sieve: None,
            sign_in,
        }
    }

    #[test]
    fn what_is_known_without_asking() {
        let known = |host: &str, sign_in| known_calendars("me@example.org", &imap(host, sign_in));
        let Calendars::At(CalendarServer::CalDav { url, username }) =
            known("imap.mail.me.com", SignIn::AppPassword)
        else {
            panic!("iCloud is in the table");
        };
        assert_eq!(
            (url.as_str(), username.as_str()),
            ("https://caldav.icloud.com/", "me@example.org")
        );
        // Whatever the mail signs in with, calendars there need the browser.
        for sign_in in [
            SignIn::AppPassword,
            SignIn::Oauth {
                provider: OAuthProvider::Google,
            },
        ] {
            let Calendars::SignIn(OAuthProvider::Google, CalendarServer::CalDav { url, .. }) =
                known("imap.gmail.com", sign_in)
            else {
                panic!("Google wants a token");
            };
            assert_eq!(
                url,
                "https://apidata.googleusercontent.com/caldav/v2/me@example.org/user"
            );
        }
        assert!(matches!(
            known(
                "outlook.office365.com",
                SignIn::Oauth {
                    provider: OAuthProvider::Microsoft
                }
            ),
            Calendars::SignIn(OAuthProvider::Microsoft, CalendarServer::Graph)
        ));
        assert_eq!(
            known("mail.example.org", SignIn::Password),
            Calendars::Unknown
        );
    }

    #[test]
    fn a_token_for_calendars_goes_to_the_provider_only() {
        for provider in [
            OAuthProvider::Google,
            OAuthProvider::Fastmail,
            OAuthProvider::Microsoft,
        ] {
            let accepts = |server: &CalendarServer| {
                let config = calendar_config(provider.clone(), server);
                let none = crate::oauth::Trusted::default();
                crate::oauth::strangers(&provider, &config, &none).is_empty()
            };
            let own = match provider {
                OAuthProvider::Google => google("me@example.org"),
                OAuthProvider::Fastmail => CalendarServer::CalDav {
                    url: FASTMAIL.into(),
                    username: String::new(),
                },
                _ => CalendarServer::Graph,
            };
            assert!(accepts(&own), "{provider:?}");
            assert!(!accepts(&CalendarServer::CalDav {
                url: "https://caldav.example.org/".into(),
                username: String::new()
            }));
        }
    }
}
