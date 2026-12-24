//! What the interface shows of events, and what it changes.

use super::sources::find_calendar;
use super::{here, own_addresses, time_of};
use crate::compute::compute;
use crate::session::Session;
use jiff::tz::TimeZone;
use pr_mime::calendar::{Budget, CalendarFile, Happening, Merged};
use pr_store::{Pending, ShownEvent, StoredEvent, WantedEvent};
use pr_types::api::{
    AppEvent, DeleteEventReq, EventDetail, EventFields, EventListReq, EventPage, EventRef,
    EventSaved, EventScope, EventState, MoveEventReq, Occurrence, SaveEventReq, SettleEventReq,
    UndoEventReq,
};
use pr_types::{CalendarId, Error, EventId, Result, Timestamp};
use std::collections::VecDeque;
use std::sync::{Arc, PoisonError};
use std::time::Duration;
use tokio::time::Instant;

const DAY: i64 = 24 * 60 * 60;
/// Longest time that is shown at once, in days.
const MAX_DAYS: i64 = 400;
/// More events than this are not read for one page.
const MAX_READ: u32 = 20_000;
/// More than this nobody can look at.
const MAX_SHOWN: usize = 5_000;
/// Before a change is sent, in case that another one follows.
const PAUSE: Duration = Duration::from_millis(700);
/// How long a change can be undone, and how many.
const UNDO_FOR: Duration = Duration::from_secs(10 * 60);
const MAX_UNDO: usize = 50;

/// What can be taken back.
#[derive(Default)]
pub(super) struct Undo {
    last: u32,
    steps: VecDeque<(u32, Instant, Step)>,
}

#[derive(Clone)]
enum Step {
    /// It did not exist before.
    Created(EventId),
    /// It was like this before. `made`: what the change has made of it, unless it was deleted.
    Changed {
        was: WantedEvent,
        made: Option<String>,
    },
    /// It was in another calendar, where it was like this.
    Moved { was: WantedEvent, is: EventId },
}

impl Undo {
    fn add(&mut self, step: Step) -> u32 {
        self.steps.retain(|(_, at, _)| at.elapsed() < UNDO_FOR);
        if self.steps.len() >= MAX_UNDO {
            self.steps.pop_front();
        }
        self.last = self.last.wrapping_add(1);
        self.steps.push_back((self.last, Instant::now(), step));
        self.last
    }

    fn take(&mut self, n: u32) -> Option<Step> {
        let at = self.steps.iter().position(|(id, _, _)| *id == n)?;
        let (_, at, step) = self.steps.remove(at)?;
        (at.elapsed() < UNDO_FOR).then_some(step)
    }
}

// ── Showing ──

/// `events.list`
pub(crate) async fn list(s: &Arc<Session>, req: EventListReq) -> Result<EventPage> {
    let (from, until) = (req.from, req.until);
    if until <= from || until.saturating_sub(from) > MAX_DAYS * DAY {
        return Err(Error::invalid(
            "This is not a span of time that can be shown",
        ));
    }
    // Whole days are stored as days of UTC, and shown as days of wherever the user is.
    let some = s.store.events_between(
        from.saturating_sub(DAY),
        until.saturating_add(DAY),
        false,
        MAX_READ,
    );
    let (some, own) = (some.await?, own_addresses(s).await?);
    compute(move || page(some, from, until, &req.search, &own, &here())).await
}

fn page(
    some: Vec<ShownEvent>,
    from: Timestamp,
    until: Timestamp,
    search: &str,
    own: &[String],
    here: &TimeZone,
) -> EventPage {
    let mut truncated = some.len() >= MAX_READ as usize;
    let words: Vec<String> = search.split_whitespace().map(str::to_lowercase).collect();
    let mut budget = Budget::new();
    let mut events = Vec::new();
    for e in some {
        let Some(file) = CalendarFile::parse(&e.text, here.clone()) else {
            continue;
        };
        let state = state(e.pending);
        for h in file.between(from, until, own, &mut budget) {
            if words.is_empty() || has_words(&file, &h, &words) {
                events.push(occurrence(e.id, e.calendar_id, state, h));
            }
        }
        // A calendar full of events that never end must not fill the memory before it is sorted.
        if events.len() > MAX_SHOWN * 4 {
            truncated = true;
            break;
        }
    }
    let order = |o: &Occurrence| (o.start, !o.all_day, o.end, o.event_id);
    events.sort_by_key(order);
    truncated |= budget.is_spent() || events.len() > MAX_SHOWN;
    events.truncate(MAX_SHOWN);
    EventPage { events, truncated }
}

