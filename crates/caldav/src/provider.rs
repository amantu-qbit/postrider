use crate::client::{Answer, Client, NAMESPACES, belongs_to, etag};
use crate::xml::{Response, Space, escape};
use async_trait::async_trait;
use pr_net::NetContext;
use pr_types::api::InviteResponse;
use pr_types::{
    CalendarChanges, CalendarProvider, CredentialSource, Error, ErrorKind, EventBody, EventChange,
    EventWritten, KnownEvents, MAX_EVENT, RemoteCalendar, RemoteEvent, Result,
};
use reqwest::{StatusCode, Url};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

/// Events in one request.
const AT_ONCE: usize = 50;
const MAX_CALENDARS: usize = 500;
/// Of one calendar.
const MAX_EVENTS: usize = 200_000;
/// Portions of one answer to `sync-collection` that are asked for in one go.
const MAX_PARTS: usize = 500;

/// States say how they were made.
const TOKEN: &str = "token:";
const LISTED: &str = "listed";
const PART: &str = "part:";

/// The calendars of one user on a CalDAV server.
pub struct CalDav {
    client: Client,
    address: Result<Url>,
    /// What is still to be fetched, by calendar.
    parts: Mutex<HashMap<String, Part>>,
}

struct Part {
    number: u64,
    left: VecDeque<String>,
    removed: Vec<String>,
    all: Option<Vec<String>>,
    state: String,
}

/// What has to be fetched, and the state after that.
struct News {
    changed: Vec<String>,
    removed: Vec<String>,
    all: Option<Vec<String>>,
    state: String,
}

impl CalDav {
    /// `url`: of the calendars, of the user or of the server, whatever is known. Without `https://` in
    /// front of it that is what is meant.
    pub fn new(
        net: NetContext,
        url: &str,
        username: String,
        credentials: Arc<dyn CredentialSource>,
    ) -> Self {
        Self {
            client: Client {
                net,
                username,
                credentials,
            },
            address: address(url),
            parts: Mutex::default(),
        }
    }

    /// Where to begin looking: the address itself, and what the server says to those who only know its
    /// name (RFC 6764, 5).
    async fn find_homes(
        &self,
        address: &Url,
    ) -> Result<(Vec<Url>, Option<Url>, Vec<RemoteCalendar>)> {
        let mut starts = vec![address.clone()];
        let is_bare = matches!(address.path(), "" | "/");
        if let Ok(known) = address.join("/.well-known/caldav") {
            // For an address with a path, the path comes first.
            starts.insert(usize::from(!is_bare), known);
        }
        let mut problem = None;
        let mut own = Vec::new();
        for start in starts {
            match self.ask_about_user(&start).await {
                Ok(found) if !found.homes.is_empty() => {
                    own.extend(found.calendar);
                    return Ok((found.homes, found.inbox, own));
                }
                Ok(found) => own.extend(found.calendar),
                // Another address would not make the password right.
                Err(e) if e.kind == ErrorKind::Auth || e.is_transient() => return Err(e),
                Err(e) if e.kind == ErrorKind::Certificate => return Err(e),
                Err(e) => problem = problem.or(Some(e)),
            }
        }
        if !own.is_empty() {
            return Ok((Vec::new(), None, own));
        }
        let nothing = || Error::unsupported("There are no calendars at this address");
        Err(problem
            .filter(|p| p.kind == ErrorKind::Permission)
            .unwrap_or_else(nothing))
    }

    async fn ask_about_user(&self, start: &Url) -> Result<Found> {
        let (mut found, base) = self.user_at(start).await?;
        if found.homes.is_empty()
            && let Some(user) = found.principal.take().filter(|p| *p != base)
        {
            let (more, _) = self.user_at(&user).await?;
            found.homes = more.homes;
            found.inbox = more.inbox;
        }
        Ok(found)
    }

    async fn user_at(&self, url: &Url) -> Result<(Found, Url)> {
        let props = format!(
            "<d:current-user-principal/><c:calendar-home-set/><c:schedule-inbox-URL/>{CALENDAR}"
        );
        let answer = self.client.propfind(url, "0", &props).await?;
        let base = answer.url.clone();
        let mut found = Found::default();
        answer.multistatus(|r| {
            let links = |space, name| -> Vec<Url> {
                r.prop(space, name)
                    .into_iter()
                    .flat_map(|p| p.hrefs().take(10))
                    .filter_map(|h| link(&base, h))
                    .collect()
            };
            found
                .homes
                .extend(links(Space::CalDav, "calendar-home-set"));
            let principal = links(Space::Dav, "current-user-principal")
                .into_iter()
                .next();
            found.principal = found.principal.take().or(principal);
            let inbox = links(Space::CalDav, "schedule-inbox-URL")
                .into_iter()
                .next();
            found.inbox = found.inbox.take().or(inbox);
            found.calendar = found.calendar.take().or_else(|| calendar(&base, &r));
        })?;
        Ok((found, base))
    }

