//! Showing the calendars of an account, adding a server, and giving them up.

use super::Found;
use super::find::{self, browser_config, look as look_for, secret_name};
use crate::session::Session;
use crate::setup::{certificates, oauth, servers};
use pr_types::api::{
    Account, AccountRef, AddCalendarServerReq, AppEvent, Calendar, CalendarAccess, CalendarOffer,
    CalendarSource, CalendarSourceRef, Calendars, ConnectCalendarsReq, OAuthStartRes,
    UpdateCalendarReq, UpdateCalendarSourceReq,
};
use pr_types::{
    CalendarId, CalendarServer, CalendarSourceId, Credential, CredentialSource, Error,
    RemoteCalendar, Result, StaticCredential,
};
use secrecy::SecretString;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;
use url::Url;

/// For signing in and listing calendars.
const TRYING: Duration = Duration::from_secs(40);

/// For calendars without a colour of their own: apart from each other, and readable with white on them.
const COLORS: [&str; 10] = [
    "#3a6fb0", "#2f7d5b", "#b8443c", "#6a5acd", "#a8621b", "#1f8a8a", "#b4507a", "#5d7d2a",
    "#8e4fb0", "#5a6b7a",
];

/// `calendars.list`
pub(crate) async fn list(s: &Arc<Session>) -> Result<Calendars> {
    let accounts = s.store.accounts().await?;
    let sources = s.store.calendar_sources().await?;
    let calendars = s.store.calendars().await?;
    let offers = accounts
        .iter()
        .filter(|a| !sources.iter().any(|c| c.account_id == Some(a.id)))
        .map(|a| offer(a, find::known(s, a)));
    let mut out = Calendars {
        offers: offers.collect(),
        sources: Vec::new(),
        calendars: calendars.into_iter().map(shown).collect(),
    };
    for source in sources {
        let account = accounts.iter().find(|a| Some(a.id) == source.account_id);
        out.sources.push(described(s, source, account));
    }
    Ok(out)
}

fn described(
    s: &Session,
    source: pr_store::StoredSource,
    account: Option<&Account>,
) -> CalendarSource {
    let host = match &source.server {
        CalendarServer::Graph => "graph.microsoft.com".to_owned(),
        server => servers::of_calendars(server).map_or_else(String::new, |e| e.host),
    };
    let states = s.calendar.states();
    let state = states.get(&source.id);
    CalendarSource {
        id: source.id,
        account_id: source.account_id,
        name: match account {
            Some(a) => a.email.clone(),
            None if source.name.is_empty() => host.clone(),
            None => source.name,
        },
        host,
        syncing: state.is_some_and(|s| s.running),
        error: state.and_then(|s| s.error.clone()),
        last_sync: source.last_sync,
    }
}

fn shown(c: pr_store::StoredCalendar) -> Calendar {
    let own = usize::try_from(c.id.0).unwrap_or(0) % COLORS.len();
    Calendar {
        id: c.id,
        source_id: c.source_id,
        name: c.name,
        color: c
            .color
            .unwrap_or_else(|| COLORS.get(own).copied().unwrap_or("#3a6fb0").to_owned()),
        visible: c.visible,
        writable: c.writable,
        is_default: c.is_default,
        schedules: c.schedules,
    }
}

fn offer(account: &Account, found: Option<Found>) -> CalendarOffer {
    CalendarOffer {
        account_id: account.id,
        name: account.email.clone(),
        access: found.map_or(CalendarAccess::Unknown, |f| f.access),
    }
}

/// `calendars.look`
pub(crate) async fn look(s: &Arc<Session>, req: AccountRef) -> Result<CalendarOffer> {
    let account = s.store.account(req.account_id).await?;
    let found = look_for(s, &account).await?;
    s.send(AppEvent::CalendarsChanged);
    Ok(offer(&account, Some(found)))
}

