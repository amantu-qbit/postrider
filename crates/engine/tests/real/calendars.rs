//! Calendars on Stalwart, together with another device that uses the same server.

use crate::desk::{Desk, jmap, testbed};
use pr_caldav::CalDav;
use pr_testbed::{Server, Testbed, User};
use pr_types::api::*;
use pr_types::*;
use std::sync::Arc;

const HOUR: i64 = 3600;
/// Monday, 1 June 2026, 10:00 in UTC.
const MONDAY: i64 = 1_780_308_000;
const DAY: i64 = 24 * HOUR;

fn address(tb: &Testbed) -> String {
    let session = &tb.jmap().session_url;
    session.split("/jmap").next().unwrap().to_owned()
}

fn network(tb: &Testbed) -> pr_net::NetContext {
    pr_net::NetContext::new(pr_net::NetOptions {
        extra_roots: vec![tb.ca_der().to_vec().into()],
        ..Default::default()
    })
    .unwrap()
}

/// Another device of the same user.
struct Other {
    p: CalDav,
    calendar: String,
}

impl Other {
    async fn new(tb: &Testbed, user: &User) -> Self {
        let net = network(tb);
        let password = Credential::Password(user.password.as_str().to_owned().into());
        let keys = Arc::new(StaticCredential(password));
        let p = CalDav::new(net, &address(tb), user.name.clone(), keys);
        let all = p.calendars().await.unwrap();
        let calendar = all.iter().find(|c| c.is_default).unwrap_or(&all[0]);
        let calendar = calendar.remote_id.clone();
        Self { p, calendar }
    }
    async fn all(&self) -> Vec<(RemoteEvent, String)> {
        let known = KnownEvents::new();
        let news = self.p.changes(&self.calendar, None, &known).await.unwrap();
        let text = |e: &RemoteEvent| match &e.body {
            EventBody::Ics(text) => text.replace("\r\n ", ""),
            EventBody::Data(_) => unreachable!(),
        };
        news.changed
            .into_iter()
            .map(|e| (e.clone(), text(&e)))
            .collect()
    }
    async fn with(&self, word: &str) -> Option<(RemoteEvent, String)> {
        self.all().await.into_iter().find(|(_, t)| t.contains(word))
    }
    async fn put(&self, before: Option<&RemoteEvent>, uid: &str, ics: String) {
        let change = EventChange {
            remote_id: before.map(|e| e.remote_id.clone()),
            version: before.and_then(|e| e.version.clone()),
            uid: uid.into(),
            ics,
            data: EventData::default(),
            before: None,
        };
        self.p.save(&self.calendar, &change).await.unwrap();
    }
    async fn edit(&self, word: &str, from: &str, to: &str) {
        let (event, text) = self.with(word).await.unwrap();
        assert!(text.contains(from), "{from} is not in {text}");
        let uid = text.lines().find_map(|l| l.strip_prefix("UID:")).unwrap();
        self.put(Some(&event), uid, text.replace(from, to)).await;
    }
}

fn fields(title: &str, start: i64) -> EventFields {
    EventFields {
        title: title.into(),
        location: String::new(),
        description: String::new(),
        url: String::new(),
        start,
        end: start + HOUR,
        all_day: false,
        zone: Some("Europe/Berlin".into()),
        repeat: Repeat::Never,
        reminders: vec![10],
        busy: true,
        private: false,
    }
}

fn weekly() -> Repeat {
    Repeat::Rule(RepeatRule {
        every: RepeatUnit::Week,
        interval: 1,
        weekdays: Vec::new(),
        same_weekday: false,
        until: None,
        count: Some(5),
    })
}

