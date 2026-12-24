//! Keeping calendars in step with their servers.
//!
//! Each source has one task at a time. It sends what the user has changed, reads what is new, and then
//! sends what was waiting for the news. In between it sleeps until something is due.

use super::{State, find, here, own_addresses, time_of};
use crate::compute::compute;
use crate::session::Session;
use crate::setup::{certificates, servers};
use jiff::tz::TimeZone;
use pr_mime::calendar::{CalendarFile, Merged};
use pr_store::{Pending, ServerEvent, StoredCalendar, StoredEvent, StoredSource};
use pr_types::api::AppEvent;
use pr_types::{
    ApiError, CalendarProvider, Error, ErrorKind, EventBody, EventChange, RemoteCalendar,
    RemoteEvent, Result,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{Instant, sleep_until};

const POLL: Duration = Duration::from_secs(5 * 60);
/// Whoever comes back sees nothing older than this for long.
pub(super) const OLD: Duration = Duration::from_secs(60);
/// After an error; doubled each time.
const RETRY: Duration = Duration::from_secs(60);
const RETRY_LONGEST: Duration = Duration::from_secs(60 * 60);
/// How long a server has to go on not mentioning a calendar, if a lot would be lost with it.
const DOUBT: Duration = Duration::from_secs(9 * 60);
/// The same for a single event, in seconds.
const WAIT: i64 = 30;
const WAIT_LONGEST: i64 = 60 * 60;
/// An event that causes an error we do not understand is given up after so many attempts.
const MAX_ATTEMPTS: u32 = 8;
/// Others may change an event as fast as we do.
const MAX_ROUNDS: u32 = 4;
/// Portions of one calendar. More than that is a server that does not come to an end.
const MAX_PORTIONS: u32 = 10_000;

pub(super) async fn run(s: &Arc<Session>) {
    loop {
        let due = s.calendar.due.notified();
        let next = match begin(s).await {
            Ok(next) => next,
            Err(error) => {
                tracing::warn!(%error, "the calendars could not be read from the store");
                Some(Instant::now() + s.pace(RETRY))
            }
        };
        let far = Instant::now() + Duration::from_secs(24 * 60 * 60);
        tokio::select! {
            () = due => {}
            () = sleep_until(next.unwrap_or(far)) => {}
        }
    }
}

/// Begins with every source that is due. Returns when the next one is.
async fn begin(s: &Arc<Session>) -> Result<Option<Instant>> {
    let sources = s.store.calendar_sources().await?;
    let now = Instant::now();
    let mut next: Option<Instant> = None;
    let mut started = false;
    let mut all = s.calendar.states();
    all.retain(|id, state| state.running || sources.iter().any(|c| c.id == *id));
    for source in sources {
        let state = all.entry(source.id).or_default();
        if state.running {
            continue;
        }
        if let Some(at) = state.next.filter(|at| *at > now) {
            next = Some(next.map_or(at, |n| n.min(at)));
            continue;
        }
        state.running = true;
        started = true;
        let me = s.clone();
        s.tasks.spawn(async move { one(&me, source).await });
    }
    drop(all);
    if started {
        s.send(AppEvent::CalendarsChanged);
    }
    Ok(next)
}

async fn one(s: &Arc<Session>, source: StoredSource) {
    let result = pass(s, &source).await;
    let error = match result {
        Ok(()) => None,
        Err(e) => {
            tracing::info!(error = %e, "calendars could not be brought up to date");
            let endpoint = servers::of_calendars(&source.server);
            Some(certificates::judge(s, &s.net(), endpoint.as_ref(), e).await)
        }
    };
    // Changes that had to wait may be due before the next reading.
    let next_try = s.store.next_event_try().await.ok().flatten();
    let waits = next_try
        .map(|at| at.saturating_sub(s.now()))
        .filter(|w| *w > 0);
    let waits = waits
        .and_then(|w| u64::try_from(w).ok())
        .map(Duration::from_secs);
    {
        let mut all = s.calendar.states();
        let Some(state) = all.get_mut(&source.id) else {
            return;
        };
        finish(state, error, waits, |d| s.pace(d));
    }
    s.calendar.due.notify_one();
    s.send(AppEvent::CalendarsChanged);
}

/// Leaves in `doubted` what has been missing for less than `long`.
fn doubt(
    missing: &mut HashMap<String, Instant>,
    doubted: &mut Vec<RemoteCalendar>,
    now: Instant,
    long: Duration,
) {
    missing.retain(|id, _| doubted.iter().any(|c| c.remote_id == *id));
    doubted.retain(|c| {
        let since = *missing.entry(c.remote_id.clone()).or_insert(now);
        now.duration_since(since) < long
    });
}

fn finish(
    state: &mut State,
    error: Option<Error>,
    waits: Option<Duration>,
    pace: impl Fn(Duration) -> Duration,
) {
    let now = Instant::now();
    let rest = match &error {
        None => {
            state.failures = 0;
            POLL.min(waits.unwrap_or(POLL))
        }
        Some(e) => {
            state.failures = state.failures.saturating_add(1);
            let wait = match e.kind.needs_user() {
                true => RETRY_LONGEST,
                false => RETRY.saturating_mul(1 << (state.failures - 1).min(6)),
            };
            wait.min(RETRY_LONGEST)
                .max(e.retry_after.unwrap_or_default())
        }
    };
    state.running = false;
    state.last = Some(now);
    state.error = error.map(ApiError::from);
    if std::mem::take(&mut state.again) {
        // Keeps the pause that somebody has asked for meanwhile.
        state.next = state.next.filter(|at| *at > now);
    } else {
        state.next = Some(now + pace(rest));
    }
}

async fn pass(s: &Arc<Session>, source: &StoredSource) -> Result<()> {
    let provider = find::provider_of(s, source).await?;
    let own = own_addresses(s).await?;
    let work = Work {
        s,
        source,
        provider: &*provider,
        own,
        here: here(),
    };
    work.send(false).await?;
    let mut calendars = provider.calendars().await?;
    // What the server says about each of them as a whole, before anything is read.
    let seen: HashMap<_, _> = calendars
        .iter()
        .filter_map(|c| Some((c.remote_id.clone(), c.version.clone()?)))
        .collect();
    let doubted = work.doubted(&calendars).await?;
    let kept: HashSet<_> = doubted.iter().map(|c| c.remote_id.clone()).collect();
    calendars.extend(doubted);
    let lost = work.lost_with(&calendars).await?;
    if s.store.reconcile_calendars(source.id, calendars).await? {
        s.send(AppEvent::CalendarsChanged);
        s.send(AppEvent::EventsChanged);
    }
    for title in lost {
        s.send(AppEvent::EventFailed {
            title,
            error: Error::not_found("This calendar no longer exists").into(),
        });
    }
    work.read(&seen, &kept).await?;
    work.send(true).await?;
    s.store.calendar_source_synced(source.id).await
}

struct Work<'a> {
    s: &'a Arc<Session>,
    source: &'a StoredSource,
    provider: &'a dyn CalendarProvider,
    own: Vec<String>,
    here: TimeZone,
}