/// `calendars.oauth_start`
pub(crate) async fn oauth_start(s: &Arc<Session>, req: AccountRef) -> Result<OAuthStartRes> {
    let account = s.store.account(req.account_id).await?;
    let found = look_for(s, &account).await?;
    let config = browser_config(&found).ok_or_else(|| {
        Error::invalid("The calendars of this account need no sign-in in the browser")
    })?;
    oauth::start_for_calendars(s, &account, config).await
}

/// `calendars.connect`
pub(crate) async fn connect(s: &Arc<Session>, req: ConnectCalendarsReq) -> Result<CalendarSource> {
    let account = s.store.account(req.account_id).await?;
    let found = look_for(s, &account).await?;
    let nothing = || match &found.access {
        CalendarAccess::None { reason } => Error::unsupported(reason.clone()),
        _ => Error::unsupported("This account has no calendars"),
    };
    let server = found.server.clone().ok_or_else(nothing)?;
    let mut taken = None;
    let credentials: Arc<dyn CredentialSource> = match &found.access {
        CalendarAccess::Ready => crate::account::Keys::stored(s, &account).incoming(),
        CalendarAccess::Elsewhere { host } => {
            if req.confirmed_host.as_deref() != Some(host) {
                return Err(Error::permission(format!(
                    "The calendars are at {host}. Your password goes there only if you agree"
                )));
            }
            crate::account::Keys::stored(s, &account).incoming()
        }
        CalendarAccess::Browser { .. } => {
            let config = browser_config(&found).ok_or_else(nothing)?;
            let flow = req
                .oauth_flow
                .ok_or_else(|| Error::auth("Sign in in the browser first"))?;
            let flow = oauth::take(s, &flow, &account.email, &config).await?;
            let credentials = flow.tokens.clone().for_servers(&config);
            taken = Some(flow);
            credentials
        }
        CalendarAccess::Unknown | CalendarAccess::None { .. } => return Err(nothing()),
    };
    let calendars = try_server(s, &server, credentials).await?;
    let me = s.clone();
    s.finish(async move {
        let s = &me;
        if let Some(taken) = taken {
            // A sign-in from before may still be in use by somebody who is about to end.
            s.setup.calendar_tokens.retire(account.id).await;
            taken.tokens.adopt(s, account.id).await?;
            let id = store(s, Some(&account), &server, "", true, calendars).await?;
            taken.used();
            return begin(s, id).await;
        }
        let id = store(s, Some(&account), &server, "", false, calendars).await?;
        begin(s, id).await
    })
    .await
}

async fn store(
    s: &Session,
    account: Option<&Account>,
    server: &CalendarServer,
    name: &str,
    own_sign_in: bool,
    calendars: Vec<RemoteCalendar>,
) -> Result<CalendarSourceId> {
    let entered_for = account.and_then(|a| find::mail_host(&a.config));
    let new = pr_store::NewSource {
        account_id: account.map(|a| a.id),
        server: server.clone(),
        name: name.to_owned(),
        own_sign_in,
        entered_for: entered_for.unwrap_or_default(),
    };
    s.store.add_calendar_source(new, calendars).await
}

/// Reads the events of a source that was just stored.
async fn begin(s: &Arc<Session>, id: CalendarSourceId) -> Result<CalendarSource> {
    s.calendar.wake(id);
    s.send(AppEvent::CalendarsChanged);
    one(s, id).await
}

async fn one(s: &Arc<Session>, id: CalendarSourceId) -> Result<CalendarSource> {
    let source = s.store.calendar_source(id).await?;
    let account = match source.account_id {
        Some(id) => Some(s.store.account(id).await?),
        None => None,
    };
    Ok(described(s, source, account.as_ref()))
}

