//! Calendars in Microsoft 365 and on Outlook.com.
//!
//! `api-reference/v1.0/resources/event.md`. What is different from calendars elsewhere:
//!
//! * **Whole calendars have no feed of changes**: that of `calendarView` covers a span of time that has to be
//!   chosen in advance. So the versions of all events are listed each time, a thousand in a request, and
//!   those that have changed are read.
//! * **A series and what is different in it are separate events.** Single ones of a series are changed and
//!   removed one by one, after the series itself.
//! * **The service gives events names of its own.** Ours goes along as the id of the transaction, so that an
//!   event is not made twice when an answer gets lost.
//! * **There is one reminder**, and one rule per series.

use crate::api::{Base, Body, Call, Client, Failure, Lane, Path, quote};
use async_trait::async_trait;
use jiff::civil::{Date, DateTime, Weekday};
use jiff::tz::TimeZone;
use pr_net::NetContext;
use pr_types::api::InviteResponse;
use pr_types::{
    Address, CalendarChanges, CalendarProvider, CredentialSource, Error, ErrorKind, EventBody,
    EventChange, EventData, EventStatus, EventWritten, KnownEvents, RemoteCalendar, RemoteEvent,
    Result, Wall,
};
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use windows_timezones::WindowsTimezone;

const LIMIT: usize = 32 << 20;
/// Events to read before the store gets to see them.
const PORTION: usize = 40;
/// Pages of one list. More than that is a server that does not come to an end.
const MAX_PAGES: usize = 200;
const PREFER: &str = "outlook.timezone=\"UTC\", outlook.body-content-type=\"text\"";
const FIELDS: &str = "id,changeKey,iCalUId,type,subject,body,location,start,end,isAllDay,isCancelled,isOrganizer,\
    originalStartTimeZone,originalStart,recurrence,showAs,sensitivity,isReminderOn,reminderMinutesBeforeStart,\
    organizer,attendees,responseStatus,cancelledOccurrences";
/// Written on every event that is made here, to find it again (`concepts/extensibility-overview.md`).
const OUR_NAME: &str = "String {5f9a5c2e-6a0e-4d2b-9f0e-6c0b2f7f3a11} Name PostriderUid";

/// The calendars of an account.
pub struct GraphCalendars {
    api: Client,
}

impl GraphCalendars {
    /// For the account that the tokens of `credentials` belong to. They need the permission
    /// `Calendars.ReadWrite`. Does not connect yet.
    pub fn new(net: NetContext, credentials: Arc<dyn CredentialSource>) -> Self {
        Self {
            api: Client::new(net, credentials, Base::microsoft()),
        }
    }

    /// Talks to another server on this computer instead, for tests.
    pub fn with_base(self, url: &str) -> Result<Self> {
        Ok(Self {
            api: self.api.with_base(Base::local(url)?),
        })
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: Path) -> Result<T> {
        let call = Call::get(path, Lane::Background).prefer(PREFER);
        self.api.json(&call, LIMIT).await.map_err(Failure::error)
    }

    async fn list<T: serde::de::DeserializeOwned>(&self, first: Path) -> Result<Vec<T>> {
        let (mut path, mut all) = (first, Vec::new());
        for _ in 0..MAX_PAGES {
            let page: Page<T> = self.get(path).await?;
            all.extend(page.value);
            let Some(next) = page.next else {
                return Ok(all);
            };
            path = Path::link(&self.api.base.own(&next)?);
        }
        Err(Error::protocol("The calendar does not come to an end"))
    }

    async fn write(
        &self,
        method: Method,
        path: Path,
        body: Option<Value>,
        version: Option<&str>,
    ) -> Result<Option<Event>> {
        let mut call = Call::new(method.clone(), path, Lane::Interactive).prefer(PREFER);
        if let Some(body) = &body {
            call.body = Body::json(body)?;
        }
        call.if_match = version.map(|v| format!("W/\"{v}\""));
        // Whatever it sets, it sets again.
        call.repeatable = method != Method::POST;
        let reply = self.api.call(&call).await.map_err(Failure::error)?;
        let bytes = reply.bytes(LIMIT).await?;
        Ok(serde_json::from_slice(&bytes).ok())
    }

