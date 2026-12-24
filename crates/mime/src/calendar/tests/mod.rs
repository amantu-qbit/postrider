use super::*;
use pr_types::EventData;

fn here() -> TimeZone {
    TimeZone::get("Europe/Berlin").unwrap()
}
fn at(text: &str) -> Timestamp {
    text.parse::<jiff::Timestamp>().unwrap().as_second()
}
fn file(events: &str) -> CalendarFile {
    let text = format!("BEGIN:VCALENDAR\nVERSION:2.0\n{events}\nEND:VCALENDAR\n");
    CalendarFile::parse(&text, here()).expect("an event")
}
fn starts(f: &CalendarFile, from: &str, until: &str) -> Vec<String> {
    let mut all: Vec<_> = f
        .between(at(from), at(until), &[], &mut Budget::new())
        .iter()
        .map(|h| h.start)
        .collect();
    all.sort_unstable();
    all.iter()
        .map(|t| jiff::Timestamp::from_second(*t).unwrap().to_string())
        .collect()
}
fn fields(start: &str, end: &str) -> EventFields {
    EventFields {
        title: "Lunch".into(),
        location: String::new(),
        description: String::new(),
        url: String::new(),
        start: at(start),
        end: at(end),
        all_day: false,
        zone: None,
        repeat: Repeat::Never,
        reminders: vec![10],
        busy: true,
        private: false,
    }
}
fn weekly(days: &[u8]) -> Repeat {
    Repeat::Rule(RepeatRule {
        every: RepeatUnit::Week,
        interval: 1,
        weekdays: days.to_vec(),
        same_weekday: false,
        until: None,
        count: None,
    })
}
const NOW: Timestamp = 1_780_000_000;

const SERIES: &str = "BEGIN:VEVENT
UID:s
DTSTART;TZID=Europe/Berlin:20260302T090000
DTEND;TZID=Europe/Berlin:20260302T100000
RRULE:FREQ=WEEKLY;BYDAY=MO
EXDATE;TZID=Europe/Berlin:20260309T090000
SUMMARY:Stand-up
X-KEEP;X-P=\"a,b\":me
END:VEVENT
BEGIN:VEVENT
UID:s
RECURRENCE-ID;TZID=Europe/Berlin:20260316T090000
DTSTART;TZID=Europe/Berlin:20260317T140000
DTEND;TZID=Europe/Berlin:20260317T150000
SUMMARY:Stand-up (moved)
END:VEVENT";

#[test]
fn a_series_with_one_left_out_and_one_moved() {
    let f = file(SERIES);
    assert_eq!(
        starts(&f, "2026-03-01T00:00:00Z", "2026-04-07T00:00:00Z"),
        [
            "2026-03-02T08:00:00Z",
            "2026-03-17T13:00:00Z",
            "2026-03-23T08:00:00Z",
            // Nine o'clock is an hour earlier from here on.
            "2026-03-30T07:00:00Z",
            "2026-04-06T07:00:00Z",
        ]
    );
    // Years later, without counting there.
    assert_eq!(
        starts(&f, "2050-01-03T00:00:00Z", "2050-01-04T00:00:00Z").len(),
        1
    );
    let span = f.span();
    assert_eq!(span.last, None);
    assert!(span.first <= at("2026-03-02T08:00:00Z"));
}

#[test]
fn what_goes_on_when_the_range_begins_is_in_it() {
    let f = file(
        "BEGIN:VEVENT\nUID:1\nDTSTART:20260301T220000Z\nDURATION:PT5H\nRRULE:FREQ=DAILY;COUNT=3\nEND:VEVENT",
    );
    assert_eq!(
        starts(&f, "2026-03-02T02:59:00Z", "2026-03-02T03:00:00Z").len(),
        1
    );
    assert_eq!(
        starts(&f, "2026-03-02T03:00:00Z", "2026-03-02T04:00:00Z").len(),
        0
    );
    assert!(f.span().last.unwrap() < at("2026-03-09T00:00:00Z"));
}

