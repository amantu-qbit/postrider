use super::*;

fn own() -> Vec<String> {
    vec!["me@x.org".into(), "bob@x.org".into()]
}

fn invite(ics: &str) -> Invite {
    parse_invite(ics, &own()).unwrap()
}

/// A calendar with one event.
fn calendar(extra: &str, event: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nMETHOD:REQUEST\r\n{extra}BEGIN:VEVENT\r\nUID:1\r\nSUMMARY:x\r\n{event}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

fn times(extra: &str, event: &str) -> (Timestamp, Option<Timestamp>, bool) {
    let i = invite(&calendar(extra, event));
    (i.start, i.end, i.all_day)
}

const GOOGLE: &str = "BEGIN:VCALENDAR\r\nPRODID:-//Google Inc//Google Calendar 70.9054//EN\r\nVERSION:2.0\r\nCALSCALE:GREGORIAN\r\nMETHOD:REQUEST\r\nBEGIN:VEVENT\r\nDTSTART;TZID=Europe/Berlin:20250707T100000\r\nDTEND;TZID=Europe/Berlin:20250707T110000\r\nRRULE:FREQ=WEEKLY;BYDAY=MO\r\nDTSTAMP:20250701T081530Z\r\nORGANIZER;CN=Ann Example:mailto:ann@example.org\r\nUID:abc123@google.com\r\nATTENDEE;CUTYPE=INDIVIDUAL;ROLE=REQ-PARTICIPANT;PARTSTAT=ACCEPTED;RSVP=TRUE\r\n ;CN=Ann Example;X-NUM-GUESTS=0:mailto:ann@example.org\r\nATTENDEE;CUTYPE=INDIVIDUAL;ROLE=REQ-PARTICIPANT;PARTSTAT=NEEDS-ACTION;RSVP=\r\n TRUE;CN=bob@x.org;X-NUM-GUESTS=0:mailto:Bob@X.org\r\nDESCRIPTION:Agenda:\\n1. Hello\\, world\\n\r\nLOCATION:Room 5\\, first floor\r\nSEQUENCE:2\r\nSTATUS:CONFIRMED\r\nSUMMARY:Weekly gr\u{fc}n\r\n meeting\r\nBEGIN:VALARM\r\nACTION:DISPLAY\r\nDESCRIPTION:This is an event reminder\r\nTRIGGER:-P0DT0H10M0S\r\nEND:VALARM\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

#[test]
fn an_ordinary_invitation() {
    let i = invite(GOOGLE);
    assert_eq!(i.method, "REQUEST");
    assert_eq!(i.uid, "abc123@google.com");
    assert_eq!(i.title, "Weekly gr\u{fc}nmeeting");
    // 10:00 in Berlin in summer.
    assert_eq!(
        (i.start, i.end, i.all_day),
        (1_751_875_200, Some(1_751_878_800), false)
    );
    assert_eq!(i.location.as_deref(), Some("Room 5, first floor"));
    assert_eq!(i.description.as_deref(), Some("Agenda:\n1. Hello, world"));
    assert_eq!(
        i.organizer,
        Some(Address::new(Some("Ann Example"), "ann@example.org"))
    );
    assert_eq!(i.recurrence.as_deref(), Some("Weekly on Monday"));
    assert_eq!(i.attendees.len(), 2);
    assert_eq!(i.attendees[0].response, Some(InviteResponse::Accepted));
    assert_eq!(i.attendees[1].address.name, None);
    assert_eq!(i.my_response, None);
    let answered = GOOGLE.replace("NEEDS-ACTION", "tentative");
    assert_eq!(
        invite(&answered).my_response,
        Some(InviteResponse::Tentative)
    );
}

#[test]
fn whole_days_do_not_depend_on_where_you_are() {
    let day = 1_735_689_600; // 2025-01-01
    assert_eq!(
        times(
            "",
            "DTSTART;VALUE=DATE:20250101\r\nDTEND;VALUE=DATE:20250103"
        ),
        (day, Some(day + 86400), true)
    );
    assert_eq!(
        times(
            "",
            "DTSTART;VALUE=DATE:20250101\r\nDTEND;VALUE=DATE:20250102"
        ),
        (day, Some(day), true)
    );
    assert_eq!(times("", "DTSTART;VALUE=DATE:20250101"), (day, None, true));
    assert_eq!(
        times("", "DTSTART:20250101\r\nDURATION:P1W"),
        (day, Some(day + 6 * 86400), true)
    );
    // An end before the start is a mistake.
    assert_eq!(
        times(
            "",
            "DTSTART;VALUE=DATE:20250101\r\nDTEND;VALUE=DATE:20250101"
        ),
        (day, Some(day), true)
    );
    assert_eq!(
        times("", "DTSTART:20250101T100000Z\r\nDTEND:20250101T090000Z").1,
        None
    );
}

const OUTLOOK_ZONE: &str = "BEGIN:VTIMEZONE\r\nTZID:My \"own\" zone\r\nBEGIN:STANDARD\r\nDTSTART:16010101T030000\r\nTZOFFSETFROM:+0200\r\nTZOFFSETTO:+0100\r\nRRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=10\r\nEND:STANDARD\r\nBEGIN:DAYLIGHT\r\nDTSTART:16010101T020000\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200\r\nRRULE:FREQ=YEARLY;INTERVAL=1;BYDAY=-1SU;BYMONTH=3\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n";

#[test]
fn zones_of_all_kinds() {
    let nine_utc = 1_751_878_800; // 2025-07-07 09:00
    let winter = 1_736_240_400; // 2025-01-07 09:00
    for (id, summer_hour, winter_hour) in [
        ("Europe/Berlin", 11, 10),
        (
            "/freeassociation.sourceforge.net/Tzfile/Europe/Berlin",
            11,
            10,
        ),
        (
            "/citadel.org/20210210_1/America/Argentina/Buenos_Aires",
            6,
            6,
        ),
        ("W. Europe Standard Time", 11, 10),
        ("Eastern Standard Time", 5, 4),
        ("India Standard Time", 14, 14),
        ("Manitoba Standard Time", 4, 3),
        ("US/Eastern", 5, 4),
        ("CET", 11, 10),
        ("UTC", 9, 9),
        ("GMT", 9, 9),
        ("My 'own' zone", 11, 10),
    ] {
        let minutes = if id.starts_with("India") { 30 } else { 0 };
        let extra = OUTLOOK_ZONE.replace('"', "'");
        for (date, hour, want) in [
            ("20250707", summer_hour, nine_utc),
            ("20250107", winter_hour, winter),
        ] {
            let event = format!("DTSTART;TZID=\"{id}\":{date}T{hour:02}{minutes:02}00");
            assert_eq!(times(&extra, &event).0, want, "{id} {date}");
        }
    }
    assert_eq!(times("", "DTSTART:20250707T090000Z").0, nine_utc);
    // Nobody knows where this is; the clock of the reader is the best guess.
    let here = jiff::civil::date(2025, 7, 7)
        .at(9, 0, 0, 0)
        .to_zoned_datetime(TimeZone::system())
        .unwrap();
    for event in [
        "DTSTART:20250707T090000",
        "DTSTART;TZID=Nowhere/Land:20250707T090000",
        "DTSTART;TZID=../../etc/passwd:20250707T090000",
    ] {
        assert_eq!(times("", event).0, here.timestamp().as_second());
    }
}

#[test]
fn rules_in_the_message_agree_with_the_time_zone_database() {
    let zones = VCalendar::parse(OUTLOOK_ZONE).zones(TimeZone::UTC);
    let berlin = TimeZone::get("Europe/Berlin").unwrap();
    // Every half hour of the days on which the clocks change, and every week in between.
    let mut at = jiff::civil::date(2024, 1, 3).at(0, 0, 0, 0);
    while at.year() < 2027 {
        let zone = Zone::Named("My \"own\" zone".into());
        let ours = zones.resolve(&Moment { local: at, zone });
        assert_eq!(ours, berlin.to_timestamp(at).unwrap().as_second(), "{at}");
        let critical = matches!(at.month(), 3 | 10) && at.day() > 23;
        let step = if critical { 30 } else { 60 * 24 };
        at = at
            .checked_add(jiff::SignedDuration::from_mins(step))
            .unwrap();
    }
}

#[test]
fn time_zones_with_dates_and_ends() {
    let zone = "BEGIN:VTIMEZONE\r\nTZID:Mine\r\nBEGIN:STANDARD\r\nDTSTART:20000101T000000\r\nTZOFFSETFROM:+0000\r\nTZOFFSETTO:+0100\r\nRDATE:20201101T020000,20211101T020000\r\nEND:STANDARD\r\nBEGIN:DAYLIGHT\r\nDTSTART:20100401T020000\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0230\r\nRRULE:FREQ=YEARLY;BYMONTH=4;BYMONTHDAY=8,9,10,11,12,13,14;BYDAY=SU;UNTIL=20210430T000000Z\r\nEND:DAYLIGHT\r\nEND:VTIMEZONE\r\n";
    let offset = |local: &str| {
        times(zone, &format!("DTSTART;TZID=Mine:{local}T120000\r\nX:y")).0
            - times("", &format!("DTSTART:{local}T120000Z")).0
    };
    assert_eq!(offset("19990101"), 0, "before all rules");
    assert_eq!(offset("20050101"), -3600);
    assert_eq!(offset("20210410"), -3600);
    assert_eq!(
        offset("20210412"),
        -9000,
        "after the second Sunday of April"
    );
    assert_eq!(offset("20211102"), -3600);
    assert_eq!(offset("20220701"), -3600, "the rule has ended");
}

#[test]
fn cancellations_updates_and_answers() {
    let cancelled = calendar("", "DTSTART:20250707T090000Z\r\nSTATUS:CANCELLED");
    assert_eq!(invite(&cancelled).method, "CANCEL");
    assert_eq!(
        invite(
            &cancelled
                .replace("REQUEST", "cancel")
                .replace("STATUS:CANCELLED\r\n", "")
        )
        .method,
        "CANCEL"
    );
    assert_eq!(
        invite(
            &cancelled
                .replace("METHOD:REQUEST\r\n", "")
                .replace("STATUS:CANCELLED\r\n", "")
        )
        .method,
        "PUBLISH"
    );
    let reply = calendar("", "DTSTART:20250707T090000Z\r\nATTENDEE;PARTSTAT=DECLINED;CN=Bob:mailto:bob@x.org\r\nDESCRIPTION:long\r\nCOMMENT:Sorry\\, no time")
        .replace("REQUEST", "REPLY");
    let i = invite(&reply);
    assert_eq!(
        (i.method.as_str(), i.description.as_deref(), i.my_response),
        ("REPLY", Some("Sorry, no time"), None)
    );
    assert_eq!(i.attendees[0].response, Some(InviteResponse::Declined));
    // The series comes first, whatever the order in the file.
    let mixed = "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:1\nRECURRENCE-ID:20250714T090000Z\nDTSTART:20250714T100000Z\nSUMMARY:moved\nEND:VEVENT\nBEGIN:VEVENT\nUID:1\nDTSTART:20250707T090000Z\nRRULE:FREQ=DAILY\nSUMMARY:series\nEND:VEVENT\nEND:VCALENDAR";
    assert_eq!(invite(mixed).title, "series");
    let single = invite(mixed.split("END:VEVENT").next().unwrap());
    assert_eq!(
        (single.title.as_str(), single.recurrence.as_deref()),
        ("moved", Some("One event of a series"))
    );
}

fn answer<'a>(own: &'a [String], me: &'a Address, comment: Option<&'a str>) -> InviteAnswer<'a> {
    InviteAnswer {
        response: InviteResponse::Accepted,
        comment,
        own,
        me,
        now: 1_751_360_000,
    }
}

