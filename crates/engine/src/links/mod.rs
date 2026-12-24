//! Leaving for a web page.
//!
//! Whoever writes a message decides where its links lead, and also what they look like. Before one is opened,
//! it is compared with the text that the user has clicked, and its address is searched for tricks: a user name
//! that looks like a host, letters that look like others, the name of a bank in front of that of somebody else,
//! a number in place of a name. The user is asked then, and told where the link really leads.
//!
//! A warning that comes too often is not read. Newsletters lead through services that count their readers, and
//! firewalls for mail put themselves into every link. None of that is a reason, as long as the text does not
//! promise another address. See [`services`] for those that are known. A sender who is confirmed may even
//! promise their own address, if the header of the message names the service that the link leads to. The header is
//! theirs, while the words can be those of a stranger: a comment that a web site passes on, for example.

mod names;
mod services;
mod shown;
#[cfg(test)]
mod tests;

use crate::compute::compute;
use crate::reading::{self, Confirmed};
use crate::session::Session;
use names::{Disguise, disguise, is_numeric, same_people, site};
use pr_types::api::{OpenUrlReq, OpenUrlRes};
use pr_types::{Error, MessageId, Result};
use services::{Then, is_same_mailer, way};
use shown::{Hints, Shown, addresses, as_shown, latin, visible};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use url::{Host, Position, Url};

/// Longest address that a browser gets from us.
const MAX_ADDRESS: usize = 8 << 10;
/// Longest one that is looked at. It can become shorter when it is written properly.
const MAX_RAW: usize = 64 << 10;
/// How much of an address is shown to somebody who has to judge it.
const MAX_SHOWN: usize = 400;
/// Longest name of a site in a warning.
const MAX_NAME: usize = 100;

/// `app.open_url`
pub(crate) async fn open_url(s: &Arc<Session>, req: OpenUrlReq) -> Result<OpenUrlRes> {
    let url = address(&req.url)?;
    let mut host = url.host_str().unwrap_or_default().to_owned();
    if !req.confirmed {
        let text = req.text.unwrap_or_default();
        let own = own_addresses(s).await;
        let sender = match req.message_id {
            Some(id) => sender(s, id, &own).await,
            None => None,
        };
        let link = url.clone();
        let verdict = compute(move || judge(&link, &text, &own, sender.as_ref())).await?;
        host = verdict.host;
        let mut warning = verdict.warning;
        if warning.is_none()
            && let Some(id) = req.message_id
            && reading::could_be_altered(s, id).await
        {
            let whole = url.as_str();
            let start = &whole[..whole.len().min(MAX_SHOWN)];
            let dots = if start.len() < whole.len() { "…" } else { "" };
            warning = Some(format!(
                "This message was encrypted, but not signed, so somebody could have changed it on the way, and \
                 a link could give away a part of its text. The address is {start}{dots}"
            ));
        }
        if warning.is_some() {
            return Ok(OpenUrlRes {
                opened: false,
                warning,
                host,
            });
        }
    }
    s.host.open_url(url.as_str()).await?;
    Ok(OpenUrlRes {
        opened: true,
        warning: None,
        host,
    })
}

/// Whose name a domain is made to look like: that of a well-known company, or what its letters are taken for if
/// they are of another alphabet. `None` if it is just a name.
pub(crate) fn imitated(domain: &str) -> Option<String> {
    match disguise(domain)? {
        Disguise::Like(name) => Some(name.to_owned()),
        Disguise::Front(name) => Some(name),
        Disguise::Mixed | Disguise::Foreign => latin(&idna::domain_to_unicode(domain).0),
    }
}

/// Only what a browser is there for. What comes out is written the way browsers do it: plain ASCII, without
/// blanks or control characters.
fn address(typed: &str) -> Result<Url> {
    let invalid = || Error::invalid("This is not the address of a web page");
    let too_long = || Error::invalid("The address of this page is too long to be opened");
    if typed.len() > MAX_RAW {
        return Err(too_long());
    }
    let url = Url::parse(typed.trim()).map_err(|_| invalid())?;
    let has_host = url
        .host_str()
        .is_some_and(|host| host.contains(|c: char| c.is_ascii_alphanumeric()));
    let is_page = matches!(url.scheme(), "http" | "https") && has_host;
    if !is_page || !url.as_str().bytes().all(|b| b.is_ascii_graphic()) {
        return Err(invalid());
    }
    if url.as_str().len() > MAX_ADDRESS {
        Err(too_long())
    } else {
        Ok(url)
    }
}

/// In lower case. If they cannot be read, there is a warning too many, and the link can still be opened.
async fn own_addresses(s: &Session) -> Vec<String> {
    let accounts = s.store.accounts().await.unwrap_or_default();
    let all = accounts
        .into_iter()
        .flat_map(|a| a.identities.into_iter().map(|i| i.email).chain([a.email]));
    all.map(|a| a.to_lowercase()).collect()
}