fn has_words(file: &CalendarFile, h: &Happening, words: &[String]) -> bool {
    let mut text = format!("{}\n{}", h.title, h.location).to_lowercase();
    if words.iter().all(|w| text.contains(w)) {
        return true;
    }
    if let Some(d) = file.details(h.instance, &[]) {
        text.push('\n');
        text.push_str(&d.fields.description.to_lowercase());
        for guest in d.guests {
            text.push('\n');
            text.push_str(&guest.address.email.to_lowercase());
            if let Some(name) = guest.address.name {
                text.push(' ');
                text.push_str(&name.to_lowercase());
            }
        }
    }
    words.iter().all(|w| text.contains(w))
}

fn state(p: Pending) -> EventState {
    match p {
        Pending::Nothing => EventState::Synced,
        Pending::Save | Pending::Delete => EventState::Waiting,
        Pending::Conflict => EventState::Conflict,
    }
}

fn occurrence(
    event_id: EventId,
    calendar_id: CalendarId,
    state: EventState,
    h: Happening,
) -> Occurrence {
    Occurrence {
        event_id,
        instance: h.instance,
        calendar_id,
        title: h.title,
        location: h.location,
        start: h.start,
        end: h.end,
        all_day: h.all_day,
        status: h.status,
        busy: h.busy,
        my_response: h.my_response,
        invited: h.invited,
        state,
    }
}

/// `events.get`
pub(crate) async fn get(s: &Arc<Session>, req: EventRef) -> Result<EventDetail> {
    let event = there(s, req.event_id).await?;
    let writable = find_calendar(s, event.calendar_id).await?.writable;
    let own = own_addresses(s).await?;
    compute(move || {
        let here = here();
        let parse = |text: &str| CalendarFile::parse(text, here.clone());
        let details = parse(event.text())
            .and_then(|f| f.details(req.instance, &own))
            .ok_or_else(gone)?;
        let theirs = match event.pending {
            Pending::Conflict => event.theirs.as_deref().and_then(parse),
            _ => None,
        };
        // The one of the series that was open, unless there is none any more.
        let theirs = theirs.and_then(|f| {
            f.details(req.instance, &own)
                .or_else(|| f.details(None, &own))
        });
        Ok(EventDetail {
            event_id: event.id,
            instance: req.instance,
            calendar_id: event.calendar_id,
            fields: details.fields,
            status: details.status,
            organizer: details.organizer,
            attendees: details.guests,
            my_response: details.my_response,
            can_edit: writable && !details.invited,
            can_delete: writable,
            state: state(event.pending),
            theirs: theirs.map(|d| d.fields),
            error: event.error,
        })
    })
    .await?
}

fn gone() -> Error {
    Error::not_found("This event no longer exists")
}

async fn there(s: &Session, id: EventId) -> Result<StoredEvent> {
    let event = s.store.event(id).await?;
    match event.pending {
        Pending::Delete => Err(gone()),
        _ => Ok(event),
    }
}

// ── Changing ──

/// `events.save`
pub(crate) async fn save(s: &Arc<Session>, req: SaveEventReq) -> Result<EventSaved> {
    let Some(at) = req.event else {
        return create(s, req.calendar_id, req.fields).await;
    };
    let (target, fields, all) = (req.calendar_id, req.fields, req.scope == EventScope::All);
    change(s, at, all, Some(target), move |file| {
        let Some(was) = req.was else {
            return Ok(fields);
        };
        let is = file.details(at.instance, &[]).ok_or_else(gone)?.fields;
        Ok(touched(&was, fields, is))
    })
    .await
}

/// `is` with everything the user has changed. The times and the rule only make sense together.
pub(super) fn touched(was: &EventFields, new: EventFields, is: EventFields) -> EventFields {
    fn one<T: PartialEq>(was: &T, new: T, is: T) -> T {
        if *was == new { is } else { new }
    }
    let when = |f: &EventFields| (f.start, f.end, f.all_day, f.zone.clone(), f.repeat.clone());
    let (start, end, all_day, zone, repeat) = one(&when(was), when(&new), when(&is));
    EventFields {
        title: one(&was.title, new.title, is.title),
        location: one(&was.location, new.location, is.location),
        description: one(&was.description, new.description, is.description),
        url: one(&was.url, new.url, is.url),
        reminders: one(&was.reminders, new.reminders, is.reminders),
        busy: one(&was.busy, new.busy, is.busy),
        private: one(&was.private, new.private, is.private),
        start,
        end,
        all_day,
        zone,
        repeat,
    }
}

