//! What is known about mail providers without asking anybody.
//!
//! The data is in [`table`]. It is believed without further questions, so a wrong server in there
//! would get passwords. Every entry names the page it was taken from.

mod table;

use crate::{
    address::{Address, is_within, server_name},
    dns::Mx,
};
use pr_types::{
    AccountConfig, AuthMethod, Error, Incoming, OAuthProvider, Outgoing, Result, ServerConfig,
    SignIn, TlsMode,
    api::{Candidate, DiscoverySource, OAuthClient},
};
use url::Url;

/// A mail provider that the program knows.
#[derive(Debug)]
pub struct Provider {
    name: &'static str,
    /// What it is called for people who use it with a domain of their own.
    for_customers: &'static str,
    /// Domains of its addresses. One that starts with a dot stands for everything below it.
    domains: &'static [&'static str],
    /// A domain whose mail is delivered to a server below one of these is hosted by the provider.
    mx: &'static [&'static str],
    imap: Option<Server>,
    pop3: Option<Server>,
    smtp: Option<Server>,
    /// ManageSieve.
    sieve: Option<Server>,
    /// The JMAP session.
    jmap: Option<&'static str>,
    /// Further servers of the provider that somebody may have entered.
    also: &'static [&'static str],
    user: UserName,
    smtp_user: UserName,
    /// Best first.
    ways: [Option<Way>; 4],
    /// Takes the place of all other hints for those with a domain of their own.
    customer_hint: Option<&'static str>,
    /// Why no mail program can be used with it.
    closed: Option<&'static str>,
    authserv: Authserv,
    saves_sent: bool,
    source: &'static str,
}

/// Which `Authentication-Results` lines a provider's own servers write. Only those count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Authserv {
    /// Lines with this id.
    Id(&'static str),
    /// Lines with an id in this domain, because each server uses its own name.
    Domain(&'static str),
    /// One line for each method, and each has one of these ids.
    Several(&'static [&'static str]),
    /// Lines without an id.
    WithoutId,
    /// Not known here, so it has to be learned from the mail in the inbox.
    Unknown,
}

