//! Saying when an event is about to begin.
//!
//! The next reminder is looked for once an hour, and whenever events have changed. In between this only
//! compares the clock, once a minute, because not everything that moves it says so.

use super::{here, own_addresses};
use crate::compute::compute;
use crate::notify;
use crate::session::Session;
use jiff::tz::TimeZone;
use pr_mime::calendar::{Budget, CalendarFile, Reminder};
use pr_types::api::EventRef;
use pr_types::{EventId, Result, Timestamp};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::sleep;

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: i64 = 60 * 60;
const DAY: i64 = 24 * HOUR;
/// Reminders are found this long before their events, in days. None is set earlier (`MAX_BEFORE`).
const AHEAD: i64 = 61;
/// Whoever comes back after a holiday does not want to hear about all of it.
const MISSED: i64 = DAY;
const MAX_AT_ONCE: usize = 5;
const MAX_READ: u32 = 5_000;
/// Up to when everything has been announced.
const NOTE: &str = "reminded_until";

pub(super) async fn run(s: &Arc<Session>) {
    let mut look_at = 0;
    loop {
        let changed = s.calendar.events_changed.notified();
        let moved = s.clock_moved.notified();
        let now = s.now();
        // Also if the clock was set back by a lot.
        if now >= look_at || look_at - now > HOUR {
            look_at = match look(s, now).await {
                Ok(next) => next,
                Err(error) => {
                    tracing::warn!(%error, "reminders could not be looked for");
                    now + 60
                }
            };
        }
        let rest = u64::try_from(look_at.saturating_sub(s.now())).unwrap_or(0);
        let rest = Duration::from_secs(rest).clamp(Duration::from_millis(200), MINUTE);
        tokio::select! {
            () = changed => {
                look_at = 0;
                // A sync may bring many changes in a row.
                sleep(s.pace(Duration::from_secs(2))).await;
            }
            () = moved => {}
            () = sleep(s.pace(rest).max(Duration::from_millis(20))) => {}
        }
    }
}

/// Announces what is due, and says when to look again.
async fn look(s: &Arc<Session>, now: Timestamp) -> Result<Timestamp> {
    let note = s.store.note(None, NOTE).await?;
    // The first time nothing has been missed.
    let last = note.and_then(|n| n.parse().ok()).unwrap_or(now - 1);
    let last = last.clamp(now - MISSED, now);
    let horizon = now + HOUR;
    let some = s
        .store
        .events_between(now - MISSED - DAY, now + AHEAD * DAY, true, MAX_READ)
        .await?;
    if some.is_empty() {
        if last < now - HOUR / 2 {
            s.store.set_note(None, NOTE, Some(&now.to_string())).await?;
        }
        return Ok(horizon);
    }
    let own = own_addresses(s).await?;
    let mut all = compute(move || {
        let mut budget = Budget::new();
        let mut out: Vec<(EventId, Reminder)> = Vec::new();
        for e in some {
            if let Some(file) = CalendarFile::parse(&e.text, here()) {
                let found = file.reminders(last, horizon, &own, &mut budget);
                out.extend(found.into_iter().take(200).map(|r| (e.id, r)));
            }
        }
        out.sort_by_key(|(_, r)| (r.at, r.event.start));
        out
    })
    .await?;
    let later = all.split_off(all.partition_point(|(_, r)| r.at <= now));
    // Those that are over already would only be noise. Two reminders of one event at once are one.
    all.retain(|(_, r)| r.over > now);
    let mut said = std::collections::HashSet::new();
    all.retain(|(id, r)| said.insert((*id, r.event.instance)));
    // Not twice, even if the program ends now.
    s.store.set_note(None, NOTE, Some(&now.to_string())).await?;
    let first = all.len().saturating_sub(MAX_AT_ONCE);
    for (event_id, r) in all.iter().skip(first) {
        let event = EventRef {
            event_id: *event_id,
            instance: r.event.instance,
        };
        notify::remind(s, event, &r.event.title, &body(r, now, &here()));
    }
    Ok(later.first().map_or(horizon, |(_, r)| r.at))
}

/// When and where.
fn body(r: &Reminder, now: Timestamp, here: &TimeZone) -> String {
    let at =
        |t, zone: TimeZone| zone.to_datetime(jiff::Timestamp::from_second(t).unwrap_or_default());
    let today = at(now, here.clone()).date();
    let when = if r.event.all_day {
        at(r.event.start, TimeZone::UTC).date().to_string()
    } else {
        let start = at(r.event.start, here.clone());
        let time = format!("{:02}:{:02}", start.hour(), start.minute());
        match start.date() == today {
            true => time,
            false => format!("{} {time}", start.date()),
        }
    };
    match r.event.location.is_empty() {
        true => when,
        false => format!("{when}, {}", r.event.location),
    }
}