/// `events.move`
pub(crate) async fn r#move(s: &Arc<Session>, req: MoveEventReq) -> Result<EventSaved> {
    let all = req.scope == EventScope::All;
    let at = req.event;
    change(s, at, all, None, move |file| {
        let details = file.details(at.instance, &[]).ok_or_else(gone)?;
        Ok(details.moved(req.start, req.end, req.all_day))
    })
    .await
}

async fn create(
    s: &Arc<Session>,
    calendar_id: CalendarId,
    fields: EventFields,
) -> Result<EventSaved> {
    let calendar = find_calendar(s, calendar_id).await?;
    let now = s.now();
    let (wanted, instance) = compute(move || {
        let uid = new_uid();
        let file = CalendarFile::create(&uid, &fields, &here(), now)?;
        let instance = instance_of(&file, fields.start);
        Ok::<_, Error>((new_wanted(None, calendar_id, &file), instance))
    })
    .await??;
    let me = s.clone();
    s.finish(async move {
        let _alone = me.calendar.changing.lock().await;
        let event_id = me.store.save_event(wanted).await?;
        let undo = remember(&me, Step::Created(event_id));
        tell(&me, &[calendar.source_id]);
        Ok(EventSaved {
            event: EventRef { event_id, instance },
            undo: Some(undo),
        })
    })
    .await
}

/// As random as a password, since whoever knows it can tell that two people have the same event.
pub(super) fn new_uid() -> String {
    format!("{:032x}", rand::random::<u128>())
}

pub(super) fn new_wanted(
    id: Option<EventId>,
    calendar_id: CalendarId,
    file: &CalendarFile,
) -> WantedEvent {
    WantedEvent {
        id,
        calendar_id,
        uid: file.uid(),
        text: file.to_text(),
        time: time_of(file),
    }
}

/// How it was, for coming back to it.
fn before(event: &StoredEvent, here: &TimeZone) -> Result<(CalendarFile, WantedEvent)> {
    let file = CalendarFile::parse(event.text(), here.clone())
        .ok_or_else(|| Error::invalid("This event is damaged"))?;
    let was = WantedEvent {
        id: Some(event.id),
        calendar_id: event.calendar_id,
        uid: event.uid.clone(),
        text: event.text().to_owned(),
        time: time_of(&file),
    };
    Ok((file, was))
}

pub(super) fn instance_of(file: &CalendarFile, start: Timestamp) -> Option<Timestamp> {
    if !file.repeats() {
        return None;
    }
    let mut budget = Budget::new();
    let near = file.between(start - DAY, start + DAY, &[], &mut budget);
    let found = near.into_iter().find(|h| h.start == start);
    found.map_or(Some(start), |h| h.instance)
}

fn remember(s: &Session, step: Step) -> u32 {
    let undo = s.calendar.undo.lock();
    undo.unwrap_or_else(PoisonError::into_inner).add(step)
}

/// Something is different here, and to be sent.
fn tell(s: &Session, sources: &[pr_types::CalendarSourceId]) {
    s.send(AppEvent::EventsChanged);
    for id in sources {
        s.calendar.wake_soon(*id, s.pace(PAUSE));
    }
}