    /// The calendar that gets invitations, if the server says so.
    async fn default_calendar(&self, inbox: &Url) -> Option<String> {
        let props = "<c:schedule-default-calendar-URL/>";
        let answer = self.client.propfind(inbox, "0", props).await.ok()?;
        let base = answer.url.clone();
        let mut out = None;
        let done = answer.multistatus(|r| {
            let url = r.prop(Space::CalDav, "schedule-default-calendar-URL");
            let url = url.and_then(|p| p.hrefs().next().map(str::to_owned));
            out = out.take().or_else(|| Some(link(&base, &url?)?.to_string()));
        });
        done.ok().and(out)
    }

    /// The address of something, if it is where the sign-in may go.
    fn at(&self, id: &str) -> Result<Url> {
        let address = self.address.as_ref().map_err(Clone::clone)?;
        let url = address
            .join(id)
            .map_err(|_| Error::invalid("This is not the address of a calendar"))?;
        if !belongs_to(address, &url) {
            return Err(Error::permission(
                "The calendar is on the server of somebody else",
            ));
        }
        Ok(url)
    }

    /// Everything new since `token`, which is empty at first.
    async fn sync(&self, url: &Url, token: &str, known: &Known<'_>) -> Result<Option<News>> {
        let mut out = News {
            changed: Vec::new(),
            removed: Vec::new(),
            all: None,
            state: String::new(),
        };
        let mut token = token.to_owned();
        let is_first = token.is_empty();
        let mut listed = Vec::new();
        for _ in 0..MAX_PARTS {
            let body = format!(
                "<d:sync-collection {NAMESPACES}><d:sync-token>{}</d:sync-token>\
                 <d:sync-level>1</d:sync-level><d:prop><d:getetag/></d:prop></d:sync-collection>",
                escape(&token)
            );
            let answer = self.client.report(url, "0", &body).await?;
            if !answer.status.is_success() {
                return refused(answer, "valid-sync-token");
            }
            let mut more = false;
            let next = answer.multistatus(|r| {
                let Some(id) = file(url, &r.href) else {
                    // The calendar itself: 507 says that there is more.
                    more |= r.status == Some(507);
                    return;
                };
                if r.status == Some(404) || r.status == Some(410) {
                    out.removed.push(known.name(&id));
                } else {
                    let version = r.text(Space::Dav, "getetag").and_then(etag);
                    let id = known.name(&id);
                    if !known.has(&id, version.as_deref()) {
                        out.changed.push(id.clone());
                    }
                    listed.push(id);
                }
            })?;
            let Some(next) = next else {
                // Without a token it would be the same again next time.
                return Ok(None);
            };
            if listed.len() + out.removed.len() > MAX_EVENTS {
                return Err(too_many());
            }
            if !more || next == token {
                out.state = format!("{TOKEN}{next}");
                out.all = is_first.then_some(listed);
                return Ok(Some(out));
            }
            token = next;
        }
        Err(too_many())
    }

    /// All there is, by version.
    async fn list(&self, url: &Url, known: &Known<'_>) -> Result<News> {
        let body = format!(
            "<c:calendar-query {NAMESPACES}><d:prop><d:getetag/></d:prop><c:filter>\
             <c:comp-filter name=\"VCALENDAR\"><c:comp-filter name=\"VEVENT\"/></c:comp-filter>\
             </c:filter></c:calendar-query>"
        );
        let mut answer = self.client.report(url, "1", &body).await?;
        if matches!(answer.status.as_u16(), 400 | 403 | 405 | 415 | 422 | 501) {
            answer = self.client.propfind(url, "1", "<d:getetag/>").await?;
        }
        let (mut changed, mut all) = (Vec::new(), Vec::new());
        answer.multistatus(|r| {
            let Some(id) = file(url, &r.href).filter(|_| r.status.is_none_or(|s| s < 400)) else {
                return;
            };
            let id = known.name(&id);
            let version = r.text(Space::Dav, "getetag").and_then(etag);
            if !known.has(&id, version.as_deref()) {
                changed.push(id.clone());
            }
            all.push(id);
        })?;
        if all.len() > MAX_EVENTS {
            return Err(too_many());
        }
        Ok(News {
            changed,
            removed: Vec::new(),
            all: Some(all),
            state: LISTED.to_owned(),
        })
    }