trait Calendaring {
    async fn page(&self, search: &str) -> Vec<Occurrence>;
    async fn detail(&self, event: EventRef) -> EventDetail;
    async fn write(
        &self,
        event: Option<EventRef>,
        to: CalendarId,
        f: EventFields,
        scope: EventScope,
    ) -> EventSaved;
    async fn sync(&self);
    /// Everything has arrived at the server, and nothing is being read from there.
    async fn settled(&self);
}
impl Calendaring for Desk {
    async fn page(&self, search: &str) -> Vec<Occurrence> {
        let req = EventListReq {
            from: MONDAY - 40 * DAY,
            until: MONDAY + 100 * DAY,
            search: search.into(),
        };
        self.engine.events_list(req).await.unwrap().events
    }
    async fn detail(&self, event: EventRef) -> EventDetail {
        self.engine.events_get(event).await.unwrap()
    }
    async fn write(
        &self,
        event: Option<EventRef>,
        calendar_id: CalendarId,
        fields: EventFields,
        scope: EventScope,
    ) -> EventSaved {
        let req = SaveEventReq {
            event,
            calendar_id,
            fields,
            was: None,
            scope,
        };
        self.engine.events_save(req).await.unwrap()
    }
    async fn sync(&self) {
        self.engine.calendars_sync_now(Empty {}).await.unwrap();
    }
    async fn settled(&self) {
        self.until("the changes are on the server", async || {
            let all = self.page("").await;
            let list = self.engine.calendars_list(Empty {}).await.unwrap();
            all.iter().all(|o| o.state != EventState::Waiting)
                && list.sources.iter().all(|s| !s.syncing)
        })
        .await;
    }
}

/// How the calendars are reached.
#[derive(Clone, Copy, PartialEq)]
enum Over {
    /// Those of the mail account, with one click.
    Jmap,
    /// The same server, entered by hand.
    CalDav,
}

async fn connected(tb: &Testbed, user: &User, over: Over) -> (Desk, CalendarId) {
    let d = Desk::new(tb).await;
    if over == Over::Jmap {
        let account_id = d.add(user, jmap(tb, user)).await.unwrap().id;
        let list = d.engine.calendars_list(Empty {}).await.unwrap();
        assert!(list.sources.is_empty() && list.offers.len() == 1);
        let req = ConnectCalendarsReq {
            account_id,
            confirmed_host: None,
            oauth_flow: None,
        };
        let source = d.engine.calendars_connect(req).await.unwrap();
        assert_eq!(
            (source.account_id, source.host.as_str()),
            (Some(account_id), "localhost")
        );
    } else {
        let req = AddCalendarServerReq {
            name: String::new(),
            url: format!("https://localhost:{}", tb.jmap().https_any_port),
            username: user.name.clone(),
            password: user.password.clone().into(),
        };
        d.engine.calendars_add_server(req).await.unwrap();
    }
    let list = d.engine.calendars_list(Empty {}).await.unwrap();
    assert!(list.offers.is_empty());
    let standard = list.calendars.iter().find(|c| c.is_default).unwrap();
    assert!(standard.writable && standard.visible);
    (d, standard.id)
}

