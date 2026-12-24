//! Where the calendars of a mail account are, and how to sign in there.

use super::Found;
use crate::account::{CALENDAR_GRANT, Keys, for_calendars};
use crate::session::Session;
use crate::setup::servers::Endpoint;
use async_trait::async_trait;
use pr_caldav::CalDav;
use pr_discover::{Calendars, SystemDns};
use pr_store::StoredSource;
use pr_types::api::{Account, CalendarAccess};
use pr_types::{
    AccountConfig, CalendarProvider, CalendarServer, CalendarSourceId, Credential,
    CredentialSource, Error, Incoming, OAuthProvider, Result,
};
use secrecy::SecretString;
use std::sync::{Arc, Weak};

/// What can be said about an account without asking anybody. `None`: somebody has to look.
pub(super) fn known(s: &Session, account: &Account) -> Option<Found> {
    if let Some(found) = remembered(s, account) {
        return Some(found);
    }
    match pr_discover::known_calendars(&account.email, &account.config) {
        Calendars::At(server) => Some(at(&account.config, server)),
        Calendars::SignIn(provider, server) => Some(by_browser(s, provider, server)),
        Calendars::None(reason) => Some(nothing(reason)),
        Calendars::AtMailServer(_) | Calendars::Unknown => None,
    }
}

fn remembered(s: &Session, account: &Account) -> Option<Found> {
    let all = s.calendar.found.lock();
    let all = all.unwrap_or_else(std::sync::PoisonError::into_inner);
    let (config, found) = all.get(&account.id)?;
    (*config == account.config).then(|| found.clone())
}

/// The same with a look at the servers. Nobody but the server of the mail gets to see the sign-in.
pub(super) async fn look(s: &Arc<Session>, account: &Account) -> Result<Found> {
    if let Some(found) = known(s, account) {
        return Ok(found);
    }
    let server = match pr_discover::known_calendars(&account.email, &account.config) {
        Calendars::AtMailServer(server) if has_calendars(s, account, &server).await? => {
            Some(server)
        }
        _ => {
            let dns: Box<dyn pr_discover::Dns> = match SystemDns::new() {
                Ok(dns) => Box::new(dns),
                Err(_) => Box::new(Nobody),
            };
            pr_discover::find_calendars(&s.net(), &*dns, &account.email, &account.config).await?
        }
    };
    let found = match server {
        Some(server) => at(&account.config, server),
        None => nothing(
            "No calendars were found for this account. If you know the address of its calendar server, add it by hand",
        ),
    };
    let mut all = s
        .calendar
        .found
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    all.insert(account.id, (account.config.clone(), found.clone()));
    Ok(found)
}

/// If the name servers cannot be asked, there are still the usual places.
struct Nobody;

