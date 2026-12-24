//! [`try_settings`]: do these settings work, and if not, what is wrong with them?
//!
//! People copy settings from help pages, and then port and encryption do not fit together, or the
//! server wants the user name without the domain. What can be found out is corrected, always at the
//! server that was entered and never to something less secure. The rest becomes an error that says
//! which server it is about and what to change.

use crate::{
    address::Address,
    providers,
    search::best_of,
    session::{Service, Session},
};
use futures_util::try_join;
use pr_net::{NetContext, http};
use pr_types::{
    AccountConfig, AuthMethod, Credential, Error, ErrorKind, Incoming, Outgoing, Result,
    ServerConfig, ServerPart, TlsMode,
};
use reqwest::{RequestBuilder, Response, StatusCode, header::ACCEPT};
use secrecy::ExposeSecret;
use std::{sync::Mutex, time::Duration};
use tokio::time::timeout;
use url::Url;

/// For one visit, or one attempt to sign in. Some servers make everybody wait who got the password
/// wrong.
const LIMIT: Duration = Duration::from_secs(15);
/// For a port that nobody mentioned.
const LIMIT_OTHERS: Duration = Duration::from_secs(6);
/// Before the next port is tried as well.
const HEAD_START: Duration = Duration::from_millis(1000);
/// For what was entered, once another port works.
const PATIENCE: Duration = Duration::from_millis(2000);
/// A session names every account that is shared with the user.
const MAX_SESSION: usize = 1 << 20;

/// What to sign in with while an account is being set up.
#[derive(Debug, Clone, Copy)]
pub struct Keys<'a> {
    pub incoming: &'a Credential,
    /// For the rare server for sending that wants another password.
    pub outgoing: Option<&'a Credential>,
}

/// Connects to every server of `config` the way it was entered, and signs in if there are `keys`.
///
/// Returns the settings that work, which can differ from `config`:
/// * in port and encryption, if what was entered does not work and one of the usual ports does,
/// * in the user name, if the server wants the address and not the part before the @, or the other
///   way round,
/// * in the method, if the server offers a safer one that it then does not accept,
/// * in the address of a JMAP or Exchange service, if only the server was entered.
///
/// An error is about the server in `Error::server`. Besides `Auth`, the kinds mean: `Certificate`, the
/// server is there and has a bad certificate; `TlsRequired`, it has no encryption or only an outdated
/// kind; `Timeout`, nobody answers on this port; `Network`, there is no such name, or the port is
/// closed; `Protocol`, something else answers there; `NotFound`, there is no such service at this web
/// address. The message says it in words.
///
/// A wrong password costs up to three attempts, one for each guess about what the server wants. For
/// Exchange and Graph the crates for these protocols have to sign in: here, only the former is visited.
///
/// Before a token goes anywhere, [`OAuthCredentials`](crate::OAuthCredentials) has to have approved the
/// servers.
pub async fn try_settings(
    net: &NetContext,
    email: &str,
    config: &AccountConfig,
    keys: Option<Keys<'_>>,
) -> Result<AccountConfig> {
    let who = Address::parse(email)?;
    let mut config = config.clone();
    let visit = async |service, server: Option<&ServerConfig>, part| match server {
        Some(server) => open(net, service, server)
            .await
            .map(Some)
            .map_err(|e| e.at(part)),
        None => Ok(None),
    };
    let (service, receiving) = match &config.incoming {
        Incoming::Imap { server } => (Service::Imap, Some(server)),
        Incoming::Pop3 { server, .. } => (Service::Pop3, Some(server)),
        _ => (Service::Imap, None),
    };
    let sending = match &config.outgoing {
        Outgoing::Smtp { server } => Some(server),
        Outgoing::SameAsIncoming => None,
    };
    let web = async {
        web_service(net, &who, &config.incoming, keys.map(|k| k.incoming))
            .await
            .map_err(|e| e.at(ServerPart::Incoming))
    };
    let (web, incoming, outgoing, filters) = try_join!(
        web,
        visit(service, receiving, ServerPart::Incoming),
        visit(Service::Smtp, sending, ServerPart::Outgoing),
        visit(Service::Sieve, config.sieve.as_ref(), ServerPart::Filters),
    )?;
    let entered = receiving.map(|s| s.username.clone());

    // One after the other: with a wrong password, the second attempt would only bring the account
    // closer to being locked.
    let mut name = None;
    if let Some(web) = web {
        config.incoming = web;
    }
    if let Some((session, server)) = incoming {
        let server = match keys {
            Some(keys) => sign_in(net, &who, session, server, keys.incoming)
                .await
                .map_err(|e| e.at(ServerPart::Incoming))?,
            None => server,
        };
        name = Some(server.username.clone());
        match &mut config.incoming {
            Incoming::Imap { server: s } | Incoming::Pop3 { server: s, .. } => *s = server,
            _ => {}
        }
    }
    if let Some((session, mut server)) = outgoing {
        // What was just learned about the name is most likely true here as well.
        if let Some(name) = name
            .clone()
            .filter(|_| entered.as_ref() == Some(&server.username))
        {
            server.username = name;
        }
        if let Some(keys) = keys {
            let key = keys.outgoing.unwrap_or(keys.incoming);
            server = sign_in(net, &who, session, server, key)
                .await
                .map_err(|e| e.at(ServerPart::Outgoing))?;
        }
        config.outgoing = Outgoing::Smtp { server };
    }
    if let Some((session, mut server)) = filters {
        tokio::spawn(timeout(Duration::from_secs(2), session.leave()));
        if let Some(name) = name.filter(|_| entered.as_ref() == Some(&server.username)) {
            server.username = name;
        }
        config.sieve = Some(server);
    }
    Ok(config)
}