    async fn read(&self, id: &str) -> Result<Event> {
        let path = Path::new("/me/events").id(id).query("$select", FIELDS);
        let path = path.query("$expand", "exceptionOccurrences");
        self.get(path).await
    }

    /// The version has to be the one that was changed. The service checks that as well, if it keeps its word.
    async fn check(&self, id: &str, version: Option<&str>) -> Result<()> {
        let path = Path::new("/me/events")
            .id(id)
            .query("$select", "id,changeKey");
        let now: Named = self.get(path).await?;
        match version {
            Some(v) if now.version.as_deref() != Some(v) => Err(Error::new(
                ErrorKind::Conflict,
                "The event has been changed elsewhere",
            )),
            _ => Ok(()),
        }
    }

    async fn create(&self, calendar: &str, change: &EventChange) -> Result<EventWritten> {
        let mut body = differences(None, &change.data)?;
        body.insert("transactionId".into(), json!(change.uid));
        body.insert(
            "singleValueExtendedProperties".into(),
            json!([{ "id": OUR_NAME, "value": change.uid }]),
        );
        let path = Path::new("/me/calendars").id(calendar).then("/events");
        let id = match self
            .write(Method::POST, path, Some(body.into()), None)
            .await
        {
            Ok(made) => {
                made.ok_or_else(|| {
                    Error::protocol("Microsoft does not say what became of the event")
                })?
                .id
            }
            // Perhaps an attempt before this one has got through.
            Err(e) if e.kind == ErrorKind::Conflict => {
                self.made_before(calendar, &change.uid).await?.ok_or(e)?
            }
            Err(e) => return Err(e),
        };
        self.singles(&id, None, &change.data).await?;
        Ok(EventWritten {
            remote_id: id,
            version: None,
        })
    }

    async fn made_before(&self, calendar: &str, uid: &str) -> Result<Option<String>> {
        let filter = format!(
            "singleValueExtendedProperties/Any(ep: ep/id eq {} and ep/value eq {})",
            quote(OUR_NAME),
            quote(uid)
        );
        let path = Path::new("/me/calendars").id(calendar).then("/events");
        let found: Vec<Named> = self
            .list(
                path.query("$filter", &filter)
                    .query("$select", "id,changeKey"),
            )
            .await?;
        Ok(found.into_iter().next().map(|e| e.id))
    }

    /// What is different in a series. `before`: what the service has already.
    async fn singles(&self, id: &str, before: Option<&EventData>, data: &EventData) -> Result<()> {
        let old = |at: &Wall| {
            before
                .and_then(|b| b.overrides.iter().find(|(w, _)| w == at))
                .map(|(_, d)| d)
        };
        let gone = data
            .except
            .iter()
            .filter(|at| before.is_none_or(|b| !b.except.contains(at)));
        let other = data.overrides.iter().filter(|(at, d)| old(at) != Some(d));
        let all: Vec<_> = gone
            .map(|at| (at, None))
            .chain(other.map(|(at, d)| (at, Some(d))))
            .collect();
        for (at, one) in all {
            let Some(instance) = self.instance(id, at).await? else {
                continue;
            };
            let path = Path::new("/me/events").id(&instance);
            match one {
                None => self.write(Method::DELETE, path, None, None).await?,
                Some(d) => {
                    // An event of a series has what the series has, unless something is said.
                    let model = old(at).cloned().unwrap_or_else(|| EventData {
                        start: at.clone(),
                        end: Wall::default(),
                        ..data.clone()
                    });
                    let mut body = differences(Some(&model), d)?;
                    body.remove("recurrence");
                    if body.is_empty() {
                        continue;
                    }
                    self.write(Method::PATCH, path, Some(body.into()), None)
                        .await?
                }
            };
        }
        Ok(())
    }