    async fn fetch(&self, url: &Url, ids: &[String]) -> Result<Vec<RemoteEvent>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut body = format!(
            "<c:calendar-multiget {NAMESPACES}><d:prop><d:getetag/><c:calendar-data/></d:prop>"
        );
        for id in ids {
            body.push_str(&format!("<d:href>{}</d:href>", escape(id)));
        }
        body.push_str("</c:calendar-multiget>");
        let answer = self.client.report(url, "1", &body).await?;
        let asked: HashMap<String, &String> = ids.iter().map(|id| (key(id), id)).collect();
        let mut out = Vec::with_capacity(ids.len());
        answer.multistatus(|r| {
            let id = file(url, &r.href).and_then(|id| asked.get(&key(&id)).copied());
            let text = r.text(Space::CalDav, "calendar-data");
            // One that has been deleted since is told of next time.
            if let (Some(id), Some(text)) = (id, text) {
                if text.len() > MAX_EVENT {
                    tracing::info!(bytes = text.len(), "an event is too large");
                    return;
                }
                out.push(RemoteEvent {
                    remote_id: id.clone(),
                    version: r.text(Space::Dav, "getetag").and_then(etag),
                    body: EventBody::Ics(text.to_owned()),
                });
            }
        })?;
        Ok(out)
    }

    /// The next portion.
    async fn portion(&self, calendar: &str, url: &Url, mut part: Part) -> Result<CalendarChanges> {
        let n = part.left.len().min(AT_ONCE);
        let ids: Vec<String> = part.left.drain(..n).collect();
        let mut out = CalendarChanges {
            changed: self.fetch(url, &ids).await?,
            removed: std::mem::take(&mut part.removed),
            ..CalendarChanges::default()
        };
        if part.left.is_empty() {
            out.all = part.all;
            out.state = Some(part.state);
        } else {
            part.number += 1;
            out.more = true;
            out.state = Some(format!("{PART}{}", part.number));
            let mut parts = self.parts.lock().unwrap_or_else(PoisonError::into_inner);
            parts.insert(calendar.to_owned(), part);
        }
        Ok(out)
    }
}

/// The names under which the store has events. Servers write the same address in several ways.
struct Known<'a> {
    versions: &'a KnownEvents,
    names: HashMap<String, &'a String>,
}

impl<'a> Known<'a> {
    fn new(versions: &'a KnownEvents) -> Self {
        Self {
            versions,
            names: versions.keys().map(|id| (key(id), id)).collect(),
        }
    }
    fn name(&self, id: &str) -> String {
        self.names
            .get(&key(id))
            .map_or_else(|| id.to_owned(), |id| (*id).clone())
    }
    fn has(&self, id: &str, version: Option<&str>) -> bool {
        version.is_some()
            && self
                .versions
                .get(id)
                .is_some_and(|v| v.as_deref() == version)
    }
}

#[derive(Default)]
struct Found {
    principal: Option<Url>,
    homes: Vec<Url>,
    inbox: Option<Url>,
    /// What is at the address itself, if that is a calendar.
    calendar: Option<RemoteCalendar>,
}

const CALENDAR: &str = "<d:resourcetype/><d:displayname/><a:calendar-color/>\
    <c:supported-calendar-component-set/><d:current-user-privilege-set/><s:getctag/><d:sync-token/>";