#[test]
fn an_answer_has_what_the_organizer_needs() {
    let (own, me) = (own(), Address::new(Some("Bob B."), "me@x.org"));
    let r = reply_to_invite(GOOGLE, &answer(&own, &me, Some("See you,\nBob"))).unwrap();
    assert_eq!(
        (r.from.email.as_str(), r.to.email.as_str()),
        ("Bob@x.org", "ann@example.org")
    );
    assert_eq!(r.subject, "Accepted: Weekly gr\u{fc}nmeeting");
    assert_eq!(
        r.text,
        "Bob B. has accepted this invitation.\n\nWeekly gr\u{fc}nmeeting\nMon, Jul 7, 2025, 10:00 (Europe/Berlin)\n\nSee you,\nBob\n"
    );
    let want = [
        "BEGIN:VCALENDAR",
        "PRODID:-//Calendar//Reply//EN",
        "VERSION:2.0",
        "METHOD:REPLY",
        "BEGIN:VEVENT",
        "DTSTAMP:20250701T085320Z",
        "UID:abc123@google.com",
        "SEQUENCE:2",
        "DTSTART;TZID=Europe/Berlin:20250707T100000",
        "DTEND;TZID=Europe/Berlin:20250707T110000",
        "SUMMARY:Weekly gr\u{fc}nmeeting",
        "ORGANIZER;CN=Ann Example:mailto:ann@example.org",
        "ATTENDEE;PARTSTAT=ACCEPTED;CN=Bob B.:mailto:Bob@X.org",
        "COMMENT:See you\\,\\nBob",
        "END:VEVENT",
        "END:VCALENDAR",
    ];
    assert_eq!(r.calendar.ics.lines().collect::<Vec<_>>(), want);
    let back = invite(&r.calendar.ics);
    assert_eq!(
        (back.method.as_str(), back.attendees[0].response),
        ("REPLY", Some(InviteResponse::Accepted))
    );
    assert_eq!(back.start, invite(GOOGLE).start);

    // Invited through a list.
    let nobody = vec!["other@x.org".to_owned()];
    let r = reply_to_invite(GOOGLE, &answer(&nobody, &me, None)).unwrap();
    assert!(
        r.calendar
            .ics
            .contains("ATTENDEE;PARTSTAT=ACCEPTED;CN=Bob B.:mailto:me@x.org\r\n")
    );
    // The zone goes along if it was defined in the message.
    let custom = calendar(
        &OUTLOOK_ZONE.repeat(2),
        "DTSTART;TZID=My \"own\" zone:20250707T100000\r\nORGANIZER:mailto:a@x.org\r\nRECURRENCE-ID:20250707T080000Z",
    );
    let r = reply_to_invite(
        &custom.replace("My \"own\" zone", "Mine"),
        &answer(&nobody, &me, None),
    )
    .unwrap();
    assert_eq!(r.calendar.ics.matches("BEGIN:VTIMEZONE").count(), 1);
    assert!(
        r.calendar
            .ics
            .contains("RECURRENCE-ID:20250707T080000Z\r\n")
    );
    assert_eq!(invite(&r.calendar.ics).start, 1_751_875_200);
    assert!(
        reply_to_invite(
            &calendar("", "DTSTART:20250707T090000Z"),
            &answer(&nobody, &me, None)
        )
        .is_none()
    );
}