    /// `api-reference/v1.0/api/event-list-instances.md`
    async fn instance(&self, id: &str, at: &Wall) -> Result<Option<String>> {
        let begins =
            utc_of(at).ok_or_else(|| Error::invalid("The event has a date that makes no sense"))?;
        let around = |hours: i64| {
            begins
                .checked_add(jiff::Span::new().hours(hours))
                .map(|t| t.strftime("%Y-%m-%dT%H:%M:%S").to_string())
        };
        let (from, until) = (around(-36), around(36));
        let (Ok(from), Ok(until)) = (from, until) else {
            return Ok(None);
        };
        let path = Path::new("/me/events")
            .id(id)
            .then("/instances")
            .query("startDateTime", &from);
        let path = path
            .query("endDateTime", &until)
            .query("$select", "id,originalStart,start,isAllDay");
        let all: Vec<Event> = self.list(path).await?;
        let day = begins.date();
        let is = |e: &&Event| match (at.is_day(), e.original_start.as_deref().and_then(moment)) {
            (true, Some(t)) => t.date() == day,
            (false, Some(t)) => t == begins,
            (_, None) => e.start.as_ref().and_then(|s| moment(&s.time)) == Some(begins),
        };
        Ok(all.iter().find(is).map(|e| e.id.clone()))
    }
}

#[async_trait]
impl CalendarProvider for GraphCalendars {
    async fn calendars(&self) -> Result<Vec<RemoteCalendar>> {
        let path = Path::new("/me/calendars").query("$top", "100").query(
            "$select",
            "id,name,hexColor,color,canEdit,isDefaultCalendar",
        );
        let all: Vec<Calendar> = self.list(path).await?;
        Ok(all.into_iter().map(Calendar::remote).collect())
    }

