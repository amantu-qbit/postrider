//! Against a real server: Stalwart in the testbed.

use pr_caldav::CalDav;
use pr_net::{NetContext, NetOptions};
use pr_testbed::{Server, Testbed, User};
use pr_types::{
    CalendarProvider, Credential, ErrorKind, EventBody, EventChange, EventData, KnownEvents,
    RemoteEvent, StaticCredential,
};
use std::sync::Arc;

fn server(tb: &Testbed, user: &User, password: &str) -> CalDav {
    let net = NetContext::new(NetOptions {
        extra_roots: vec![tb.ca_der().to_vec().into()],
        ..NetOptions::default()
    })
    .unwrap();
    let session = &tb.jmap().session_url;
    let address = session.split("/jmap").next().unwrap();
    let password = Credential::Password(password.to_owned().into());
    CalDav::new(
        net,
        address,
        user.name.clone(),
        Arc::new(StaticCredential(password)),
    )
}

fn event(uid: &str, title: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Postrider//Test//EN\r\nBEGIN:VEVENT\r\nUID:{uid}\r\n\
         DTSTAMP:20260101T000000Z\r\nDTSTART:20260601T100000Z\r\nDTEND:20260601T110000Z\r\nSUMMARY:{title}\r\n\
         X-POSTRIDER-TEST:keep\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

fn change(uid: &str, title: &str, from: Option<&RemoteEvent>) -> EventChange {
    EventChange {
        remote_id: from.map(|e| e.remote_id.clone()),
        version: from.and_then(|e| e.version.clone()),
        uid: uid.to_owned(),
        ics: event(uid, title),
        data: EventData::default(),
        before: None,
    }
}

fn text(e: &RemoteEvent) -> &str {
    match &e.body {
        EventBody::Ics(text) => text,
        EventBody::Data(_) => panic!("CalDAV has text"),
    }
}

#[tokio::test]
async fn a_calendar_from_the_first_look_to_the_last_event() {
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user_on(Server::Stalwart, "caldav");
    let p = server(&tb, &user, &user.password);
    let calendars = p.calendars().await.unwrap();
    assert!(!calendars.is_empty());
    let c = calendars
        .iter()
        .find(|c| c.is_default)
        .unwrap_or(&calendars[0]);
    assert!(c.writable && c.version.is_some(), "{c:?}");
    let id = c.remote_id.as_str();
    let mut known = KnownEvents::new();

    // More than fit into one portion.
    for n in 0..60 {
        let uid = format!("many-{n}@test");
        p.save(id, &change(&uid, "One of many", None))
            .await
            .unwrap();
    }
    let mut state = None;
    let mut portions = 0;
    loop {
        let news = p.changes(id, state.as_deref(), &known).await.unwrap();
        portions += 1;
        for e in &news.changed {
            assert!(text(e).contains("X-POSTRIDER-TEST"), "unknown lines stay");
            assert!(e.version.is_some());
            known.insert(e.remote_id.clone(), e.version.clone());
        }
        state = news.state;
        if !news.more {
            assert_eq!(news.all.unwrap().len(), 60);
            break;
        }
    }
    assert_eq!((known.len(), portions), (60, 2));

    // Nothing is new, and the calendar says so.
    let quiet = p.changes(id, state.as_deref(), &known).await.unwrap();
    assert!(quiet.changed.is_empty() && quiet.removed.is_empty() && !quiet.more);

    // One that is there already is not overwritten.
    let again = p.save(id, &change("many-1@test", "Again", None)).await;
    assert_eq!(again.unwrap_err().kind, ErrorKind::Conflict);

    // Somebody else changes one, and removes another.
    let mut names: Vec<_> = known.keys().cloned().collect();
    names.sort();
    let (one, two) = (names[0].clone(), names[1].clone());
    let old = p.event(id, &one).await.unwrap();
    assert_eq!(old.version, known[&one]);
    let uid = text(&old)
        .lines()
        .find_map(|l| l.strip_prefix("UID:"))
        .unwrap()
        .to_owned();
    let written = p
        .save(id, &change(&uid, "Changed", Some(&old)))
        .await
        .unwrap();
    assert_eq!(written.remote_id, one);
    assert_ne!(written.version, old.version);
    p.delete(id, &two, known[&two].as_deref()).await.unwrap();
    let news = p.changes(id, state.as_deref(), &known).await.unwrap();
    assert_eq!(news.changed.len(), 1);
    assert!(text(&news.changed[0]).contains("SUMMARY:Changed"));
    assert_eq!(news.removed, std::slice::from_ref(&two));

    // Whoever still has the old version loses.
    let late = p.save(id, &change(&uid, "Late", Some(&old))).await;
    assert_eq!(late.unwrap_err().kind, ErrorKind::Conflict);
    let late = p.delete(id, &one, old.version.as_deref()).await;
    assert_eq!(late.unwrap_err().kind, ErrorKind::Conflict);
    let gone = p.delete(id, &two, known[&two].as_deref()).await;
    assert_eq!(gone.unwrap_err().kind, ErrorKind::NotFound);
    assert_eq!(
        p.event(id, &two).await.unwrap_err().kind,
        ErrorKind::NotFound
    );

    // Without a state everything is listed, and what is known is not fetched again.
    known.remove(&two);
    let news = p.changes(id, None, &known).await.unwrap();
    assert_eq!(news.changed.len(), 1);
    assert_eq!(news.all.unwrap().len(), 59);

    // Deleted and made again under the same name, all since the last time.
    let before = p.changes(id, state.as_deref(), &known).await.unwrap().state;
    let now = p.event(id, &one).await.unwrap();
    known.insert(one.clone(), now.version.clone());
    p.delete(id, &one, now.version.as_deref()).await.unwrap();
    let made = p.save(id, &change(&uid, "Back", None)).await.unwrap();
    assert_eq!(made.remote_id, one);
    let news = p.changes(id, before.as_deref(), &known).await.unwrap();
    let back: Vec<_> = news.changed.iter().map(|e| &e.remote_id).collect();
    assert_eq!(back, [&one]);
    tb.remove(&user);
}

#[tokio::test]
async fn a_wrong_password_is_said_to_be_one() {
    let Some(tb) = Testbed::get() else { return };
    let user = tb.user_on(Server::Stalwart, "caldavpw");
    let error = server(&tb, &user, "wrong").calendars().await.unwrap_err();
    assert_eq!(error.kind, ErrorKind::Auth);
    tb.remove(&user);
}
