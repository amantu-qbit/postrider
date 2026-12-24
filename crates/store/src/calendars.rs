//! Calendars and their events: what servers have, and what the user has made of it.
//!
//! An event is one text, a series with all that belongs to it. A row has up to three of them:
//!
//! * `theirs`: what the server had when we last heard of it, with its version. `NULL`: it has none.
//! * `mine`: how it is to look if the user has changed it. It is what everybody gets to see.
//! * `base`: what `mine` was made from. If `theirs` is another one by now, both have to be brought
//!   together before anything is sent.
//!
//! This crate does not look into the texts. Whoever writes one says when the event takes place.

use crate::accounts::was_deleted;
use crate::db::{Commit, Lane};
use crate::fault::Res;
use crate::{Store, portion};
use pr_types::{
    AccountId, ApiError, CalendarId, CalendarServer, CalendarSourceId, Error, EventId, KnownEvents,
    RemoteCalendar, Result, Timestamp,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::collections::HashSet;

/// Added to databases that had none of this.
pub(crate) const TABLES: &str = r"
CREATE TABLE calendar_source(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  -- NULL: a server that was added for its calendars alone.
  account_id INTEGER,
  -- `CalendarServer` as JSON.
  server TEXT NOT NULL,
  name TEXT NOT NULL,
  -- It does not use the sign-in of the account.
  own_sign_in INTEGER NOT NULL,
  -- The server that the password of the account belonged to when the user allowed it to go here.
  entered_for TEXT NOT NULL,
  last_sync INTEGER
) STRICT;
CREATE TABLE calendar(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  source_id INTEGER NOT NULL,
  remote_id TEXT NOT NULL,
  position INTEGER NOT NULL,
  name TEXT NOT NULL,
  color TEXT,
  -- What the user has chosen here instead.
  own_name TEXT,
  own_color TEXT,
  visible INTEGER NOT NULL DEFAULT 1,
  writable INTEGER NOT NULL,
  is_default INTEGER NOT NULL,
  -- The user wants new events here.
  chosen INTEGER NOT NULL DEFAULT 0,
  schedules INTEGER NOT NULL,
  -- Up to where it was read, and what the server said then about the whole.
  state TEXT,
  version TEXT,
  UNIQUE(source_id, remote_id)
) STRICT;
CREATE TABLE event(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  calendar_id INTEGER NOT NULL,
  -- NULL: the server has not confirmed it yet.
  remote_id TEXT,
  version TEXT,
  uid TEXT NOT NULL,
  theirs TEXT,
  mine TEXT,
  base TEXT,
  -- 0 as on the server, 1 to be written, 2 to be deleted, 3 the user has to choose.
  pending INTEGER NOT NULL DEFAULT 0,
  -- Goes up with every change, so that a late answer is not taken for one to the last.
  changed INTEGER NOT NULL DEFAULT 0,
  -- Only after this one has arrived, or an event that moves could be lost on the way.
  after_id INTEGER,
  attempts INTEGER NOT NULL DEFAULT 0,
  next_try INTEGER NOT NULL DEFAULT 0,
  error TEXT,
  -- Of the text that is shown: the time it covers. No `last`: it goes on for ever.
  first INTEGER NOT NULL,
  last INTEGER,
  reminds INTEGER NOT NULL
) STRICT;
CREATE UNIQUE INDEX event_remote ON event(calendar_id, remote_id) WHERE remote_id IS NOT NULL;
CREATE INDEX event_time ON event(calendar_id, first, last);
CREATE INDEX event_uid ON event(uid);
CREATE INDEX event_pending ON event(next_try) WHERE pending IN (1, 2);
";

/// Where calendars come from.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredSource {
    pub id: CalendarSourceId,
    /// `None` for a server that was added for its calendars alone.
    pub account_id: Option<AccountId>,
    pub server: CalendarServer,
    /// What the user calls it. Empty for those of accounts.
    pub name: String,
    /// It does not use the sign-in of the account.
    pub own_sign_in: bool,
    /// The host that the password of the account belonged to when these calendars were added.
    pub entered_for: String,
    pub last_sync: Option<Timestamp>,
}

/// A source that is to be added.
#[derive(Debug, Clone)]
pub struct NewSource {
    pub account_id: Option<AccountId>,
    pub server: CalendarServer,
    pub name: String,
    pub own_sign_in: bool,
    pub entered_for: String,
}

/// A calendar as it is shown.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredCalendar {
    pub id: CalendarId,
    pub source_id: CalendarSourceId,
    pub remote_id: String,
    pub name: String,
    /// `None` if neither the server nor the user has chosen one.
    pub color: Option<String>,
    pub visible: bool,
    pub writable: bool,
    /// New events go here. At most one is.
    pub is_default: bool,
    pub schedules: bool,
    pub state: Option<String>,
    pub version: Option<String>,
}