/// What a server says about a calendar. `None` if it is something else, or only for tasks.
fn calendar(base: &Url, r: &Response) -> Option<RemoteCalendar> {
    r.prop(Space::Dav, "resourcetype")?
        .child(Space::CalDav, "calendar")?;
    let url = link(base, &r.href)?;
    let kinds = r.prop(Space::CalDav, "supported-calendar-component-set");
    let mut kinds = kinds
        .map(|k| k.all(Space::CalDav, "comp"))
        .into_iter()
        .flatten()
        .peekable();
    let has_events = kinds.peek().is_none()
        || kinds.any(|k| {
            k.name_attribute
                .as_deref()
                .is_some_and(|n| n.eq_ignore_ascii_case("VEVENT"))
        });
    if !has_events {
        return None;
    }
    // Who is not told anything about it may try.
    let writable = r
        .prop(Space::Dav, "current-user-privilege-set")
        .filter(|p| !p.children.is_empty())
        .is_none_or(|p| {
            p.all(Space::Dav, "privilege").any(|p| {
                ["all", "write", "write-content", "bind"]
                    .iter()
                    .any(|name| p.child(Space::Dav, name).is_some())
            })
        });
    let name = r
        .text(Space::Dav, "displayname")
        .map(|n| n.chars().take(200).collect());
    let from_path = || {
        let last = url.path_segments()?.rfind(|s| !s.is_empty())?;
        Some(decode(last))
    };
    Some(RemoteCalendar {
        remote_id: url.to_string(),
        name: name.or_else(from_path).unwrap_or_default(),
        color: r.text(Space::Apple, "calendar-color").and_then(color),
        writable,
        version: r
            .text(Space::CalendarServer, "getctag")
            .or_else(|| r.text(Space::Dav, "sync-token"))
            .map(str::to_owned),
        is_default: false,
        schedules: false,
    })
}

/// `#rrggbb` out of what programs write, which often has opacity as well.
fn color(text: &str) -> Option<String> {
    let digits = text.strip_prefix('#')?.get(..6)?;
    digits
        .bytes()
        .all(|b| b.is_ascii_hexdigit())
        .then(|| format!("#{}", digits.to_ascii_lowercase()))
}

fn address(text: &str) -> Result<Url> {
    let text = text.trim();
    let text = match text.split_once("://") {
        Some(("caldavs", rest)) => format!("https://{rest}"),
        Some(("caldav", rest)) => format!("http://{rest}"),
        Some(_) => text.to_owned(),
        None => format!("https://{text}"),
    };
    let bad = || Error::invalid("This is not the address of a calendar server");
    let mut url = Url::parse(&text).map_err(|_| bad())?;
    if !matches!(url.scheme(), "https" | "http") || url.host_str().is_none() {
        return Err(bad());
    }
    // Both would end up in places where a secret does not belong.
    url.set_username("").map_err(|()| bad())?;
    url.set_password(None).map_err(|()| bad())?;
    url.set_fragment(None);
    Ok(url)
}

/// An address in an answer, if the sign-in may go there.
fn link(base: &Url, href: &str) -> Option<Url> {
    if href.is_empty() || href.len() > 4_000 {
        return None;
    }
    let mut url = base.join(href).ok()?;
    if url.scheme() == "http" && base.scheme() == "https" && url.host() == base.host() {
        // Servers behind another one do not know that they are reached in an encrypted way.
        url.set_port(None).ok()?;
        url.set_scheme("https").ok()?;
        url.set_port(base.port()).ok()?;
    }
    belongs_to(base, &url).then_some(url)
}

/// The path of an event in this calendar. `None` for the calendar itself, and for anything elsewhere.
fn file(calendar: &Url, href: &str) -> Option<String> {
    let url = link(calendar, href)?;
    if url.origin() != calendar.origin() || url.path().ends_with('/') {
        return None;
    }
    let (home, path) = (key(calendar.path()), key(url.path()));
    let inside = path.strip_prefix(home.trim_end_matches('/'))?;
    let name = inside.strip_prefix('/')?;
    (!name.is_empty() && !name.contains('/')).then(|| url.path().to_owned())
}

/// The same for all ways of writing a path.
fn key(path: &str) -> String {
    decode(path)
}