#[test]
fn whole_days_are_days_wherever_somebody_is() {
    let f = file(
        "BEGIN:VEVENT\nUID:1\nDTSTART;VALUE=DATE:20260710\nDTEND;VALUE=DATE:20260712\nEND:VEVENT",
    );
    let all = f.between(
        at("2026-07-10T22:00:00Z"),
        at("2026-07-11T22:00:00Z"),
        &[],
        &mut Budget::new(),
    );
    let [one] = all.as_slice() else {
        panic!("{all:?}")
    };
    assert!(one.all_day);
    assert_eq!(
        (one.start, one.end),
        (at("2026-07-10T00:00:00Z"), at("2026-07-11T00:00:00Z"))
    );
    // The twelfth begins at ten in the evening UTC in Berlin.
    assert!(starts(&f, "2026-07-11T22:00:00Z", "2026-07-12T22:00:00Z").is_empty());
}

#[test]
fn hostile_files_cost_little() {
    let begin = std::time::Instant::now();
    let mut budget = Budget::new();
    for rule in [
        "FREQ=SECONDLY",
        "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30",
        "FREQ=MINUTELY;BYMONTH=2;BYMONTHDAY=30",
        "FREQ=SECONDLY;COUNT=4000000000",
        "FREQ=DAILY;UNTIL=99991231",
    ] {
        let mut text = String::new();
        for _ in 0..5 {
            text.push_str(&format!("RRULE:{rule}\n"));
        }
        let f = file(&format!(
            "BEGIN:VEVENT\nUID:1\nDTSTART:19700101T000000Z\n{text}END:VEVENT"
        ));
        f.span();
        let all = f.between(
            at("2026-01-01T00:00:00Z"),
            at("2026-02-01T00:00:00Z"),
            &[],
            &mut budget,
        );
        assert!(all.len() <= MAX_AT_ONCE + 1, "{}", all.len());
    }
    let long = format!(
        "BEGIN:VCALENDAR\nBEGIN:VEVENT\nDTSTART:20260101T000000Z\nX:{}\nEND:VEVENT\nEND:VCALENDAR",
        "x".repeat(MAX_EVENT)
    );
    assert!(CalendarFile::parse(&long, here()).is_none());
    assert!(begin.elapsed().as_secs() < 60, "{:?}", begin.elapsed());
}

#[test]
fn a_new_event_says_what_was_asked_for() {
    let mut new = fields("2026-06-01T10:00:00Z", "2026-06-01T11:00:00Z");
    new.repeat = weekly(&[1, 3]);
    new.description = "First line\nsecond, line".into();
    let f = CalendarFile::create("u1", &new, &here(), NOW).unwrap();
    let text = f.to_text();
    assert!(
        text.contains("DTSTART;TZID=Europe/Berlin:20260601T120000"),
        "{text}"
    );
    assert!(text.contains("BEGIN:VTIMEZONE") && text.contains("BYDAY=MO,WE"));
    let read = CalendarFile::parse(&text, here()).unwrap();
    let d = read.details(None, &[]).unwrap();
    new.zone = Some("Europe/Berlin".into());
    assert_eq!(d.fields, new);
    assert!(read.has_reminders() && read.repeats());
    assert_eq!(read.uid(), "u1");
}

#[test]
fn what_makes_no_sense_is_refused_in_words() {
    let refused = |f: EventFields| CalendarFile::create("u", &f, &here(), NOW).is_err();
    let good = || fields("2026-06-01T10:00:00Z", "2026-06-01T11:00:00Z");
    assert!(refused(EventFields { end: 0, ..good() }));
    assert!(refused(EventFields {
        all_day: true,
        ..good()
    }));
    assert!(refused(EventFields {
        url: "javascript:alert(1)".into(),
        ..good()
    }));
    assert!(refused(EventFields {
        start: i64::MIN,
        end: i64::MAX,
        ..good()
    }));
    assert!(!refused(good()));
}

#[test]
fn one_of_a_series_is_changed_and_the_others_stay() {
    let mut f = file(SERIES);
    let id = at("2026-03-23T08:00:00Z");
    let mut new = f.details(Some(id), &[]).unwrap().fields;
    new.title = "Only today".into();
    new.start += 3600;
    new.end += 3600;
    f.change(Some(id), false, &new, NOW).unwrap();
    let text = f.to_text();
    let f = CalendarFile::parse(&text, here()).unwrap();
    assert_eq!(f.details(Some(id), &[]).unwrap().fields.title, "Only today");
    assert_eq!(
        starts(&f, "2026-03-22T00:00:00Z", "2026-03-31T00:00:00Z"),
        ["2026-03-23T09:00:00Z", "2026-03-30T07:00:00Z"]
    );
    assert_eq!(text.matches("X-KEEP;X-P=\"a,b\":me").count(), 2, "{text}");
    assert_eq!(text.matches("RRULE:FREQ=WEEKLY").count(), 1);
}