/// When an event takes place, for finding it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventTime {
    pub first: Timestamp,
    /// `None`: it goes on for ever.
    pub last: Option<Timestamp>,
    pub reminds: bool,
}

/// What is to happen to an event on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pending {
    Nothing,
    Save,
    Delete,
    /// The user has to choose first.
    Conflict,
}

/// An event with everything that is known about it.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredEvent {
    pub id: EventId,
    pub calendar_id: CalendarId,
    pub remote_id: Option<String>,
    pub version: Option<String>,
    pub uid: String,
    pub theirs: Option<String>,
    pub mine: Option<String>,
    pub base: Option<String>,
    pub pending: Pending,
    pub changed: i64,
    pub attempts: u32,
    /// Why the last attempt failed.
    pub error: Option<ApiError>,
}

impl StoredEvent {
    /// The text that is shown. Empty only if the row makes no sense.
    pub fn text(&self) -> &str {
        self.mine
            .as_deref()
            .or(self.theirs.as_deref())
            .unwrap_or("")
    }
}

/// An event as it is shown, for lists.
#[derive(Debug, Clone, PartialEq)]
pub struct ShownEvent {
    pub id: EventId,
    pub calendar_id: CalendarId,
    pub pending: Pending,
    pub text: String,
}

/// An event that a server has sent.
#[derive(Debug, Clone)]
pub struct ServerEvent {
    pub remote_id: String,
    pub version: Option<String>,
    pub uid: String,
    pub text: String,
    pub time: EventTime,
}

/// An event as the user wants it.
#[derive(Debug, Clone)]
pub struct WantedEvent {
    /// `None` for a new one. One that is gone comes back under its number.
    pub id: Option<EventId>,
    pub calendar_id: CalendarId,
    pub uid: String,
    pub text: String,
    pub time: EventTime,
}

/// What news from a server has done.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EventNews {
    /// Something looks different now.
    pub changed: bool,
    /// Events that were to be deleted here, but were changed elsewhere. They are back.
    pub kept: Vec<EventId>,
}

const SOURCE: &str = "id, account_id, server, name, own_sign_in, entered_for, last_sync";
const EVENT: &str = "id, calendar_id, remote_id, version, uid, theirs, mine, base, pending, changed, \
     attempts, error";

impl Store {
    /// In the order in which they were added.
    pub async fn calendar_sources(&self) -> Result<Vec<StoredSource>> {
        self.read(Lane::Urgent, |c| {
            let mut s =
                c.prepare_cached(&format!("SELECT {SOURCE} FROM calendar_source ORDER BY id"))?;
            let rows = s
                .query_map([], source)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            rows.into_iter().collect()
        })
        .await
    }

    /// One of them.
    pub async fn calendar_source(&self, id: CalendarSourceId) -> Result<StoredSource> {
        self.read(Lane::Urgent, move |c| {
            c.prepare_cached(&format!(
                "SELECT {SOURCE} FROM calendar_source WHERE id = ?1"
            ))?
            .query_row([id.0], source)
            .optional()?
            .ok_or_else(|| gone("These calendars are not shown any more"))?
        })
        .await
    }

