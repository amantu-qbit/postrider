//! What becomes of a change, without a server.

use super::events::touched;
use super::sync::{Plan, plan};
use jiff::tz::TimeZone;
use pr_store::{Pending, StoredEvent};
use pr_types::api::{EventFields, Repeat};
use pr_types::{CalendarId, EventId};

fn text(title: &str, place: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nBEGIN:VEVENT\r\nUID:1\r\nDTSTAMP:20260601T000000Z\r\n\
         DTSTART:20260602T100000Z\r\nDTEND:20260602T110000Z\r\nSUMMARY:{title}\r\nLOCATION:{place}\r\n\
         END:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

/// `base`: what was changed. `theirs`: what the server has now.
fn planned(base: Option<String>, theirs: Option<String>, mine: String) -> Plan {
    let event = StoredEvent {
        id: EventId(1),
        calendar_id: CalendarId(1),
        remote_id: base.is_some().then(|| "/1.ics".into()),
        version: Some("2".into()),
        uid: "1".into(),
        theirs,
        mine: Some(mine),
        base,
        pending: Pending::Save,
        changed: 1,
        attempts: 0,
        error: None,
    };
    plan(&event, &TimeZone::UTC, &[]).unwrap()
}

#[test]
fn a_change_meets_what_the_server_has() {
    let old = Some(text("A", "x"));
    let write = planned(old.clone(), old.clone(), text("B", "x"));
    let Plan::Write { change, answer } = write else {
        panic!()
    };
    assert!(answer.is_none() && change.version.as_deref() == Some("2"));
    assert_eq!(change.before.unwrap().title, "A");
    // A new one is written as well.
    let new = planned(None, None, text("B", "x"));
    assert!(matches!(new, Plan::Write { change, .. } if change.remote_id.is_none()));

    let same = planned(old.clone(), Some(text("B", "x")), text("B", "x"));
    assert!(matches!(same, Plan::Same));
    match planned(old.clone(), Some(text("A", "y")), text("B", "x")) {
        Plan::Merged { text, .. } => {
            assert!(text.contains("SUMMARY:B") && text.contains("LOCATION:y"));
        }
        _ => panic!("two changes that do not touch each other"),
    }
    let clash = planned(old.clone(), Some(text("C", "x")), text("B", "x"));
    assert!(matches!(clash, Plan::Clash { title } if title == "B"));
    let deleted = planned(old, None, text("B", "x"));
    assert!(matches!(deleted, Plan::Clash { .. }));
}

#[test]
fn what_the_user_has_not_touched_stays_as_somebody_else_has_made_it() {
    let was = EventFields {
        title: "A".into(),
        location: "x".into(),
        description: String::new(),
        url: String::new(),
        start: 0,
        end: 3_600,
        all_day: false,
        zone: None,
        repeat: Repeat::Never,
        reminders: vec![10],
        busy: true,
        private: false,
    };
    let is = EventFields {
        location: "y".into(),
        start: 7_200,
        end: 10_800,
        ..was.clone()
    };
    let new = EventFields {
        title: "B".into(),
        ..was.clone()
    };
    let out = touched(&was, new.clone(), is.clone());
    assert_eq!((out.title.as_str(), out.location.as_str()), ("B", "y"));
    assert_eq!((out.start, out.end), (7_200, 10_800));
    // Nobody wants the beginning of one and the end of the other.
    let longer = EventFields { end: 7_200, ..new };
    let out = touched(&was, longer, is);
    assert_eq!((out.start, out.end), (0, 7_200));
}