#[test]
fn a_whole_series_moves_with_everything_that_belongs_to_it() {
    let mut f = file(SERIES);
    let id = at("2026-03-23T08:00:00Z");
    let mut new = f.details(Some(id), &[]).unwrap().fields;
    // To Tuesday at ten.
    new.start += DAY + 3600;
    new.end += DAY + 3600;
    f.change(Some(id), true, &new, NOW).unwrap();
    assert_eq!(
        starts(&f, "2026-03-01T00:00:00Z", "2026-04-08T00:00:00Z"),
        [
            "2026-03-03T09:00:00Z",
            // Moved by itself before, and now by as much again.
            "2026-03-18T14:00:00Z",
            "2026-03-24T09:00:00Z",
            "2026-03-31T08:00:00Z",
            "2026-04-07T08:00:00Z",
        ]
    );
    assert!(
        f.to_text().contains("RRULE:FREQ=WEEKLY;BYDAY=TU"),
        "{}",
        f.to_text()
    );
    assert!(f.to_text().contains("X-KEEP"));
}

#[test]
fn a_new_title_for_all_leaves_what_was_changed_by_itself() {
    let mut f = file(SERIES);
    let id = at("2026-03-23T08:00:00Z");
    let mut new = f.details(Some(id), &[]).unwrap().fields;
    new.title = "Meeting".into();
    f.change(Some(id), true, &new, NOW).unwrap();
    let title = |t: &str| f.details(Some(at(t)), &[]).unwrap().fields.title;
    assert_eq!(title("2026-03-30T07:00:00Z"), "Meeting");
    assert_eq!(title("2026-03-16T08:00:00Z"), "Stand-up (moved)");
    assert_eq!(
        starts(&f, "2026-03-01T00:00:00Z", "2026-03-31T00:00:00Z").len(),
        4
    );
}

#[test]
fn a_rule_we_cannot_edit_is_kept_and_not_moved_wrongly() {
    let text = "BEGIN:VEVENT\nUID:1\nDTSTART:20260105T080000Z\nDTEND:20260105T090000Z\n\
                RRULE:FREQ=MONTHLY;BYDAY=MO,TU;BYSETPOS=1\nEND:VEVENT";
    let mut f = file(text);
    let old = f.details(None, &[]).unwrap().fields;
    assert!(
        matches!(old.repeat, Repeat::Other { .. }),
        "{:?}",
        old.repeat
    );
    let later = EventFields {
        start: old.start + 3600,
        end: old.end + 3600,
        ..old.clone()
    };
    f.change(None, true, &later, NOW).unwrap();
    assert!(
        f.to_text()
            .contains("RRULE:FREQ=MONTHLY;BYDAY=MO,TU;BYSETPOS=1")
    );
    let other_day = EventFields {
        start: later.start + DAY,
        end: later.end + DAY,
        ..later
    };
    assert!(f.change(None, true, &other_day, NOW).is_err());
}

#[test]
fn a_series_stops_repeating() {
    let mut f = file(SERIES);
    let id = at("2026-03-23T08:00:00Z");
    let mut new = f.details(Some(id), &[]).unwrap().fields;
    new.repeat = Repeat::Never;
    f.change(Some(id), true, &new, NOW).unwrap();
    assert!(!f.repeats());
    assert_eq!(
        starts(&f, "2026-01-01T00:00:00Z", "2027-01-01T00:00:00Z"),
        ["2026-03-23T08:00:00Z"]
    );
}

#[test]
fn removing_one_after_the_other_ends_with_nothing() {
    let mut f =
        file("BEGIN:VEVENT\nUID:1\nDTSTART:20260301T080000Z\nRRULE:FREQ=DAILY;COUNT=2\nEND:VEVENT");
    assert!(f.remove_one(at("2026-03-01T08:00:00Z"), NOW).unwrap());
    assert_eq!(
        starts(&f, "2026-01-01T00:00:00Z", "2027-01-01T00:00:00Z"),
        ["2026-03-02T08:00:00Z"]
    );
    assert!(!f.remove_one(at("2026-03-02T08:00:00Z"), NOW).unwrap());
}