/// Connects as entered, or else in one of the usual ways to the same server.
async fn open(
    net: &NetContext,
    service: Service,
    entered: &ServerConfig,
) -> Result<(Session, ServerConfig)> {
    let mut entered = entered.clone();
    entered.host = entered.host.trim().trim_end_matches('.').to_lowercase();
    let errors = Mutex::new(Vec::new());
    let mut attempts = Vec::new();
    for (i, (port, tls)) in ways(service, &entered).into_iter().enumerate() {
        let (errors, entered) = (&errors, &entered);
        attempts.push(async move {
            // Something answered as it should with this kind of encryption, only not what was expected.
            // With the other kind, each side would wait for the other to speak.
            let right = |(i, e): &(usize, Error)| {
                *i == 0 && matches!(e.kind, ErrorKind::Protocol | ErrorKind::Unsupported)
            };
            if i > 0 && port == entered.port && errors.lock().ok()?.iter().any(right) {
                return None;
            }
            let limit = if i == 0 { LIMIT } else { LIMIT_OTHERS };
            let attempt =
                timeout(limit, Session::open(net, service, &entered.host, port, tls)).await;
            let error = match attempt.unwrap_or_else(|_| Err(too_slow(&entered.host, port))) {
                Ok(session) => {
                    return Some(Ok((
                        session,
                        ServerConfig {
                            port,
                            tls,
                            ..entered.clone()
                        },
                    )));
                }
                Err(e) => e,
            };
            // Other ports do not help. The server was found, and what to think of its certificate is up
            // to the user.
            if i == 0 && matches!(error.kind, ErrorKind::Certificate | ErrorKind::Invalid) {
                return Some(Err(error));
            }
            errors.lock().ok()?.push((i, error));
            None
        });
    }
    if let Some(result) = best_of(attempts, HEAD_START, PATIENCE).await {
        return result;
    }
    let mut errors = errors.into_inner().unwrap_or_default();
    // If the server is on another port and only its certificate is wrong, that is what there is to say.
    errors.sort_by_key(|(i, e)| (e.kind != ErrorKind::Certificate, *i));
    let error = errors.into_iter().next().map(|(_, e)| e);
    Err(error.unwrap_or_else(|| too_slow(&entered.host, entered.port)))
}

/// Port and encryption: as entered, both kinds of encryption on this port, and the usual ones.
fn ways(service: Service, entered: &ServerConfig) -> Vec<(u16, TlsMode)> {
    use TlsMode::{Implicit, StartTls};
    let usual: &[(u16, TlsMode)] = match service {
        Service::Imap => &[(993, Implicit), (143, StartTls)],
        Service::Pop3 => &[(995, Implicit), (110, StartTls)],
        Service::Smtp => &[(465, Implicit), (587, StartTls)],
        Service::Sieve => &[(4190, StartTls)],
    };
    let here = [entered.tls, StartTls, Implicit].map(|tls| (entered.port, tls));
    let mut ways = Vec::new();
    for way in here.iter().chain(usual) {
        if !ways.contains(way) {
            ways.push(*way);
        }
    }
    ways
}

