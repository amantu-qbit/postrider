//! Calendars, as protocol crates and the engine see them. What the interface sees is in
//! [`api`](crate::api).
//!
//! # The model
//!
//! A [`CalendarProvider`] has *calendars*, and these have *events*. A series with everything that
//! belongs to it (its rule, and the single events that were changed) is one event with one version,
//! as CalDAV keeps it. The store has iCalendar text for every event, whatever the server speaks:
//! CalDAV hands over the very text, the others an [`EventData`], from which the engine makes one.
//!
//! # Rules for implementations
//!
//! * Report server truth only. What the user has changed meanwhile is the business of the engine.
//! * Never write without the version that the change was made from. If the server has another one by
//!   now, that is a `Conflict`, and nothing was written.
//! * Change what the user has changed and nothing else. What we do not understand stays as it is.
//! * What a server sends is hostile until proven otherwise: bound its size, depth and number.
//! * Never log or put into an error: credentials, titles, places, addresses.

use crate::{Address, Result, api::InviteResponse};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Largest event that is taken over, in bytes of iCalendar text. A longer one is left out.
pub const MAX_EVENT: usize = 1 << 20;

/// Where the events come from, and how to sign in there. No secrets, so it may be stored as it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "protocol", rename_all = "snake_case")]
pub enum CalendarServer {
    CalDav {
        /// Where to look for calendars: the address of the user's calendars, of the user, or of the
        /// server.
        url: String,
        username: String,
    },
    /// The JMAP server of the mail account.
    Jmap {
        session_url: String,
        username: String,
    },
    /// Microsoft 365 and Outlook.com.
    Graph,
}

/// Something that holds events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCalendar {
    /// Identifier used in every other call. For CalDAV the address of the collection.
    pub remote_id: String,
    pub name: String,
    /// `#rrggbb`, if the server knows one.
    pub color: Option<String>,
    /// Events can be created, changed and deleted.
    pub writable: bool,
    /// Changes whenever something in it does. `None`: only `sync` can tell.
    pub version: Option<String>,
    /// The one that new events go to, if the server says so.
    pub is_default: bool,
    /// The server puts invitations that arrive by mail into this calendar, and tells guests about
    /// changes (RFC 6638).
    pub schedules: bool,
}

/// An event as a server has it.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteEvent {
    /// For CalDAV the path of the file.
    pub remote_id: String,
    /// Which version it is (ETag).
    pub version: Option<String>,
    pub body: EventBody,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EventBody {
    /// iCalendar text, to be kept as it is.
    Ics(String),
    Data(Box<EventData>),
}

/// The versions of the events in the store, by `remote_id`.
pub type KnownEvents = HashMap<String, Option<String>>;

/// What has changed in a calendar.
#[derive(Debug, Clone, Default)]
pub struct CalendarChanges {
    pub changed: Vec<RemoteEvent>,
    pub removed: Vec<String>,
    /// With `Some`, everything that is not among these is gone. Only with the last portion, and only
    /// if the server has listed all of it.
    pub all: Option<Vec<String>>,
    /// Where the next call goes on.
    pub state: Option<String>,
    /// There is more: call again with `state`.
    pub more: bool,
}

/// An event that is to be written.
#[derive(Debug, Clone)]
pub struct EventChange {
    /// `None` for one that is new.
    pub remote_id: Option<String>,
    /// The version that was changed.
    pub version: Option<String>,
    pub uid: String,
    /// The whole event.
    pub ics: String,
    /// The same, for servers that do not take iCalendar.
    pub data: EventData,
    /// What the server had, so that only the difference is written.
    pub before: Option<EventData>,
}

/// What became of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventWritten {
    pub remote_id: String,
    /// `None` if the server has made something else of it than what was sent. Then it has to be
    /// read again.
    pub version: Option<String>,
}

/// A server with calendars.
#[async_trait]
pub trait CalendarProvider: Send + Sync {
    /// Sign in, and list the calendars that have events. Not those for tasks only.
    async fn calendars(&self) -> Result<Vec<RemoteCalendar>>;

    /// What has changed since `state`, or without one everything, in portions. `StateExpired` if the
    /// server does not know the state any more: then call again without one.
    ///
    /// `known`: what the store has of this calendar, with versions, so that nothing is fetched twice.
    /// It has to be complete. While there is [`more`](CalendarChanges::more), the state is only good
    /// for the next call to the same provider, and must not be stored.
    async fn changes(
        &self,
        calendar: &str,
        state: Option<&str>,
        known: &KnownEvents,
    ) -> Result<CalendarChanges>;

    /// One event as it is now. `NotFound` if there is none.
    async fn event(&self, calendar: &str, remote_id: &str) -> Result<RemoteEvent>;

    /// Create or change an event. `Conflict` if it is not the version any more that was changed, or
    /// if a new one is there already. `NotFound` if it has been deleted.
    async fn save(&self, calendar: &str, change: &EventChange) -> Result<EventWritten>;

    /// Delete an event with all its repetitions. `Conflict` as above; one that is gone already is
    /// `NotFound`.
    async fn delete(&self, calendar: &str, remote_id: &str, version: Option<&str>) -> Result<()>;

    /// Set the user's own answer to an invitation that is in the calendar, without telling the
    /// organizer. `Unsupported` where that is an ordinary change.
    async fn answer(&self, calendar: &str, remote_id: &str, response: InviteResponse)
    -> Result<()>;
}

/// A point in time the way calendars write it: what the clock on the wall shows.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub struct Wall {
    /// `2026-03-01` for a whole day, otherwise `2026-03-01T09:30:00`.
    pub time: String,
    /// `Europe/Berlin`, or `UTC`. `None`: wherever the reader is.
    pub zone: Option<String>,
}

impl Wall {
    pub fn is_day(&self) -> bool {
        !self.time.contains('T')
    }
}

/// An event without the syntax of any protocol. `start` of the overrides and `except` are in the
/// same form as `start` of the series.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct EventData {
    pub uid: String,
    pub title: String,
    pub location: String,
    pub description: String,
    pub url: String,
    pub start: Wall,
    /// Not part of the event any more. For whole days the day after the last one.
    pub end: Wall,
    /// `RRULE` values, without the name.
    pub rules: Vec<String>,
    /// Further dates of the series.
    pub more: Vec<Wall>,
    /// Dates on which it does not take place.
    pub except: Vec<Wall>,
    /// Single events of the series that are different, by the time at which they would have begun.
    pub overrides: Vec<(Wall, EventData)>,
    /// Seconds before it begins; negative ones are after that.
    pub reminders: Vec<i64>,
    pub status: EventStatus,
    /// The user is not available then.
    pub busy: bool,
    pub private: bool,
    pub organizer: Option<Address>,
    pub guests: Vec<(Address, Option<InviteResponse>)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum EventStatus {
    #[default]
    Confirmed,
    Tentative,
    Cancelled,
}
