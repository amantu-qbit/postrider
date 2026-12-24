//! Which servers an account talks to, in a form that can be compared, and whether its settings make
//! sense before anything is sent anywhere.
//!
//! People type `IMAP.Example.org.`, and programs fill in `imap.example.org`. Certificates, passwords and
//! mailboxes belong to a server however its name is written, so there is one normal form, the same that
//! `pr-net` connects to, and settings are stored in it.

mod check;
#[cfg(test)]
mod tests;

pub(crate) use check::check;

use pr_types::{
    AccountConfig, CalendarServer, Error, Incoming, Outgoing, Result, ServerConfig, ServerPart,
    TlsMode,
};
use std::net::IpAddr;
use url::{Host, Url};

/// Where Microsoft Graph is. Nobody can choose another place.
const GRAPH: &str = "graph.microsoft.com";
/// 64 bytes for the name, 255 for the domain, and the @.
const MAX_ADDRESS: usize = 320;

/// Where a server listens. The host is in its normal form, see [`host_name`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Endpoint {
    pub host: String,
    pub port: u16,
}

impl Endpoint {
    pub fn new(host: &str, port: u16) -> Option<Self> {
        Some(Self {
            host: host_name(host)?,
            port,
        })
    }

    pub fn of_url(url: &str) -> Option<Self> {
        let url = Url::parse(url).ok()?;
        Self::new(url.host_str()?, url.port_or_known_default()?)
    }

    pub fn is_here(&self) -> bool {
        is_this_machine(&self.host)
    }
}

/// The server that mail comes from. Not for Graph, about which there is nothing to decide.
pub(crate) fn incoming(config: &AccountConfig) -> Option<Endpoint> {
    match &config.incoming {
        Incoming::Imap { server } | Incoming::Pop3 { server, .. } => {
            Endpoint::new(&server.host, server.port)
        }
        Incoming::Jmap {
            session_url: url, ..
        }
        | Incoming::Ews { url, .. } => Endpoint::of_url(url),
        Incoming::Graph => None,
    }
}

/// The server that mail goes to.
pub(crate) fn outgoing(config: &AccountConfig) -> Option<Endpoint> {
    match &config.outgoing {
        Outgoing::Smtp { server } => Endpoint::new(&server.host, server.port),
        Outgoing::SameAsIncoming => incoming(config),
    }
}

/// The server for filters.
pub(crate) fn filters(config: &AccountConfig) -> Option<Endpoint> {
    let server = config.sieve.as_ref()?;
    Endpoint::new(&server.host, server.port)
}

/// The server with calendars. Not for Graph, as above.
pub(crate) fn of_calendars(server: &CalendarServer) -> Option<Endpoint> {
    match server {
        CalendarServer::CalDav { url, .. }
        | CalendarServer::Jmap {
            session_url: url, ..
        } => Endpoint::of_url(url),
        CalendarServer::Graph => None,
    }
}

/// All servers of an account that the user may make a certificate exception for.
pub(crate) fn all(config: &AccountConfig) -> Vec<Endpoint> {
    let mut all: Vec<Endpoint> = Vec::new();
    for server in [incoming(config), outgoing(config), filters(config)]
        .into_iter()
        .flatten()
    {
        if !all.contains(&server) {
            all.push(server);
        }
    }
    all
}

/// The normal form of a server's name or numeric address: ASCII, lower case, without a final dot or
/// brackets. `None` for what cannot be either.
pub(crate) fn host_name(text: &str) -> Option<String> {
    let text = text.trim_matches(|c: char| c.is_ascii_whitespace());
    // The parser would decode percent signs, and has no limit of its own.
    if text.is_empty() || text.len() > 1000 || text.contains('%') {
        return None;
    }
    let bare = text
        .strip_prefix('[')
        .and_then(|t| t.strip_suffix(']'))
        .unwrap_or(text);
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Some(ip.to_canonical().to_string());
    }
    match Host::parse(text).ok()? {
        Host::Ipv4(ip) => Some(ip.to_string()),
        Host::Ipv6(ip) => Some(ip.to_canonical().to_string()),
        Host::Domain(name) => {
            let name = name.strip_suffix('.').unwrap_or(&name).to_ascii_lowercase();
            let label = |l: &str| {
                (1..=63).contains(&l.len())
                    && !l.starts_with('-')
                    && !l.ends_with('-')
                    && l.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            };
            (name.len() <= 253 && name.split('.').all(label)).then_some(name)
        }
    }
}

/// Whether what is sent there stays on this computer, so that it needs no encryption. Takes the normal
/// form.
pub(crate) fn is_this_machine(host: &str) -> bool {
    let is_loopback = |ip: IpAddr| ip.to_canonical().is_loopback();
    host == "localhost" || host.ends_with(".localhost") || host.parse().is_ok_and(is_loopback)
}

/// An address in a form that can be compared. Servers that tell `Anna@` from `anna@` exist in theory only.
pub(crate) fn same_address(a: &str, b: &str) -> bool {
    normal_address(a) == normal_address(b)
}