#[derive(Debug, Clone, Copy)]
struct Server {
    host: &'static str,
    port: u16,
    tls: TlsMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UserName {
    Address,
    /// The part before the @. For customers with a domain of their own it is the address all the same.
    LocalPart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Protocol {
    Jmap,
    Graph,
    Imap,
    Pop3,
}

/// What one signs in with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Key {
    Password,
    AppPassword,
    ApiToken,
    Google,
    Microsoft,
    Fastmail,
}

/// One way to connect.
#[derive(Debug, Clone, Copy)]
struct Way {
    protocol: Protocol,
    key: Key,
    /// For receiving and sending, if they are not the usual ones.
    servers: Option<(Server, Server)>,
    hint: Option<&'static str>,
    help: Option<&'static str>,
}

// For writing the table. Everything here runs at compile time.

const fn provider(name: &'static str, source: &'static str) -> Provider {
    Provider {
        name,
        for_customers: name,
        domains: &[],
        mx: &[],
        imap: None,
        pop3: None,
        smtp: None,
        sieve: None,
        jmap: None,
        also: &[],
        user: UserName::Address,
        smtp_user: UserName::Address,
        ways: [None; 4],
        customer_hint: None,
        closed: None,
        authserv: Authserv::Unknown,
        saves_sent: false,
        source,
    }
}

const fn tls(host: &'static str, port: u16) -> Server {
    Server {
        host,
        port,
        tls: TlsMode::Implicit,
    }
}

const fn start_tls(host: &'static str, port: u16) -> Server {
    Server {
        host,
        port,
        tls: TlsMode::StartTls,
    }
}

const fn over(protocol: Protocol, key: Key) -> Way {
    Way {
        protocol,
        key,
        servers: None,
        hint: None,
        help: None,
    }
}

impl Way {
    const fn at(mut self, incoming: Server, outgoing: Server) -> Self {
        self.servers = Some((incoming, outgoing));
        self
    }
    const fn hint(mut self, hint: &'static str) -> Self {
        self.hint = Some(hint);
        self
    }
    const fn help(mut self, page: &'static str) -> Self {
        self.help = Some(page);
        self
    }
}

impl Provider {
    const fn for_customers(mut self, name: &'static str) -> Self {
        self.for_customers = name;
        self
    }
    const fn domains(mut self, domains: &'static [&'static str]) -> Self {
        self.domains = domains;
        self
    }
    const fn mx(mut self, below: &'static [&'static str]) -> Self {
        self.mx = below;
        self
    }
    /// Port 993, encrypted from the start.
    const fn imap(self, host: &'static str) -> Self {
        self.imap_at(tls(host, 993))
    }
    const fn imap_at(mut self, server: Server) -> Self {
        self.imap = Some(server);
        self
    }
    /// Port 995, encrypted from the start.
    const fn pop3(self, host: &'static str) -> Self {
        self.pop3_at(tls(host, 995))
    }
    const fn pop3_at(mut self, server: Server) -> Self {
        self.pop3 = Some(server);
        self
    }
    /// Port 465, encrypted from the start.
    const fn smtp(self, host: &'static str) -> Self {
        self.smtp_at(tls(host, 465))
    }
    const fn smtp_at(mut self, server: Server) -> Self {
        self.smtp = Some(server);
        self
    }
    /// Port 4190 with STARTTLS, as everywhere.
    const fn sieve(mut self, host: &'static str) -> Self {
        self.sieve = Some(start_tls(host, 4190));
        self
    }
    const fn jmap(mut self, session: &'static str) -> Self {
        self.jmap = Some(session);
        self
    }
    const fn also(mut self, hosts: &'static [&'static str]) -> Self {
        self.also = hosts;
        self
    }
    /// The user name is the part before the @.
    const fn local_part(mut self) -> Self {
        self.user = UserName::LocalPart;
        self.smtp_user = UserName::LocalPart;
        self
    }
    /// The same, but only for receiving.
    const fn local_part_for_receiving(mut self) -> Self {
        self.user = UserName::LocalPart;
        self
    }
    const fn way(mut self, way: Way) -> Self {
        let mut i = 0;
        while self.ways[i].is_some() {
            i += 1;
        }
        self.ways[i] = Some(way);
        self
    }
    /// IMAP with the normal password, after doing what the hint says.
    const fn password(self, hint: &'static str, help: &'static str) -> Self {
        self.way(over(Protocol::Imap, Key::Password).hint(hint).help(help))
    }
    /// IMAP with a password that the provider issues for programs. The page is where to get one.
    const fn app_password(self, hint: &'static str, help: &'static str) -> Self {
        self.way(over(Protocol::Imap, Key::AppPassword).hint(hint).help(help))
    }
    const fn hint_for_customers(mut self, hint: &'static str) -> Self {
        self.customer_hint = Some(hint);
        self
    }
    const fn closed(mut self, why: &'static str) -> Self {
        self.closed = Some(why);
        self
    }
    /// Whose `Authentication-Results` count.
    const fn results_by(mut self, authserv: Authserv) -> Self {
        self.authserv = authserv;
        self
    }
    /// Sending puts a copy into Sent.
    const fn keeps_sent(mut self) -> Self {
        self.saves_sent = true;
        self
    }
}

/// The provider an account is with, by its servers.
///
/// Certificate exceptions, the copy in Sent and the verdict about senders depend on it, so a server
/// has to be exactly one of the provider's.
pub fn known(config: &AccountConfig) -> Option<&'static Provider> {
    let host = match &config.incoming {
        Incoming::Imap { server } | Incoming::Pop3 { server, .. } => {
            if is_loopback(&server.host) {
                return bridge(server.port);
            }
            server.host.clone()
        }
        Incoming::Jmap {
            session_url: url, ..
        }
        | Incoming::Ews { url, .. } => host_of(url)?,
        Incoming::Graph => GRAPH_HOST.to_owned(),
    };
    let outgoing = match &config.outgoing {
        Outgoing::Smtp { server } => server_name(&server.host),
        Outgoing::SameAsIncoming => None,
    };
    by_hosts(&server_name(&host)?, outgoing.as_deref())
}