/// Signs in, and returns the settings with the user name and method that worked.
async fn sign_in(
    net: &NetContext,
    who: &Address,
    session: Session,
    server: ServerConfig,
    key: &Credential,
) -> Result<ServerConfig> {
    let mut attempts = vec![(server.username.clone(), server.auth)];
    if matches!(key, Credential::Password(_)) {
        // Some servers offer SCRAM although the password is stored in a form that does not allow it.
        if server.auth == AuthMethod::Auto && session.offer.scram_and_plain() {
            attempts.push((server.username.clone(), AuthMethod::Plain));
        }
        let provider = providers::known_host(&server.host);
        // Bridge knows whole addresses only, and it counts wrong attempts.
        let other = other_name(who, &server.username)
            .filter(|name| !session.is_bridge && provider.is_none_or(|p| p.may_take(name)));
        attempts.extend(other.map(|name| (name, server.auth)));
    }
    let service = session.service();
    let mut open = Some(session);
    let mut refused = None;
    for (username, auth) in attempts {
        let attempt = async {
            let mut session = match open.take() {
                Some(session) => session,
                // Many servers hang up after a wrong password.
                None => Session::open(net, service, &server.host, server.port, server.tls).await?,
            };
            session.sign_in(&username, key, auth).await?;
            Ok(session)
        };
        match timeout(LIMIT, attempt)
            .await
            .unwrap_or_else(|_| Err(too_slow(&server.host, server.port)))
        {
            Ok(session) => {
                tokio::spawn(timeout(Duration::from_secs(2), session.leave()));
                return Ok(ServerConfig {
                    username,
                    auth,
                    ..server
                });
            }
            // The first refusal is about what was entered.
            Err(e) if e.kind == ErrorKind::Auth => refused = refused.or(Some(e)),
            Err(e) => return Err(refused.unwrap_or(e)),
        }
    }
    Err(refused.unwrap_or_else(|| Error::internal("Nobody tried to sign in")))
}

/// The address instead of the part before the @, or the other way round. A name of another kind, such
/// as a customer number, was entered for a reason.
fn other_name(who: &Address, name: &str) -> Option<String> {
    if name.eq_ignore_ascii_case(&who.full()) {
        Some(who.local().to_owned())
    } else {
        name.eq_ignore_ascii_case(who.local()).then(|| who.full())
    }
}

fn too_slow(host: &str, port: u16) -> Error {
    Error::timeout(format!("{host} did not answer in time on port {port}"))
}

/// For protocols that use HTTP: the settings that work, `None` for the other protocols.
async fn web_service(
    net: &NetContext,
    who: &Address,
    incoming: &Incoming,
    key: Option<&Credential>,
) -> Result<Option<Incoming>> {
    match incoming {
        Incoming::Jmap {
            session_url,
            username,
        } => {
            let url = complete(session_url, "/.well-known/jmap")?;
            let mut names = vec![username.clone()];
            if matches!(key, Some(Credential::Password(_))) {
                names.extend(other_name(who, username));
            }
            let mut refused = None;
            for username in names {
                match session_url_of(net, url.clone(), &username, key).await {
                    Ok(url) => {
                        return Ok(Some(Incoming::Jmap {
                            session_url: url.into(),
                            username,
                        }));
                    }
                    Err(e) if e.kind == ErrorKind::Auth => refused = refused.or(Some(e)),
                    Err(e) => return Err(refused.unwrap_or(e)),
                }
            }
            Err(refused.unwrap_or_else(|| Error::internal("Nobody tried to sign in")))
        }
        Incoming::Ews { url, username } => {
            let url = complete(url, "/EWS/Exchange.asmx")?;
            // It wants everybody to sign in for everything.
            let response = send(net.http_account().get(url.clone()), &url).await?;
            if response.status() != StatusCode::UNAUTHORIZED {
                return Err(nothing_there(&response, "Exchange"));
            }
            Ok(Some(Incoming::Ews {
                url: url.into(),
                username: username.clone(),
            }))
        }
        Incoming::Graph | Incoming::Imap { .. } | Incoming::Pop3 { .. } => Ok(None),
    }
}

