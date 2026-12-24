//! Calendars over JMAP (draft-ietf-jmap-calendars), with events in JSCalendar (RFC 8984 and the draft
//! that comes after it).
//!
//! * There is one state for all calendars of an account, so each of them follows the same changes and
//!   takes from them what is its own.
//! * Events have no version. A fingerprint of what the server says about an event does that work, and
//!   between looking and writing the state of the account has to stay the same.
//! * Changes are patches. Whatever this client does not know stays on the server as it is.

mod json;

use crate::client::{Client, Failure};
use crate::errors::{MethodError, SetError};
use crate::session::Session;
use crate::set::{Created, SetResult};
use crate::wire::{Few, Request, or_default};
use async_trait::async_trait;
use pr_net::NetContext;
use pr_types::api::InviteResponse;
use pr_types::{
    CalendarChanges, CalendarProvider, CredentialSource, Error, ErrorKind, EventBody, EventChange,
    EventWritten, KnownEvents, Priority, RemoteCalendar, RemoteEvent, Result,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::sync::Arc;

const MAX_CALENDARS: usize = 1_000;
/// Events in one answer, whatever the server would give.
const PORTION: usize = 100;
/// Changes before the store gets to see them.
const STEP: usize = 200;
const MAX_EVENTS: usize = 200_000;
/// Somebody else was faster this many times, although not with this event.
const TRIES: usize = 4;

type Object = Map<String, Value>;

/// The calendars of an account.
pub struct JmapCalendars {
    client: Client,
}

#[derive(Deserialize)]
#[serde(bound = "T: DeserializeOwned")]
struct Got<T> {
    #[serde(default, deserialize_with = "or_default")]
    state: String,
    list: Vec<T>,
}

#[derive(Deserialize)]
struct Found {
    ids: Few<String, PORTION>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Changes {
    new_state: String,
    #[serde(default)]
    has_more_changes: bool,
    #[serde(default)]
    created: Few<String, MAX_EVENTS>,
    #[serde(default)]
    updated: Few<String, MAX_EVENTS>,
    #[serde(default)]
    destroyed: Few<String, MAX_EVENTS>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Calendar {
    id: String,
    #[serde(default, deserialize_with = "or_default")]
    name: String,
    #[serde(default, deserialize_with = "or_default")]
    color: String,
    #[serde(default)]
    is_subscribed: Option<bool>,
    #[serde(default)]
    is_default: Option<bool>,
    #[serde(default, deserialize_with = "or_default")]
    my_rights: Object,
}

impl JmapCalendars {
    /// `session_url` is where the session object is, as for mail. Does not connect yet.
    pub fn new(
        net: NetContext,
        session_url: String,
        username: String,
        credentials: Arc<dyn CredentialSource>,
    ) -> Self {
        Self {
            client: Client::new(net, &session_url, username, credentials),
        }
    }

    async fn session(&self) -> Result<Arc<Session>> {
        let session = self.client.session().await?;
        match session.calendars {
            Some(_) => Ok(session),
            None => Err(Error::unsupported("This server has no calendars for JMAP")),
        }
    }

    async fn ask<T: DeserializeOwned>(
        &self,
        method: &'static str,
        arguments: Value,
        priority: Priority,
    ) -> Result<Result<T, MethodError>> {
        let mut request = Request::new(self.session().await?);
        let call = request.call(method, arguments);
        let reply = self.client.send(&request, priority).await;
        let reply = reply.map_err(|f: Failure| f.error)?;
        Ok(reply.get(call, method))
    }

    async fn get(&self, ids: &[String], priority: Priority) -> Result<Got<Object>> {
        let arguments = json!({ "ids": ids });
        let got = self.ask("CalendarEvent/get", arguments, priority).await?;
        got.map_err(Error::from)
    }

    async fn portion(&self) -> Result<usize> {
        let most = self.session().await?.limits.objects_in_get;
        Ok(most.clamp(1, PORTION))
    }

    async fn one(&self, id: &str) -> Result<(Object, String)> {
        let got = self.get(&[id.to_owned()], Priority::Interactive).await?;
        match got.list.into_iter().next() {
            Some(event) => Ok((event, got.state)),
            None => Err(Error::not_found("The event is not on the server any more")),
        }
    }

    async fn find(&self, filter: Value, from: usize) -> Result<Vec<String>> {
        let arguments = json!({ "filter": filter, "position": from, "limit": PORTION });
        let priority = Priority::Background;
        let found = self.ask("CalendarEvent/query", arguments, priority).await?;
        found.map(|f: Found| f.ids.0).map_err(Error::from)
    }

    /// Everything, and a state to go on from.
    async fn list(&self, calendar: &str, known: &KnownEvents) -> Result<CalendarChanges> {
        // Before the list, so that nothing is lost in between.
        let state = self.get(&[], Priority::Background).await?.state;
        let (mut all, portion) = (Vec::new(), self.portion().await?);
        loop {
            let ids = self
                .find(json!({ "inCalendar": calendar }), all.len())
                .await?;
            if ids.is_empty() {
                break;
            }
            all.extend(ids);
            if all.len() > MAX_EVENTS {
                return Err(Error::protocol("The calendar does not come to an end"));
            }
        }
        let mut changed = Vec::new();
        for ids in all.chunks(portion) {
            let got = self.get(ids, Priority::Background).await?;
            let events = got.list.iter().filter_map(remote);
            changed.extend(events.filter(|e| known.get(&e.remote_id) != Some(&e.version)));
        }
        Ok(CalendarChanges {
            changed,
            all: Some(all),
            state: Some(state).filter(|s| !s.is_empty()),
            ..CalendarChanges::default()
        })
    }

    async fn since(
        &self,
        calendar: &str,
        state: &str,
        known: &KnownEvents,
    ) -> Result<Result<CalendarChanges, MethodError>> {
        let arguments = json!({ "sinceState": state, "maxChanges": STEP });
        let priority = Priority::Background;
        let news = self.ask("CalendarEvent/changes", arguments, priority);
        let news: Changes = match news.await? {
            Ok(news) => news,
            Err(e) => return Ok(Err(e)),
        };
        let mut out = CalendarChanges {
            removed: news.destroyed.0,
            ..CalendarChanges::default()
        };
        let mut touched = news.created.0;
        touched.extend(news.updated.0);
        for ids in touched.chunks(self.portion().await?) {
            let got = self.get(ids, Priority::Background).await?;
            for event in &got.list {
                let is_here = event
                    .get("calendarIds")
                    .and_then(|c| c.get(calendar))
                    .is_some_and(|v| v != &Value::Bool(false));
                match remote(event) {
                    Some(e) if is_here => out.changed.push(e),
                    // It has been moved into another calendar.
                    Some(e) => out.removed.push(e.remote_id),
                    None => {}
                }
            }
        }
        out.removed.retain(|id| known.contains_key(id));
        // The same state with more to come would go on for ever.
        out.more = news.has_more_changes && news.new_state != state;
        out.state = Some(news.new_state);
        Ok(Ok(out))
    }

    async fn set(&self, arguments: Value) -> Result<Result<SetResult<Created>, MethodError>> {
        let priority = Priority::Interactive;
        self.ask("CalendarEvent/set", arguments, priority).await
    }

    /// Changes an event that has still the version that was changed here.
    async fn update(
        &self,
        id: &str,
        version: Option<&str>,
        patch: impl Fn(&Object) -> Result<Option<Value>>,
    ) -> Result<()> {
        for _ in 0..TRIES {
            let (event, state) = self.one(id).await?;
            if version.is_some_and(|v| v != fingerprint(&event)) {
                return Err(Error::new(
                    ErrorKind::Conflict,
                    "The event has been changed elsewhere",
                ));
            }
            let mut arguments = match patch(&event)? {
                Some(Value::Object(p)) if p.is_empty() => return Ok(()),
                Some(p) => {
                    json!({ "update": { id: p }, "sendSchedulingMessages": json::tells(&event) })
                }
                None => json!({ "destroy": [id], "sendSchedulingMessages": json::tells(&event) }),
            };
            if !state.is_empty() {
                arguments["ifInState"] = state.into();
            }
            let mut result = match self.set(arguments).await? {
                Ok(result) => result,
                Err(e) if e.is("stateMismatch") => continue,
                Err(e) => return Err(e.into()),
            };
            let refused = result.not_updated.remove(id);
            return match refused.or_else(|| result.not_destroyed.remove(id)) {
                Some(e) => Err(understandable(e)),
                None if result.updated.contains_key(id)
                    || result.destroyed.iter().any(|d| d == id) =>
                {
                    Ok(())
                }
                None => Err(silent()),
            };
        }
        Err(Error::network("The calendar is being changed all the time"))
    }
}

#[async_trait]
impl CalendarProvider for JmapCalendars {
    async fn calendars(&self) -> Result<Vec<RemoteCalendar>> {
        let arguments = json!({ "ids": null });
        let got = self.ask("Calendar/get", arguments, Priority::Background);
        let got: Got<Calendar> = got.await?.map_err(Error::from)?;
        let shown = got.list.into_iter().take(MAX_CALENDARS);
        let shown = shown.filter(|c| c.is_subscribed != Some(false));
        Ok(shown
            .map(|c| {
                let may = |right: &str| c.my_rights.get(right) == Some(&Value::Bool(true));
                RemoteCalendar {
                    writable: ["mayWriteAll", "mayWriteOwn", "mayAddItems"]
                        .map(may)
                        .contains(&true),
                    color: Some(c.color.to_lowercase())
                        .filter(|c| c.len() == 7 && c.starts_with('#')),
                    remote_id: c.id,
                    name: c.name,
                    version: None,
                    is_default: c.is_default == Some(true),
                    schedules: true,
                }
            })
            .collect())
    }

    async fn changes(
        &self,
        calendar: &str,
        state: Option<&str>,
        known: &KnownEvents,
    ) -> Result<CalendarChanges> {
        let Some(state) = state else {
            return self.list(calendar, known).await;
        };
        match self.since(calendar, state, known).await? {
            Ok(changes) => Ok(changes),
            Err(e)
                if ["unknownMethod", "invalidArguments"].contains(&&*e.kind)
                    || e.state_expired() =>
            {
                self.list(calendar, known).await
            }
            Err(e) => Err(e.into()),
        }
    }

    async fn event(&self, _: &str, remote_id: &str) -> Result<RemoteEvent> {
        let (event, _) = self.one(remote_id).await?;
        remote(&event).ok_or_else(|| Error::protocol("The server sent an event without a name"))
    }

    async fn save(&self, calendar: &str, change: &EventChange) -> Result<EventWritten> {
        let written = |remote_id: String| EventWritten {
            remote_id,
            // Only the server knows what it has made of it.
            version: None,
        };
        let before = change.before.as_ref();
        if let Some(id) = &change.remote_id {
            let patch = |event: &Object| json::patch(event, before, &change.data).map(Some);
            self.update(id, change.version.as_deref(), patch).await?;
            return Ok(written(id.clone()));
        }
        // Perhaps an attempt before this one has got through, or the invitation was faster.
        let filter = json!({ "inCalendar": calendar, "uid": change.uid });
        if let Some(id) = self.find(filter, 0).await?.into_iter().next() {
            let patch = |event: &Object| json::patch(event, None, &change.data).map(Some);
            self.update(&id, None, patch).await?;
            return Ok(written(id));
        }
        let mut event = json::patch(&Object::new(), None, &change.data)?;
        event["@type"] = "Event".into();
        event["uid"] = change.uid.as_str().into();
        event["calendarIds"] = json!({ calendar: true });
        let own = json!({ "create": { "new": event },
            "sendSchedulingMessages": !change.data.guests.is_empty() });
        let result = self.set(own).await?.map_err(Error::from)?;
        let made = result.the_created("new").map_err(understandable)?;
        Ok(written(made.id))
    }

    async fn delete(&self, _: &str, remote_id: &str, version: Option<&str>) -> Result<()> {
        self.update(remote_id, version, |_| Ok(None)).await
    }

    async fn answer(&self, _: &str, _: &str, _: InviteResponse) -> Result<()> {
        Err(Error::unsupported("Answers are part of the event here"))
    }
}

fn silent() -> Error {
    Error::protocol("The server did not say whether it has stored the event")
}

fn understandable(e: SetError) -> Error {
    if e.kind.is_empty() {
        return silent();
    }
    if e.is("invalidProperties") || e.is("invalidPatch") {
        return Error::invalid("The server did not accept the event")
            .with_detail(e.description.unwrap_or_default());
    }
    e.into()
}

fn remote(event: &Object) -> Option<RemoteEvent> {
    Some(RemoteEvent {
        remote_id: event.get("id")?.as_str()?.to_owned(),
        version: Some(fingerprint(event)),
        body: EventBody::Data(Box::new(json::read(event))),
    })
}

/// Two events with the same one are the same, but for a chance that is not worth talking about (FNV-1a).
/// It only has to be the same on this computer, from one version of this program to the next.
fn fingerprint(event: &Object) -> String {
    let text = serde_json::to_vec(&json::sorted(event)).unwrap_or_default();
    let hash = text.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}