#[test]
fn one_that_was_changed_can_be_removed() {
    let mut f = file(SERIES);
    assert!(f.remove_one(at("2026-03-16T08:00:00Z"), NOW).unwrap());
    assert_eq!(
        starts(&f, "2026-03-10T00:00:00Z", "2026-03-22T00:00:00Z").len(),
        0
    );
}

#[test]
fn reminders_are_changed_and_those_of_others_stay() {
    let mut f = file(
        "BEGIN:VEVENT\nUID:1\nDTSTART:20260301T080000Z\nSUMMARY:A\n\
         BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:-PT10M\nX-OWN:1\nEND:VALARM\n\
         BEGIN:VALARM\nACTION:EMAIL\nTRIGGER:-P1D\nEND:VALARM\nEND:VEVENT",
    );
    let mut new = f.details(None, &[]).unwrap().fields;
    assert_eq!(new.reminders, [10]);
    new.reminders = vec![10, 1440];
    f.change(None, true, &new, NOW).unwrap();
    let text = f.to_text();
    assert!(text.contains("X-OWN:1") && text.contains("ACTION:EMAIL"));
    assert_eq!(f.details(None, &[]).unwrap().fields.reminders, [10, 1440]);
    new.reminders = Vec::new();
    f.change(None, true, &new, NOW).unwrap();
    assert!(f.to_text().contains("ACTION:EMAIL") && !f.has_reminders());
}

#[test]
fn reminders_come_when_they_are_due() {
    let f = file(
        "BEGIN:VEVENT\nUID:1\nDTSTART;TZID=Europe/Berlin:20260302T090000\nDURATION:PT1H\n\
         RRULE:FREQ=DAILY\nBEGIN:VALARM\nTRIGGER:-P1D\nEND:VALARM\n\
         BEGIN:VALARM\nTRIGGER:PT0S\nEND:VALARM\nEND:VEVENT\n",
    );
    let due = f.reminders(
        at("2026-03-02T07:59:00Z"),
        at("2026-03-02T08:00:00Z"),
        &[],
        &mut Budget::new(),
    );
    // One for today, and one a day before tomorrow's.
    let mut begins: Vec<_> = due.iter().map(|r| r.event.start).collect();
    begins.sort_unstable();
    assert_eq!(
        begins,
        [at("2026-03-02T08:00:00Z"), at("2026-03-03T08:00:00Z")]
    );
    assert!(
        f.reminders(
            at("2026-03-02T08:00:00Z"),
            at("2026-03-02T08:30:00Z"),
            &[],
            &mut Budget::new()
        )
        .is_empty()
    );
}

#[test]
fn an_answer_is_written_down_without_asking_the_server_for_a_mail() {
    let own = ["me@example.org".to_owned()];
    let mut f = file(
        "METHOD:REQUEST\nBEGIN:VEVENT\nUID:1\nDTSTART:20260301T080000Z\nORGANIZER;CN=Bo:mailto:bo@example.org\n\
         ATTENDEE;RSVP=TRUE;PARTSTAT=NEEDS-ACTION;CN=\"Me, I\":mailto:Me@example.org\nEND:VEVENT",
    );
    let before = f.between(0, i64::MAX / 4, &own, &mut Budget::new());
    assert!(before[0].invited && before[0].my_response.is_none());
    assert!(f.answer(&own, InviteResponse::Accepted, NOW));
    let text = f.to_text().replace("\r\n ", "");
    assert!(
        text.contains("ORGANIZER;CN=Bo;SCHEDULE-AGENT=CLIENT:mailto:bo@example.org"),
        "{text}"
    );
    let d = f.details(None, &own).unwrap();
    assert_eq!(d.my_response, Some(InviteResponse::Accepted));
    assert!(!f.answer(
        &["else@example.org".to_owned()],
        InviteResponse::Accepted,
        NOW
    ));
}

fn merged(base: &CalendarFile, mine: &CalendarFile, theirs: &CalendarFile) -> Option<CalendarFile> {
    match CalendarFile::merge(base, mine, theirs) {
        Merged::Both(f) => Some(f),
        Merged::Clash => None,
    }
}