/// `target`: the calendar it is to be in afterwards. `None` leaves it where it is.
async fn change(
    s: &Arc<Session>,
    at: EventRef,
    all: bool,
    target: Option<CalendarId>,
    fields: impl FnOnce(&CalendarFile) -> Result<EventFields> + Send + 'static,
) -> Result<EventSaved> {
    let me = s.clone();
    s.finish(async move {
        let s = &me;
        let _alone = s.calendar.changing.lock().await;
        let event = there(s, at.event_id).await?;
        if event.pending == Pending::Conflict {
            return Err(Error::new(
                pr_types::ErrorKind::Conflict,
                "This event was also changed elsewhere. Choose which version to keep first",
            ));
        }
        let calendar = find_calendar(s, event.calendar_id).await?;
        let target = match target {
            Some(id) => find_calendar(s, id).await?,
            None => calendar.clone(),
        };
        if !calendar.writable || !target.writable {
            return Err(Error::permission("This calendar can only be read"));
        }
        let moves = target.id != calendar.id;
        let (now, own) = (s.now(), own_addresses(s).await?);
        let made = compute(move || {
            let (mut file, was) = before(&event, &here())?;
            if moves && !all && file.repeats() {
                return Err(Error::invalid(
                    "Only a whole series can be moved to another calendar",
                ));
            }
            let details = file.details(at.instance, &own).ok_or_else(gone)?;
            if details.invited {
                return Err(Error::permission(
                    "Only the organizer can change this event",
                ));
            }
            let new = fields(&file)?;
            let start = new.start;
            file.change(at.instance, all, &new, now)?;
            let instance = match at.instance {
                Some(_) if !all => at.instance,
                _ => instance_of(&file, start),
            };
            // Many servers want each name only once, whatever the calendar. Guests know the event by it.
            if moves && details.organizer.is_none() {
                file.rename(&new_uid());
            }
            Ok((new_wanted(Some(event.id), target.id, &file), was, instance))
        });
        let (wanted, was, instance) = made.await??;
        let (event_id, step) = if moves {
            let id = s.store.move_event(at.event_id, wanted).await?;
            (id, Step::Moved { was, is: id })
        } else {
            let made = Some(wanted.text.clone());
            let id = s.store.save_event(wanted).await?;
            (id, Step::Changed { was, made })
        };
        let undo = remember(s, step);
        tell(s, &[target.source_id, calendar.source_id]);
        Ok(EventSaved {
            event: EventRef { event_id, instance },
            undo: Some(undo),
        })
    })
    .await
}

/// `events.delete`
pub(crate) async fn delete(s: &Arc<Session>, req: DeleteEventReq) -> Result<EventSaved> {
    let me = s.clone();
    s.finish(async move {
        let s = &me;
        let _alone = s.calendar.changing.lock().await;
        let event = there(s, req.event.event_id).await?;
        let calendar = find_calendar(s, event.calendar_id).await?;
        if !calendar.writable {
            return Err(Error::permission("This calendar can only be read"));
        }
        let one = req.event.instance.filter(|_| req.scope == EventScope::This);
        let (id, now) = (event.id, s.now());
        let made = compute(move || {
            let (mut file, was) = before(&event, &here())?;
            let rest = match one {
                Some(instance) if file.remove_one(instance, now)? => {
                    Some(new_wanted(Some(event.id), event.calendar_id, &file))
                }
                _ => None,
            };
            Ok::<_, Error>((rest, was))
        });
        let (rest, was) = made.await??;
        let made = rest.as_ref().map(|r| r.text.clone());
        match rest {
            Some(rest) => {
                s.store.save_event(rest).await?;
            }
            None => s.store.delete_event(id).await?,
        }
        let undo = remember(s, Step::Changed { was, made });
        tell(s, &[calendar.source_id]);
        Ok(EventSaved {
            event: req.event,
            undo: Some(undo),
        })
    })
    .await
}

/// `events.undo`
pub(crate) async fn undo(s: &Arc<Session>, req: UndoEventReq) -> Result<()> {
    let me = s.clone();
    s.finish(async move {
        let s = &me;
        let _alone = s.calendar.changing.lock().await;
        let step = {
            let all = s.calendar.undo.lock();
            all.unwrap_or_else(PoisonError::into_inner).take(req.undo)
        };
        let step = step.ok_or_else(no_way_back)?;
        let mut sources = Vec::new();
        let mut touches = Vec::new();
        match step {
            Step::Created(id) => {
                touches.push(s.store.event(id).await?.calendar_id);
                s.store.delete_event(id).await?;
            }
            Step::Changed { was, made } => {
                let now = match was.id {
                    Some(id) => s.store.event(id).await.ok(),
                    None => None,
                };
                let now = now.filter(|e| e.pending != Pending::Delete);
                let was = match (made, now) {
                    (Some(made), Some(now)) => {
                        compute(move || back(was, &made, now.text(), &here())).await??
                    }
                    _ => was,
                };
                touches.push(was.calendar_id);
                s.store.save_event(was).await?;
            }
            Step::Moved { was, is } => {
                touches.extend([was.calendar_id, s.store.event(is).await?.calendar_id]);
                s.store.save_event(was).await?;
                s.store.delete_event(is).await?;
            }
        }
        for id in touches {
            sources.push(find_calendar(s, id).await?.source_id);
        }
        tell(s, &sources);
        Ok(())
    })
    .await
}

