//! Whether settings make sense, before anything is sent anywhere.

use super::{host_name, is_this_machine};
use pr_types::{
    AccountConfig, Error, Incoming, OAuthProvider, Outgoing, Result, ServerConfig, ServerPart,
    SignIn, TlsMode,
};
use std::net::Ipv6Addr;
use url::Url;

const MAX_USERNAME: usize = 500;
const MAX_URL: usize = 2000;

/// The settings in their normal form, if an account can work with them. `Error::server` says where they do
/// not make sense.
pub(crate) fn check(mut config: AccountConfig) -> Result<AccountConfig> {
    match &mut config.incoming {
        Incoming::Imap { server } | Incoming::Pop3 { server, .. } => {
            check_server(server).map_err(|e| e.at(ServerPart::Incoming))?;
            if server.username.is_empty() {
                return Err(Error::invalid("The user name is missing").at(ServerPart::Incoming));
            }
        }
        Incoming::Jmap {
            session_url: url,
            username,
        }
        | Incoming::Ews { url, username } => {
            check_url(url).map_err(|e| e.at(ServerPart::Incoming))?;
            *username = user_name(username).map_err(|e| e.at(ServerPart::Incoming))?;
            // A token says by itself whose it is.
            let needs_name = matches!(config.sign_in, SignIn::Password | SignIn::AppPassword);
            if username.is_empty() && needs_name {
                return Err(Error::invalid("The user name is missing").at(ServerPart::Incoming));
            }
        }
        Incoming::Graph => {
            if config.sign_in
                != (SignIn::Oauth {
                    provider: OAuthProvider::Microsoft,
                })
            {
                return Err(
                    Error::invalid("Microsoft Graph needs a sign-in with Microsoft")
                        .at(ServerPart::Incoming),
                );
            }
        }
    }
    match (&mut config.outgoing, &config.incoming) {
        (Outgoing::Smtp { server }, _) => {
            check_server(server).map_err(|e| e.at(ServerPart::Outgoing))?
        }
        (Outgoing::SameAsIncoming, Incoming::Imap { .. } | Incoming::Pop3 { .. }) => {
            return Err(
                Error::invalid("The server for sending mail is missing").at(ServerPart::Outgoing)
            );
        }
        (Outgoing::SameAsIncoming, _) => {}
    }
    if let Some(server) = &mut config.sieve {
        check_server(server).map_err(|e| e.at(ServerPart::Filters))?;
    }
    if let SignIn::Oauth {
        provider: OAuthProvider::Custom { issuer },
    } = &config.sign_in
        && !Url::parse(issuer).is_ok_and(|u| u.scheme() == "https" && u.has_host())
    {
        return Err(Error::invalid(
            "The sign-in service has to be an address that begins with https:",
        ));
    }
    Ok(config)
}

fn check_server(server: &mut ServerConfig) -> Result<()> {
    server.host = host_name(&server.host)
        .ok_or_else(|| Error::invalid("This is not the name of a server"))?;
    if server.port == 0 {
        return Err(Error::invalid("The port is missing"));
    }
    server.username = user_name(&server.username)?;
    if server.tls == TlsMode::None && !is_this_machine(&server.host) {
        return Err(unencrypted());
    }
    Ok(())
}

fn check_url(text: &mut String) -> Result<()> {
    let invalid = || Error::invalid("This is not the address of a mail service");
    let typed = text.trim();
    if typed.len() > MAX_URL {
        return Err(invalid());
    }
    let mut url = Url::parse(typed).map_err(|_| invalid())?;
    let host = url.host_str().and_then(host_name).ok_or_else(invalid)?;
    match url.scheme() {
        "https" => {}
        "http" if is_this_machine(&host) => {}
        "http" => return Err(unencrypted()),
        _ => return Err(invalid()),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(Error::invalid(
            "User name and password do not belong into the address",
        ));
    }
    let host = if host.parse::<Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host
    };
    url.set_host(Some(&host)).map_err(|_| invalid())?;
    url.set_fragment(None);
    *text = url.into();
    Ok(())
}

fn user_name(typed: &str) -> Result<String> {
    let name = typed.trim();
    if name.len() > MAX_USERNAME || name.chars().any(char::is_control) {
        return Err(Error::invalid("This is not a user name"));
    }
    Ok(name.to_owned())
}

fn unencrypted() -> Error {
    Error::tls_required(
        "Without encryption everybody on the way could read the password. Choose TLS or STARTTLS",
    )
}