fn normal_address(address: &str) -> String {
    let address = address.trim();
    match address.rsplit_once('@') {
        Some((name, domain)) => {
            let domain = host_name(domain).unwrap_or_else(|| domain.to_lowercase());
            format!("{}@{domain}", name.to_lowercase())
        }
        None => address.to_lowercase(),
    }
}

/// The address the user typed, without what surrounds it.
pub(crate) fn address(typed: &str) -> Result<String> {
    let invalid = || Error::invalid("This is not an email address");
    let typed = typed.trim();
    let (name, domain) = typed.rsplit_once('@').ok_or_else(invalid)?;
    let quoted = name.len() > 2 && name.starts_with('"') && name.ends_with('"');
    let clean =
        !name.is_empty() && (quoted || !name.contains(|c: char| c.is_whitespace() || c == '@'));
    let is_domain = host_name(domain).is_some_and(|d| d.parse::<IpAddr>().is_err());
    if typed.len() > MAX_ADDRESS || typed.chars().any(char::is_control) || !clean || !is_domain {
        return Err(invalid());
    }
    Ok(typed.to_owned())
}

/// The mailbox that settings lead to.
#[derive(Debug)]
struct Mailbox {
    place: String,
    /// The port, on this machine: there it can be a tunnel to another server.
    port: Option<u16>,
    user: String,
    /// The user's address where the name is the part before the @. Many servers take both, so changing one
    /// for the other does not lead to another mailbox.
    address: String,
}

impl Mailbox {
    fn of(email: &str, config: &AccountConfig) -> Self {
        let server = incoming(config);
        let user = match &config.incoming {
            Incoming::Imap { server } | Incoming::Pop3 { server, .. } => server.username.as_str(),
            Incoming::Jmap { username, .. } | Incoming::Ews { username, .. } => username.as_str(),
            Incoming::Graph => "",
        };
        let email = normal_address(email);
        let user = match user.trim() {
            "" => email.clone(),
            user => normal_address(user),
        };
        let is_short = email.rsplit_once('@').is_some_and(|(name, _)| name == user);
        Self {
            port: server.as_ref().filter(|e| e.is_here()).map(|e| e.port),
            place: server.map_or_else(|| GRAPH.to_owned(), |e| e.host),
            address: if is_short { email } else { user.clone() },
            user,
        }
    }

    fn is(&self, other: &Self) -> bool {
        self.place == other.place && (self.user == other.user || self.address == other.address)
    }
}

/// Whether two accounts are the same mailbox, so that having both would show everything twice.
pub(crate) fn is_same_mailbox(a: (&str, &AccountConfig), b: (&str, &AccountConfig)) -> bool {
    let (a, b) = (Mailbox::of(a.0, a.1), Mailbox::of(b.0, b.1));
    a.is(&b) && a.port == b.port
}

/// Whether the mail that is stored here is still the mail over there after a change of the settings. A
/// protocol has names of its own for messages, so another one counts as another mailbox.
pub(crate) fn stays_the_mailbox(email: &str, old: &AccountConfig, new: &AccountConfig) -> bool {
    let protocol = std::mem::discriminant(&old.incoming) == std::mem::discriminant(&new.incoming);
    protocol && Mailbox::of(email, old).is(&Mailbox::of(email, new))
}

/// What a password was entered for: whose it is, on which server, and how well it is protected on the way.
#[derive(PartialEq, Eq)]
pub(crate) struct Door {
    server: Option<Endpoint>,
    tls: Option<TlsMode>,
    user: String,
}

impl Door {
    fn of(server: &ServerConfig) -> Self {
        Self {
            server: Endpoint::new(&server.host, server.port),
            tls: Some(server.tls),
            user: server.username.clone(),
        }
    }

    /// `None`: nothing signs in there.
    pub fn at(config: &AccountConfig, part: ServerPart) -> Option<Self> {
        match (part, &config.incoming, &config.outgoing) {
            (ServerPart::Filters, ..) => config.sieve.as_ref().map(Self::of),
            (ServerPart::Outgoing, _, Outgoing::Smtp { server }) => {
                (!server.username.is_empty()).then(|| Self::of(server))
            }
            (_, Incoming::Imap { server } | Incoming::Pop3 { server, .. }, _) => {
                Some(Self::of(server))
            }
            (
                _,
                Incoming::Jmap {
                    session_url: url,
                    username,
                }
                | Incoming::Ews { url, username },
                _,
            ) => {
                // The scheme says whether it is encrypted.
                let tls = if url.starts_with("https:") {
                    TlsMode::Implicit
                } else {
                    TlsMode::None
                };
                Some(Self {
                    server: Endpoint::of_url(url),
                    tls: Some(tls),
                    user: username.clone(),
                })
            }
            (_, Incoming::Graph, _) => Some(Self {
                server: None,
                tls: None,
                user: String::new(),
            }),
        }
    }
}
