//! What a source says about the mail servers of a domain, before anybody has tried them.

use crate::address::server_name;
use pr_types::TlsMode;
use url::Url;

/// More of one kind than any provider has.
const MAX_SERVERS: usize = 6;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    /// A JMAP session, or an address that leads there.
    pub jmap: Option<Url>,
    /// Exchange Web Services.
    pub ews: Option<Url>,
    /// Best first, like the others.
    pub imap: Vec<Named>,
    pub pop3: Vec<Named>,
    pub smtp: Vec<Named>,
    pub sieve: Option<Named>,
    /// Where one signs in with the browser.
    pub issuer: Option<String>,
    /// The source names that before a password, or names no password.
    pub browser: Preference,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Preference {
    #[default]
    PasswordFirst,
    BrowserFirst,
    BrowserOnly,
}

/// A server for a protocol that speaks lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Named {
    pub host: String,
    pub port: u16,
    pub tls: TlsMode,
    /// `None` for the whole address.
    pub username: Option<String>,
}

impl Named {
    /// `None` if this cannot be a server on the network: a numeric address never is one here, since
    /// no provider names its servers like that.
    pub(crate) fn new(host: &str, port: u16, tls: TlsMode) -> Option<Self> {
        let host = server_name(host)?;
        (port != 0).then_some(Self {
            host,
            port,
            tls,
            username: None,
        })
    }
}

/// Adds a server at the end of its list, unless it is there already or the list is long enough.
pub(crate) fn add(list: &mut Vec<Named>, server: Option<Named>) {
    if let Some(server) = server
        && list.len() < MAX_SERVERS
        && !list.contains(&server)
    {
        list.push(server);
    }
}

/// Servers that are encrypted from the start go first; otherwise the order stays as it is.
pub(crate) fn encrypted_first(list: &mut [Named]) {
    list.sort_by_key(|s| s.tls != TlsMode::Implicit);
}

/// An address that may be asked for settings or used as a server: encrypted, and with a name.
pub(crate) fn web_address(text: &str) -> Option<Url> {
    let url = Url::parse(text.trim()).ok()?;
    let named = url.host_str().and_then(server_name).is_some();
    (named && url.scheme() == "https" && url.as_str().len() <= 2000).then_some(url)
}

impl Plan {
    pub(crate) fn is_empty(&self) -> bool {
        self.jmap.is_none() && self.ews.is_none() && self.imap.is_empty() && self.pop3.is_empty()
    }

    /// The servers that have the mailbox. Whose they are says who the provider is, while mail may be
    /// sent through somebody else.
    pub(crate) fn mailbox_hosts(&self) -> impl Iterator<Item = String> {
        let lines = self.imap.iter().chain(&self.pop3).map(|s| s.host.clone());
        lines.chain(
            [&self.jmap, &self.ews]
                .into_iter()
                .flatten()
                .filter_map(host_of),
        )
    }

    /// The names of all servers in here.
    pub(crate) fn hosts(&self) -> impl Iterator<Item = String> {
        let lines = self
            .imap
            .iter()
            .chain(&self.pop3)
            .chain(&self.smtp)
            .chain(&self.sieve)
            .map(|s| s.host.clone());
        let web = [&self.jmap, &self.ews]
            .into_iter()
            .flatten()
            .filter_map(host_of);
        let issuer = self.issuer.as_deref().and_then(web_address);
        lines.chain(web).chain(issuer.as_ref().and_then(host_of))
    }
}

fn host_of(url: &Url) -> Option<String> {
    url.host_str().and_then(server_name)
}