fn decode(text: &str) -> String {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    while let Some((first, more)) = rest.split_first() {
        let hex = |b: &u8| char::from(*b).to_digit(16);
        if let (b'%', [a, b, after @ ..]) = (first, more) {
            // `%2F` is part of a name, and not a slash.
            let code = hex(a).zip(hex(b)).map(|(a, b)| a * 16 + b);
            if let Some(code) = code
                .and_then(|c| u8::try_from(c).ok())
                .filter(|c| *c != b'/')
            {
                out.push(code);
                rest = after;
                continue;
            }
        }
        out.push(*first);
        rest = more;
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

fn too_many() -> Error {
    Error::unsupported("This calendar has more events than we can handle")
}

/// `None` if the server only does not know the question or the token, so that another one may help.
fn refused<T>(answer: Answer, problem: &str) -> Result<Option<T>> {
    let another = matches!(
        answer.status.as_u16(),
        400 | 404 | 405 | 409 | 410 | 412 | 415 | 422 | 501
    );
    // 403 says that something is wrong with the question, or that nobody may ask.
    if another || answer.has_problem(problem) || answer.has_problem("supported-report") {
        return Ok(None);
    }
    answer.check().map(|_| None)
}

/// A name for a file that no server has trouble with. The UID may contain anything.
fn file_name(uid: &str) -> String {
    let plain: String = uid
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '_'
            }
        })
        .take(150)
        .collect();
    let plain = plain.trim_matches('.');
    if plain == uid && !uid.is_empty() {
        return format!("{plain}.ics");
    }
    // Two of them must not get the same one. FNV-1a, since it has to be the same next time.
    let hash = uid.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{plain}-{hash:016x}.ics")
}

#[async_trait]
impl CalendarProvider for CalDav {
    async fn calendars(&self) -> Result<Vec<RemoteCalendar>> {
        let address = self.address.as_ref().map_err(Clone::clone)?;
        let (homes, inbox, own) = self.find_homes(address).await?;
        let mut out: Vec<RemoteCalendar> = Vec::new();
        let mut seen = HashSet::new();
        for home in homes.into_iter().take(10) {
            if !belongs_to(address, &home) {
                continue;
            }
            let answer = self.client.propfind(&home, "1", CALENDAR).await?;
            let base = answer.url.clone();
            answer.multistatus(|r| {
                let new = calendar(&base, &r).filter(|_| out.len() < MAX_CALENDARS);
                if let Some(c) = new.filter(|c| seen.insert(key(&c.remote_id))) {
                    out.push(c);
                }
            })?;
        }
        out.extend(
            own.into_iter()
                .filter(|c| !seen.contains(&key(&c.remote_id))),
        );
        if let Some(inbox) = inbox {
            // A server with a place for invitations handles them by itself.
            let default = self.default_calendar(&inbox).await.map(|d| key(&d));
            for c in &mut out {
                c.schedules = true;
                c.is_default = default.as_ref() == Some(&key(&c.remote_id));
            }
        }
        Ok(out)
    }

    async fn changes(
        &self,
        calendar: &str,
        state: Option<&str>,
        known: &KnownEvents,
    ) -> Result<CalendarChanges> {
        let url = self.at(calendar)?;
        let part = {
            let mut parts = self.parts.lock().unwrap_or_else(PoisonError::into_inner);
            parts.remove(calendar)
        };
        if let Some(number) = state.and_then(|s| s.strip_prefix(PART)) {
            return match part.filter(|p| p.number.to_string() == number) {
                Some(part) => self.portion(calendar, &url, part).await,
                None => Err(Error::new(ErrorKind::StateExpired, "The list has changed")),
            };
        }
        let known = Known::new(known);
        let news = match state.map(|s| s.strip_prefix(TOKEN)) {
            Some(Some(token)) => match self.sync(&url, token, &known).await? {
                Some(news) => news,
                None => self.list(&url, &known).await?,
            },
            // This server could not tell what is new, and it will not have learned it.
            Some(None) => self.list(&url, &known).await?,
            None => match self.sync(&url, "", &known).await? {
                Some(news) => news,
                None => self.list(&url, &known).await?,
            },
        };
        let part = Part {
            number: 0,
            left: news.changed.into(),
            removed: news.removed,
            all: news.all,
            state: news.state,
        };
        self.portion(calendar, &url, part).await
    }

    async fn event(&self, calendar: &str, remote_id: &str) -> Result<RemoteEvent> {
        let url = self.at(self
            .at(calendar)?
            .join(remote_id)
            .map_err(|_| odd())?
            .as_str())?;
        let answer = self
            .client
            // Web servers that compress an answer change its version, and refuse that one afterwards.
            .send(
                "GET",
                &url,
                &[("accept", "text/calendar"), ("accept-encoding", "identity")],
                None,
            )
            .await?
            .check()?;
        if answer.body.len() > MAX_EVENT {
            return Err(Error::unsupported("This event is too large"));
        }
        Ok(RemoteEvent {
            remote_id: remote_id.to_owned(),
            version: answer.etag(),
            body: EventBody::Ics(answer.body),
        })
    }