/// Where the JMAP session is, after all redirects within the server.
async fn session_url_of(
    net: &NetContext,
    url: Url,
    username: &str,
    key: Option<&Credential>,
) -> Result<Url> {
    let request = net
        .http_account()
        .get(url.clone())
        .header(ACCEPT, "application/json");
    let request = match key {
        Some(Credential::Password(password)) => {
            request.basic_auth(username, Some(password.expose_secret()))
        }
        Some(Credential::Bearer(token)) => request.bearer_auth(token.expose_secret()),
        None => request,
    };
    let response = send(request, &url).await?;
    let found = response.url().clone();
    match response.status() {
        StatusCode::UNAUTHORIZED if key.is_some() => Err(Error::auth(
            "The server did not accept the user name or password",
        )),
        // It wants to know who asks, so there is something.
        StatusCode::UNAUTHORIZED => Ok(found),
        StatusCode::OK => {
            let nothing = nothing_there(&response, "JMAP");
            let body = http::read_body(response, MAX_SESSION).await?;
            if crate::search::is_session(&body) {
                Ok(found)
            } else {
                Err(nothing)
            }
        }
        status if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS => {
            Err(http::status_error(status, response.headers()))
        }
        _ => Err(nothing_there(&response, "JMAP")),
    }
}

async fn send(request: RequestBuilder, url: &Url) -> Result<Response> {
    let late = || {
        too_slow(
            url.host_str().unwrap_or("The server"),
            url.port_or_known_default().unwrap_or(443),
        )
    };
    timeout(LIMIT, request.send())
        .await
        .map_err(|_| late())?
        .map_err(http::error)
}

/// Names the other server if this one refers to it. It has to be entered to get the password.
fn nothing_there(response: &Response, service: &str) -> Error {
    let other = http::redirect_target(response).and_then(|u| u.host_str().map(str::to_owned));
    Error::not_found(match other {
        Some(host) => {
            format!("There is no {service} service at this address. The server refers to {host}")
        }
        None => format!("There is no {service} service at this address"),
    })
}

/// An address as people enter it: often only the name of the server.
fn complete(entered: &str, path: &str) -> Result<Url> {
    let entered = entered.trim();
    let url = if entered.contains("://") {
        Url::parse(entered)
    } else {
        Url::parse(&format!("https://{entered}"))
    };
    // `mailto:jo@example.com` would otherwise be a user name and a password for that host.
    let is_plain = |u: &Url| u.has_host() && u.username().is_empty() && u.password().is_none();
    let is_web = |u: &Url| matches!(u.scheme(), "https" | "http") && is_plain(u);
    let mut url = url
        .ok()
        .filter(is_web)
        .ok_or_else(|| Error::invalid("This is not a web address"))?;
    if url.path() == "/" && url.query().is_none() {
        url.set_path(path);
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_two_usual_forms_of_a_name_are_exchanged() {
        let who = Address::parse("Jo@example.com").unwrap();
        assert_eq!(other_name(&who, "jo@example.com").as_deref(), Some("Jo"));
        assert_eq!(other_name(&who, "Jo").as_deref(), Some("Jo@example.com"));
        assert_eq!(other_name(&who, "customer-4711"), None);
        assert_eq!(other_name(&who, "jo@example.org"), None);
    }

    #[test]
    fn what_was_entered_is_tried_first_and_nothing_twice() {
        let server = |port, tls| ServerConfig {
            host: "x.test".into(),
            port,
            tls,
            username: String::new(),
            auth: AuthMethod::Auto,
        };
        let ways = |service, port, tls| ways(service, &server(port, tls));
        use TlsMode::{Implicit, None, StartTls};
        assert_eq!(
            ways(Service::Smtp, 587, Implicit),
            [(587, Implicit), (587, StartTls), (465, Implicit)]
        );
        assert_eq!(
            ways(Service::Imap, 1143, StartTls),
            [
                (1143, StartTls),
                (1143, Implicit),
                (993, Implicit),
                (143, StartTls)
            ]
        );
        // Nothing leads to a connection without encryption.
        let others = ways(Service::Pop3, 110, None);
        assert!(
            others.iter().skip(1).all(|(_, tls)| *tls != None),
            "{others:?}"
        );
    }

    #[test]
    fn an_incomplete_address_is_completed() {
        for (entered, expected) in [
            (
                "mail.example.com",
                "https://mail.example.com/.well-known/jmap",
            ),
            (
                " https://mail.example.com/ ",
                "https://mail.example.com/.well-known/jmap",
            ),
            (
                "https://mail.example.com/session",
                "https://mail.example.com/session",
            ),
            (
                "mail.example.com:8443",
                "https://mail.example.com:8443/.well-known/jmap",
            ),
        ] {
            assert_eq!(
                complete(entered, "/.well-known/jmap").unwrap().as_str(),
                expected
            );
        }
        for bad in [
            "",
            "https://",
            "a b",
            "mailto:jo@example.com",
            "https://jo:pw@example.com",
            "ftp://example.com",
        ] {
            assert!(complete(bad, "/x").is_err(), "{bad}");
        }
    }
}