/// Signs in and lists the calendars. Nothing is stored.
async fn try_server(
    s: &Arc<Session>,
    server: &CalendarServer,
    credentials: Arc<dyn CredentialSource>,
) -> Result<Vec<RemoteCalendar>> {
    let provider = find::provider(s, server, credentials)?;
    let late = || Error::timeout("The calendar server did not answer in time");
    let result = timeout(
        s.pace(TRYING).max(Duration::from_secs(5)),
        provider.calendars(),
    )
    .await;
    match result.unwrap_or_else(|_| Err(late())) {
        Ok(all) if all.is_empty() => Err(Error::unsupported(
            "The sign-in worked, but there are no calendars there",
        )),
        Ok(all) => Ok(all),
        Err(e) => {
            let endpoint = servers::of_calendars(server);
            Err(certificates::judge(s, &s.net(), endpoint.as_ref(), e).await)
        }
    }
}

/// `calendars.add_server`
pub(crate) async fn add_server(
    s: &Arc<Session>,
    req: AddCalendarServerReq,
) -> Result<CalendarSource> {
    let url = address(&req.url)?;
    let username = req.username.trim().to_owned();
    if username.is_empty() {
        return Err(Error::invalid("Enter the user name for this server"));
    }
    let server = CalendarServer::CalDav {
        url: url.into(),
        username,
    };
    let sources = s.store.calendar_sources().await?;
    if sources.iter().any(|c| c.server == server) {
        return Err(Error::invalid("This server has been added already"));
    }
    let password = req.password.into_inner();
    let calendars = try_server(s, &server, fixed(&password)).await?;
    let me = s.clone();
    s.finish(async move {
        let id = store(&me, None, &server, &req.name, true, calendars).await?;
        let name = secret_name(id);
        if let Err(e) = me.store.set_secret(None, &name, &password).await {
            me.store.remove_calendar_source(id).await?;
            return Err(e);
        }
        begin(&me, id).await
    })
    .await
}

fn fixed(password: &SecretString) -> Arc<dyn CredentialSource> {
    Arc::new(StaticCredential(Credential::Password(password.clone())))
}

/// What people type or copy, as an address.
fn address(typed: &str) -> Result<Url> {
    let bad = || Error::invalid("This is not the address of a calendar server");
    let typed = typed.trim();
    if typed.is_empty() || typed.len() > 2_000 {
        return Err(bad());
    }
    let whole = match typed.split_once("://") {
        Some(("caldavs", rest)) => format!("https://{rest}"),
        Some(("caldav", rest)) => format!("http://{rest}"),
        Some(_) => typed.to_owned(),
        None => format!("https://{typed}"),
    };
    let mut url = Url::parse(&whole).map_err(|_| bad())?;
    if !matches!(url.scheme(), "https" | "http") || !url.has_host() {
        return Err(bad());
    }
    let is_here = servers::Endpoint::of_url(url.as_str()).is_some_and(|e| e.is_here());
    if url.scheme() == "http" && !is_here {
        return Err(Error::tls_required(
            "The address begins with http://, so your password would not be encrypted. Use https://",
        ));
    }
    url.set_username("").map_err(|()| bad())?;
    url.set_password(None).map_err(|()| bad())?;
    url.set_fragment(None);
    Ok(url)
}

/// `calendars.update_source`
pub(crate) async fn update_source(
    s: &Arc<Session>,
    req: UpdateCalendarSourceReq,
) -> Result<CalendarSource> {
    let source = s.store.calendar_source(req.source_id).await?;
    if source.account_id.is_some() {
        return Err(Error::invalid(
            "These calendars belong to a mail account. Change its settings instead",
        ));
    }
    if let Some(typed) = req.password {
        let password = typed.into_inner();
        try_server(s, &source.server, fixed(&password)).await?;
        let name = secret_name(source.id);
        s.store.set_secret(None, &name, &password).await?;
        s.calendar.wake(source.id);
    }
    if let Some(name) = req.name {
        s.store.rename_calendar_source(source.id, &name).await?;
    }
    s.send(AppEvent::CalendarsChanged);
    one(s, source.id).await
}