    async fn changes(
        &self,
        calendar: &str,
        _: Option<&str>,
        known: &KnownEvents,
    ) -> Result<CalendarChanges> {
        let path = Path::new("/me/calendars")
            .id(calendar)
            .then("/events")
            .query("$top", "1000");
        let all: Vec<Named> = self.list(path.query("$select", "id,changeKey")).await?;
        let mut out = CalendarChanges {
            // Nothing that anybody could go on from, but the calendar has been read.
            state: Some("listed".into()),
            ..CalendarChanges::default()
        };
        let new: Vec<_> = all
            .iter()
            .filter(|e| known.get(&e.id) != Some(&e.version))
            .collect();
        for portion in new.chunks(PORTION) {
            let events = portion.iter().map(|e| self.read(&e.id));
            for event in futures_util::future::join_all(events).await {
                match event {
                    Ok(e) => out.changed.push(e.remote()),
                    // Deleted since the list was made.
                    Err(e) if e.kind == ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
            }
        }
        out.all = Some(all.into_iter().map(|e| e.id).collect());
        Ok(out)
    }

    async fn event(&self, _: &str, remote_id: &str) -> Result<RemoteEvent> {
        self.read(remote_id).await.map(Event::remote)
    }

    async fn save(&self, calendar: &str, change: &EventChange) -> Result<EventWritten> {
        let Some(id) = &change.remote_id else {
            return self.create(calendar, change).await;
        };
        self.check(id, change.version.as_deref()).await?;
        let body = differences(change.before.as_ref(), &change.data)?;
        // With another rule or time the service forgets everything that was different in the series. It is
        // also the only way to bring one back as it was.
        let is_special = |at: &Wall| {
            change.data.except.contains(at) || change.data.overrides.iter().any(|(w, _)| w == at)
        };
        let returns = change.before.as_ref().is_some_and(|b| {
            b.except
                .iter()
                .chain(b.overrides.iter().map(|(at, _)| at))
                .any(|at| !is_special(at))
        });
        let anew = returns
            || ["recurrence", "start", "end"]
                .iter()
                .any(|k| body.contains_key(*k));
        let mut body = body;
        if returns && !change.data.rules.is_empty() {
            body.insert("recurrence".into(), recurrence(&change.data)?);
        }
        if !body.is_empty() {
            let path = Path::new("/me/events").id(id);
            self.write(
                Method::PATCH,
                path,
                Some(body.into()),
                change.version.as_deref(),
            )
            .await?;
        }
        let before = change.before.as_ref().filter(|_| !anew);
        self.singles(id, before, &change.data).await?;
        Ok(EventWritten {
            remote_id: id.clone(),
            version: None,
        })
    }

    async fn delete(&self, _: &str, remote_id: &str, version: Option<&str>) -> Result<()> {
        self.check(remote_id, version).await?;
        let path = Path::new("/me/events").id(remote_id);
        self.write(Method::DELETE, path, None, version)
            .await
            .map(drop)
    }

    async fn answer(&self, _: &str, remote_id: &str, response: InviteResponse) -> Result<()> {
        let what = match response {
            InviteResponse::Accepted => "/accept",
            InviteResponse::Tentative => "/tentativelyAccept",
            InviteResponse::Declined => "/decline",
        };
        let path = Path::new("/me/events").id(remote_id).then(what);
        // The organizer has got a message already.
        let body = json!({ "sendResponse": false });
        self.write(Method::POST, path, Some(body), None)
            .await
            .map(drop)
    }
}

// ── What the service says ──

#[derive(Deserialize)]
struct Page<T> {
    value: Vec<T>,
    #[serde(rename = "@odata.nextLink")]
    next: Option<String>,
}

#[derive(Deserialize)]
struct Named {
    id: String,
    #[serde(rename = "changeKey")]
    version: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[derive(Default)]
struct Calendar {
    id: String,
    name: Option<String>,
    hex_color: Option<String>,
    color: Option<String>,
    can_edit: Option<bool>,
    is_default_calendar: Option<bool>,
}

impl Calendar {
    fn remote(self) -> RemoteCalendar {
        // Only somebody who has chosen a colour of their own has it in figures.
        let named = |name: &str| {
            Some(match name {
                "lightBlue" => "#3a6fb0",
                "lightGreen" => "#2f7d5b",
                "lightOrange" => "#a8621b",
                "lightGray" => "#5a6b7a",
                "lightYellow" => "#8f7a14",
                "lightTeal" => "#1f8a8a",
                "lightPink" => "#b4507a",
                "lightBrown" => "#7a5c4f",
                "lightRed" => "#b8443c",
                _ => return None,
            })
        };
        let own = self
            .hex_color
            .filter(|c| c.len() == 7 && c.starts_with('#'));
        RemoteCalendar {
            color: own.or_else(|| named(self.color.as_deref()?).map(str::to_owned)),
            remote_id: self.id,
            name: self.name.unwrap_or_default(),
            writable: self.can_edit.unwrap_or(false),
            version: None,
            is_default: self.is_default_calendar.unwrap_or(false),
            schedules: true,
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Event {
    id: String,
    change_key: Option<String>,
    #[serde(rename = "iCalUId")]
    uid: Option<String>,
    subject: Option<String>,
    body: Option<Text>,
    location: Option<Place>,
    start: Option<Moment>,
    end: Option<Moment>,
    is_all_day: Option<bool>,
    is_cancelled: Option<bool>,
    is_organizer: Option<bool>,
    original_start_time_zone: Option<String>,
    original_start: Option<String>,
    recurrence: Option<Value>,
    show_as: Option<String>,
    sensitivity: Option<String>,
    is_reminder_on: Option<bool>,
    reminder_minutes_before_start: Option<i64>,
    organizer: Option<Person>,
    attendees: Option<Vec<Person>>,
    cancelled_occurrences: Option<Vec<String>>,
    exception_occurrences: Option<Vec<Event>>,
}

#[derive(Deserialize)]
struct Text {
    content: Option<String>,
}
#[derive(Deserialize)]
struct Place {
    #[serde(rename = "displayName")]
    name: Option<String>,
}
#[derive(Deserialize)]
struct Moment {
    #[serde(rename = "dateTime")]
    time: String,
}
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Person {
    email_address: Mailbox,
    status: Option<Answer>,
}
#[derive(Deserialize, Default)]
#[serde(default)]
struct Mailbox {
    name: Option<String>,
    address: Option<String>,
}
#[derive(Deserialize)]
struct Answer {
    response: Option<String>,
}

impl Person {
    fn address(&self) -> Option<Address> {
        let email = self
            .email_address
            .address
            .clone()
            .filter(|a| !a.is_empty())?;
        let name = self
            .email_address
            .name
            .clone()
            .filter(|n| !n.is_empty() && *n != email);
        Some(Address { name, email })
    }
    fn answer(&self) -> Option<InviteResponse> {
        match self.status.as_ref()?.response.as_deref()? {
            "accepted" | "organizer" => Some(InviteResponse::Accepted),
            "tentativelyAccepted" => Some(InviteResponse::Tentative),
            "declined" => Some(InviteResponse::Declined),
            _ => None,
        }
    }
}

impl Event {
    fn remote(self) -> RemoteEvent {
        let zone = self.original_start_time_zone.as_deref().and_then(zone_of);
        let mut data = self.data(zone.as_deref());
        let day = self.is_all_day == Some(true);
        if let Some(r) = &self.recurrence {
            data.rules = rule(r, &data.start).into_iter().collect();
        }
        // `OID.<id of the series>.2026-06-08`
        let days = self.cancelled_occurrences.iter().flatten();
        let days = days.filter_map(|id| id.rsplit('.').next()?.parse::<Date>().ok());
        let time = data.start.time.get(10..).unwrap_or_default().to_owned();
        data.except = days
            .map(|d| Wall {
                time: format!("{d}{time}"),
                zone: data.start.zone.clone(),
            })
            .collect();
        for one in self.exception_occurrences.iter().flatten() {
            if let Some(at) = one.original_start.as_deref().and_then(moment) {
                let own = one.original_start_time_zone.as_deref().and_then(zone_of);
                let at = wall(at, day, zone.as_deref());
                data.overrides
                    .push((at, one.data(own.as_deref().or(zone.as_deref()))));
            }
        }
        RemoteEvent {
            remote_id: self.id,
            version: self.change_key,
            body: EventBody::Data(Box::new(data)),
        }
    }

    fn data(&self, zone: Option<&str>) -> EventData {
        let day = self.is_all_day == Some(true);
        let at = |m: &Option<Moment>| {
            m.as_ref()
                .and_then(|m| moment(&m.time))
                .map(|t| wall(t, day, zone))
        };
        let guests = self
            .attendees
            .iter()
            .flatten()
            .filter_map(|p| Some((p.address()?, p.answer())))
            .collect::<Vec<_>>();
        EventData {
            uid: self.uid.clone().unwrap_or_default(),
            title: self.subject.clone().unwrap_or_default(),
            location: self
                .location
                .as_ref()
                .and_then(|l| l.name.clone())
                .unwrap_or_default(),
            description: self
                .body
                .as_ref()
                .and_then(|b| b.content.as_deref())
                .unwrap_or_default()
                .replace("\r\n", "\n")
                .trim_end()
                .to_owned(),
            url: String::new(),
            start: at(&self.start).unwrap_or_default(),
            end: at(&self.end).unwrap_or_default(),
            reminders: self
                .reminder_minutes_before_start
                .filter(|_| self.is_reminder_on == Some(true))
                .map(|m| m.saturating_mul(60))
                .into_iter()
                .collect(),
            status: match (self.is_cancelled, self.show_as.as_deref()) {
                (Some(true), _) => EventStatus::Cancelled,
                (_, Some("tentative")) => EventStatus::Tentative,
                _ => EventStatus::Confirmed,
            },
            busy: !matches!(self.show_as.as_deref(), Some("free" | "workingElsewhere")),
            private: !matches!(self.sensitivity.as_deref(), None | Some("normal")),
            // Everybody is the organizer of their own events. It only matters if others come, too.
            organizer: self
                .organizer
                .as_ref()
                .filter(|_| self.is_organizer == Some(false) || !guests.is_empty())
                .and_then(Person::address),
            guests,
            ..EventData::default()
        }
    }
}

/// Everything comes in UTC, because that was asked for.
fn moment(s: &str) -> Option<DateTime> {
    s.split('.').next()?.trim_end_matches('Z').parse().ok()
}

fn wall(utc: DateTime, day: bool, zone: Option<&str>) -> Wall {
    if day {
        return Wall {
            time: utc.date().to_string(),
            zone: None,
        };
    }
    let there = zone.filter(|z| *z != "UTC").and_then(|z| {
        let zone = TimeZone::get(z).ok()?;
        let at = TimeZone::UTC.to_timestamp(utc).ok()?;
        Some((zone.to_datetime(at), z))
    });
    let (at, zone) = there.unwrap_or((utc, "UTC"));
    Wall {
        time: at.strftime("%Y-%m-%dT%H:%M:%S").to_string(),
        zone: Some(zone.to_owned()),
    }
}

fn utc_of(w: &Wall) -> Option<DateTime> {
    if w.is_day() {
        return Some(w.time.parse::<Date>().ok()?.at(0, 0, 0, 0));
    }
    let there: DateTime = w.time.parse().ok()?;
    let zone = match w.zone.as_deref() {
        None => TimeZone::system(),
        Some(z) => TimeZone::get(z).ok()?,
    };
    Some(TimeZone::UTC.to_datetime(zone.to_timestamp(there).ok()?))
}

/// The service uses the names of Windows, and understands both.
fn zone_of(name: &str) -> Option<String> {
    let name = name.trim();
    let id = name
        .parse::<WindowsTimezone>()
        .map_or(name, |z| z.tzdb_id());
    TimeZone::get(id).is_ok().then(|| id.to_owned())
}

// ── What we say ──

/// The fields that are not what they were.
fn differences(before: Option<&EventData>, d: &EventData) -> Result<Map<String, Value>> {
    let mut out = Map::new();
    let is = |same: fn(&EventData, &EventData) -> bool| before.is_some_and(|b| same(b, d));
    let mut set = |name: &str, same: bool, value: Value| {
        if !same {
            out.insert(name.to_owned(), value);
        }
    };
    set("subject", is(|a, b| a.title == b.title), json!(d.title));
    // There is no field for a web page.
    let text = |d: &EventData| match d.url.is_empty() || d.description.contains(&d.url) {
        true => d.description.clone(),
        false => format!("{}\n\n{}", d.description, d.url).trim().to_owned(),
    };
    let same = before.is_some_and(|b| text(b) == text(d));
    set(
        "body",
        same,
        json!({ "contentType": "text", "content": text(d) }),
    );
    set(
        "location",
        is(|a, b| a.location == b.location),
        json!({ "displayName": d.location }),
    );
    let day = d.start.is_day();
    let at = |w: &Wall| match day {
        true => {
            json!({ "dateTime": format!("{}T00:00:00", w.time.get(..10).unwrap_or_default()), "timeZone": "UTC" })
        }
        false => {
            let here = || TimeZone::system().iana_name().unwrap_or("UTC").to_owned();
            json!({ "dateTime": w.time, "timeZone": w.zone.clone().unwrap_or_else(here) })
        }
    };
    let same_time = is(|a, b| a.start == b.start && a.end == b.end);
    set("start", same_time, at(&d.start));
    set("end", same_time, at(&d.end));
    set(
        "isAllDay",
        is(|a, b| a.start.is_day() == b.start.is_day()),
        json!(day),
    );
    // The rule begins with the day of the first one.
    let repeats = !d.rules.is_empty() || before.is_some_and(|b| !b.rules.is_empty());
    let same_rule =
        is(|a, b| a.rules == b.rules && a.start.time.get(..10) == b.start.time.get(..10));
    if repeats && !same_rule {
        set("recurrence", false, recurrence(d)?);
    }
    if d.more
        .iter()
        .any(|m| before.is_none_or(|b| !b.more.contains(m)))
    {
        return Err(cannot());
    }
    let show = |d: &EventData| match (d.busy, d.status) {
        (false, _) => "free",
        (true, EventStatus::Tentative) => "tentative",
        _ => "busy",
    };
    set(
        "showAs",
        before.is_some_and(|b| show(b) == show(d)),
        json!(show(d)),
    );
    let sensitivity = if d.private { "private" } else { "normal" };
    set(
        "sensitivity",
        is(|a, b| a.private == b.private),
        json!(sensitivity),
    );
    // The earliest is the one that nobody misses.
    let reminder = |d: &EventData| d.reminders.iter().copied().filter(|r| *r >= 0).max();
    if before.is_none_or(|b| reminder(b) != reminder(d)) {
        let minutes = reminder(d).map(|s| s / 60);
        set("isReminderOn", false, json!(minutes.is_some()));
        if let Some(m) = minutes {
            set("reminderMinutesBeforeStart", false, json!(m));
        }
    }
    let same_guests = match before {
        Some(b) => {
            let of = |d: &EventData| {
                d.guests
                    .iter()
                    .map(|(a, _)| a.email.to_lowercase())
                    .collect::<HashSet<_>>()
            };
            of(b) == of(d)
        }
        None => d.guests.is_empty(),
    };
    let who = |(a, _): &(Address, _)| json!({ "type": "required", "emailAddress": { "address": a.email, "name": a.name.as_deref().unwrap_or(&a.email) } });
    set("attendees", same_guests, d.guests.iter().map(who).collect());
    Ok(out)
}

fn cannot() -> Error {
    Error::unsupported(
        "Microsoft’s calendars cannot repeat an event like this. Choose a simpler rule",
    )
}

const DAYS: [(&str, &str, Weekday); 7] = [
    ("MO", "monday", Weekday::Monday),
    ("TU", "tuesday", Weekday::Tuesday),
    ("WE", "wednesday", Weekday::Wednesday),
    ("TH", "thursday", Weekday::Thursday),
    ("FR", "friday", Weekday::Friday),
    ("SA", "saturday", Weekday::Saturday),
    ("SU", "sunday", Weekday::Sunday),
];
const PLACES: [(i64, &str); 5] = [
    (1, "first"),
    (2, "second"),
    (3, "third"),
    (4, "fourth"),
    (-1, "last"),
];

/// `api-reference/v1.0/resources/recurrencepattern.md` and `recurrencerange.md`
fn recurrence(d: &EventData) -> Result<Value> {
    let rule = match d.rules.as_slice() {
        [] => return Ok(Value::Null),
        [one] => one,
        _ => return Err(cannot()),
    };
    let start: Date = d
        .start
        .time
        .get(..10)
        .and_then(|s| s.parse().ok())
        .ok_or_else(cannot)?;
    let (mut freq, mut interval, mut until, mut count) = ("", 1, None, None);
    let (mut days, mut date, mut month, mut place, mut first) =
        (Vec::new(), None, None, None, "monday");
    let day = |s: &str| {
        DAYS.iter()
            .find(|(short, ..)| *short == s)
            .map(|(_, long, _)| *long)
    };
    let upper = rule.to_ascii_uppercase();
    for part in upper.split(';').filter(|p| !p.is_empty()) {
        let (name, value) = part.split_once('=').ok_or_else(cannot)?;
        let number = || value.parse::<i64>().map_err(|_| cannot());
        match name {
            "FREQ" => freq = value,
            "INTERVAL" => interval = number()?,
            "COUNT" => count = Some(number()?),
            "UNTIL" => until = Some(last_day(value, d).ok_or_else(cannot)?),
            "WKST" => first = day(value).ok_or_else(cannot)?,
            "BYDAY" => {
                for v in value.split(',') {
                    let (n, name) = v
                        .split_at_checked(v.len().saturating_sub(2))
                        .ok_or_else(cannot)?;
                    if !n.is_empty() && place.replace(n.parse().map_err(|_| cannot())?).is_some() {
                        return Err(cannot());
                    }
                    days.push(day(name).ok_or_else(cannot)?);
                }
            }
            "BYSETPOS" if place.is_none() => place = Some(number()?),
            "BYMONTHDAY" => date = Some(number()?),
            "BYMONTH" => month = Some(number()?),
            _ => return Err(cannot()),
        }
    }
    let own = DAYS
        .iter()
        .find(|(.., w)| *w == start.weekday())
        .map_or("monday", |(_, long, _)| *long);
    let index = match place {
        None => None,
        Some(n) => Some(PLACES.iter().find(|(p, _)| *p == n).ok_or_else(cannot)?.1),
    };
    let date = date.unwrap_or(i64::from(start.day()));
    let month = month.unwrap_or(i64::from(start.month()));
    if !(1..=31).contains(&date) || !(1..=12).contains(&month) || !(1..=999).contains(&interval) {
        return Err(cannot());
    }
    let pattern = match (freq, index) {
        ("DAILY", None) if days.is_empty() => json!({ "type": "daily", "interval": interval }),
        ("WEEKLY", None) => {
            let days = if days.is_empty() { vec![own] } else { days };
            json!({ "type": "weekly", "interval": interval, "daysOfWeek": days, "firstDayOfWeek": first })
        }
        ("MONTHLY", Some(index)) if !days.is_empty() => {
            json!({ "type": "relativeMonthly", "interval": interval, "daysOfWeek": days, "index": index })
        }
        ("MONTHLY", None) if days.is_empty() => {
            json!({ "type": "absoluteMonthly", "interval": interval, "dayOfMonth": date })
        }
        ("YEARLY", Some(index)) if !days.is_empty() => {
            json!({ "type": "relativeYearly", "interval": interval, "daysOfWeek": days, "index": index, "month": month })
        }
        ("YEARLY", None) if days.is_empty() => {
            json!({ "type": "absoluteYearly", "interval": interval, "dayOfMonth": date, "month": month })
        }
        _ => return Err(cannot()),
    };
    let mut range = json!({ "startDate": start.to_string() });
    let (kind, more) = match (count, until) {
        (Some(n), _) => ("numbered", ("numberOfOccurrences", json!(n))),
        (None, Some(day)) => ("endDate", ("endDate", json!(day.to_string()))),
        (None, None) => ("noEnd", ("type", json!("noEnd"))),
    };
    range[more.0] = more.1;
    range["type"] = json!(kind);
    if let Some(zone) = &d.start.zone {
        range["recurrenceTimeZone"] = json!(zone);
    }
    Ok(json!({ "pattern": pattern, "range": range }))
}

/// `UNTIL` is in UTC, but a range ends with a day where the event is.
fn last_day(value: &str, d: &EventData) -> Option<Date> {
    if value.len() == 8 {
        return Date::strptime("%Y%m%d", value).ok();
    }
    let at = DateTime::strptime("%Y%m%dT%H%M%S", value.trim_end_matches('Z')).ok()?;
    let zone = TimeZone::get(d.start.zone.as_deref().unwrap_or("UTC")).ok()?;
    let at = TimeZone::UTC.to_timestamp(at).ok()?;
    Some(zone.to_datetime(at).date())
}

/// The other way round. `None` if it makes no sense; then there is only the first event.
fn rule(r: &Value, start: &Wall) -> Option<String> {
    let (p, range) = (r.get("pattern")?, r.get("range")?);
    let text = |v: &Value, name: &str| {
        v.get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let number = |v: &Value, name: &str| v.get(name).and_then(Value::as_i64).filter(|n| *n > 0);
    let kind = text(p, "type");
    let short = |long: &str| DAYS.iter().find(|(_, l, _)| *l == long).map(|(s, ..)| *s);
    let days: Vec<_> = p
        .get("daysOfWeek")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|d| short(d.as_str()?))
        .collect();
    let place = PLACES
        .iter()
        .find(|(_, name)| *name == text(p, "index"))
        .map_or(1, |(n, _)| *n);
    // One day has its place with it, several share one.
    let relative = || match days.as_slice() {
        [one] => format!("BYDAY={place}{one}"),
        all => format!("BYDAY={};BYSETPOS={place}", all.join(",")),
    };
    let mut out = match kind.as_str() {
        "daily" => "FREQ=DAILY".to_owned(),
        "weekly" => {
            let first = short(&text(p, "firstDayOfWeek")).unwrap_or("SU");
            format!("FREQ=WEEKLY;BYDAY={};WKST={first}", days.join(","))
        }
        "absoluteMonthly" => format!("FREQ=MONTHLY;BYMONTHDAY={}", number(p, "dayOfMonth")?),
        "relativeMonthly" => format!("FREQ=MONTHLY;{}", relative()),
        "absoluteYearly" => format!(
            "FREQ=YEARLY;BYMONTH={};BYMONTHDAY={}",
            number(p, "month")?,
            number(p, "dayOfMonth")?
        ),
        "relativeYearly" => format!("FREQ=YEARLY;BYMONTH={};{}", number(p, "month")?, relative()),
        _ => return None,
    };
    if days.is_empty()
        && matches!(
            kind.as_str(),
            "weekly" | "relativeMonthly" | "relativeYearly"
        )
    {
        return None;
    }
    if let Some(n) = number(p, "interval").filter(|n| *n > 1) {
        out.push_str(&format!(";INTERVAL={n}"));
    }
    match text(range, "type").as_str() {
        "numbered" => out.push_str(&format!(";COUNT={}", number(range, "numberOfOccurrences")?)),
        "endDate" => {
            let last: Date = text(range, "endDate").parse().ok()?;
            let until = if start.is_day() {
                last.strftime("%Y%m%d").to_string()
            } else {
                let end = Wall {
                    time: format!("{last}T23:59:59"),
                    zone: start.zone.clone(),
                };
                utc_of(&end)?.strftime("%Y%m%dT%H%M%SZ").to_string()
            };
            out.push_str(&format!(";UNTIL={until}"));
        }
        _ => {}
    }
    Some(out)
}

#[cfg(test)]
mod tests;
