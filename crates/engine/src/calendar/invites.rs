//! Invitations that came by mail, and their place in a calendar.
//!
//! The answer to the organizer goes out by mail, whatever is done here. An event is never added twice:
//! some servers put invitations into the calendar on their own.

use super::events::{instance_of, new_wanted};
use super::{here, own_addresses};
use crate::compute::compute;
use crate::session::Session;
use pr_mime::calendar::CalendarFile;
use pr_store::Pending;
use pr_types::api::{AppEvent, EventRef, InviteResponse};
use pr_types::{CalendarId, Result, Timestamp};
use std::sync::Arc;
use std::time::Duration;

/// Where the event with this name is, if it is in a calendar. `start`: when the invitation says it is.
pub(crate) async fn place_of(s: &Session, uid: &str, start: Timestamp) -> Option<EventRef> {
    if uid.is_empty() {
        return None;
    }
    let event = s
        .store
        .events_with_uid(uid)
        .await
        .ok()?
        .into_iter()
        .next()?;
    let event_id = event.id;
    let instance = compute(move || {
        let file = CalendarFile::parse(event.text(), here())?;
        instance_of(&file, start)
    });
    Some(EventRef {
        event_id,
        instance: instance.await.ok()?,
    })
}

/// The user has answered the invitation in `text`. If the event is in a calendar, the answer is written
/// down there; otherwise it is put into `calendar_id`, unless the user does not come.
pub(crate) async fn answered(
    s: &Arc<Session>,
    text: &str,
    response: InviteResponse,
    calendar_id: Option<CalendarId>,
) -> Result<()> {
    let _alone = s.calendar.changing.lock().await;
    let shared = text.to_owned();
    let read = compute(move || {
        let file = CalendarFile::from_invitation(&shared, here())?;
        let uid = file.uid();
        Some((file, uid))
    });
    let Some((invitation, uid)) = read.await? else {
        return Ok(());
    };
    let (own, now) = (own_addresses(s).await?, s.now());
    let calendars = s.store.calendars().await?;
    let mut events = s.store.events_with_uid(&uid).await?;
    events.retain(|e| {
        calendars
            .iter()
            .any(|c| c.id == e.calendar_id && c.writable)
    });
    let is_there = !events.is_empty();
    let chosen = calendar_id.filter(|_| !is_there && response != InviteResponse::Declined);
    let made = compute(move || {
        let mut out = Vec::new();
        for e in events.iter().filter(|e| e.pending != Pending::Conflict) {
            let Some(mut file) = CalendarFile::parse(e.text(), here()) else {
                continue;
            };
            file.take_over(&invitation);
            file.answer(&own, response, now);
            if file.to_text() != e.text() {
                out.push(new_wanted(Some(e.id), e.calendar_id, &file));
            }
        }
        if let Some(id) = chosen {
            let mut file = invitation;
            file.answer(&own, response, now);
            out.push(new_wanted(None, id, &file));
        }
        out
    });
    for wanted in made.await? {
        let source = calendars.iter().find(|c| c.id == wanted.calendar_id);
        s.store.save_event(wanted).await?;
        if let Some(c) = source {
            s.calendar
                .wake_soon(c.source_id, s.pace(Duration::from_secs(1)));
        }
        s.send(AppEvent::EventsChanged);
    }
    Ok(())
}