/// `calendars.disconnect`
///
/// Nothing is deleted on the server. A sign-in in the browser is forgotten and not given back: with some
/// providers that would end the one for mail as well.
pub(crate) async fn disconnect(s: &Arc<Session>, req: CalendarSourceRef) -> Result<()> {
    let me = s.clone();
    s.finish(async move {
        let s = &me;
        let source = s.store.calendar_source(req.source_id).await?;
        s.store.remove_calendar_source(source.id).await?;
        s.calendar.states().remove(&source.id);
        match source.account_id {
            None => s.store.delete_secret(None, &secret_name(source.id)).await?,
            Some(id) if source.own_sign_in => {
                s.setup.calendar_tokens.retire(id).await;
                let name = crate::account::CALENDAR_GRANT;
                s.store.delete_secret(Some(id), name).await?;
            }
            Some(_) => {}
        }
        s.calendar.events_changed.notify_one();
        s.send(AppEvent::CalendarsChanged);
        s.send(AppEvent::EventsChanged);
        Ok(())
    })
    .await
}

/// `calendars.update`
pub(crate) async fn update(s: &Arc<Session>, req: UpdateCalendarReq) -> Result<Calendar> {
    let color = req.color.map(|c| color(&c)).transpose()?;
    let id = req.calendar_id;
    let is_default = req.is_default == Some(true);
    if is_default && !find_calendar(s, id).await?.writable {
        return Err(Error::permission("This calendar can only be read"));
    }
    s.store
        .update_calendar(id, req.name, color, req.visible, is_default)
        .await?;
    s.send(AppEvent::CalendarsChanged);
    s.send(AppEvent::EventsChanged);
    s.calendar.events_changed.notify_one();
    let calendar = find_calendar(s, id).await?;
    if req.visible == Some(true) {
        // Those that nobody sees are not read.
        s.calendar.wake(calendar.source_id);
    }
    Ok(shown(calendar))
}

pub(super) async fn find_calendar(s: &Session, id: CalendarId) -> Result<pr_store::StoredCalendar> {
    let all = s.store.calendars().await?;
    let gone = || Error::not_found("This calendar no longer exists");
    all.into_iter().find(|c| c.id == id).ok_or_else(gone)
}

fn color(text: &str) -> Result<String> {
    let digits = text.strip_prefix('#').filter(|d| d.len() == 6);
    match digits {
        Some(d) if d.bytes().all(|b| b.is_ascii_hexdigit()) => Ok(text.to_ascii_lowercase()),
        _ => Err(Error::invalid("This is not a colour")),
    }
}

/// `calendars.sync_now`
pub(crate) async fn sync_now(s: &Arc<Session>) -> Result<()> {
    s.store.hurry_events().await?;
    for source in s.store.calendar_sources().await? {
        s.calendar.wake(source.id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::ErrorKind;

    #[test]
    fn addresses_of_servers() {
        let to = |t: &str| address(t).map(String::from).map_err(|e| e.kind);
        assert_eq!(to(" dav.example.org ").unwrap(), "https://dav.example.org/");
        assert_eq!(to("https://a:b@x.org/dav#1").unwrap(), "https://x.org/dav");
        assert_eq!(
            to("http://localhost:8080/").unwrap(),
            "http://localhost:8080/"
        );
        assert_eq!(to("http://x.org/").unwrap_err(), ErrorKind::TlsRequired);
        for bad in ["", "ftp://x.org", "file:///etc", "https://"] {
            assert_eq!(to(bad).unwrap_err(), ErrorKind::Invalid, "{bad}");
        }
    }

    #[test]
    fn colours_are_what_the_interface_writes() {
        assert_eq!(color("#AABBCC").unwrap(), "#aabbcc");
        for bad in ["", "red", "#abc", "#12345g", "#aabbcc;x"] {
            assert!(color(bad).is_err(), "{bad}");
        }
    }
}