#[test]
fn changes_of_different_things_come_together() {
    let base = file(SERIES);
    let id = at("2026-03-23T08:00:00Z");
    let (mut mine, mut theirs) = (base.clone(), base.clone());
    let mut new = base.details(Some(id), &[]).unwrap().fields;
    new.location = "Room 3".into();
    mine.change(Some(id), true, &new, NOW).unwrap();
    mine.remove_one(at("2026-03-30T07:00:00Z"), NOW).unwrap();
    let mut other = base.details(Some(id), &[]).unwrap().fields;
    other.title = "Weekly".into();
    theirs.change(Some(id), true, &other, NOW + 5).unwrap();
    theirs
        .remove_one(at("2026-04-06T07:00:00Z"), NOW + 5)
        .unwrap();
    let both = merged(&base, &mine, &theirs).expect("no clash");
    let d = both.details(Some(id), &[]).unwrap().fields;
    assert_eq!(
        (d.title.as_str(), d.location.as_str()),
        ("Weekly", "Room 3")
    );
    assert_eq!(
        starts(&both, "2026-03-29T00:00:00Z", "2026-04-14T00:00:00Z"),
        ["2026-04-13T07:00:00Z"]
    );
}

#[test]
fn changes_of_the_same_thing_clash() {
    let base = file(SERIES);
    let id = at("2026-03-23T08:00:00Z");
    let old = base.details(Some(id), &[]).unwrap().fields;
    let with = |f: EventFields, all: bool| {
        let mut out = base.clone();
        out.change(Some(id), all, &f, NOW).unwrap();
        out
    };
    let mine = with(
        EventFields {
            start: old.start + 60,
            ..old.clone()
        },
        true,
    );
    let theirs = with(
        EventFields {
            end: old.end + 60,
            ..old.clone()
        },
        true,
    );
    assert!(merged(&base, &mine, &theirs).is_none());
    // Two who have done the same agree.
    assert!(merged(&base, &mine, &mine.clone()).is_some_and(|f| f.says_the_same(&mine)));
    // One of the series, and all of them.
    let one = with(
        EventFields {
            title: "X".into(),
            ..old.clone()
        },
        false,
    );
    let both = merged(
        &base,
        &one,
        &with(
            EventFields {
                title: "Y".into(),
                ..old
            },
            true,
        ),
    )
    .unwrap();
    assert_eq!(both.details(Some(id), &[]).unwrap().fields.title, "X");
}

#[test]
fn events_without_the_syntax_and_back() {
    let f = file(&format!("{SERIES}\n"));
    let data = f.data();
    assert_eq!(data.uid, "s");
    assert_eq!(data.start.time, "2026-03-02T09:00:00");
    assert_eq!(data.start.zone.as_deref(), Some("Europe/Berlin"));
    assert_eq!(
        (data.rules.len(), data.except.len(), data.overrides.len()),
        (1, 1, 1)
    );
    let back = CalendarFile::from_data(&data, &here(), NOW).unwrap();
    let (from, until) = ("2026-01-01T00:00:00Z", "2026-06-01T00:00:00Z");
    assert_eq!(starts(&back, from, until), starts(&f, from, until));
    assert_eq!(back.data(), data);
    let odd = EventData::default();
    assert!(CalendarFile::from_data(&odd, &here(), NOW).is_err());
}

#[test]
fn a_zone_that_only_the_file_knows() {
    let f = file(
        "BEGIN:VTIMEZONE\nTZID:Office\nBEGIN:STANDARD\nDTSTART:19700101T000000\n\
         TZOFFSETFROM:+0300\nTZOFFSETTO:+0300\nEND:STANDARD\nEND:VTIMEZONE\n\
         BEGIN:VEVENT\nUID:1\nDTSTART;TZID=Office:20260301T120000\nDURATION:PT1H\nRRULE:FREQ=DAILY;COUNT=2\nEND:VEVENT",
    );
    assert_eq!(
        starts(&f, "2026-01-01T00:00:00Z", "2027-01-01T00:00:00Z"),
        ["2026-03-01T09:00:00Z", "2026-03-02T09:00:00Z"]
    );
    assert_eq!(f.data().start.time, "2026-03-01T09:00:00");
}