/// The provider that runs this server.
pub fn known_host(host: &str) -> Option<&'static Provider> {
    let host = server_name(host)?;
    table::PROVIDERS.iter().find(|p| p.has_host(&host))
}

/// Whether the servers of a provider write `Authentication-Results` lines with this id.
pub fn is_authserv(id: &str) -> bool {
    table::PROVIDERS.iter().any(|p| match p.authserv {
        Authserv::Id(own) => own.eq_ignore_ascii_case(id),
        Authserv::Domain(own) => is_within(&id.to_ascii_lowercase(), own),
        Authserv::Several(ids) => ids.iter().any(|own| own.eq_ignore_ascii_case(id)),
        Authserv::WithoutId | Authserv::Unknown => false,
    })
}

/// The names of all providers that can be used, for showing them. Each one once, in the order of the
/// table, which starts with those that most people have.
pub fn provider_names() -> impl Iterator<Item = &'static str> {
    // Some have an entry for each country.
    let is_first = |i: usize, p: &Provider| {
        !table::PROVIDERS
            .iter()
            .take(i)
            .any(|other| other.name == p.name)
    };
    let open = table::PROVIDERS
        .iter()
        .enumerate()
        .filter(|(_, p)| p.closed.is_none());
    open.filter(move |(i, p)| is_first(*i, p))
        .map(|(_, p)| p.name)
}

pub(crate) const GRAPH_HOST: &str = "graph.microsoft.com";

/// The provider's program that runs on this computer and speaks IMAP there.
fn bridge(port: u16) -> Option<&'static Provider> {
    let is_bridge = |p: &&Provider| {
        p.imap
            .is_some_and(|s| s.port == port && is_loopback(s.host))
    };
    table::PROVIDERS.iter().find(is_bridge)
}

pub(crate) fn by_domain(domain: &str) -> Option<&'static Provider> {
    let is = |d: &str| match d.strip_prefix('.') {
        Some(above) => domain != above && is_within(domain, above),
        None => domain == d,
    };
    table::PROVIDERS
        .iter()
        .find(|p| p.domains.iter().any(|d| is(d)))
}

/// The provider that receives the mail of a domain. Only the servers it is delivered to first tell:
/// the others may be somebody who keeps it while those are down.
pub(crate) fn by_mx(mx: &[Mx]) -> Option<&'static Provider> {
    let best = mx.iter().map(|m| m.preference).min()?;
    let first = mx
        .iter()
        .filter(|m| m.preference == best)
        .filter_map(|m| server_name(&m.host));
    first.filter_map(|host| receives_mail_at(&host)).next()
}

/// The provider whose customers have their mail delivered to this server.
pub(crate) fn receives_mail_at(host: &str) -> Option<&'static Provider> {
    let below = |p: &'static Provider| {
        p.mx.iter()
            .filter(|suffix| is_within(host, suffix))
            .map(move |suffix| (suffix.len(), p))
    };
    // The more precise one, where a provider has several services.
    table::PROVIDERS
        .iter()
        .flat_map(below)
        .max_by_key(|(length, _)| *length)
        .map(|(_, p)| p)
}

/// Whether an access token of this provider may be sent to the server. For the four with a page of
/// their own; for others the table knows nothing.
pub(crate) fn accepts_token_of(provider: &OAuthProvider, host: &str) -> bool {
    let is_run_by = |p: &Provider| match provider {
        OAuthProvider::Google => p.ways().any(|w| w.key == Key::Google),
        OAuthProvider::Microsoft => p.ways().any(|w| w.key == Key::Microsoft),
        OAuthProvider::Fastmail => p.ways().any(|w| w.key == Key::Fastmail),
        // It signs nobody in for us, but its servers are known.
        OAuthProvider::Yahoo => ["Yahoo Mail", "AOL"].contains(&p.name),
        OAuthProvider::Custom { .. } => false,
    };
    // Their calendars are elsewhere.
    match (provider, host) {
        (OAuthProvider::Google, crate::calendars::GOOGLE_HOST)
        | (OAuthProvider::Fastmail, "caldav.fastmail.com") => return true,
        _ => {}
    }
    table::PROVIDERS
        .iter()
        .any(|p| is_run_by(p) && p.has_host(host))
}