    /// Adds a source with its calendars, so that there is never one without. An account has one at most.
    pub async fn add_calendar_source(
        &self,
        new: NewSource,
        calendars: Vec<RemoteCalendar>,
    ) -> Result<CalendarSourceId> {
        let server = serde_json::to_string(&new.server)?;
        let name = crate::text::one_line(&new.name, 200);
        let (account, own_sign_in, entered_for) =
            (new.account_id, new.own_sign_in, new.entered_for);
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            if let Some(account) = account {
                if w.boxes()?.account(account.0).is_none() {
                    return Err(gone("This account no longer exists").into());
                }
                let has_one = w
                    .conn
                    .prepare_cached("SELECT 1 FROM calendar_source WHERE account_id = ?1")?
                    .exists([account.0])?;
                if has_one {
                    let said = "The calendars of this account are shown already";
                    return Err(Error::invalid(said).into());
                }
            }
            w.conn.execute(
                "INSERT INTO calendar_source(account_id, server, name, own_sign_in, entered_for)
                 VALUES(?1, ?2, ?3, ?4, ?5)",
                params![account.map(|a| a.0), server, name, own_sign_in, entered_for],
            )?;
            let id = CalendarSourceId(w.conn.last_insert_rowid());
            reconcile(w.conn, id, &calendars)?;
            Ok(id)
        })
        .await
    }

    pub async fn rename_calendar_source(&self, id: CalendarSourceId, name: &str) -> Result<()> {
        let name = crate::text::one_line(name, 200);
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            w.conn.execute(
                "UPDATE calendar_source SET name = ?2 WHERE id = ?1",
                params![id.0, name],
            )?;
            Ok(())
        })
        .await
    }

    /// Forgets a source, its calendars and everything in them, changes that have not arrived included.
    pub async fn remove_calendar_source(&self, id: CalendarSourceId) -> Result<()> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            remove_source(w.conn, id.0)
        })
        .await
    }

    pub async fn calendar_source_synced(&self, id: CalendarSourceId) -> Result<()> {
        let now = self.now();
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            w.conn.execute(
                "UPDATE calendar_source SET last_sync = ?2 WHERE id = ?1",
                params![id.0, now],
            )?;
            Ok(())
        })
        .await
    }

    /// By source, and there in the order of the server.
    pub async fn calendars(&self) -> Result<Vec<StoredCalendar>> {
        self.read(Lane::Urgent, calendars).await
    }

    /// Brings the calendars of a source to what the server says. Returns whether anything looks different.
    pub async fn reconcile_calendars(
        &self,
        source: CalendarSourceId,
        calendars: Vec<RemoteCalendar>,
    ) -> Result<bool> {
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            let is_there = w
                .conn
                .prepare_cached("SELECT 1 FROM calendar_source WHERE id = ?1")?
                .exists([source.0])?;
            if !is_there {
                return Ok(false);
            }
            reconcile(w.conn, source, &calendars)
        })
        .await
    }

    /// What the user has chosen for a calendar. `None` leaves it as it is.
    pub async fn update_calendar(
        &self,
        id: CalendarId,
        name: Option<String>,
        color: Option<String>,
        visible: Option<bool>,
        is_default: bool,
    ) -> Result<()> {
        let name = name.map(|n| crate::text::one_line(&n, 200));
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            // An empty name is that of the server.
            let n = w.conn.execute(
                "UPDATE calendar SET
                   own_name = CASE WHEN ?2 IS NULL THEN own_name ELSE nullif(?2, '') END,
                   own_color = coalesce(?3, own_color),
                   visible = coalesce(?4, visible)
                 WHERE id = ?1",
                params![id.0, name, color, visible],
            )?;
            if n == 0 {
                return Err(gone("This calendar no longer exists").into());
            }
            if is_default {
                w.conn
                    .execute("UPDATE calendar SET chosen = (id = ?1)", [id.0])?;
            }
            Ok(())
        })
        .await
    }

    /// The versions of all events that came from the server.
    pub async fn known_events(&self, calendar: CalendarId) -> Result<KnownEvents> {
        self.read(Lane::Normal, move |c| {
            let mut s = c.prepare_cached(
                "SELECT remote_id, version FROM event
                 WHERE calendar_id = ?1 AND remote_id IS NOT NULL",
            )?;
            let all = s.query_map([calendar.0], |r| Ok((r.get(0)?, r.get(1)?)))?;
            Ok(all.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Those that may take place between these two, in no special order. At most `limit`.
    pub async fn events_between(
        &self,
        from: Timestamp,
        until: Timestamp,
        only_reminding: bool,
        limit: u32,
    ) -> Result<Vec<ShownEvent>> {
        self.read(Lane::Urgent, move |c| {
            let mut s = c.prepare_cached(
                "SELECT e.id, e.calendar_id, e.pending, coalesce(e.mine, e.theirs)
                 FROM calendar c JOIN event e ON e.calendar_id = c.id
                 WHERE c.visible AND e.first < ?2 AND (e.last IS NULL OR e.last >= ?1)
                   AND e.pending <> 2 AND (NOT ?3 OR e.reminds)
                 LIMIT ?4",
            )?;
            let all = s.query_map(params![from, until, only_reminding, limit], |r| {
                Ok(ShownEvent {
                    id: EventId(r.get(0)?),
                    calendar_id: CalendarId(r.get(1)?),
                    pending: pending(r.get(2)?),
                    text: r.get(3)?,
                })
            })?;
            Ok(all.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// One event, also if it is to be deleted.
    pub async fn event(&self, id: EventId) -> Result<StoredEvent> {
        self.read(Lane::Urgent, move |c| {
            find_event(c, id)?.ok_or_else(|| gone("This event no longer exists").into())
        })
        .await
    }

    /// The same event may be in several calendars.
    pub async fn events_with_uid(&self, uid: &str) -> Result<Vec<StoredEvent>> {
        let uid = uid.to_owned();
        self.read(Lane::Urgent, move |c| {
            let mut s = c.prepare_cached(&format!(
                "SELECT {EVENT} FROM event WHERE uid = ?1 AND pending <> 2 ORDER BY id"
            ))?;
            Ok(s.query_map([uid], event)?
                .collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Writes down what the user wants, to be sent later. The first text of a change is what it is
    /// compared with. Returns the number of the event.
    pub async fn save_event(&self, wanted: WantedEvent) -> Result<EventId> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            save(w.conn, &wanted)
        })
        .await
    }

    /// Moves an event to another calendar. That is a new one there, and the old one is deleted when it has
    /// arrived. Returns the number of the new one.
    pub async fn move_event(&self, id: EventId, wanted: WantedEvent) -> Result<EventId> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let new = save(w.conn, &WantedEvent { id: None, ..wanted })?;
            delete(w.conn, id, Some(new))?;
            Ok(new)
        })
        .await
    }

    /// Deletes an event here, and later on the server.
    pub async fn delete_event(&self, id: EventId) -> Result<()> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            delete(w.conn, id, None)
        })
        .await
    }

    /// Those with a change that can be sent now, oldest first.
    pub async fn events_to_send(&self, source: CalendarSourceId) -> Result<Vec<StoredEvent>> {
        let now = self.now();
        self.read(Lane::Normal, move |c| {
            let mut s = c.prepare_cached(&format!(
                "SELECT {EVENT} FROM event
                 WHERE pending IN (1, 2) AND next_try <= ?2
                   AND calendar_id IN (SELECT id FROM calendar WHERE source_id = ?1)
                   AND NOT EXISTS (SELECT 1 FROM event a WHERE a.id = event.after_id AND a.theirs IS NULL)
                 ORDER BY id LIMIT 200"
            ))?;
            let all = s.query_map(params![source.0, now], event)?;
            Ok(all.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Those of a calendar that are not on the server as they are shown, also if they have to wait.
    pub async fn unsent_events(&self, calendar: CalendarId) -> Result<Vec<StoredEvent>> {
        self.read(Lane::Normal, move |c| {
            let mut s = c.prepare_cached(&format!(
                "SELECT {EVENT} FROM event WHERE calendar_id = ?1 AND pending IN (1, 3) ORDER BY id"
            ))?;
            let all = s.query_map([calendar.0], event)?;
            Ok(all.collect::<rusqlite::Result<_>>()?)
        })
        .await
    }

    /// Whether some change has not arrived yet, for whatever reason.
    pub async fn has_events_to_send(&self, source: CalendarSourceId) -> Result<bool> {
        self.read(Lane::Normal, move |c| {
            Ok(c.prepare_cached(
                "SELECT 1 FROM event WHERE pending IN (1, 2)
                 AND calendar_id IN (SELECT id FROM calendar WHERE source_id = ?1)",
            )?
            .exists([source.0])?)
        })
        .await
    }

    /// The server has taken an event as `text`. If the user has changed it again meanwhile, that is still
    /// to be sent.
    pub async fn event_arrived(
        &self,
        id: EventId,
        changed: i64,
        remote_id: String,
        version: Option<String>,
        text: String,
    ) -> Result<()> {
        self.write(Lane::Normal, Commit::Durable, move |w| {
            // News may have brought it under this name already.
            w.conn.execute(
                "DELETE FROM event WHERE remote_id = ?2 AND id <> ?1
                 AND calendar_id = (SELECT calendar_id FROM event WHERE id = ?1)",
                params![id.0, remote_id],
            )?;
            w.conn.execute(
                "UPDATE event SET remote_id = ?3, version = ?4, theirs = ?5, attempts = 0, error = NULL,
                   base = CASE WHEN changed = ?2 THEN NULL ELSE ?5 END,
                   mine = CASE WHEN changed = ?2 THEN NULL ELSE mine END,
                   pending = CASE WHEN changed = ?2 THEN 0 ELSE pending END
                 WHERE id = ?1",
                params![id.0, changed, remote_id, version, text],
            )?;
            Ok(())
        })
        .await
    }

    /// The server has deleted an event, or never had it.
    pub async fn event_deleted(&self, id: EventId) -> Result<()> {
        self.write(Lane::Normal, Commit::Durable, move |w| {
            w.conn
                .execute("DELETE FROM event WHERE id = ?1 AND pending = 2", [id.0])?;
            // The user wants it back, and was quicker than the answer.
            w.conn.execute(
                "UPDATE event SET remote_id = NULL, version = NULL, theirs = NULL, base = NULL WHERE id = ?1",
                [id.0],
            )?;
            Ok(())
        })
        .await
    }

    /// An attempt has failed, and there will be another one in `wait` seconds.
    pub async fn event_delayed(&self, id: EventId, error: &ApiError, wait: i64) -> Result<()> {
        let error = serde_json::to_string(error)?;
        let at = self.now().saturating_add(wait);
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            w.conn.execute(
                "UPDATE event SET attempts = attempts + 1, next_try = ?2, error = ?3 WHERE id = ?1",
                params![id.0, at, error],
            )?;
            Ok(())
        })
        .await
    }

    /// Takes back what the user wanted, because the server does not. Whether there was anything to take
    /// back: not if it has been changed again meanwhile.
    pub async fn event_refused(
        &self,
        id: EventId,
        changed: i64,
        time: Option<EventTime>,
    ) -> Result<bool> {
        self.write(Lane::Normal, Commit::Durable, move |w| {
            let is_same = w
                .conn
                .prepare_cached(
                    "SELECT 1 FROM event WHERE id = ?1 AND changed = ?2 AND pending <> 0",
                )?
                .exists(params![id.0, changed])?;
            if is_same {
                give_up(w.conn, id, time)?;
            }
            Ok(is_same)
        })
        .await
    }

    /// Both changes are in `text` now, which was made from what the server has.
    pub async fn event_merged(
        &self,
        id: EventId,
        changed: i64,
        text: String,
        time: EventTime,
    ) -> Result<bool> {
        self.write(Lane::Normal, Commit::Durable, move |w| {
            let n = w.conn.execute(
                "UPDATE event SET mine = ?3, base = theirs, pending = 1, next_try = 0,
                   first = ?4, last = ?5, reminds = ?6
                 WHERE id = ?1 AND changed = ?2 AND pending IN (1, 3)",
                params![id.0, changed, text, time.first, time.last, time.reminds],
            )?;
            Ok(n > 0)
        })
        .await
    }

    /// The user has to choose between the two.
    pub async fn event_clashes(&self, id: EventId, changed: i64) -> Result<bool> {
        self.write(Lane::Normal, Commit::Durable, move |w| {
            let n = w.conn.execute(
                "UPDATE event SET pending = 3 WHERE id = ?1 AND changed = ?2 AND pending = 1",
                params![id.0, changed],
            )?;
            Ok(n > 0)
        })
        .await
    }

    /// The user has chosen. `theirs`: when the version of the server takes place, if that is the one.
    pub async fn settle_event(
        &self,
        id: EventId,
        keep_mine: bool,
        theirs: Option<EventTime>,
    ) -> Result<()> {
        self.write(Lane::Urgent, Commit::Durable, move |w| {
            let event = find_event(w.conn, id)?
                .filter(|e| e.pending == Pending::Conflict)
                .ok_or_else(|| Error::not_found("There is nothing to choose any more"))?;
            if !keep_mine {
                return give_up(w.conn, event.id, theirs);
            }
            // Where the server has none any more, it is a new one.
            w.conn.execute(
                "UPDATE event SET pending = 1, base = theirs, changed = changed + 1, next_try = 0,
                   attempts = 0, error = NULL
                 WHERE id = ?1",
                [id.0],
            )?;
            Ok(())
        })
        .await
    }

    /// Takes over what a server has sent. `all`: everything it has, so that the rest is gone. `state` is
    /// stored if there is one, with `version` for the whole calendar.
    pub async fn apply_events(
        &self,
        calendar: CalendarId,
        changed: Vec<ServerEvent>,
        removed: Vec<String>,
        all: Option<Vec<String>>,
        state: Option<(String, Option<String>)>,
    ) -> Result<EventNews> {
        let mut news = EventNews::default();
        let mut add = |n: EventNews| {
            news.changed |= n.changed;
            news.kept.extend(n.kept);
        };
        // Deleted and made again under the same name: some servers mention both.
        let there: HashSet<&str> = changed.iter().map(|e| e.remote_id.as_str()).collect();
        let mut removed = removed;
        removed.retain(|id| !there.contains(id.as_str()));
        let size = portion(200);
        let mut changed = changed.into_iter().peekable();
        while changed.peek().is_some() {
            let some: Vec<_> = changed.by_ref().take(size).collect();
            let n = self
                .write(Lane::Normal, Commit::Alone, move |w| {
                    let mut news = EventNews::default();
                    // The calendar may have been given up while the server was answering.
                    if has_calendar(w.conn, calendar)? {
                        for e in some {
                            take_over(w.conn, calendar, &e, &mut news)?;
                        }
                    }
                    Ok(news)
                })
                .await?;
            add(n);
        }
        let n = self
            .write(Lane::Normal, Commit::Alone, move |w| {
                let mut news = EventNews::default();
                if !has_calendar(w.conn, calendar)? {
                    return Ok(news);
                }
                for remote_id in &removed {
                    lose(w.conn, calendar, remote_id, &mut news)?;
                }
                if let Some(all) = &all {
                    let there: HashSet<&str> = all.iter().map(String::as_str).collect();
                    let mut s = w.conn.prepare_cached(
                        "SELECT remote_id FROM event WHERE calendar_id = ?1 AND remote_id IS NOT NULL",
                    )?;
                    let known = s
                        .query_map([calendar.0], |r| r.get::<_, String>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    for remote_id in known.iter().filter(|k| !there.contains(k.as_str())) {
                        lose(w.conn, calendar, remote_id, &mut news)?;
                    }
                }
                if let Some((state, version)) = &state {
                    w.conn.execute(
                        "UPDATE calendar SET state = ?2, version = ?3 WHERE id = ?1",
                        params![calendar.0, state, version],
                    )?;
                }
                Ok(news)
            })
            .await?;
        add(n);
        Ok(news)
    }

    /// The next reading of this calendar begins from scratch.
    pub async fn forget_calendar_state(&self, calendar: CalendarId) -> Result<()> {
        self.write(Lane::Normal, Commit::Grouped, move |w| {
            w.conn.execute(
                "UPDATE calendar SET state = NULL, version = NULL WHERE id = ?1",
                [calendar.0],
            )?;
            Ok(())
        })
        .await
    }

    /// When the next change is due that had to wait. `None` if there is none.
    pub async fn next_event_try(&self) -> Result<Option<Timestamp>> {
        self.read(Lane::Normal, |c| {
            Ok(
                c.prepare_cached("SELECT min(next_try) FROM event WHERE pending IN (1, 2)")?
                    .query_row([], |r| r.get(0))?,
            )
        })
        .await
    }

    /// Everything that had to wait may be tried now.
    pub async fn hurry_events(&self) -> Result<()> {
        self.write(Lane::Normal, Commit::Grouped, |w| {
            w.conn
                .execute("UPDATE event SET next_try = 0 WHERE next_try > 0", [])?;
            Ok(())
        })
        .await
    }
}

fn gone(what: &str) -> Error {
    Error::not_found(what)
}

fn source(r: &Row<'_>) -> rusqlite::Result<Res<StoredSource>> {
    let server: String = r.get(2)?;
    let rest = (
        r.get(0)?,
        r.get::<_, Option<i64>>(1)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
    );
    let (id, account, name, own_sign_in, entered_for, last_sync) = rest;
    Ok(serde_json::from_str(&server)
        .map(|server| StoredSource {
            id: CalendarSourceId(id),
            account_id: account.map(AccountId),
            server,
            name,
            own_sign_in,
            entered_for,
            last_sync,
        })
        .map_err(Into::into))
}

fn event(r: &Row<'_>) -> rusqlite::Result<StoredEvent> {
    Ok(StoredEvent {
        id: EventId(r.get(0)?),
        calendar_id: CalendarId(r.get(1)?),
        remote_id: r.get(2)?,
        version: r.get(3)?,
        uid: r.get(4)?,
        theirs: r.get(5)?,
        mine: r.get(6)?,
        base: r.get(7)?,
        pending: pending(r.get(8)?),
        changed: r.get(9)?,
        attempts: r.get(10)?,
        error: r
            .get::<_, Option<String>>(11)?
            .and_then(|e| serde_json::from_str(&e).ok()),
    })
}

fn pending(n: i64) -> Pending {
    match n {
        0 => Pending::Nothing,
        1 => Pending::Save,
        2 => Pending::Delete,
        _ => Pending::Conflict,
    }
}

fn find_event(c: &Connection, id: EventId) -> Res<Option<StoredEvent>> {
    Ok(
        c.prepare_cached(&format!("SELECT {EVENT} FROM event WHERE id = ?1"))?
            .query_row([id.0], event)
            .optional()?,
    )
}

fn has_calendar(c: &Connection, id: CalendarId) -> Res<bool> {
    Ok(c.prepare_cached("SELECT 1 FROM calendar WHERE id = ?1")?
        .exists([id.0])?)
}

fn calendars(c: &Connection) -> Res<Vec<StoredCalendar>> {
    let mut s = c.prepare_cached(
        "SELECT id, source_id, remote_id, coalesce(own_name, name), coalesce(own_color, color), visible,
           writable, is_default, chosen, schedules, state, version
         FROM calendar ORDER BY source_id, position, id",
    )?;
    let mut ranks = Vec::new();
    let mut all = s
        .query_map([], |r| {
            // The choice of the user, then that of a server, then the first that will do.
            let (server, user): (bool, bool) = (r.get(7)?, r.get(8)?);
            ranks.push(if user { 0 } else { u8::from(!server) + 1 });
            Ok(StoredCalendar {
                id: CalendarId(r.get(0)?),
                source_id: CalendarSourceId(r.get(1)?),
                remote_id: r.get(2)?,
                name: r.get(3)?,
                color: r.get(4)?,
                visible: r.get(5)?,
                writable: r.get(6)?,
                is_default: false,
                schedules: r.get(9)?,
                state: r.get(10)?,
                version: r.get(11)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let best = all
        .iter_mut()
        .zip(ranks)
        .filter(|(c, _)| c.writable)
        .min_by_key(|(_, rank)| *rank);
    if let Some((c, _)) = best {
        c.is_default = true;
    }
    Ok(all)
}

fn reconcile(c: &Connection, source: CalendarSourceId, now: &[RemoteCalendar]) -> Res<bool> {
    let mut changed = false;
    let mut s = c.prepare_cached("SELECT id, remote_id FROM calendar WHERE source_id = ?1")?;
    let known = s
        .query_map([source.0], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, remote_id) in &known {
        if !now.iter().any(|n| n.remote_id == *remote_id) {
            come_back(c, "calendar_id = ?1", *id)?;
            c.execute("DELETE FROM event WHERE calendar_id = ?1", [id])?;
            c.execute("DELETE FROM calendar WHERE id = ?1", [id])?;
            changed = true;
        }
    }
    for (position, n) in (0_i64..).zip(now) {
        let name = crate::text::one_line(&n.name, 200);
        let row = params![
            source.0,
            n.remote_id,
            position,
            name,
            n.color,
            n.writable,
            n.is_default,
            n.schedules
        ];
        // Only what is different counts as a change.
        changed |= c
            .prepare_cached(
                "INSERT INTO calendar(source_id, remote_id, position, name, color, writable, is_default,
                   schedules)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(source_id, remote_id) DO UPDATE SET position = ?3, name = ?4, color = ?5,
                   writable = ?6, is_default = ?7, schedules = ?8
                 WHERE (position, name, color, writable, is_default, schedules)
                   IS NOT (?3, ?4, ?5, ?6, ?7, ?8)",
            )?
            .execute(row)?
            > 0;
    }
    Ok(changed)
}

fn save(c: &Connection, e: &WantedEvent) -> Res<EventId> {
    let writable: Option<bool> = c
        .prepare_cached("SELECT writable FROM calendar WHERE id = ?1")?
        .query_row([e.calendar_id.0], |r| r.get(0))
        .optional()?;
    match writable {
        None => return Err(gone("This calendar no longer exists").into()),
        Some(false) => {
            return Err(Error::permission("This calendar can only be read").into());
        }
        Some(true) => {}
    }
    let t = e.time;
    if let Some(id) = e.id {
        // Back to what the server has is nothing to send, unless something is on its way already.
        let n = c
            .prepare_cached(
                "UPDATE event SET mine = ?2, base = CASE WHEN pending IN (0, 2) THEN theirs ELSE base END,
                   pending = 1, changed = changed + 1, attempts = 0, next_try = 0, error = NULL,
                   after_id = NULL, first = ?3, last = ?4, reminds = ?5
                 WHERE id = ?1",
            )?
            .execute(params![id.0, e.text, t.first, t.last, t.reminds])?;
        if n > 0 {
            return Ok(id);
        }
        if !was_deleted(c, "event", id.0)? {
            return Err(gone("This event no longer exists").into());
        }
    }
    c.prepare_cached(
        "INSERT INTO event(id, calendar_id, uid, mine, pending, changed, first, last, reminds)
         VALUES(?1, ?2, ?3, ?4, 1, 1, ?5, ?6, ?7)",
    )?
    .execute(params![
        e.id.map(|i| i.0),
        e.calendar_id.0,
        e.uid,
        e.text,
        t.first,
        t.last,
        t.reminds
    ])?;
    Ok(EventId(c.last_insert_rowid()))
}

fn delete(c: &Connection, id: EventId, after: Option<EventId>) -> Res<()> {
    let n = c.execute(
        "UPDATE event SET base = CASE WHEN pending IN (0, 2) THEN theirs ELSE base END, pending = 2,
           changed = changed + 1, attempts = 0, next_try = 0, error = NULL, after_id = ?2
         WHERE id = ?1",
        params![id.0, after.map(|a| a.0)],
    )?;
    if n == 0 {
        return Err(gone("This event no longer exists").into());
    }
    Ok(())
}

/// Those that were to move into one of `events` stay where they are, since that one will never arrive.
/// Without this they would be deleted there, and be nowhere.
fn come_back(c: &Connection, events: &str, id: i64) -> Res<()> {
    c.execute(
        &format!(
            "UPDATE event SET pending = mine IS NOT NULL, base = iif(mine IS NULL, NULL, base),
               changed = changed + 1, attempts = 0, next_try = 0, error = NULL, after_id = NULL
             WHERE pending = 2 AND after_id IN
               (SELECT id FROM event WHERE {events} AND theirs IS NULL AND pending <> 2)"
        ),
        [id],
    )?;
    Ok(())
}

/// Back to what the server has.
fn give_up(c: &Connection, id: EventId, time: Option<EventTime>) -> Res<()> {
    come_back(c, "id = ?1", id.0)?;
    c.execute("DELETE FROM event WHERE id = ?1 AND theirs IS NULL", [id.0])?;
    c.execute(
        "UPDATE event SET mine = NULL, base = NULL, pending = 0, attempts = 0, error = NULL, next_try = 0,
           after_id = NULL, changed = changed + 1
         WHERE id = ?1",
        [id.0],
    )?;
    if let Some(t) = time {
        c.execute(
            "UPDATE event SET first = ?2, last = ?3, reminds = ?4 WHERE id = ?1",
            params![id.0, t.first, t.last, t.reminds],
        )?;
    }
    Ok(())
}

fn take_over(
    c: &Connection,
    calendar: CalendarId,
    e: &ServerEvent,
    news: &mut EventNews,
) -> Res<()> {
    let t = e.time;
    let known = c
        .prepare_cached(&format!(
            "SELECT {EVENT} FROM event WHERE calendar_id = ?1 AND remote_id = ?2"
        ))?
        .query_row(params![calendar.0, e.remote_id], event)
        .optional()?;
    // One whose arrival we have not heard of.
    let known = match known {
        Some(known) => Some(known),
        None if e.uid.is_empty() => None,
        None => c
            .prepare_cached(&format!(
                "SELECT {EVENT} FROM event
                 WHERE calendar_id = ?1 AND uid = ?2 AND remote_id IS NULL AND pending <> 0 LIMIT 1"
            ))?
            .query_row(params![calendar.0, e.uid], event)
            .optional()?,
    };
    let Some(known) = known else {
        c.prepare_cached(
            "INSERT INTO event(calendar_id, remote_id, version, uid, theirs, first, last, reminds)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?
        .execute(params![
            calendar.0,
            e.remote_id,
            e.version,
            e.uid,
            e.text,
            t.first,
            t.last,
            t.reminds
        ])?;
        news.changed = true;
        return Ok(());
    };
    let is_new = known.theirs.as_deref() != Some(e.text.as_str());
    c.prepare_cached(
        "UPDATE event SET remote_id = ?2, version = ?3, theirs = ?4, uid = ?5 WHERE id = ?1",
    )?
    .execute(params![known.id.0, e.remote_id, e.version, e.text, e.uid])?;
    // Whoever deletes something has seen another one. Without a text of the server before, it is our own.
    let is_kept = known.pending == Pending::Delete && known.base.is_some() && is_new;
    if is_kept {
        news.kept.push(known.id);
    }
    if is_kept || known.pending == Pending::Nothing {
        give_up(c, known.id, Some(t))?;
        news.changed |= is_new || is_kept;
    }
    Ok(())
}

/// The server does not have it any more.
fn lose(c: &Connection, calendar: CalendarId, remote_id: &str, news: &mut EventNews) -> Res<()> {
    let n = c
        .prepare_cached(
            "DELETE FROM event WHERE calendar_id = ?1 AND remote_id = ?2 AND pending IN (0, 2)",
        )?
        .execute(params![calendar.0, remote_id])?;
    news.changed |= n > 0;
    // What the user has changed is not lost with it.
    c.prepare_cached(
        "UPDATE event SET remote_id = NULL, version = NULL, theirs = NULL
         WHERE calendar_id = ?1 AND remote_id = ?2",
    )?
    .execute(params![calendar.0, remote_id])?;
    Ok(())
}

fn remove_source(c: &Connection, id: i64) -> Res<()> {
    let own = "calendar_id IN (SELECT id FROM calendar WHERE source_id = ?1)";
    come_back(c, own, id)?;
    for sql in [
        "DELETE FROM event WHERE calendar_id IN (SELECT id FROM calendar WHERE source_id = ?1)",
        "DELETE FROM calendar WHERE source_id = ?1",
        "DELETE FROM calendar_source WHERE id = ?1",
    ] {
        c.execute(sql, [id])?;
    }
    Ok(())
}

/// Forgets the calendars of an account.
pub(crate) fn remove_of_account(c: &Connection, account: AccountId) -> Res<()> {
    let ids = c
        .prepare_cached("SELECT id FROM calendar_source WHERE account_id = ?1")?
        .query_map([account.0], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<i64>>>()?;
    ids.into_iter().try_for_each(|id| remove_source(c, id))
}

/// The addresses of all calendar servers.
pub(crate) fn addresses(c: &Connection) -> Res<Vec<String>> {
    let all = c
        .prepare_cached("SELECT server FROM calendar_source")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::new();
    for server in all {
        match serde_json::from_str(&server)? {
            CalendarServer::CalDav { url, .. }
            | CalendarServer::Jmap {
                session_url: url, ..
            } => out.push(url),
            CalendarServer::Graph => {}
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