#[tokio::test(flavor = "multi_thread")]
async fn events_go_both_ways_over_jmap() {
    events_go_both_ways(Over::Jmap).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn events_go_both_ways_over_caldav() {
    events_go_both_ways(Over::CalDav).await;
}

async fn events_go_both_ways(over: Over) {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(
        Server::Stalwart,
        match over {
            Over::Jmap => "engine-calendar-jmap",
            Over::CalDav => "engine-calendar-dav",
        },
    );
    let (d, calendar) = connected(&tb, &user, over).await;
    let other = Other::new(&tb, &user).await;

    // Shown at once, and on the server a moment later.
    let saved = d
        .write(None, calendar, fields("Dentist", MONDAY), EventScope::All)
        .await;
    let seen = d.page("").await;
    assert_eq!(
        (seen.len(), seen[0].title.as_str(), seen[0].start),
        (1, "Dentist", MONDAY)
    );
    d.settled().await;
    let (_, text) = other.with("Dentist").await.unwrap();
    assert!(
        text.contains("DTSTART;TZID=Europe/Berlin:20260601T120000"),
        "{text}"
    );
    assert!(text.contains("BEGIN:VALARM"), "{text}");

    // Another device adds something that we do not know. It stays when the event is changed here.
    other
        .edit(
            "Dentist",
            "SUMMARY:Dentist",
            "X-OTHER-APP:keep\r\nSUMMARY:Dentist upstairs",
        )
        .await;
    d.sync().await;
    d.until("the new title", async || {
        d.page("upstairs").await.len() == 1
    })
    .await;
    let detail = d.detail(saved.event).await;
    let mut f = detail.fields;
    f.location = "Second floor".into();
    d.write(Some(saved.event), calendar, f, EventScope::All)
        .await;
    d.settled().await;
    let (_, text) = other.with("Dentist").await.unwrap();
    assert!(
        text.contains("X-OTHER-APP:keep") && text.contains(":Second floor"),
        "{text}"
    );

    // Moved, taken back, and deleted.
    let req = MoveEventReq {
        event: saved.event,
        start: MONDAY + DAY,
        end: MONDAY + DAY + 2 * HOUR,
        all_day: false,
        scope: EventScope::All,
    };
    let moved = d.engine.events_move(req).await.unwrap();
    d.settled().await;
    assert!(
        other
            .with("DTSTART;TZID=Europe/Berlin:20260602T120000")
            .await
            .is_some()
    );
    let undo = moved.undo.unwrap();
    d.engine.events_undo(UndoEventReq { undo }).await.unwrap();
    d.settled().await;
    assert!(
        other
            .with("DTSTART;TZID=Europe/Berlin:20260601T120000")
            .await
            .is_some()
    );
    assert!(d.engine.events_undo(UndoEventReq { undo }).await.is_err());
    let req = DeleteEventReq {
        event: saved.event,
        scope: EventScope::All,
    };
    let gone = d.engine.events_delete(req).await.unwrap();
    assert!(d.page("").await.is_empty());
    d.until("the server has deleted it", async || {
        other.all().await.is_empty()
    })
    .await;
    // Also that can be taken back.
    let undo = gone.undo.unwrap();
    d.engine.events_undo(UndoEventReq { undo }).await.unwrap();
    d.until("it is back", async || other.with("Dentist").await.is_some())
        .await;
    assert_eq!(d.page("").await.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_of_a_series_and_all_of_it_over_jmap() {
    one_of_a_series_and_all_of_it(Over::Jmap).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_of_a_series_and_all_of_it_over_caldav() {
    one_of_a_series_and_all_of_it(Over::CalDav).await;
}

async fn one_of_a_series_and_all_of_it(over: Over) {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(
        Server::Stalwart,
        match over {
            Over::Jmap => "engine-series-jmap",
            Over::CalDav => "engine-series-dav",
        },
    );
    let (d, calendar) = connected(&tb, &user, over).await;
    let other = Other::new(&tb, &user).await;
    let f = EventFields {
        repeat: weekly(),
        ..fields("Choir", MONDAY)
    };
    d.write(None, calendar, f, EventScope::All).await;
    let all = d.page("").await;
    let starts: Vec<_> = all.iter().map(|o| (o.start - MONDAY) / DAY).collect();
    assert_eq!(starts, [0, 7, 14, 21, 28]);
    let at = |n: usize| EventRef {
        event_id: all[n].event_id,
        instance: all[n].instance,
    };

    // The second one is elsewhere, the third one does not take place.
    let mut second = d.detail(at(1)).await.fields;
    second.location = "Town hall".into();
    d.write(Some(at(1)), calendar, second, EventScope::This)
        .await;
    let req = DeleteEventReq {
        event: at(2),
        scope: EventScope::This,
    };
    d.engine.events_delete(req).await.unwrap();
    // And all of them an hour later, by dragging the fourth.
    let req = MoveEventReq {
        event: at(3),
        start: all[3].start + HOUR,
        end: all[3].end + HOUR,
        all_day: false,
        scope: EventScope::All,
    };
    d.engine.events_move(req).await.unwrap();
    let check = |all: Vec<Occurrence>| {
        let seen: Vec<_> = all
            .iter()
            .map(|o| ((o.start - MONDAY) / HOUR, o.location.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                (1, ""),
                (7 * 24 + 1, "Town hall"),
                (21 * 24 + 1, ""),
                (28 * 24 + 1, "")
            ]
        );
    };
    check(d.page("").await);
    d.settled().await;
    check(d.page("").await);
    let (_, text) = other.with("Choir").await.unwrap();
    assert_eq!(text.matches("BEGIN:VEVENT").count(), 2, "{text}");
    assert!(
        text.contains("EXDATE") && text.contains("RECURRENCE-ID"),
        "{text}"
    );
    // A second device that only knows the server sees the same.
    let (d2, _) = connected(&tb, &user, over).await;
    d2.until("the events", async || d2.page("").await.len() == 4)
        .await;
    check(d2.page("").await);
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_in_two_places_are_brought_together_or_shown_over_jmap() {
    changes_in_two_places_are_brought_together_or_shown(Over::Jmap).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_in_two_places_are_brought_together_or_shown_over_caldav() {
    changes_in_two_places_are_brought_together_or_shown(Over::CalDav).await;
}

async fn changes_in_two_places_are_brought_together_or_shown(over: Over) {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(
        Server::Stalwart,
        match over {
            Over::Jmap => "engine-clash-jmap",
            Over::CalDav => "engine-clash-dav",
        },
    );
    let (mut d, calendar) = connected(&tb, &user, over).await;
    let other = Other::new(&tb, &user).await;
    let saved = d
        .write(None, calendar, fields("Rehearsal", MONDAY), EventScope::All)
        .await;
    d.settled().await;
    let r = saved.event;

    // The other device has changed the description, and this one the title, before they knew of each other.
    other
        .edit(
            "Rehearsal",
            "SUMMARY:",
            "DESCRIPTION:Bring notes\r\nSUMMARY:",
        )
        .await;
    let mut f = d.detail(r).await.fields;
    assert_eq!(f.description, "");
    f.title = "Dress rehearsal".into();
    d.write(Some(r), calendar, f, EventScope::All).await;
    d.until("both changes are here", async || {
        let e = d.detail(r).await;
        e.state == EventState::Synced && e.fields.description == "Bring notes"
    })
    .await;
    d.settled().await;
    let (_, text) = other.with("Bring notes").await.unwrap();
    assert!(text.contains("SUMMARY:Dress rehearsal"), "{text}");

    // Now both change the title. Neither gets lost, and the user decides.
    for (keep_mine, theirs) in [(false, "Theirs"), (true, "Theirs again")] {
        d.forget_events().await;
        let title = d.detail(r).await.fields.title;
        let line = format!("SUMMARY:{title}");
        other
            .edit("Bring notes", &line, &format!("SUMMARY:{theirs}"))
            .await;
        let mut f = d.detail(r).await.fields;
        f.title = "Mine".into();
        d.write(Some(r), calendar, f, EventScope::All).await;
        let told = d.event("a conflict", |e| match e {
            AppEvent::EventConflict { event_id, .. } => Some(*event_id),
            _ => None,
        });
        assert_eq!(told.await, r.event_id);
        let e = d.detail(r).await;
        assert_eq!(
            (e.state, e.fields.title.as_str()),
            (EventState::Conflict, "Mine")
        );
        assert_eq!(e.theirs.unwrap().title, theirs);
        let req = SettleEventReq {
            event_id: r.event_id,
            keep_mine,
        };
        d.engine.events_settle(req).await.unwrap();
        d.settled().await;
        let winner = if keep_mine { "Mine" } else { theirs };
        assert_eq!(d.detail(r).await.fields.title, winner);
        assert!(other.with(&format!("SUMMARY:{winner}")).await.is_some());
    }

    d.settled().await;
    // It is deleted elsewhere while it is changed here.
    d.forget_events().await;
    let (event, _) = other.with("Mine").await.unwrap();
    let version = event.version.as_deref();
    other
        .p
        .delete(&other.calendar, &event.remote_id, version)
        .await
        .unwrap();
    let mut f = d.detail(r).await.fields;
    f.title = "Still wanted".into();
    d.write(Some(r), calendar, f, EventScope::All).await;
    d.event("a conflict", |e| {
        matches!(e, AppEvent::EventConflict { .. }).then_some(())
    })
    .await;
    let e = d.detail(r).await;
    assert!(e.theirs.is_none() && e.state == EventState::Conflict);
    let req = SettleEventReq {
        event_id: r.event_id,
        keep_mine: true,
    };
    d.engine.events_settle(req).await.unwrap();
    d.until("it is on the server again", async || {
        other.with("Still wanted").await.is_some()
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_by_itself_works_offline_and_after_a_restart() {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(Server::Stalwart, "engine-caldav");
    let front = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = front.local_addr().unwrap().port();
    let (up, open) = tokio::sync::watch::channel(true);
    let behind = tb.jmap().https_any_port;
    let _front = tokio::spawn(relay(front, behind, open));

    let mut d = Desk::new(&tb).await;
    let req = |password: &str, url: String| AddCalendarServerReq {
        name: "Garden".into(),
        url,
        username: user.name.clone(),
        password: password.into(),
    };
    let url = format!("https://localhost:{port}");
    // Not with a wrong password, and never without encryption.
    let wrong = d
        .engine
        .calendars_add_server(req("wrong", url.clone()))
        .await;
    assert_eq!(wrong.unwrap_err().kind, ErrorKind::Auth);
    let plain = req(&user.password, "http://dav.example.org".into());
    assert_eq!(
        d.engine.calendars_add_server(plain).await.unwrap_err().kind,
        ErrorKind::TlsRequired
    );
    let source = d
        .engine
        .calendars_add_server(req(&user.password, url))
        .await
        .unwrap();
    assert_eq!((source.name.as_str(), source.account_id), ("Garden", None));
    let list = d.engine.calendars_list(Empty {}).await.unwrap();
    let calendar = list.calendars.iter().find(|c| c.is_default).unwrap().id;
    d.write(
        None,
        calendar,
        fields("Water the beans", MONDAY),
        EventScope::All,
    )
    .await;
    d.settled().await;

    // The connection is gone. Everything can still be seen and changed, and is sent later.
    up.send(false).unwrap();
    let saved = d
        .write(
            None,
            calendar,
            fields("Pick the beans", MONDAY + DAY),
            EventScope::All,
        )
        .await;
    d.restart().await;
    assert_eq!(d.page("beans").await.len(), 2);
    let state = async || d.engine.calendars_list(Empty {}).await.unwrap().sources[0].clone();
    d.sync().await;
    d.until("the source says what is wrong", async || {
        state().await.error.is_some()
    })
    .await;
    assert_eq!(d.detail(saved.event).await.state, EventState::Waiting);
    let other = Other::new(&tb, &user).await;
    assert!(other.with("Pick").await.is_none());
    up.send(true).unwrap();
    d.sync().await;
    d.until("it has arrived", async || {
        other.with("Pick").await.is_some()
    })
    .await;
    d.settled().await;
    d.until("nothing is wrong any more", async || {
        state().await.error.is_none()
    })
    .await;

    // Given up, it leaves nothing here and everything there.
    let req = CalendarSourceRef {
        source_id: source.id,
    };
    d.engine.calendars_disconnect(req).await.unwrap();
    assert!(d.page("").await.is_empty());
    assert_eq!(other.all().await.len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_does_not_vanish_at_once_with_its_calendar() {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(Server::Stalwart, "engine-gone");
    let other = Other::new(&tb, &user).await;
    // The first one cannot be deleted there, so there has to be another one.
    let base = url::Url::parse(&address(&tb)).unwrap();
    let shed = base
        .join(&other.calendar)
        .unwrap()
        .join("../shed/")
        .unwrap();
    let ask = async |method: &str| {
        let http = network(&tb).http_account();
        let request = http.request(method.parse().unwrap(), shed.clone());
        let request = request.basic_auth(&user.name, Some(&user.password));
        let status = request.send().await.unwrap().status();
        assert!(status.is_success(), "{method} {shed}: {status}");
    };
    ask("MKCALENDAR").await;
    let (d, first) = connected(&tb, &user, Over::CalDav).await;
    let list = d.engine.calendars_list(Empty {}).await.unwrap();
    let calendar = list.calendars.iter().find(|c| c.id != first).unwrap().id;
    d.settled().await;
    ask("DELETE").await;
    let f = fields("Mend the fence", MONDAY);
    d.write(None, calendar, f, EventScope::All).await;
    let state = async || d.engine.calendars_list(Empty {}).await.unwrap();
    for _ in 0..2 {
        let before = state().await.sources[0].last_sync;
        // It is told in seconds.
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        d.sync().await;
        d.until("the calendars were read again", async || {
            state().await.sources[0].last_sync > before
        })
        .await;
        assert_eq!(d.page("fence").await.len(), 1);
        assert_eq!(state().await.calendars.len(), 2);
    }
}

/// Passes everything on as long as `open` says so. The certificate of the server is good for every port.
async fn relay(
    front: tokio::net::TcpListener,
    port: u16,
    open: tokio::sync::watch::Receiver<bool>,
) {
    loop {
        let (mut a, _) = front.accept().await.unwrap();
        let mut open = open.clone();
        if !*open.borrow() {
            continue;
        }
        tokio::spawn(async move {
            let mut b = tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .unwrap();
            tokio::select! {
                _ = tokio::io::copy_bidirectional(&mut a, &mut b) => {}
                _ = open.wait_for(|o| !o) => {}
            }
        });
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn reminders_come_once() {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(Server::Stalwart, "engine-remind");
    let (mut d, calendar) = connected(&tb, &user, Over::Jmap).await;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    // In ten minutes and a few seconds, and its reminder is ten minutes before that.
    let start = i64::try_from(now).unwrap() + 10 * 60 + 5;
    let f = EventFields {
        location: "Platform 2".into(),
        ..fields("The train", start)
    };
    let saved = d.write(None, calendar, f, EventScope::All).await;
    let reminds = |e: &AppEvent| match e {
        AppEvent::Remind {
            event, title, body, ..
        } => Some((*event, title.clone(), body.clone())),
        _ => None,
    };
    let (event, title, body) = d.event("a reminder", reminds).await;
    assert_eq!((event, title.as_str()), (saved.event, "The train"));
    assert!(body.ends_with("Platform 2"), "{body}");
    // Not again, also not after a restart.
    d.settled().await;
    d.restart().await;
    d.sync().await;
    let again = tokio::time::timeout(
        std::time::Duration::from_secs(4),
        d.event("nothing", reminds),
    );
    assert!(again.await.is_err());
}

/// What an organizer sends by mail.
fn invitation(user: &User, uid: &str) -> Vec<u8> {
    format!(
        "From: Olga <olga@example.com>\r\nTo: {0}\r\nSubject: Invitation\r\nMessage-ID: <{uid}>\r\nMIME-Version: 1.0\r\n\
         Content-Type: text/calendar; method=REQUEST; charset=utf-8\r\n\r\n\
         BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Example//EN\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nUID:{uid}\r\n\
         DTSTAMP:20260501T000000Z\r\nDTSTART:20260603T100000Z\r\nDTEND:20260603T110000Z\r\nSUMMARY:Garden plan\r\n\
         ORGANIZER;CN=Olga:mailto:olga@example.com\r\nATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE:mailto:{0}\r\n\
         END:VEVENT\r\nEND:VCALENDAR\r\n",
        user.name
    )
    .into_bytes()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_accepted_invitation_is_in_the_calendar_once() {
    let Some(tb) = testbed() else { return };
    let user = tb.user_on(Server::Stalwart, "engine-invited");
    let (d, calendar) = connected(&tb, &user, Over::Jmap).await;
    let account = d.accounts().await[0].id;
    tokio::task::block_in_place(|| tb.deliver(&user, &invitation(&user, "garden-1@example.com")));
    d.until_inbox(account, 1).await;
    let req = ListReq {
        view: View::Role {
            role: MailboxRole::Inbox,
            account_id: None,
            category: None,
        },
        offset: 0,
        limit: 10,
        preview: false,
    };
    let thread_id = d.engine.threads_list(req).await.unwrap().items[0].id;
    let message = async || {
        let t = d.engine.threads_get(ThreadRef { thread_id }).await.unwrap();
        t.messages[0].clone()
    };
    d.until("the invitation", async || message().await.invite.is_some())
        .await;
    let m = message().await;
    assert_eq!(m.invite.unwrap().in_calendar, None);
    let answer = async |response| {
        let req = RespondInviteReq {
            message_id: m.id,
            response,
            comment: None,
            calendar_id: Some(calendar),
        };
        d.engine.messages_respond_invite(req).await.unwrap();
    };
    answer(InviteResponse::Accepted).await;
    let all = d.page("").await;
    assert_eq!(all.len(), 1);
    assert!(all[0].invited);
    let place = message().await.invite.unwrap().in_calendar.unwrap();
    assert_eq!(place.event_id, all[0].event_id);
    d.settled().await;
    let other = Other::new(&tb, &user).await;
    let answers = |text: &str, what: &str| text.contains(&format!("PARTSTAT={what}"));
    let (_, text) = other.with("Garden plan").await.unwrap();
    assert!(answers(&text, "ACCEPTED"), "{text}");
    // Another answer changes the one that is there.
    answer(InviteResponse::Tentative).await;
    d.settled().await;
    d.until("the new answer", async || {
        let (_, text) = other.with("Garden plan").await.unwrap();
        answers(&text, "TENTATIVE")
    })
    .await;
    assert_eq!((d.page("").await.len(), other.all().await.len()), (1, 1));
    // The time is the organizer's to change.
    let detail = d.detail(place).await;
    assert!(!detail.can_edit && detail.can_delete);
}
