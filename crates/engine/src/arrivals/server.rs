//! Finding out whose lines about senders count (see "Who wrote it" in the architecture document).
//!
//! The large providers are known. For everybody else the mail that has come tells: the server that puts
//! its line on top of nearly every message is the account's own. What was found is remembered as a
//! note, and nobody asks again until new mail stops carrying that line, because the account has moved
//! or its server was set up anew.

use super::Desk;
use crate::account::Account;
use crate::compute::compute;
use crate::session::Session;
use pr_discover::Authserv;
use pr_mime::{AuthServer, auth_server_id, learn_auth_server};
use pr_types::{AccountId, MessageHeaders, Result};
use std::sync::Arc;

const NOTE: &str = "auth_server";
/// Newest messages from others that are asked. An id has to be on nine of ten, so a stranger cannot
/// introduce one with a handful of messages where the account's server does not write such lines.
const SAMPLE: u32 = 200;
/// Messages that have to arrive before it is worth looking again.
const ENOUGH: u32 = 10;

/// What new mail says about the server.
#[derive(Debug, Default)]
pub(super) struct Lookout {
    /// Whether older mail was looked at since the program began.
    pub looked: bool,
    /// New messages in a row that did not have a line of the server, or since the last look if none is
    /// known.
    without: u32,
}

impl Lookout {
    /// A new message in the inbox. `carries`: it has a line of the account's server on top.
    pub fn saw(&mut self, carries: bool) {
        self.without = if carries {
            0
        } else {
            self.without.saturating_add(1)
        };
    }

    pub fn is_due(&self, is_known: bool) -> bool {
        self.without >= ENOUGH || !is_known && !self.looked
    }
}

/// Whose lines count for an account at this server, if one of the providers runs it.
pub(super) fn known(host: &str) -> Option<AuthServer> {
    match pr_discover::known_host(host)?.authserv() {
        Authserv::Id(id) => Some(AuthServer::Id(id.into())),
        Authserv::Domain(domain) => Some(AuthServer::Domain(domain.into())),
        Authserv::Several(ids) => {
            let ids = ids.iter().map(|id| (*id).to_owned());
            Some(AuthServer::Several(ids.collect()))
        }
        Authserv::WithoutId => Some(AuthServer::WithoutId),
        Authserv::Unknown => None,
    }
}

/// Whether the topmost line is from this server.
pub(super) fn carries(h: &MessageHeaders, server: Option<&AuthServer>) -> bool {
    let id = h
        .authentication_results
        .first()
        .and_then(|line| auth_server_id(line))
        .unwrap_or_default();
    match server {
        Some(AuthServer::Id(own)) => own.eq_ignore_ascii_case(&id),
        Some(AuthServer::Domain(own)) => {
            let (id, own) = (id.to_ascii_lowercase(), own.to_ascii_lowercase());
            id.strip_suffix(&own)
                .is_some_and(|host| host.is_empty() || host.ends_with('.'))
        }
        // These are never learned, so nobody has to notice that they are gone.
        Some(AuthServer::Several(_) | AuthServer::WithoutId) => true,
        None => false,
    }
}

pub(super) async fn recall(session: &Session, account: AccountId) -> Result<Option<AuthServer>> {
    let note = session.store.note(Some(account), NOTE).await?;
    Ok(note.and_then(|n| n.parse().ok()))
}

pub(super) async fn forget(session: &Session, account: AccountId) -> Result<()> {
    session.store.set_note(Some(account), NOTE, None).await
}

pub(super) async fn learn(
    session: &Arc<Session>,
    account: &Arc<Account>,
    desk: &Desk,
) -> Result<()> {
    let current = account.auth_server();
    {
        let mut state = desk.lock();
        if !state.lookout.is_due(current.is_some()) {
            return Ok(());
        }
        (state.lookout.looked, state.lookout.without) = (true, 0);
    }
    if current.is_some() && recall(session, account.id).await? != current {
        // One of the large providers. Mail without its line says nothing against that.
        return Ok(());
    }
    let headers = session.store.recent_headers(account.id, SAMPLE).await?;
    let found = compute(move || find(&headers)).await?;
    if found == current {
        return Ok(());
    }
    // If there is no such server any more, its name is worth nothing: anybody could use it now.
    let name = found.as_ref().map(ToString::to_string);
    session
        .store
        .set_note(Some(account.id), NOTE, name.as_deref())
        .await?;
    account.set_auth_server(found);
    Ok(())
}

fn find(headers: &[MessageHeaders]) -> Option<AuthServer> {
    let one = |h: &MessageHeaders| {
        let id = h
            .authentication_results
            .first()
            .and_then(|line| auth_server_id(line));
        let domain = h
            .from
            .first()
            .and_then(|a| a.email.rsplit_once('@'))
            .map_or("", |(_, domain)| domain);
        (id, domain.to_owned())
    };
    let all: Vec<(Option<String>, String)> = headers.iter().map(one).collect();
    learn_auth_server(
        all.iter()
            .map(|(id, domain)| (id.as_deref(), domain.as_str())),
        pr_discover::is_authserv,
    )
}