#[test]
fn single_dates_count_in_whatever_order_they_are() {
    let f = file(
        "BEGIN:VEVENT\nUID:1\nDTSTART:20260105T100000Z\n\
         RDATE:20270101T100000Z,20260107T100000Z\nRDATE:20260106T100000Z\nEND:VEVENT",
    );
    let all = starts(&f, "2026-01-01T00:00:00Z", "2026-02-01T00:00:00Z");
    assert_eq!(all.len(), 3, "{all:?}");
}

#[test]
fn a_zone_with_far_too_many_rules_costs_little() {
    let days: Vec<String> = (0..2_000)
        .map(|n| format!("{}0101T000000", 1000 + n))
        .collect();
    let part = format!(
        "BEGIN:STANDARD\nDTSTART:19700101T000000\nTZOFFSETFROM:+0100\nTZOFFSETTO:+0100\n\
         RDATE:{}\nEND:STANDARD\n",
        days.join(",")
    );
    let f = file(&format!(
        "BEGIN:VTIMEZONE\nTZID:Nowhere\n{}END:VTIMEZONE\nBEGIN:VEVENT\nUID:1\n\
         DTSTART;TZID=Nowhere:20000101T000000\nRRULE:FREQ=SECONDLY;COUNT=4000000000\nEND:VEVENT",
        part.repeat(30)
    ));
    let begin = std::time::Instant::now();
    f.span();
    let (from, until) = (at("2026-01-01T00:00:00Z"), at("2026-02-01T00:00:00Z"));
    f.between(from, until, &[], &mut Budget::new());
    assert!(begin.elapsed().as_secs() < 20, "{:?}", begin.elapsed());
}

/// An invitation to a meeting on this day, in this version.
fn invited(day: &str, sequence: u32, organizer: &str, more: &str) -> CalendarFile {
    let text = format!(
        "BEGIN:VCALENDAR\nMETHOD:REQUEST\nBEGIN:VEVENT\nUID:1\nDTSTAMP:20260201T000000Z\nDTSTART:{day}\n\
         SEQUENCE:{sequence}\nORGANIZER:mailto:{organizer}\nATTENDEE:mailto:me@example.org\n{more}END:VEVENT\n\
         END:VCALENDAR"
    );
    CalendarFile::from_invitation(&text, here()).unwrap()
}

#[test]
fn a_newer_invitation_takes_the_place_of_the_old_one() {
    let alarm = "BEGIN:VALARM\nACTION:DISPLAY\nTRIGGER:-PT7M\nEND:VALARM\n";
    let own = invited("20260303T100000Z", 1, "bo@example.org", alarm);
    let begins = |other: &CalendarFile| {
        let mut f = own.clone();
        f.take_over(other);
        assert_eq!(f.details(None, &[]).unwrap().fields.reminders, [7]);
        starts(&f, "2026-03-01T00:00:00Z", "2026-04-01T00:00:00Z")
    };
    let new = begins(&invited("20260304T100000Z", 2, "Bo@example.org", ""));
    assert!(new.len() == 1 && new[0].contains("03-04"), "{new:?}");
    // One from before, and one from somebody who has nothing to say here.
    for other in [
        invited("20260304T100000Z", 0, "bo@example.org", ""),
        invited("20260304T100000Z", 2, "eve@example.org", ""),
    ] {
        let still = begins(&other);
        assert!(still.len() == 1 && still[0].contains("03-03"), "{still:?}");
    }
}

#[test]
fn an_older_invitation_to_one_of_a_series_changes_nothing() {
    let one = |hour: u32, sequence: u32| {
        let id = "RECURRENCE-ID:20260310T100000Z\n";
        invited(
            &format!("20260310T{hour}0000Z"),
            sequence,
            "bo@example.org",
            id,
        )
    };
    let mut f = invited(
        "20260303T100000Z",
        1,
        "bo@example.org",
        "RRULE:FREQ=WEEKLY;COUNT=2\n",
    );
    f.take_over(&one(14, 3));
    f.take_over(&one(12, 2));
    let all = starts(&f, "2026-03-09T00:00:00Z", "2026-03-12T00:00:00Z");
    assert!(all.len() == 1 && all[0].contains("14:00"), "{all:?}");
}