#[async_trait]
impl pr_discover::Dns for Nobody {
    async fn mx(&self, _: &str) -> Result<Vec<pr_discover::Mx>> {
        Ok(Vec::new())
    }
    async fn srv(&self, _: &str) -> Result<Vec<pr_discover::Srv>> {
        Ok(Vec::new())
    }
    async fn txt(&self, _: &str) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    async fn cname(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
}

async fn has_calendars(
    s: &Arc<Session>,
    account: &Account,
    server: &CalendarServer,
) -> Result<bool> {
    let keys = Keys::stored(s, account).incoming();
    match provider(s, server, keys)?.calendars().await {
        Ok(all) => Ok(!all.is_empty()),
        Err(e) if e.kind == pr_types::ErrorKind::Unsupported => Ok(false),
        Err(e) => Err(e),
    }
}

fn nothing(reason: &str) -> Found {
    Found {
        access: CalendarAccess::None {
            reason: reason.to_owned(),
        },
        server: None,
    }
}

/// The password was entered for the server of the mail. Anywhere else the user has to agree.
fn at(config: &AccountConfig, server: CalendarServer) -> Found {
    let access = match crate::setup::servers::of_calendars(&server) {
        Some(e) if mail_host(config).as_ref() != Some(&e.host) => {
            CalendarAccess::Elsewhere { host: e.host }
        }
        _ => CalendarAccess::Ready,
    };
    Found {
        access,
        server: Some(server),
    }
}

fn by_browser(s: &Session, provider: OAuthProvider, server: CalendarServer) -> Found {
    let available = pr_discover::oauth_providers(&crate::setup::clients(s))
        .iter()
        .any(|p| p.provider == provider && p.available);
    Found {
        access: CalendarAccess::Browser {
            provider,
            available,
        },
        server: Some(server),
    }
}

/// The server that the password of an account was entered for.
pub(super) fn mail_host(config: &AccountConfig) -> Option<String> {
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
    .map(|e| e.host)
}

/// The settings for a sign-in in the browser. `None` where an account needs none.
pub(super) fn browser_config(found: &Found) -> Option<AccountConfig> {
    match (&found.access, &found.server) {
        (CalendarAccess::Browser { provider, .. }, Some(server)) => {
            Some(pr_discover::calendar_config(provider.clone(), server))
        }
        _ => None,
    }
}

/// Somebody to talk to the server with.
pub(super) fn provider(
    s: &Session,
    server: &CalendarServer,
    credentials: Arc<dyn CredentialSource>,
) -> Result<Arc<dyn CalendarProvider>> {
    Ok(match server {
        CalendarServer::CalDav { url, username } => {
            Arc::new(CalDav::new(s.net(), url, username.clone(), credentials))
        }
        CalendarServer::Jmap {
            session_url,
            username,
        } => Arc::new(pr_jmap::JmapCalendars::new(
            s.net(),
            session_url.clone(),
            username.clone(),
            credentials,
        )),
        CalendarServer::Graph => Arc::new(pr_graph::GraphCalendars::new(s.net(), credentials)),
    })
}

/// The same for a source that is in the store.
pub(super) async fn provider_of(
    s: &Arc<Session>,
    source: &StoredSource,
) -> Result<Arc<dyn CalendarProvider>> {
    let credentials: Arc<dyn CredentialSource> = match source.account_id {
        None => Arc::new(Own {
            session: Arc::downgrade(s),
            name: secret_name(source.id),
        }),
        Some(id) => {
            let account = s.store.account(id).await?;
            if source.own_sign_in {
                let sign_in = s.store.secret(Some(id), CALENDAR_GRANT).await?;
                let grant = sign_in.ok_or_else(signed_out)?;
                let provider = pr_discover::Grant::from_secret(&grant)?.provider().clone();
                let config = pr_discover::calendar_config(provider, &source.server);
                for_calendars(s, id, &config)
            } else if source.entered_for != mail_host(&account.config).unwrap_or_default() {
                // The account has moved, and its password with it. Nobody has said that it may go here.
                return Err(Error::auth(
                    "The server of this account has changed. Remove its calendars and add them again",
                ));
            } else {
                Keys::stored(s, &account).incoming()
            }
        }
    };
    provider(s, &source.server, credentials)
}

fn signed_out() -> Error {
    Error::auth("The calendars of this account are not signed in on this device. Sign in again")
}

/// Where the password of a server is that was added for its calendars alone.
pub(super) fn secret_name(id: CalendarSourceId) -> String {
    format!("calendar:{id}")
}

struct Own {
    session: Weak<Session>,
    name: String,
}

#[async_trait]
impl CredentialSource for Own {
    async fn credential(&self) -> Result<Credential> {
        let locked = || Error::locked("Postrider is locked");
        let session = self.session.upgrade().ok_or_else(locked)?;
        let secret: Option<SecretString> = session.store.secret(None, &self.name).await?;
        let missing = || {
            Error::auth(
                "The password of this calendar server is not on this device. Enter it again",
            )
        };
        secret.map(Credential::Password).ok_or_else(missing)
    }
    async fn invalidate(&self) {}
}
