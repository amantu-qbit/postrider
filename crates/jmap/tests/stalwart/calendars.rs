//! Calendars: two devices of the same user.

use crate::support::{net, password, user};
use pr_jmap::JmapCalendars;
use pr_testbed::{Testbed, User};
use pr_types::{CalendarProvider, ErrorKind, EventBody, EventChange, EventData, KnownEvents, Wall};

fn device(tb: &Testbed, user: &User) -> JmapCalendars {
    let url = tb.jmap().session_url.clone();
    JmapCalendars::new(net(tb), url, user.name.clone(), password(user))
}

fn at(time: &str) -> Wall {
    Wall {
        time: time.into(),
        zone: Some("Europe/Berlin".into()),
    }
}

fn change(
    id: Option<&str>,
    version: Option<&str>,
    before: Option<&EventData>,
    data: &EventData,
) -> EventChange {
    EventChange {
        remote_id: id.map(str::to_owned),
        version: version.map(str::to_owned),
        uid: data.uid.clone(),
        ics: String::new(),
        data: data.clone(),
        before: before.cloned(),
    }
}

fn data(body: EventBody) -> EventData {
    match body {
        EventBody::Data(d) => *d,
        EventBody::Ics(_) => panic!("not over JMAP"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_series_on_two_devices() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jcal");
    let (here, there) = (device(&tb, &user), device(&tb, &user));
    let calendars = here.calendars().await.unwrap();
    let home = calendars.iter().find(|c| c.is_default).unwrap();
    assert!(home.writable);
    let home = home.remote_id.as_str();
    let mut known = KnownEvents::default();
    let first = there.changes(home, None, &known).await.unwrap();
    assert!(first.changed.is_empty() && first.state.is_some());

    let old = EventData {
        uid: "choir-1@example.com".into(),
        title: "Choir".into(),
        start: at("2026-06-02T19:00:00"),
        end: at("2026-06-02T21:00:00"),
        rules: vec!["FREQ=WEEKLY;BYDAY=TU".into()],
        reminders: vec![900],
        busy: true,
        ..EventData::default()
    };
    let id = here
        .save(home, &change(None, None, None, &old))
        .await
        .unwrap()
        .remote_id;
    // The answer got lost, and it is tried again.
    let again = here
        .save(home, &change(None, None, None, &old))
        .await
        .unwrap();
    assert_eq!(again.remote_id, id);

    let news = there
        .changes(home, first.state.as_deref(), &known)
        .await
        .unwrap();
    assert_eq!(news.changed.len(), 1);
    let seen = news.changed.into_iter().next().unwrap();
    known.insert(seen.remote_id.clone(), seen.version.clone());
    let was = data(seen.body);
    assert_eq!(
        (&was.title, &was.start, &was.end, &was.rules),
        (&old.title, &old.start, &old.end, &old.rules)
    );
    assert_eq!((&was.uid, &was.reminders), (&old.uid, &old.reminders));

    // The other device takes one out and moves one.
    let mut new = was.clone();
    new.except.push(at("2026-06-09T19:00:00"));
    let moved = EventData {
        title: "Choir outside".into(),
        start: at("2026-06-16T18:00:00"),
        end: at("2026-06-16T20:00:00"),
        rules: Vec::new(),
        uid: String::new(),
        ..was.clone()
    };
    new.overrides
        .push((at("2026-06-16T19:00:00"), moved.clone()));
    let version = seen.version.as_deref();
    there
        .save(home, &change(Some(&id), version, Some(&was), &new))
        .await
        .unwrap();
    let now = here.event(home, &id).await.unwrap();
    let is = data(now.body);
    assert_eq!((&is.except, &is.rules), (&new.except, &new.rules));
    assert_eq!(
        (&is.overrides[0].0, &is.overrides[0].1.title),
        (&at("2026-06-16T19:00:00"), &moved.title)
    );
    assert_eq!(
        (&is.overrides[0].1.start, &is.overrides[0].1.end),
        (&moved.start, &moved.end)
    );

    // Whoever does not know that must not write over it, nor remove it.
    let mut late = was.clone();
    late.title = "Rehearsal".into();
    let refused = here
        .save(home, &change(Some(&id), version, Some(&was), &late))
        .await;
    assert_eq!(refused.unwrap_err().kind, ErrorKind::Conflict);
    let refused = here.delete(home, &id, version).await;
    assert_eq!(refused.unwrap_err().kind, ErrorKind::Conflict);

    here.delete(home, &id, now.version.as_deref())
        .await
        .unwrap();
    let gone = there
        .changes(home, news.state.as_deref(), &known)
        .await
        .unwrap();
    assert_eq!(gone.removed, std::slice::from_ref(&id));
    let all = there.changes(home, None, &known).await.unwrap();
    assert_eq!(all.all, Some(Vec::new()));
    assert_eq!(
        here.event(home, &id).await.unwrap_err().kind,
        ErrorKind::NotFound
    );
    // A state that nobody has given out.
    let odd = there.changes(home, Some("!?"), &known).await.unwrap();
    assert!(odd.all.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn more_events_than_fit_into_one_answer() {
    let Some(tb) = Testbed::get() else { return };
    let user = user(&tb, "jcalmany");
    let p = device(&tb, &user);
    let home = p.calendars().await.unwrap().remove(0).remote_id;
    for n in 0..120 {
        let day = Wall {
            time: "2026-06-02".into(),
            zone: None,
        };
        let one = EventData {
            uid: format!("many-{n}@example.com"),
            title: format!("Number {n}"),
            start: day.clone(),
            end: Wall {
                time: "2026-06-03".into(),
                ..day
            },
            ..EventData::default()
        };
        p.save(&home, &change(None, None, None, &one))
            .await
            .unwrap();
    }
    let all = p
        .changes(&home, None, &KnownEvents::default())
        .await
        .unwrap();
    assert_eq!((all.changed.len(), all.all.unwrap().len()), (120, 120));
    let one = data(all.changed.into_iter().next().unwrap().body);
    assert_eq!(
        (one.start.time.as_str(), one.end.time.as_str()),
        ("2026-06-02", "2026-06-03")
    );
}