/// The provider that runs the server for receiving. Two can share one, and then differ in the server
/// for sending. Both names in normal form.
pub(crate) fn by_hosts(incoming: &str, outgoing: Option<&str>) -> Option<&'static Provider> {
    let runs = || table::PROVIDERS.iter().filter(|p| p.has_host(incoming));
    runs()
        .find(|p| outgoing.is_some_and(|o| p.has_host(o)))
        .or_else(|| runs().next())
}

pub(crate) fn is_loopback(host: &str) -> bool {
    let host = host.trim().trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.to_canonical().is_loopback())
}

fn host_of(url: &str) -> Option<String> {
    Url::parse(url).ok()?.host_str().map(str::to_owned)
}

impl Provider {
    /// What people call it.
    pub fn name(&self) -> &'static str {
        self.name
    }

    /// Which `Authentication-Results` lines come from its own servers.
    pub fn authserv(&self) -> Authserv {
        self.authserv
    }

    /// Whether its server for outgoing mail puts a copy into Sent by itself. `false` also means that
    /// nobody knows.
    pub fn saves_sent(&self) -> bool {
        self.saves_sent
    }

    /// Whether the user may accept a certificate that does not verify. Never for a server on the
    /// internet: a provider has valid ones, so somebody else would be answering. Proton Mail Bridge
    /// runs on this computer and makes its own.
    pub fn allows_certificate_exception(&self) -> bool {
        self.imap.is_some_and(|s| is_loopback(s.host))
    }

    /// Whether this can be a user name there. Most want the whole address, and then nothing else is
    /// worth an attempt.
    pub(crate) fn may_take(&self, name: &str) -> bool {
        name.contains('@') || self.user == UserName::LocalPart
    }

    pub(crate) fn has_graph(&self) -> bool {
        self.ways().any(|w| w.protocol == Protocol::Graph)
    }

    /// Where the entry was taken from.
    pub fn source(&self) -> &'static str {
        self.source
    }

    pub(crate) fn name_for(&self, customer: bool) -> &'static str {
        if customer {
            self.for_customers
        } else {
            self.name
        }
    }

    /// Fails if the provider lets no mail program in.
    pub(crate) fn is_open(&self) -> Result<()> {
        self.closed
            .map_or(Ok(()), |why| Err(Error::unsupported(why)))
    }

    fn servers(&self) -> impl Iterator<Item = Server> {
        [self.imap, self.pop3, self.smtp, self.sieve]
            .into_iter()
            .flatten()
    }

    pub(crate) fn has_host(&self, host: &str) -> bool {
        self.servers().any(|s| s.host == host)
            || self.also.contains(&host)
            || self.jmap.and_then(host_of).is_some_and(|h| h == host)
            || host == GRAPH_HOST && self.has_graph()
    }

    /// The ways to connect, best first. POP3 comes last, with whatever IMAP wants.
    fn ways(&self) -> impl Iterator<Item = Way> {
        let named = || self.ways.into_iter().flatten();
        let imap = named()
            .next()
            .is_none()
            .then_some(over(Protocol::Imap, Key::Password));
        let with = named()
            .chain(imap)
            .rfind(|w| !matches!(w.key, Key::Google | Key::Microsoft | Key::Fastmail));
        let pop3 = with.filter(|w| self.pop3.is_some() && w.protocol == Protocol::Imap);
        named().chain(imap).chain(pop3.map(|w| Way {
            protocol: Protocol::Pop3,
            ..w
        }))
    }

    /// The settings for an address. `customer` if its domain is not one of the provider's.
    pub(crate) fn candidates(
        &self,
        who: &Address,
        customer: bool,
        clients: &[OAuthClient],
    ) -> Vec<Candidate> {
        self.ways()
            .filter_map(|way| self.candidate(way, who, customer, clients))
            .collect()
    }

    fn candidate(
        &self,
        way: Way,
        who: &Address,
        customer: bool,
        clients: &[OAuthClient],
    ) -> Option<Candidate> {
        let user = |form: UserName| match form {
            UserName::LocalPart if !customer => who.local().to_owned(),
            _ => who.full(),
        };
        let server = |s: Server, form: UserName| ServerConfig {
            host: s.host.to_owned(),
            port: s.port,
            tls: s.tls,
            username: user(form),
            auth: AuthMethod::Auto,
        };
        let (receiving, sending) = match way.servers {
            Some((receiving, sending)) => (Some(receiving), Some(sending)),
            None if way.protocol == Protocol::Pop3 => (self.pop3, self.smtp),
            None => (self.imap, self.smtp),
        };
        let (incoming, sieve) = match way.protocol {
            Protocol::Jmap => (
                Incoming::Jmap {
                    session_url: self.jmap?.to_owned(),
                    username: user(self.user),
                },
                None,
            ),
            Protocol::Graph => (Incoming::Graph, None),
            Protocol::Imap => {
                let sieve = self.sieve.map(|s| server(s, self.user));
                (
                    Incoming::Imap {
                        server: server(receiving?, self.user),
                    },
                    sieve,
                )
            }
            Protocol::Pop3 => (
                Incoming::Pop3 {
                    server: server(receiving?, self.user),
                    keep_days: None,
                },
                None,
            ),
        };
        let outgoing = match way.protocol {
            Protocol::Jmap | Protocol::Graph => Outgoing::SameAsIncoming,
            Protocol::Imap | Protocol::Pop3 => Outgoing::Smtp {
                server: server(sending?, self.smtp_user),
            },
        };
        let sign_in = way.key.sign_in();
        // Fastmail lets any program introduce itself.
        let needs_client_id = matches!(&sign_in, SignIn::Oauth { provider }
            if *provider != OAuthProvider::Fastmail && !clients.iter().any(|c| c.provider == *provider));
        Some(Candidate {
            label: self.label(way),
            config: AccountConfig {
                incoming,
                outgoing,
                sieve,
                sign_in,
            },
            source: DiscoverySource::BuiltIn,
            needs_client_id,
            hint: self
                .customer_hint
                .filter(|_| customer)
                .or(way.hint)
                .map(str::to_owned),
            help_url: way.help.map(str::to_owned),
            unverified_hosts: Vec::new(),
        })
    }

    /// Different for each way, because the interface tells them apart by it.
    fn label(&self, way: Way) -> String {
        let (protocol, server) = match way.protocol {
            Protocol::Jmap => ("JMAP", None),
            Protocol::Graph => ("Microsoft Graph", None),
            Protocol::Imap => ("IMAP", self.imap),
            Protocol::Pop3 => ("POP3", self.pop3),
        };
        match (way.key.browser(), way.key) {
            (Some(name), _)
                if self
                    .ways()
                    .next()
                    .is_some_and(|w| w.protocol == way.protocol) =>
            {
                format!("Sign in with {name}")
            }
            (Some(name), _) => format!("{protocol}, signing in with {name}"),
            (None, Key::AppPassword) => format!("{protocol} with an app password"),
            (None, Key::ApiToken) => format!("{protocol} with an API token"),
            (None, _) => match server {
                Some(server) => format!("{protocol} · {}", server.host),
                None => protocol.to_owned(),
            },
        }
    }
}

impl Key {
    fn browser(self) -> Option<&'static str> {
        match self {
            Self::Google => Some("Google"),
            Self::Microsoft => Some("Microsoft"),
            Self::Fastmail => Some("Fastmail"),
            Self::Password | Self::AppPassword | Self::ApiToken => None,
        }
    }

    fn sign_in(self) -> SignIn {
        let oauth = |provider| SignIn::Oauth { provider };
        match self {
            Self::Password => SignIn::Password,
            Self::AppPassword => SignIn::AppPassword,
            Self::ApiToken => SignIn::ApiToken,
            Self::Google => oauth(OAuthProvider::Google),
            Self::Microsoft => oauth(OAuthProvider::Microsoft),
            Self::Fastmail => oauth(OAuthProvider::Fastmail),
        }
    }
}

#[cfg(test)]
mod tests;