    async fn save(&self, calendar: &str, change: &EventChange) -> Result<EventWritten> {
        let mut folder = self.at(calendar)?;
        if !folder.path().ends_with('/') {
            folder.set_path(&format!("{}/", folder.path()));
        }
        let (url, remote_id, condition) = match &change.remote_id {
            Some(id) => {
                let version = change.version.as_deref().ok_or_else(|| {
                    Error::conflict("It is not known which version of the event was changed")
                })?;
                let url = self.at(folder.join(id).map_err(|_| odd())?.as_str())?;
                (url, id.clone(), ("if-match", version))
            }
            None => {
                let url = folder.join(&file_name(&change.uid)).map_err(|_| odd())?;
                let id = url.path().to_owned();
                (url, id, ("if-none-match", "*"))
            }
        };
        let body = Some(("text/calendar; charset=utf-8", change.ics.as_str()));
        let answer = self.client.send("PUT", &url, &[condition], body).await?;
        if answer.has_problem("no-uid-conflict") {
            return Err(Error::conflict("The event is in this account already"));
        }
        let answer = answer.check()?;
        Ok(EventWritten {
            remote_id,
            version: answer.etag(),
        })
    }

    async fn delete(&self, calendar: &str, remote_id: &str, version: Option<&str>) -> Result<()> {
        let url = self.at(self
            .at(calendar)?
            .join(remote_id)
            .map_err(|_| odd())?
            .as_str())?;
        // Whoever organizes it hears of it only from the user (RFC 6638, 8.1).
        let mut headers = vec![("schedule-reply", "F")];
        headers.extend(version.map(|v| ("if-match", v)));
        let answer = self.client.send("DELETE", &url, &headers, None).await?;
        if version.is_some() && answer.status == StatusCode::PRECONDITION_FAILED {
            // Also what servers say about an event that is not there any more.
            self.event(calendar, remote_id).await?;
        }
        answer.check().map(drop)
    }

    async fn answer(&self, _: &str, _: &str, _: InviteResponse) -> Result<()> {
        Err(Error::unsupported("Answers are part of the event here"))
    }
}

fn odd() -> Error {
    Error::invalid("This is not the address of an event")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn addresses_as_people_type_them() {
        let to = |s: &str| address(s).map(|u| u.to_string()).ok();
        assert_eq!(
            to("dav.example.org").as_deref(),
            Some("https://dav.example.org/")
        );
        assert_eq!(to("caldavs://a.org/x").as_deref(), Some("https://a.org/x"));
        assert_eq!(
            to("https://me:pw@a.org/x#y").as_deref(),
            Some("https://a.org/x")
        );
        assert_eq!(to("ftp://a.org"), None);
        assert_eq!(to(""), None);
    }

    #[test]
    fn only_what_is_in_the_calendar_is_an_event() {
        let c = url("https://a.org/cal/me%40x/work/");
        let is = |h: &str| file(&c, h);
        assert_eq!(
            is("/cal/me@x/work/1.ics").as_deref(),
            Some("/cal/me@x/work/1.ics")
        );
        assert_eq!(is("2.ics").as_deref(), Some("/cal/me%40x/work/2.ics"));
        assert_eq!(
            is("http://a.org/cal/me%40x/work/3.ics").as_deref(),
            Some("/cal/me%40x/work/3.ics")
        );
        for other in [
            "/cal/me%40x/work/",
            "/cal/me%40x/home/1.ics",
            "/cal/me%40x/work/../home/1.ics",
            "/cal/me%40x/work/a/1.ics",
            "https://b.org/cal/me%40x/work/1.ics",
            "",
        ] {
            assert_eq!(is(other), None, "{other}");
        }
    }

    #[test]
    fn names_for_files_are_harmless_and_different() {
        assert_eq!(file_name("a-1.b"), "a-1.b.ics");
        let odd = [
            file_name("../x"),
            file_name("a/x"),
            file_name("a?x"),
            file_name(""),
        ];
        for (i, a) in odd.iter().enumerate() {
            assert!(!a.contains(['/', '?']) && !a.starts_with('.'), "{a}");
            assert!(odd.iter().skip(i + 1).all(|b| a != b));
        }
    }

    #[test]
    fn colours() {
        assert_eq!(color("#FF2968FF").as_deref(), Some("#ff2968"));
        assert_eq!(color("#0e61b9").as_deref(), Some("#0e61b9"));
        assert_eq!(color("red"), None);
        assert_eq!(color("#ää34"), None);
    }
}
