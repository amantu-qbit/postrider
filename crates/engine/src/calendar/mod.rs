//! Calendars: where they come from, keeping them in step with servers, changing events, and saying when
//! one is about to begin.
//!
//! The rules (K1 to K5) are in `docs/ARCHITECTURE.md`. What an event says is the business of
//! [`pr_mime::calendar`], and what has arrived where that of the store. This part brings them together:
//!
//! * `find`: where the calendars of a mail account are, and with which sign-in.
//! * `sources`: showing them, adding a server, giving them up.
//! * `sync`: sending what the user has changed, and reading what others have.
//! * `events`: what the interface shows and changes.
//! * `remind`: reminders.
//! * `invites`: invitations that came by mail.

mod events;
mod find;
mod invites;
mod remind;
mod sources;
mod sync;
#[cfg(test)]
mod tests;

pub(crate) use events::{delete, get, list as list_events, r#move, save, settle, undo};
pub(crate) use invites::{answered, place_of};
pub(crate) use sources::{
    add_server, connect, disconnect, list, look, oauth_start, sync_now, update, update_source,
};

use crate::session::Session;
use jiff::tz::TimeZone;
use pr_mime::calendar::CalendarFile;
use pr_store::EventTime;
use pr_types::api::CalendarAccess;
use pr_types::{AccountConfig, AccountId, ApiError, CalendarServer, CalendarSourceId};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::Notify;
use tokio::time::Instant;

/// What this part keeps in memory while the data is open.
#[derive(Default)]
pub(crate) struct Memory {
    states: Mutex<HashMap<CalendarSourceId, State>>,
    /// What has been found out about accounts whose calendars are not shown. Good as long as the settings
    /// of the account stay the same.
    found: Mutex<HashMap<AccountId, (AccountConfig, Found)>>,
    undo: Mutex<events::Undo>,
    /// Something is to be sent or read.
    due: Notify,
    /// Events have changed, so other reminders may be next.
    events_changed: Notify,
    /// Changes of events follow each other, since each is made from the last.
    changing: tokio::sync::Mutex<()>,
}

/// Where the calendars of an account are, and how to get there.
#[derive(Debug, Clone, PartialEq)]
struct Found {
    access: CalendarAccess,
    /// `None` where there is nothing.
    server: Option<CalendarServer>,
}

/// How a source is doing.
#[derive(Default)]
struct State {
    running: bool,
    /// Somebody has asked again meanwhile.
    again: bool,
    error: Option<ApiError>,
    failures: u32,
    /// `None`: at once.
    next: Option<Instant>,
    /// When it was read last.
    last: Option<Instant>,
    /// Calendars that the server did not mention, and since when. See `sync::doubted`.
    missing: HashMap<String, Instant>,
}

impl Memory {
    fn states(&self) -> MutexGuard<'_, HashMap<CalendarSourceId, State>> {
        self.states.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends and reads what there is, for this source.
    fn wake(&self, id: CalendarSourceId) {
        {
            let mut all = self.states();
            let state = all.entry(id).or_default();
            state.next = None;
            state.again |= state.running;
        }
        self.due.notify_one();
    }

    /// The user has changed something, and may go on doing so for a moment.
    fn wake_soon(&self, id: CalendarSourceId, pause: Duration) {
        {
            let mut all = self.states();
            let state = all.entry(id).or_default();
            state.next = Some(Instant::now() + pause);
            state.again |= state.running;
        }
        self.events_changed.notify_one();
        self.due.notify_one();
    }

    /// Somebody has come back to the program.
    pub fn attended(&self) {
        for state in self.states().values_mut() {
            if state.last.is_some_and(|l| l.elapsed() > sync::OLD) {
                state.next = None;
            }
        }
        self.due.notify_one();
    }

    /// Sends and reads everything, also for those that had to wait after an error.
    pub fn wake_all(&self) {
        for state in self.states().values_mut() {
            state.next = None;
            state.again |= state.running;
        }
        self.due.notify_one();
    }
}

/// Runs for as long as the session lasts.
pub(crate) async fn run(s: Arc<Session>) {
    tokio::join!(sync::run(&s), remind::run(&s));
}

/// Where the user is. Asked for each time, because laptops travel.
fn here() -> TimeZone {
    TimeZone::system()
}

fn time_of(file: &CalendarFile) -> EventTime {
    let span = file.span();
    EventTime {
        first: span.first,
        last: span.last,
        reminds: file.has_reminders(),
    }
}

/// The addresses of the user, to know who has invited whom.
async fn own_addresses(s: &Session) -> pr_types::Result<Vec<String>> {
    let accounts = s.store.accounts().await?;
    let identities = accounts.into_iter().flat_map(|a| a.identities);
    Ok(identities.map(|i| i.email).collect())
}