/// Whose address the links of this message may show although they lead to a service. Not that of the organisation
/// of the user: its server confirms everybody in there, and so whoever has got hold of the mailbox of a colleague.
async fn sender(s: &Arc<Session>, message: MessageId, own: &[String]) -> Option<Confirmed> {
    let sender = reading::confirmed(s, message).await.ok()??;
    let is_ours = |address: &String| {
        let host = address.rsplit_once('@').map(|(_, host)| host);
        host.is_some_and(|host| same_people(host, &sender.domain))
    };
    (!own.iter().any(is_ours)).then_some(sender)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Verdict {
    /// Where the link leads, in ASCII.
    host: String,
    warning: Option<String>,
}

fn judge(url: &Url, text: &str, own: &[String], sender: Option<&Confirmed>) -> Verdict {
    let way = way(url);
    let host = way.to.host_str().unwrap_or_default().to_owned();
    let shown = addresses(text, Hints { target: &host, own });
    let looks = as_shown(&host);
    let other = shown.iter().find(|shown| {
        let is_true = same_people(&shown.host, &host)
            || shown.cut && host.starts_with(&shown.host)
            || looks
                .as_ref()
                .is_some_and(|looks| same_people(&shown.host, looks));
        let is_senders = || {
            sender.is_some_and(|sender| {
                same_people(&shown.host, &sender.domain)
                    && sender
                        .named
                        .iter()
                        .any(|named| is_same_mailer(named, &host))
            })
        };
        let is_service = || shows_service(shown, url, &host, text, way.guarded);
        !is_true && !is_senders() && !(way.to != *url && is_service())
    });
    // What a firewall does not say cannot be compared. It takes a look at the page itself.
    let other = other.filter(|_| way.then != Then::Checked);
    let has_user = !way.to.username().is_empty() || way.to.password().is_some();
    let disguise = disguise(&host);
    // A router or a printer says where it can be found, and there it is.
    let is_own_device = is_private(&way.to) && shown.iter().any(|shown| shown.host == host);
    let to = Destination(&way.to);

    let warning = if let Some(other) = other {
        let more = match (way.then, &disguise) {
            (Then::PassedOn, _) => {
                " It passes visitors on, and where they end up cannot be seen from here.".into()
            }
            (_, Some(Disguise::Like(name))) => format!(" That name is made to look like {name}."),
            _ if has_user => " What stands before the @ is only a user name.".into(),
            _ => String::new(),
        };
        Some(format!(
            "The link shows {}, but leads to {to}.{more}",
            short(site(&other.host))
        ))
    } else if has_user {
        Some(format!(
            "What stands before the @ in this address is only a user name. The link leads to {to}."
        ))
    } else if let Some(disguise) = disguise {
        Some(match disguise {
            Disguise::Like(name) => {
                format!(
                    "The name of this site is made to look like {name}. It is a different one: {to}."
                )
            }
            Disguise::Mixed => format!(
                "The name of this site mixes letters of different alphabets, as if it were to be mistaken for another \
                 one. The link leads to {to}."
            ),
            Disguise::Foreign => format!(
                "The name of this site looks like Latin letters, but they are from another alphabet. The link leads \
                 to {to}."
            ),
            Disguise::Front(name) => {
                format!("The address begins with {name}, but the link leads to {to}.")
            }
        })
    } else if is_numeric(&host) && !is_own_device {
        Some(format!(
            "This address is only a number, while web sites usually have a name. The link leads to {to}."
        ))
    } else {
        None
    };
    Verdict { host, warning }
}

/// Whether the text shows the service that is on the way, and does not hide it. In a message without markup,
/// a firewall changes the link and what can be read alike. For others it takes more than the name of the
/// service, which would be a promise: the text has to go on like the link does, or the name of the service
/// begins with that of the target, as in `example.com.mcas.ms`.
fn shows_service(shown: &Shown, url: &Url, target: &str, text: &str, guarded: bool) -> bool {
    let host = url.host_str().unwrap_or_default();
    if shown.host == host && host.starts_with(target) {
        return true;
    }
    let start: String = url[Position::BeforeHost..]
        .chars()
        .take(host.len() + 5)
        .collect();
    let is_shown = || {
        start.len() > host.len() + 1 && visible(text).to_lowercase().contains(&start.to_lowercase())
    };
    same_people(&shown.host, host) && (guarded || is_shown())
}

/// An address of a private network or of this computer.
fn is_private(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => is_private_v4(ip),
        Some(Host::Ipv6(ip)) => {
            ip.is_loopback() || ip.is_unique_local() || ip.is_unicast_link_local() || mapped(ip)
        }
        _ => false,
    }
}
fn is_private_v4(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_loopback() || ip.is_link_local()
}
fn mapped(ip: Ipv6Addr) -> bool {
    ip.to_ipv4_mapped().is_some_and(is_private_v4)
}

/// Where a link leads, for people: who has registered it, and the port if it is not the usual one.
struct Destination<'a>(&'a Url);

impl std::fmt::Display for Destination<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&short(site(self.0.host_str().unwrap_or_default())))?;
        match self.0.port() {
            Some(port) => write!(f, " on the unusual port {port}"),
            None => Ok(()),
        }
    }
}

/// The end of a name decides whose it is.
fn short(name: &str) -> String {
    match name.len().checked_sub(MAX_NAME) {
        None | Some(0) => name.to_owned(),
        Some(more) => format!(
            "\u{2026}{}",
            name.get(name.ceil_char_boundary(more)..)
                .unwrap_or_default()
        ),
    }
}
