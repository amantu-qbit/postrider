//! Rules and dates there and back, and the provider against a few lines that behave like the service.

use super::*;
use pr_types::{Credential, StaticCredential};
use std::sync::Mutex;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

fn at(time: &str, zone: Option<&str>) -> Wall {
    Wall {
        time: time.into(),
        zone: zone.map(str::to_owned),
    }
}
fn berlin(time: &str) -> Wall {
    at(time, Some("Europe/Berlin"))
}

fn event(rules: &[&str]) -> EventData {
    EventData {
        uid: "one@example.com".into(),
        title: "Choir".into(),
        start: berlin("2026-06-02T19:00:00"),
        end: berlin("2026-06-02T21:00:00"),
        rules: rules.iter().map(|r| (*r).to_owned()).collect(),
        busy: true,
        ..EventData::default()
    }
}

#[test]
fn rules_there_and_back() {
    for (given, back) in [
        ("FREQ=DAILY;INTERVAL=3", "FREQ=DAILY;INTERVAL=3"),
        ("FREQ=WEEKLY", "FREQ=WEEKLY;BYDAY=TU;WKST=MO"),
        (
            "FREQ=WEEKLY;BYDAY=TU,TH;COUNT=9;WKST=SU",
            "FREQ=WEEKLY;BYDAY=TU,TH;WKST=SU;COUNT=9",
        ),
        ("FREQ=MONTHLY", "FREQ=MONTHLY;BYMONTHDAY=2"),
        ("FREQ=MONTHLY;BYDAY=1TU", "FREQ=MONTHLY;BYDAY=1TU"),
        ("FREQ=MONTHLY;BYDAY=-1TU", "FREQ=MONTHLY;BYDAY=-1TU"),
        (
            "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1",
            "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1",
        ),
        (
            "FREQ=YEARLY;UNTIL=20300602T215959Z",
            "FREQ=YEARLY;BYMONTH=6;BYMONTHDAY=2;UNTIL=20300602T215959Z",
        ),
        (
            "FREQ=YEARLY;BYMONTH=6;BYDAY=1TU",
            "FREQ=YEARLY;BYMONTH=6;BYDAY=1TU",
        ),
    ] {
        let d = event(&[given]);
        let sent = recurrence(&d).unwrap();
        assert_eq!(rule(&sent, &d.start).as_deref(), Some(back), "{sent}");
    }
    for bad in [
        "FREQ=HOURLY",
        "FREQ=WEEKLY;BYHOUR=9",
        "FREQ=MONTHLY;BYDAY=1TU,2TU",
        "FREQ=MONTHLY;BYMONTHDAY=-1",
        "FREQ=DAILY;INTERVAL=0",
        "x",
        "BYDAY=ö",
    ] {
        assert_eq!(
            recurrence(&event(&[bad])).unwrap_err().kind,
            ErrorKind::Unsupported,
            "{bad}"
        );
    }
    assert!(recurrence(&event(&["FREQ=DAILY", "FREQ=WEEKLY"])).is_err());
    for bad in [
        json!({}),
        json!({ "pattern": { "type": "weekly" }, "range": {} }),
        json!({ "pattern": [], "range": 1 }),
    ] {
        assert_eq!(rule(&bad, &berlin("2026-06-02T19:00:00")), None);
    }
}

#[test]
fn an_event_as_the_service_writes_it() {
    let e: Event = serde_json::from_value(json!({
        "id": "S", "changeKey": "v7", "iCalUId": "uid", "type": "seriesMaster", "subject": "Choir", "isAllDay": false,
        "body": { "contentType": "text", "content": "Bring notes\r\n" }, "location": { "displayName": "Hall" },
        "start": { "dateTime": "2026-06-02T17:00:00.0000000", "timeZone": "UTC" }, "end": { "dateTime": "2026-06-02T19:00:00.0000000", "timeZone": "UTC" },
        "originalStartTimeZone": "W. Europe Standard Time", "showAs": "busy", "sensitivity": "normal", "isReminderOn": true, "reminderMinutesBeforeStart": 15,
        "isOrganizer": true, "organizer": { "emailAddress": { "address": "me@example.com", "name": "Me" } }, "attendees": [],
        "recurrence": { "pattern": { "type": "weekly", "interval": 1, "daysOfWeek": ["tuesday"], "firstDayOfWeek": "monday" }, "range": { "type": "noEnd", "startDate": "2026-06-02" } },
        "cancelledOccurrences": ["OID.S.2026-06-09"],
        "exceptionOccurrences": [{ "id": "X", "subject": "Choir outside", "originalStart": "2026-06-16T17:00:00Z", "start": { "dateTime": "2026-06-16T18:00:00.0000000" }, "end": { "dateTime": "2026-06-16T20:00:00.0000000" } }],
        "somethingNew": [1, 2]
    }))
    .unwrap();
    let remote = e.remote();
    let EventBody::Data(d) = remote.body else {
        panic!()
    };
    assert_eq!(
        (remote.version.as_deref(), d.start.clone()),
        (Some("v7"), berlin("2026-06-02T19:00:00"))
    );
    assert_eq!(
        (d.description.as_str(), d.reminders.as_slice()),
        ("Bring notes", &[900][..])
    );
    assert_eq!(d.organizer, None);
    assert_eq!(d.except, [berlin("2026-06-09T19:00:00")]);
    let (id, one) = &d.overrides[0];
    assert_eq!(
        (id, one.title.as_str()),
        (&berlin("2026-06-16T19:00:00"), "Choir outside")
    );
    assert_eq!(one.start, berlin("2026-06-16T20:00:00"));
}