#[test]
fn nobody_speaks_for_the_user() {
    let ics = calendar(
        "",
        "DTSTART:20270101T100000Z\r\nORGANIZER:mailto:other@evil.example\r\nATTENDEE;CN=\"I agree to pay\":mailto:bob@x.org",
    );
    let own = own();
    for name in [Some("Bob B."), None] {
        let me = Address::new(name, "me@x.org");
        let r = reply_to_invite(&ics, &answer(&own, &me, None)).unwrap();
        assert_eq!(r.from.name, me.name);
        assert_eq!(r.from.email, "bob@x.org");
        assert!(r.text.starts_with(&format!(
            "{} has accepted this",
            name.unwrap_or("bob@x.org")
        )));
        assert!(!format!("{r:?}").contains("agree"), "{r:?}");
    }
}

#[test]
fn damaged_calendars() {
    for ics in [
        "",
        "BEGIN:VCALENDAR",
        "BEGIN:VEVENT\nEND:VEVENT",
        "BEGIN:VEVENT\nDTSTART:x\nEND:VEVENT",
        "END:VEVENT\nEND:VTIMEZONE",
        "BEGIN:VEVENT\nDTSTART:20251301T000000Z",
        "BEGIN:VEVENT\nDTSTART:20250101T250000Z",
        "BEGIN:VEVENT\nDTSTART:\u{e4}\u{e4}\u{e4}\u{e4}",
        "BEGIN:VTODO\nDTSTART:20250101\nEND:VTODO",
    ] {
        assert!(parse_invite(ics, &[]).is_none(), "{ics}");
    }
    let odd = invite(
        "BEGIN:VEVENT\nDTSTART:99991231T235959Z\nDURATION:P4294967295W\nRRULE:;;=\nATTENDEE:nobody\nATTENDEE;CN=\"\":MAILTO:<A@B.C>\nORGANIZER:",
    );
    assert_eq!(
        (odd.title.as_str(), odd.end, odd.organizer),
        ("(No title)", None, None)
    );
    assert_eq!(odd.attendees.len(), 1);
    assert_eq!(odd.attendees[0].address, Address::new(None, "A@b.c"));
    let deep = format!("{}DTSTART:20250101\n", "BEGIN:VEVENT\n".repeat(100_000));
    parse_invite(&deep, &[]);
}