/// What an event has to be for the user's change to be undone. Others may have changed it since, and that
/// stays. `made`: what the change had made of `was`. `is`: what it is now.
fn back(was: WantedEvent, made: &str, is: &str, here: &TimeZone) -> Result<WantedEvent> {
    if made == is {
        return Ok(was);
    }
    let parse = |text: &str| CalendarFile::parse(text, here.clone());
    let (Some(old), Some(made), Some(is)) = (parse(&was.text), parse(made), parse(is)) else {
        return Ok(was);
    };
    match CalendarFile::merge(&made, &old, &is) {
        Merged::Both(file) => Ok(new_wanted(was.id, was.calendar_id, &file)),
        // Only written in another way by the server.
        Merged::Clash if made.data() == is.data() => Ok(was),
        Merged::Clash => Err(no_way_back()),
    }
}

fn no_way_back() -> Error {
    Error::not_found("This can no longer be undone")
}

/// `events.settle`
pub(crate) async fn settle(s: &Arc<Session>, req: SettleEventReq) -> Result<()> {
    let me = s.clone();
    s.finish(async move {
        let s = &me;
        let _alone = s.calendar.changing.lock().await;
        let event = there(s, req.event_id).await?;
        let calendar = find_calendar(s, event.calendar_id).await?;
        let theirs = event.theirs.clone();
        let time = compute(move || {
            let file = CalendarFile::parse(&theirs?, here())?;
            Some(time_of(&file))
        })
        .await?;
        s.store.settle_event(event.id, req.keep_mine, time).await?;
        tell(s, &[calendar.source_id]);
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_can_be_undone_once_and_not_for_ever() {
        let mut undo = Undo::default();
        let first = undo.add(Step::Created(EventId(1)));
        assert!(matches!(undo.take(first), Some(Step::Created(EventId(1)))));
        assert!(undo.take(first).is_none());
        let old = undo.add(Step::Created(EventId(2)));
        for n in 0..100 {
            undo.add(Step::Created(EventId(n)));
        }
        assert!(undo.take(old).is_none() && undo.steps.len() == MAX_UNDO);
    }

    #[test]
    fn undoing_a_change_leaves_what_others_have_done_since() {
        let text = |title: &str, place: &str| {
            format!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:1\r\n\
                 DTSTART:20260105T100000Z\r\nSUMMARY:{title}\r\nLOCATION:{place}\r\n\
                 END:VEVENT\r\nEND:VCALENDAR\r\n"
            )
        };
        let undone = |is: &str| {
            let file = CalendarFile::parse(&text("A", "x"), TimeZone::UTC).unwrap();
            let was = new_wanted(Some(EventId(1)), CalendarId(1), &file);
            back(was, &text("B", "x"), is, &TimeZone::UTC).map(|w| w.text)
        };
        assert_eq!(undone(&text("B", "x")).unwrap(), text("A", "x"));
        let both = undone(&text("B", "y")).unwrap();
        assert!(both.contains("SUMMARY:A") && both.contains("LOCATION:y"));
        // Now it is somebody else's title.
        assert!(undone(&text("C", "x")).is_err());
    }

    #[test]
    fn a_page_is_in_order_and_has_an_end() {
        let text = |start: &str, more: &str| {
            format!(
                "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:{start}\r\nDTSTART{start}\r\n\
                 SUMMARY:Tea with Ann\r\n{more}END:VEVENT\r\nEND:VCALENDAR\r\n"
            )
        };
        let shown = |id, text| ShownEvent {
            id: EventId(id),
            calendar_id: CalendarId(1),
            pending: Pending::Nothing,
            text,
        };
        let some = vec![
            shown(1, text(":20260105T100000Z", "")),
            shown(2, text(";VALUE=DATE:20260105", "")),
            shown(3, text(":20260105T090000Z", "RRULE:FREQ=DAILY;COUNT=3\r\n")),
            shown(4, "nonsense".into()),
        ];
        let from = "2026-01-05T00:00:00Z".parse::<jiff::Timestamp>().unwrap();
        let from = from.as_second();
        let of = |some, search: &str| {
            let p = page(some, from, from + 2 * DAY, search, &[], &TimeZone::UTC);
            let ids = p.events.iter().map(|e| e.event_id.0).collect::<Vec<_>>();
            (ids, p.truncated)
        };
        assert_eq!(of(some.clone(), ""), (vec![2, 3, 1, 3], false));
        assert_eq!(of(some.clone(), "ann TEA").0.len(), 4);
        assert_eq!(of(some, "ann coffee").0.len(), 0);
        let many = (0..40).map(|n| shown(n, text(":20260105T000000Z", "RRULE:FREQ=SECONDLY\r\n")));
        let (ids, truncated) = of(many.collect(), "");
        assert!(ids.len() <= MAX_SHOWN && truncated);
    }
}