/// What is to be done with an event after an attempt.
enum Next {
    Done,
    /// The server had something else. Look at it again.
    Again,
}

impl Work<'_> {
    // ── Sending ──

    /// `read`: everything the server has is known, as far as somebody can know that.
    async fn send(&self, read: bool) -> Result<()> {
        let mut seen = HashSet::new();
        loop {
            let calendars = self.s.store.calendars().await?;
            let mut all = self.s.store.events_to_send(self.source.id).await?;
            // Once for each version, whatever comes of it.
            all.retain(|e| seen.insert((e.id, e.changed)));
            if all.is_empty() {
                return Ok(());
            }
            for event in all {
                let calendar = calendars.iter().find(|c| c.id == event.calendar_id);
                if let Some(calendar) = calendar {
                    self.settle(calendar, event, read).await?;
                }
            }
        }
    }

    /// Brings one change to the server. An error means that nothing else will work either.
    async fn settle(
        &self,
        calendar: &StoredCalendar,
        event: StoredEvent,
        read: bool,
    ) -> Result<()> {
        let id = event.id;
        let mut event = event;
        for _ in 0..MAX_ROUNDS {
            let attempt = match event.pending {
                Pending::Save => self.save(calendar, &event).await,
                Pending::Delete => self.delete(calendar, &event, read).await,
                Pending::Nothing | Pending::Conflict => return Ok(()),
            };
            match attempt {
                Ok(Next::Done) => return Ok(()),
                Ok(Next::Again) => {}
                Err(e) => return self.failed(&event, e).await,
            }
            event = match self.s.store.event(id).await {
                Ok(event) => event,
                Err(e) if e.kind == ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e),
            };
        }
        let error = Error::new(ErrorKind::Conflict, "The event is being changed elsewhere");
        self.s.store.event_delayed(id, &error.into(), WAIT).await
    }

    async fn failed(&self, event: &StoredEvent, error: Error) -> Result<()> {
        use ErrorKind as K;
        let ends_all = error.kind.is_transient()
            || error.kind.needs_user()
            || matches!(error.kind, K::Storage | K::Cancelled);
        if ends_all {
            return Err(error);
        }
        // It is there already, or its calendar is gone. Reading will tell.
        let may_pass = matches!(
            error.kind,
            K::Conflict | K::Protocol | K::Internal | K::NotFound
        );
        if may_pass && event.attempts < MAX_ATTEMPTS {
            let wait = WAIT << event.attempts.clamp(0, 7);
            let wait = wait.min(WAIT_LONGEST);
            return self
                .s
                .store
                .event_delayed(event.id, &error.into(), wait)
                .await;
        }
        let (text, theirs) = (event.text().to_owned(), event.theirs.clone());
        let here = self.here.clone();
        let (title, time) = compute(move || {
            let theirs = theirs.and_then(|t| CalendarFile::parse(&t, here.clone()));
            (title_of(&text, here), theirs.as_ref().map(time_of))
        })
        .await?;
        if self
            .s
            .store
            .event_refused(event.id, event.changed, time)
            .await?
        {
            self.s.send(AppEvent::EventFailed {
                title,
                error: error.into(),
            });
            self.changed();
        }
        Ok(())
    }

    /// Calendars that stay for now although the server did not mention them. A single answer with something
    /// missing must not take unsent changes away, nor everything at once.
    async fn doubted(&self, now: &[RemoteCalendar]) -> Result<Vec<RemoteCalendar>> {
        let mut missing = self.s.store.calendars().await?;
        missing.retain(|c| {
            c.source_id == self.source.id && !now.iter().any(|n| n.remote_id == c.remote_id)
        });
        let mut doubted = Vec::new();
        for c in missing {
            if now.is_empty() || !self.s.store.unsent_events(c.id).await?.is_empty() {
                doubted.push(RemoteCalendar {
                    remote_id: c.remote_id,
                    name: c.name,
                    color: c.color,
                    writable: c.writable,
                    version: None,
                    is_default: c.is_default,
                    schedules: c.schedules,
                });
            }
        }
        let mut all = self.s.calendar.states();
        if let Some(state) = all.get_mut(&self.source.id) {
            let (at, long) = (Instant::now(), self.s.pace(DOUBT));
            doubt(&mut state.missing, &mut doubted, at, long);
        }
        Ok(doubted)
    }

    /// The titles of changes that can never be sent, because the server does not have their calendars any
    /// more (K4).
    async fn lost_with(&self, now: &[RemoteCalendar]) -> Result<Vec<String>> {
        let all = self.s.store.calendars().await?;
        let own = all.iter().filter(|c| c.source_id == self.source.id);
        let mut waiting = Vec::new();
        for calendar in own.filter(|c| !now.iter().any(|n| n.remote_id == c.remote_id)) {
            waiting.extend(self.s.store.unsent_events(calendar.id).await?);
        }
        if waiting.is_empty() {
            return Ok(Vec::new());
        }
        let here = self.here.clone();
        compute(move || {
            let titles = waiting.iter().map(|e| title_of(e.text(), here.clone()));
            titles.collect()
        })
        .await
    }

    fn changed(&self) {
        self.s.send(AppEvent::EventsChanged);
        self.s.calendar.events_changed.notify_one();
    }

    async fn delete(
        &self,
        calendar: &StoredCalendar,
        event: &StoredEvent,
        read: bool,
    ) -> Result<Next> {
        let store = &self.s.store;
        let Some(remote_id) = &event.remote_id else {
            // It may have arrived without our knowing. If the server did not mention it, it has not.
            if read {
                store.event_deleted(event.id).await?;
            }
            return Ok(Next::Done);
        };
        let version = event.version.as_deref();
        match self
            .provider
            .delete(&calendar.remote_id, remote_id, version)
            .await
        {
            Ok(()) => {}
            Err(e) if e.kind == ErrorKind::NotFound => {}
            Err(e) if e.kind == ErrorKind::Conflict => {
                self.look(calendar, remote_id).await?;
                return Ok(Next::Again);
            }
            Err(e) => return Err(e),
        }
        store.event_deleted(event.id).await?;
        Ok(Next::Done)
    }

    async fn save(&self, calendar: &StoredCalendar, event: &StoredEvent) -> Result<Next> {
        let store = &self.s.store;
        let (row, here, own) = (event.clone(), self.here.clone(), self.own.clone());
        let plan = compute(move || plan(&row, &here, &own)).await?;
        let (change, answer) = match plan? {
            Plan::Same => {
                if let (Some(remote_id), Some(theirs)) = (&event.remote_id, &event.theirs) {
                    let (id, version) = (remote_id.clone(), event.version.clone());
                    store
                        .event_arrived(event.id, event.changed, id, version, theirs.clone())
                        .await?;
                    self.changed();
                }
                return Ok(Next::Done);
            }
            Plan::Merged { text, time } => {
                store
                    .event_merged(event.id, event.changed, text, time)
                    .await?;
                self.changed();
                return Ok(Next::Again);
            }
            Plan::Clash { title } => {
                if store.event_clashes(event.id, event.changed).await? {
                    self.s.send(AppEvent::EventConflict {
                        event_id: event.id,
                        title,
                    });
                    self.changed();
                }
                return Ok(Next::Done);
            }
            Plan::Write { change, answer } => (change, answer),
        };
        let place = &calendar.remote_id;
        if let (Some((response, only)), Some(remote_id)) = (answer, &change.remote_id) {
            match self.provider.answer(place, remote_id, response).await {
                Ok(()) => {
                    if only {
                        return self
                            .arrived(calendar, event, remote_id, None, &change.ics)
                            .await;
                    }
                    self.look(calendar, remote_id).await?;
                    return Ok(Next::Again);
                }
                Err(e) if e.kind == ErrorKind::Unsupported => {}
                Err(e) => return Err(e),
            }
        }
        match self.provider.save(place, &change).await {
            Ok(done) => {
                let version = done.version;
                self.arrived(calendar, event, &done.remote_id, version, &change.ics)
                    .await
            }
            Err(e) => match (e.kind, &change.remote_id) {
                (ErrorKind::Conflict | ErrorKind::NotFound, Some(remote_id)) => {
                    self.look(calendar, remote_id).await?;
                    Ok(Next::Again)
                }
                _ => Err(e),
            },
        }
    }

    /// Without a version, the server has made something else of it.
    async fn arrived(
        &self,
        calendar: &StoredCalendar,
        event: &StoredEvent,
        remote_id: &str,
        version: Option<String>,
        sent: &str,
    ) -> Result<Next> {
        let store = &self.s.store;
        let theirs = match &version {
            Some(_) => None,
            // If that does not work, the next reading does it.
            None => match self.provider.event(&calendar.remote_id, remote_id).await {
                Ok(e) => self.read_all(vec![e]).await?.0.pop(),
                Err(_) => None,
            },
        };
        let (version, text) = match &theirs {
            Some(e) => (e.version.clone(), e.text.clone()),
            None => (version, sent.to_owned()),
        };
        store
            .event_arrived(event.id, event.changed, remote_id.to_owned(), version, text)
            .await?;
        if let Some(e) = theirs {
            let changed = vec![e];
            store
                .apply_events(calendar.id, changed, Vec::new(), None, None)
                .await?;
        }
        self.changed();
        Ok(Next::Done)
    }

    /// Reads one event that is not what we thought.
    async fn look(&self, calendar: &StoredCalendar, remote_id: &str) -> Result<()> {
        let (changed, removed) = match self.provider.event(&calendar.remote_id, remote_id).await {
            Ok(e) => self.read_all(vec![e]).await?,
            Err(e) if e.kind == ErrorKind::NotFound => (Vec::new(), vec![remote_id.to_owned()]),
            Err(e) => return Err(e),
        };
        self.apply(calendar, changed, removed, None, None).await
    }

    // ── Reading ──

    /// `kept`: what the server did not mention, so there is nothing to be asked about it.
    async fn read(&self, seen: &HashMap<String, String>, kept: &HashSet<String>) -> Result<()> {
        let waiting = self.s.store.events_to_send(self.source.id).await?;
        let calendars = self.s.store.calendars().await?;
        let mut first_error = None;
        for calendar in calendars.iter().filter(|c| c.source_id == self.source.id) {
            // Nobody sees the others.
            let is_wanted = calendar.visible
                || calendar.is_default
                || waiting.iter().any(|e| e.calendar_id == calendar.id);
            let seen = seen.get(&calendar.remote_id);
            let is_same =
                calendar.state.is_some() && seen.is_some() && calendar.version.as_ref() == seen;
            if !is_wanted || is_same || kept.contains(&calendar.remote_id) {
                continue;
            }
            match self.read_calendar(calendar, seen).await {
                Ok(()) => {}
                // One that is broken does not keep the others from being read.
                Err(e) if e.kind.is_transient() || e.kind.needs_user() => return Err(e),
                Err(e) => first_error = first_error.or(Some(e)),
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    async fn read_calendar(&self, calendar: &StoredCalendar, seen: Option<&String>) -> Result<()> {
        let store = &self.s.store;
        let known = store.known_events(calendar.id).await?;
        let mut state = calendar.state.clone();
        let mut from_scratch = state.is_none();
        for _ in 0..MAX_PORTIONS {
            let place = &calendar.remote_id;
            let news = match self.provider.changes(place, state.as_deref(), &known).await {
                Err(e) if e.kind == ErrorKind::StateExpired && !from_scratch => {
                    store.forget_calendar_state(calendar.id).await?;
                    (state, from_scratch) = (None, true);
                    continue;
                }
                other => other?,
            };
            let (changed, damaged) = self.read_all(news.changed).await?;
            let mut removed = news.removed;
            removed.extend(damaged);
            let done = match (news.more, &news.state) {
                (false, Some(state)) => Some((state.clone(), seen.cloned())),
                _ => None,
            };
            self.apply(calendar, changed, removed, news.all, done)
                .await?;
            if !news.more {
                return Ok(());
            }
            state = news.state;
        }
        Err(Error::protocol(
            "The calendar server does not come to an end",
        ))
    }

    async fn apply(
        &self,
        calendar: &StoredCalendar,
        changed: Vec<ServerEvent>,
        removed: Vec<String>,
        all: Option<Vec<String>>,
        done: Option<(String, Option<String>)>,
    ) -> Result<()> {
        let news = self
            .s
            .store
            .apply_events(calendar.id, changed, removed, all, done)
            .await?;
        for id in &news.kept {
            let event = self.s.store.event(*id).await?;
            self.s.send(AppEvent::EventFailed {
                title: title_of(event.text(), self.here.clone()),
                error: Error::new(
                    ErrorKind::Conflict,
                    "It was changed elsewhere in the meantime, so it was not deleted",
                )
                .into(),
            });
        }
        if news.changed {
            self.changed();
        }
        Ok(())
    }

    /// As the store wants them, and those that make no sense.
    async fn read_all(&self, events: Vec<RemoteEvent>) -> Result<(Vec<ServerEvent>, Vec<String>)> {
        if events.is_empty() {
            return Ok(Default::default());
        }
        let here = self.here.clone();
        compute(move || {
            let (mut good, mut bad) = (Vec::with_capacity(events.len()), Vec::new());
            for e in events {
                let file = match &e.body {
                    EventBody::Ics(text) => CalendarFile::parse(text, here.clone()),
                    // The time of writing stays the same, so that the same event has the same text.
                    EventBody::Data(d) => CalendarFile::from_data(d, &here, 0).ok(),
                };
                let Some(file) = file else {
                    bad.push(e.remote_id);
                    continue;
                };
                good.push(ServerEvent {
                    time: time_of(&file),
                    uid: file.uid(),
                    text: match e.body {
                        EventBody::Ics(text) => text,
                        EventBody::Data(_) => file.to_text(),
                    },
                    remote_id: e.remote_id,
                    version: e.version,
                });
            }
            (good, bad)
        })
        .await
    }
}

fn title_of(text: &str, here: TimeZone) -> String {
    CalendarFile::parse(text, here)
        .map(|f| f.title())
        .unwrap_or_default()
}

/// What has to be done to bring a change to the server.
pub(super) enum Plan {
    /// The server has it like that already.
    Same,
    Merged {
        text: String,
        time: pr_store::EventTime,
    },
    Clash {
        title: String,
    },
    Write {
        change: Box<EventChange>,
        /// The user has answered an invitation, and whether that is all.
        answer: Option<(pr_types::api::InviteResponse, bool)>,
    },
}

pub(super) fn plan(e: &StoredEvent, here: &TimeZone, own: &[String]) -> Result<Plan> {
    let parse = |text: &str| CalendarFile::parse(text, here.clone());
    let damaged = || Error::invalid("The event is damaged");
    let mine = parse(e.text()).ok_or_else(damaged)?;
    let theirs = e.theirs.as_deref().and_then(parse);
    if theirs.as_ref().is_some_and(|t| t.says_the_same(&mine)) {
        return Ok(Plan::Same);
    }
    let clash = || {
        Ok(Plan::Clash {
            title: mine.title(),
        })
    };
    match (&e.base, &theirs) {
        // The server has deleted it.
        (Some(_), None) => return clash(),
        (Some(base), Some(theirs)) if e.base != e.theirs => {
            let Some(base) = parse(base) else {
                return clash();
            };
            return match CalendarFile::merge(&base, &mine, theirs) {
                Merged::Both(file) => Ok(Plan::Merged {
                    text: file.to_text(),
                    time: time_of(&file),
                }),
                Merged::Clash => clash(),
            };
        }
        _ => {}
    }
    let answer = theirs.as_ref().and_then(|t| answer(t, &mine, own));
    Ok(Plan::Write {
        change: Box::new(EventChange {
            remote_id: e.remote_id.clone(),
            version: e.version.clone(),
            uid: mine.uid(),
            ics: mine.to_text(),
            data: mine.data(),
            before: theirs.map(|t| t.data()),
        }),
        answer,
    })
}

fn answer(
    theirs: &CalendarFile,
    mine: &CalendarFile,
    own: &[String],
) -> Option<(pr_types::api::InviteResponse, bool)> {
    let of = |f: &CalendarFile| f.answer_of(own);
    let new = of(mine).filter(|_| of(theirs) != of(mine))?;
    let mut answered = theirs.clone();
    answered.answer(own, new, 0);
    Some((new, answered.says_the_same(mine)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whoever_fails_waits_longer_each_time_and_is_told_why() {
        let mut state = State::default();
        let mut last = Duration::ZERO;
        for _ in 0..20 {
            state.running = true;
            finish(&mut state, Some(Error::network("no")), None, |d| d);
            let wait = state.next.unwrap().duration_since(state.last.unwrap());
            assert!(wait >= last && wait <= RETRY_LONGEST);
            assert!(!state.running && state.error.is_some());
            last = wait;
        }
        assert_eq!(last, RETRY_LONGEST);
        finish(&mut state, None, None, |d| d);
        assert!(state.error.is_none() && state.failures == 0);
    }

    #[test]
    fn whoever_asks_during_a_pass_gets_another_one() {
        let mut state = State {
            running: true,
            again: true,
            ..State::default()
        };
        finish(&mut state, None, None, |d| d);
        assert!(state.next.is_none() && !state.again);
    }

    #[test]
    fn a_calendar_has_to_be_missing_for_a_while() {
        let named = |id: &str| RemoteCalendar {
            remote_id: id.into(),
            name: id.into(),
            color: None,
            writable: true,
            version: None,
            is_default: false,
            schedules: false,
        };
        let (mut missing, start) = (HashMap::new(), Instant::now());
        let mut left = |minutes: u64, ids: &[&str]| {
            let mut all: Vec<_> = ids.iter().map(|id| named(id)).collect();
            let now = start + Duration::from_secs(minutes * 60);
            doubt(&mut missing, &mut all, now, DOUBT);
            all.into_iter().map(|c| c.remote_id).collect::<Vec<_>>()
        };
        assert_eq!(left(0, &["a"]), ["a"]);
        assert_eq!(left(5, &["a", "b"]), ["a", "b"]);
        assert_eq!(left(10, &["a", "b"]), ["b"]);
        // Mentioned again, it begins anew.
        assert!(left(11, &[]).is_empty());
        assert_eq!(left(20, &["b"]), ["b"]);
    }
}