#[test]
fn only_what_has_changed_is_written() {
    let old = event(&["FREQ=WEEKLY"]);
    let new = EventData {
        title: "Choir practice".into(),
        ..old.clone()
    };
    let names = |b: &EventData, d: &EventData| {
        differences(Some(b), d)
            .unwrap()
            .keys()
            .cloned()
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&old, &old), Vec::<String>::new());
    assert_eq!(names(&old, &new), ["subject"]);
    let day = EventData {
        start: at("2026-06-02", None),
        end: at("2026-06-04", None),
        rules: Vec::new(),
        ..old.clone()
    };
    let body = differences(None, &day).unwrap();
    assert_eq!(
        body["end"],
        json!({ "dateTime": "2026-06-04T00:00:00", "timeZone": "UTC" })
    );
    assert_eq!(body["isAllDay"], json!(true));
    assert_eq!(
        differences(Some(&old), &day).unwrap()["recurrence"],
        Value::Null
    );
}

type Requests = Arc<Mutex<Vec<(String, String, Value)>>>;

/// Answers every request with what `answer` makes of it.
async fn service(
    answer: impl Fn(&str, &str) -> (u16, Value) + Send + Sync + 'static,
) -> (GraphCalendars, Requests) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1.0", listener.local_addr().unwrap());
    let (seen, answer) = (Requests::default(), Arc::new(answer));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let (log, answer) = (log.clone(), answer.clone());
            tokio::spawn(async move {
                let mut stream = BufReader::new(stream);
                loop {
                    let mut head = Vec::new();
                    let mut length = 0;
                    loop {
                        let mut line = String::new();
                        if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        if line.trim().is_empty() {
                            break;
                        }
                        if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            length = n.trim().parse().unwrap();
                        }
                        head.push(line);
                    }
                    let mut body = vec![0; length];
                    stream.read_exact(&mut body).await.unwrap();
                    let mut words = head[0].split(' ');
                    let (method, path) = (
                        words.next().unwrap().to_owned(),
                        words.next().unwrap().to_owned(),
                    );
                    let (status, reply) = answer(&method, &path);
                    let body = serde_json::from_slice(&body).unwrap_or_default();
                    log.lock().unwrap().push((method, path, body));
                    let reply = if status == 204 {
                        String::new()
                    } else {
                        reply.to_string()
                    };
                    let text = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{reply}",
                        reply.len()
                    );
                    stream.get_mut().write_all(text.as_bytes()).await.unwrap();
                }
            });
        }
    });
    let net = NetContext::new(pr_net::NetOptions::default()).unwrap();
    let token = Arc::new(StaticCredential(Credential::Bearer(
        "token".to_owned().into(),
    )));
    (
        GraphCalendars::new(net, token).with_base(&base).unwrap(),
        seen,
    )
}

fn change(remote_id: Option<&str>, before: Option<EventData>, data: EventData) -> EventChange {
    EventChange {
        remote_id: remote_id.map(str::to_owned),
        version: remote_id.map(|_| "v1".to_owned()),
        uid: data.uid.clone(),
        ics: String::new(),
        data,
        before,
    }
}

#[tokio::test]
async fn only_what_is_new_is_read() {
    let (p, seen) = service(|_, path| {
        let one = |id: &str, v: &str| json!({ "id": id, "changeKey": v, "start": { "dateTime": "2026-06-02T17:00:00" }, "end": { "dateTime": "2026-06-02T18:00:00" } });
        match path.split('?').next().unwrap() {
            "/v1.0/me/calendars" => (200, json!({ "value": [{ "id": "C", "name": "Calendar", "color": "auto", "hexColor": "", "canEdit": true, "isDefaultCalendar": true }] })),
            "/v1.0/me/calendars/C/events" => (200, json!({ "value": [one("A", "1"), one("B", "2"), one("Gone", "1")] })),
            "/v1.0/me/events/B" => (200, one("B", "2")),
            _ => (404, json!({ "error": { "code": "ErrorItemNotFound", "message": "no" } })),
        }
    })
    .await;
    let c = p.calendars().await.unwrap();
    assert!(c[0].writable && c[0].is_default && c[0].color.is_none());
    let known = KnownEvents::from([
        ("A".into(), Some("1".into())),
        ("B".into(), Some("1".into())),
        ("Old".into(), None),
    ]);
    let news = p.changes("C", None, &known).await.unwrap();
    assert_eq!(news.changed.len(), 1);
    assert_eq!(
        (
            news.changed[0].remote_id.as_str(),
            news.more,
            news.state.is_some()
        ),
        ("B", false, true)
    );
    assert_eq!(news.all.unwrap(), ["A", "B", "Gone"]);
    assert!(
        !seen
            .lock()
            .unwrap()
            .iter()
            .any(|(_, path, _)| path.contains("events/A"))
    );
}

#[tokio::test]
async fn an_event_is_not_made_twice() {
    let (p, seen) = service(|method, _| match method {
        "POST" => (
            409,
            json!({ "error": { "code": "ErrorDuplicateTransactionId", "message": "again" } }),
        ),
        _ => (
            200,
            json!({ "value": [{ "id": "Before", "changeKey": "1" }] }),
        ),
    })
    .await;
    let done = p.save("C", &change(None, None, event(&[]))).await.unwrap();
    assert_eq!((done.remote_id.as_str(), done.version), ("Before", None));
    assert_eq!(
        seen.lock().unwrap()[0].2["transactionId"],
        json!("one@example.com")
    );
}

#[tokio::test]
async fn single_events_of_a_series_are_changed_one_by_one() {
    let (p, seen) = service(|method, path| match (method, path.split('?').next().unwrap()) {
        ("GET", "/v1.0/me/events/S") => (200, json!({ "id": "S", "changeKey": "v1" })),
        ("GET", "/v1.0/me/events/S/instances") => (200, json!({ "value": [
            { "id": "I9", "originalStart": "2026-06-09T17:00:00Z" }, { "id": "I16", "originalStart": "2026-06-16T17:00:00Z" }] })),
        ("DELETE", _) => (204, Value::Null),
        _ => (200, json!({ "id": "x" })),
    })
    .await;
    let old = event(&["FREQ=WEEKLY"]);
    let other = EventData {
        location: "Hall".into(),
        start: berlin("2026-06-16T19:00:00"),
        end: berlin("2026-06-16T21:00:00"),
        rules: Vec::new(),
        ..old.clone()
    };
    let new = EventData {
        except: vec![berlin("2026-06-09T19:00:00")],
        overrides: vec![(berlin("2026-06-16T19:00:00"), other)],
        ..old.clone()
    };
    p.save("C", &change(Some("S"), Some(old.clone()), new.clone()))
        .await
        .unwrap();
    let written: Vec<_> = seen
        .lock()
        .unwrap()
        .drain(..)
        .filter(|(m, ..)| m != "GET")
        .map(|(m, p, b)| (m, p, b.get("location").cloned()))
        .collect();
    assert_eq!(
        written,
        [
            ("DELETE".into(), "/v1.0/me/events/I9".into(), None),
            (
                "PATCH".into(),
                "/v1.0/me/events/I16".into(),
                Some(json!({ "displayName": "Hall" }))
            ),
        ]
    );
    // Bringing one back takes the rule being written again, and then the others as well.
    let back = EventData {
        except: Vec::new(),
        ..new.clone()
    };
    p.save("C", &change(Some("S"), Some(new), back))
        .await
        .unwrap();
    let written: Vec<_> = seen
        .lock()
        .unwrap()
        .drain(..)
        .filter(|(m, ..)| m != "GET")
        .map(|(_, p, b)| (p, b.get("recurrence").is_some()))
        .collect();
    assert_eq!(
        written,
        [
            ("/v1.0/me/events/S".into(), true),
            ("/v1.0/me/events/I16".into(), false)
        ]
    );
    // Somebody else was faster.
    let mut late = change(Some("S"), Some(old.clone()), old);
    late.version = Some("v0".into());
    assert_eq!(
        p.save("C", &late).await.unwrap_err().kind,
        ErrorKind::Conflict
    );
    assert_eq!(
        p.delete("C", "S", Some("v0")).await.unwrap_err().kind,
        ErrorKind::Conflict
    );
    p.answer("C", "S", InviteResponse::Accepted).await.unwrap();
    let last = seen.lock().unwrap().last().unwrap().clone();
    assert_eq!(
        (last.1.as_str(), &last.2),
        (
            "/v1.0/me/events/S/accept",
            &json!({ "sendResponse": false })
        )
    );
}
