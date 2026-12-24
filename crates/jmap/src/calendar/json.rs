//! An event as JSCalendar, there and back.

use super::Object;
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Span};
use pr_types::api::InviteResponse;
use pr_types::{Address, Error, EventData, EventStatus, Result, Wall};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// What is different in single events of a series, and how deep and how much of it.
const MAX_OVERRIDES: usize = 2_000;
const MAX_GUESTS: usize = 1_000;
const MAX_REMINDERS: usize = 20;
const OVERRIDES: &str = "recurrenceOverrides";

// ── Reading ──

pub(super) fn read(event: &Object) -> EventData {
    let mut out = single(event);
    out.uid = text(event, "uid");
    // One rule in newer versions, a list of them in RFC 8984.
    let one = event.get("recurrenceRule").filter(|r| r.is_object());
    let several = event.get("recurrenceRules").and_then(Value::as_array);
    let rules = one.into_iter().chain(several.into_iter().flatten()).take(5);
    out.rules = rules
        .filter_map(|r| rule(r.as_object()?, &out.start))
        .collect();
    let overrides = event.get(OVERRIDES).and_then(Value::as_object);
    for (at, patch) in overrides.into_iter().flatten().take(MAX_OVERRIDES) {
        let (Some(time), Some(patch)) = (moment(at), patch.as_object()) else {
            continue;
        };
        let at = wall(time, &out.start);
        if patch.get("excluded") == Some(&Value::Bool(true)) {
            out.except.push(at);
        } else if patch.is_empty() {
            out.more.push(at);
        } else {
            let one = single(&applied(event, time, patch));
            out.overrides.push((at, one));
        }
    }
    out
}

/// The event that a patch makes of the series (RFC 8984, 4.3.5).
fn applied(event: &Object, at: DateTime, patch: &Object) -> Object {
    let mut out = event.clone();
    for gone in [OVERRIDES, "recurrenceRule", "recurrenceRules"] {
        out.remove(gone);
    }
    out.insert("start".into(), written(at).into());
    for (pointer, value) in patch {
        let mut path = pointer
            .split('/')
            .map(|p| p.replace("~1", "/").replace("~0", "~"));
        let Some(first) = path.next() else { continue };
        let names: Vec<_> = path.collect();
        let Some((last, between)) = names.split_last() else {
            out.insert(first, value.clone());
            continue;
        };
        let place = out.entry(first).or_insert_with(|| json!({}));
        let place = between.iter().try_fold(place, |at, name| {
            let inner = at.as_object_mut()?;
            Some(inner.entry(name.clone()).or_insert_with(|| json!({})))
        });
        if let Some(inner) = place.and_then(Value::as_object_mut) {
            match value {
                Value::Null => inner.remove(last),
                _ => inner.insert(last.clone(), value.clone()),
            };
        }
    }
    out
}

fn single(event: &Object) -> EventData {
    let day = event.get("showWithoutTime") == Some(&Value::Bool(true));
    let zone = match event.get("timeZone").and_then(Value::as_str) {
        Some("Etc/UTC") => Some("UTC".to_owned()),
        zone => zone.map(str::to_owned),
    };
    let start = moment(&text(event, "start")).unwrap_or(DateTime::constant(1970, 1, 1, 0, 0, 0, 0));
    let end = after(start, zone.as_deref(), &text(event, "duration"));
    let whole = Wall {
        time: if day {
            "2000-01-01"
        } else {
            "2000-01-01T00:00:00"
        }
        .into(),
        zone,
    };
    let inner = |name: &str| {
        let all = event.get(name).and_then(Value::as_object);
        all.into_iter().flatten().filter_map(|(_, v)| v.as_object())
    };
    let guests: Vec<_> = inner("participants")
        .take(MAX_GUESTS)
        .filter(|p| !is_owner(p) || p.get("roles").and_then(|r| r.get("attendee")).is_some())
        .filter_map(|p| Some((address(p)?, answer(p))))
        .collect();
    let organizer = inner("participants")
        .find(|p| is_owner(p))
        .and_then(address);
    let organizer = organizer.or_else(|| {
        let email = mailbox(event.get("organizerCalendarAddress")?.as_str()?)?;
        Some(Address { name: None, email })
    });
    EventData {
        title: text(event, "title"),
        description: text(event, "description"),
        location: inner("locations")
            .map(|l| text(l, "name"))
            .find(|n| !n.is_empty())
            .unwrap_or_default(),
        url: inner("links")
            .map(|l| text(l, "href"))
            .find(|h| h.starts_with("http"))
            .unwrap_or_default(),
        start: wall(start, &whole),
        end: wall(end, &whole),
        reminders: inner("alerts")
            .filter_map(reminder)
            .take(MAX_REMINDERS)
            .collect(),
        status: match text(event, "status").as_str() {
            "cancelled" => EventStatus::Cancelled,
            "tentative" => EventStatus::Tentative,
            _ => EventStatus::Confirmed,
        },
        busy: text(event, "freeBusyStatus") != "free",
        private: matches!(text(event, "privacy").as_str(), "private" | "secret"),
        organizer,
        guests,
        ..EventData::default()
    }
}

fn text(o: &Object, name: &str) -> String {
    o.get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}
fn moment(s: &str) -> Option<DateTime> {
    s.trim_end_matches('Z').parse().ok()
}
fn written(t: DateTime) -> String {
    t.strftime("%Y-%m-%dT%H:%M:%S").to_string()
}

/// A time in the same terms as `like`.
fn wall(t: DateTime, like: &Wall) -> Wall {
    if like.is_day() {
        return Wall {
            time: t.date().to_string(),
            zone: None,
        };
    }
    Wall {
        time: written(t),
        zone: like.zone.clone(),
    }
}

fn zone(name: Option<&str>) -> TimeZone {
    name.and_then(|n| TimeZone::get(n).ok())
        .unwrap_or(TimeZone::UTC)
}

/// `P1DT2H`: days by the calendar, the rest by the clock.
fn length(s: &str) -> Option<(i64, i64)> {
    let (sign, s) = match s.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, s.strip_prefix('+').unwrap_or(s)),
    };
    let (mut days, mut seconds, mut number) = (0_i64, 0_i64, String::new());
    for c in s.strip_prefix('P')?.chars() {
        if c.is_ascii_digit() {
            number.push(c);
            continue;
        }
        if c == 'T' {
            continue;
        }
        let n: i64 = number.parse().ok()?;
        number.clear();
        let (sum, unit) = match c {
            'W' => (&mut days, 7),
            'D' => (&mut days, 1),
            'H' => (&mut seconds, 3_600),
            'M' => (&mut seconds, 60),
            'S' => (&mut seconds, 1),
            _ => return None,
        };
        *sum = sum.checked_add(n.checked_mul(unit)?)?;
    }
    Some((days.checked_mul(sign)?, seconds.checked_mul(sign)?))
}

fn after(start: DateTime, name: Option<&str>, duration: &str) -> DateTime {
    let Some((days, seconds)) = length(duration).filter(|(d, s)| *d >= 0 && *s >= 0) else {
        return start;
    };
    let end = || {
        let day = start.checked_add(Span::new().try_days(days).ok()?).ok()?;
        let zone = zone(name);
        let at = zone.to_timestamp(day).ok()?;
        let at = at.checked_add(SignedDuration::from_secs(seconds)).ok()?;
        Some(zone.to_datetime(at))
    };
    end().unwrap_or(start)
}

fn reminder(alert: &Object) -> Option<i64> {
    let trigger = alert.get("trigger")?.as_object()?;
    if text(trigger, "relativeTo") == "end" {
        return None;
    }
    let (days, seconds) = length(&text(trigger, "offset"))?;
    days.checked_mul(-86_400)?.checked_sub(seconds)
}

fn mailbox(uri: &str) -> Option<String> {
    let start = uri.get(..7).filter(|s| s.eq_ignore_ascii_case("mailto:"))?;
    let email = uri.get(start.len()..)?;
    email.contains('@').then(|| email.to_owned())
}
fn address(p: &Object) -> Option<Address> {
    let imip = p
        .get("sendTo")
        .and_then(|s| s.get("imip"))
        .and_then(Value::as_str);
    let own = p.get("calendarAddress").and_then(Value::as_str).or(imip);
    let email = own
        .and_then(mailbox)
        .or_else(|| Some(text(p, "email")).filter(|e| e.contains('@')))?;
    let name = Some(text(p, "name")).filter(|n| !n.is_empty());
    Some(Address { name, email })
}
fn is_owner(p: &Object) -> bool {
    p.get("roles").and_then(|r| r.get("owner")).is_some()
}
fn answer(p: &Object) -> Option<InviteResponse> {
    match text(p, "participationStatus").as_str() {
        "accepted" => Some(InviteResponse::Accepted),
        "tentative" => Some(InviteResponse::Tentative),
        "declined" => Some(InviteResponse::Declined),
        _ => None,
    }
}

/// Parts of a rule that are lists of numbers.
const NUMBERS: [(&str, &str); 8] = [
    ("BYMONTHDAY", "byMonthDay"),
    ("BYYEARDAY", "byYearDay"),
    ("BYWEEKNO", "byWeekNo"),
    ("BYHOUR", "byHour"),
    ("BYMINUTE", "byMinute"),
    ("BYSECOND", "bySecond"),
    ("BYSETPOS", "bySetPosition"),
    // Text in the other form, because leap months have a letter.
    ("BYMONTH", "byMonth"),
];

fn rule(r: &Object, start: &Wall) -> Option<String> {
    let is_word =
        |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let frequency = Some(text(r, "frequency")).filter(|f| is_word(f))?;
    let mut out = format!("FREQ={}", frequency.to_uppercase());
    let mut add = |name: &str, value: String| out.push_str(&format!(";{name}={value}"));
    for (name, key) in [("INTERVAL", "interval"), ("COUNT", "count")] {
        if let Some(n) = r.get(key).and_then(Value::as_u64) {
            add(name, n.to_string());
        }
    }
    if let Some(until) = r.get("until").and_then(Value::as_str) {
        let until = moment(until)?;
        add(
            "UNTIL",
            match (start.is_day(), start.zone.as_deref()) {
                (true, _) => until.strftime("%Y%m%d").to_string(),
                (_, None) => until.strftime("%Y%m%dT%H%M%S").to_string(),
                (_, name) => {
                    let at = zone(name).to_timestamp(until).ok()?;
                    TimeZone::UTC
                        .to_datetime(at)
                        .strftime("%Y%m%dT%H%M%SZ")
                        .to_string()
                }
            },
        );
    }
    let days = r
        .get("byDay")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    let days: Vec<_> = days
        .take(400)
        .filter_map(|d| {
            let day = text(d.as_object()?, "day").to_uppercase();
            let place = d.get("nthOfPeriod").and_then(Value::as_i64);
            is_word(&day)
                .then(|| format!("{}{day}", place.map(|n| n.to_string()).unwrap_or_default()))
        })
        .collect();
    if !days.is_empty() {
        add("BYDAY", days.join(","));
    }
    for (name, key) in NUMBERS {
        let all = r
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(400);
        let all: Vec<_> = all
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_owned))
            .filter(|s| is_word(s))
            .collect();
        if !all.is_empty() {
            add(name, all.join(","));
        }
    }
    let first = text(r, "firstDayOfWeek").to_uppercase();
    if is_word(&first) {
        add("WKST", first);
    }
    Some(out)
}

// ── Writing ──

/// Who is not the organizer has already answered by mail, and tells nobody else about changes.
pub(super) fn tells(event: &Object) -> bool {
    let has_guests = event
        .get("participants")
        .and_then(Value::as_object)
        .is_some_and(|p| !p.is_empty());
    has_guests && event.get("isOrigin") != Some(&Value::Bool(false))
}

/// What has to change in `event` so that it becomes `d`. `before`: what it was when the change was made;
/// without it everything is written.
pub(super) fn patch(event: &Object, before: Option<&EventData>, d: &EventData) -> Result<Value> {
    let mut out = differences(before, d, event)?;
    let changed = !out.is_empty();
    if before
        .is_none_or(|b| b.rules != d.rules || !b.rules.is_empty() && b.start.zone != d.start.zone)
    {
        let rules = d
            .rules
            .iter()
            .map(|r| rule_of(r, &d.start))
            .collect::<Result<Vec<_>>>()?;
        if event.contains_key("recurrenceRules") || rules.len() > 1 {
            out.insert("recurrenceRules".into(), rules.into());
        } else if let Some(rule) = rules.into_iter().next() {
            out.insert("recurrenceRule".into(), rule);
        } else if before.is_some() || event.contains_key("recurrenceRule") {
            out.insert("recurrenceRule".into(), Value::Null);
        }
    }
    let same = before
        .is_some_and(|b| b.except == d.except && b.more == d.more && b.overrides == d.overrides);
    if same && !(changed && !d.overrides.is_empty()) {
        return Ok(out.into());
    }
    let had = event.get(OVERRIDES).and_then(Value::as_object);
    let mut all = Object::new();
    for at in &d.more {
        all.insert(key(at, &d.start)?, json!({}));
    }
    for at in &d.except {
        all.insert(key(at, &d.start)?, json!({ "excluded": true }));
    }
    for (at, one) in d.overrides.iter().take(MAX_OVERRIDES) {
        let name = key(at, &d.start)?;
        let old = had.and_then(|h| h.get(&name)).and_then(Value::as_object);
        let was = before.and_then(|b| b.overrides.iter().find(|(w, _)| w == at));
        let untouched = !changed && was.is_some_and(|(_, w)| w == one);
        let value = match old.filter(|_| untouched) {
            Some(old) => old.clone(),
            None => single_patch(event, d, moment(&name).ok_or_else(odd)?, one, old)?,
        };
        all.insert(name, value.into());
    }
    if had.map_or(!all.is_empty(), |h| *h != all) {
        let none = all.is_empty().then_some(Value::Null);
        out.insert(OVERRIDES.into(), none.unwrap_or(all.into()));
    }
    Ok(out.into())
}

/// `old`: what was different until now. Things we do not know stay in there.
fn single_patch(
    event: &Object,
    series: &EventData,
    at: DateTime,
    one: &EventData,
    old: Option<&Object>,
) -> Result<Object> {
    let begins = moment(&key(&series.start, &series.start)?).ok_or_else(odd)?;
    let ends = moment(&key(&series.end, &series.start)?).ok_or_else(odd)?;
    let end = ends
        .since(begins)
        .and_then(|length: Span| at.checked_add(length))
        .map_err(|_| odd())?;
    let model = EventData {
        start: wall(at, &series.start),
        end: wall(end, &series.start),
        ..series.clone()
    };
    let new = differences(Some(&model), one, event)?;
    let known = [
        "title",
        "description",
        "locations",
        "links",
        "start",
        "duration",
        "timeZone",
        "showWithoutTime",
        "status",
        "freeBusyStatus",
        "privacy",
        "alerts",
    ];
    let mut out: Object = old
        .into_iter()
        .flatten()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    out.retain(|k, _| {
        let first = k.split('/').next().unwrap_or_default();
        k != "excluded" && !known.contains(&first)
    });
    out.extend(new);
    if out.is_empty() {
        // Nothing is different any more, but `{}` stands for one more event.
        out.insert("title".into(), one.title.as_str().into());
    }
    Ok(out)
}

fn odd() -> Error {
    Error::invalid("The event has a date that makes no sense")
}

/// A time in the zone of the series.
fn key(at: &Wall, series: &Wall) -> Result<String> {
    if at.is_day() {
        let day: Date = at.time.parse().map_err(|_| odd())?;
        return Ok(written(day.at(0, 0, 0, 0)));
    }
    let there = moment(&at.time).ok_or_else(odd)?;
    if at.zone == series.zone || series.is_day() {
        return Ok(written(there));
    }
    let instant = zone(at.zone.as_deref())
        .to_timestamp(there)
        .map_err(|_| odd())?;
    Ok(written(zone(series.zone.as_deref()).to_datetime(instant)))
}

fn duration(d: &EventData) -> Result<String> {
    if d.end.time.is_empty() {
        return Ok("PT0S".into());
    }
    if d.start.is_day() {
        let day = |w: &Wall| {
            w.time
                .get(..10)
                .and_then(|t| t.parse::<Date>().ok())
                .ok_or_else(odd)
        };
        let days = day(&d.end)?
            .since(day(&d.start)?)
            .map_err(|_| odd())?
            .get_days();
        return Ok(format!("P{}D", days.max(1)));
    }
    let at = |w: &Wall| {
        let zone = zone(w.zone.as_deref());
        zone.to_timestamp(moment(&w.time)?).ok()
    };
    let (start, end) = (at(&d.start).ok_or_else(odd)?, at(&d.end).ok_or_else(odd)?);
    let seconds = end.as_second().saturating_sub(start.as_second()).max(0);
    let (hours, minutes, rest) = (seconds / 3_600, seconds / 60 % 60, seconds % 60);
    let mut out = String::from("PT");
    for (n, unit) in [(hours, 'H'), (minutes, 'M'), (rest, 'S')] {
        if n > 0 || (unit == 'S' && out.len() == 2) {
            out.push_str(&format!("{n}{unit}"));
        }
    }
    Ok(out)
}

fn differences(before: Option<&EventData>, d: &EventData, event: &Object) -> Result<Object> {
    let mut out = Object::new();
    let is = |same: fn(&EventData, &EventData) -> bool| before.is_some_and(|b| same(b, d));
    let mut set = |name: &str, same: bool, value: Value| {
        // Nothing has to be taken out of an event that does not have it.
        let pointless = value.is_null() && before.is_none() && !event.contains_key(name);
        if !same && !pointless {
            out.insert(name.to_owned(), value);
        }
    };
    let or_null = |s: &str, v: Value| if s.is_empty() { Value::Null } else { v };
    set(
        "title",
        is(|a, b| a.title == b.title),
        d.title.as_str().into(),
    );
    set(
        "description",
        is(|a, b| a.description == b.description),
        d.description.as_str().into(),
    );
    let place = json!({ "place": { "@type": "Location", "name": d.location } });
    set(
        "locations",
        is(|a, b| a.location == b.location),
        or_null(&d.location, place),
    );
    let link = json!({ "page": { "@type": "Link", "href": d.url } });
    set("links", is(|a, b| a.url == b.url), or_null(&d.url, link));
    let day = d.start.is_day();
    let start = moment(&key(&d.start, &d.start)?).ok_or_else(odd)?;
    set(
        "start",
        is(|a, b| a.start == b.start),
        written(start).into(),
    );
    let same_length = match before {
        Some(b) => duration(b)? == duration(d)?,
        None => false,
    };
    set("duration", same_length, duration(d)?.into());
    set(
        "showWithoutTime",
        is(|a, b| a.start.is_day() == b.start.is_day()),
        day.into(),
    );
    let zone = d
        .start
        .zone
        .as_deref()
        .map(|z| if z == "UTC" { "Etc/UTC" } else { z });
    set(
        "timeZone",
        is(|a, b| a.start.zone == b.start.zone),
        zone.into(),
    );
    let status = match d.status {
        EventStatus::Confirmed => "confirmed",
        EventStatus::Tentative => "tentative",
        EventStatus::Cancelled => "cancelled",
    };
    set("status", is(|a, b| a.status == b.status), status.into());
    set(
        "freeBusyStatus",
        is(|a, b| a.busy == b.busy),
        if d.busy { "busy" } else { "free" }.into(),
    );
    set(
        "privacy",
        is(|a, b| a.private == b.private),
        if d.private { "private" } else { "public" }.into(),
    );
    if before.is_none_or(|b| b.reminders != d.reminders) {
        let mut all = Object::new();
        for (n, before) in d.reminders.iter().take(MAX_REMINDERS).enumerate() {
            let sign = if *before > 0 { "-" } else { "" };
            let offset = format!("{sign}PT{}S", before.unsigned_abs());
            all.insert(
                format!("r{n}"),
                json!({ "@type": "Alert", "action": "display",
                "trigger": { "@type": "OffsetTrigger", "offset": offset } }),
            );
        }
        let none = all.is_empty().then_some(Value::Null);
        set("alerts", false, none.unwrap_or(all.into()));
        if event.get("useDefaultAlerts") == Some(&Value::Bool(true)) {
            set("useDefaultAlerts", false, false.into());
        }
    }
    out.extend(people(before, d, event));
    Ok(out)
}

/// Guests keep what the server knows about them.
fn people(before: Option<&EventData>, d: &EventData, event: &Object) -> Object {
    let mut out = Object::new();
    if before.is_some_and(|b| b.guests == d.guests) || before.is_none() && d.guests.is_empty() {
        return out;
    }
    let old = event.get("participants").and_then(Value::as_object);
    let word = |a: &Option<InviteResponse>| match a {
        None => "needs-action",
        Some(InviteResponse::Accepted) => "accepted",
        Some(InviteResponse::Tentative) => "tentative",
        Some(InviteResponse::Declined) => "declined",
    };
    let emails = |d: &EventData| {
        d.guests
            .iter()
            .map(|(a, _)| a.email.to_lowercase())
            .collect::<Vec<_>>()
    };
    let find = |email: &str| {
        let mut all = old
            .into_iter()
            .flatten()
            .filter_map(|(k, v)| Some((k, v.as_object()?)));
        all.find(|(_, p)| address(p).is_some_and(|a| a.email.eq_ignore_ascii_case(email)))
    };
    if let Some(b) = before.filter(|b| {
        emails(b) == emails(d) && d.guests.iter().all(|(a, _)| find(&a.email).is_some())
    }) {
        // Only answers.
        for ((guest, new), (_, was)) in d.guests.iter().zip(&b.guests) {
            if let Some((id, _)) = find(&guest.email).filter(|_| new != was) {
                let id = id.replace('~', "~0").replace('/', "~1");
                out.insert(
                    format!("participants/{id}/participationStatus"),
                    word(new).into(),
                );
            }
        }
        return out;
    }
    let mut all = Object::new();
    for (id, p) in old.into_iter().flatten() {
        if p.as_object().is_some_and(is_owner) {
            all.insert(id.clone(), p.clone());
        }
    }
    for (n, (guest, response)) in d.guests.iter().take(MAX_GUESTS).enumerate() {
        if let Some((id, p)) = find(&guest.email) {
            all.insert(id.clone(), p.clone().into());
            continue;
        }
        let mut p = json!({ "@type": "Participant", "calendarAddress": format!("mailto:{}", guest.email),
            "roles": { "attendee": true }, "participationStatus": word(response), "expectReply": response.is_none() });
        if let Some(name) = &guest.name {
            p["name"] = name.as_str().into();
        }
        all.insert(format!("guest{n}"), p);
    }
    let owner = d
        .organizer
        .as_ref()
        .filter(|_| !all.values().filter_map(Value::as_object).any(is_owner));
    if let Some(o) = owner {
        let uri = format!("mailto:{}", o.email);
        let mut p = json!({ "@type": "Participant", "calendarAddress": uri, "roles": { "owner": true }, "participationStatus": "accepted" });
        if let Some(name) = &o.name {
            p["name"] = name.as_str().into();
        }
        all.insert("organizer".into(), p);
        out.insert("organizerCalendarAddress".into(), uri.into());
    }
    let none = all.is_empty().then_some(Value::Null);
    out.insert("participants".into(), none.unwrap_or(all.into()));
    out
}

fn rule_of(rule: &str, start: &Wall) -> Result<Value> {
    let bad = || Error::invalid("The event has a rule that makes no sense");
    let mut out = Object::new();
    out.insert("@type".into(), "RecurrenceRule".into());
    for part in rule.split(';').filter(|p| !p.is_empty()) {
        let (name, value) = part.split_once('=').ok_or_else(bad)?;
        let (name, value) = (name.to_ascii_uppercase(), value.to_ascii_uppercase());
        let number = |s: &str| s.parse::<i64>().map_err(|_| bad());
        let (key, value): (&str, Value) = match name.as_str() {
            "FREQ" => ("frequency", value.to_lowercase().into()),
            "INTERVAL" => ("interval", number(&value)?.into()),
            "COUNT" => ("count", number(&value)?.into()),
            "WKST" => ("firstDayOfWeek", value.to_lowercase().into()),
            "UNTIL" => ("until", until_of(&value, start).ok_or_else(bad)?.into()),
            "BYMONTH" => ("byMonth", value.split(',').map(Value::from).collect()),
            "BYDAY" => {
                let day = |d: &str| {
                    let (n, day) = d
                        .split_at_checked(d.len().saturating_sub(2))
                        .ok_or_else(bad)?;
                    if !["MO", "TU", "WE", "TH", "FR", "SA", "SU"].contains(&day) {
                        return Err(bad());
                    }
                    let mut out = json!({ "@type": "NDay", "day": day.to_lowercase() });
                    if !n.is_empty() {
                        out["nthOfPeriod"] = number(n)?.into();
                    }
                    Ok(out)
                };
                (
                    "byDay",
                    value
                        .split(',')
                        .map(day)
                        .collect::<Result<Vec<_>>>()?
                        .into(),
                )
            }
            _ => {
                let known = NUMBERS.iter().find(|(short, _)| *short == name);
                let numbers = value.split(',').map(number).collect::<Result<Vec<_>>>()?;
                (known.ok_or_else(bad)?.1, numbers.into())
            }
        };
        out.insert(key.into(), value);
    }
    Ok(out.into())
}

fn until_of(value: &str, start: &Wall) -> Option<String> {
    if let Ok(day) = Date::strptime("%Y%m%d", value) {
        // The whole day.
        let last = if start.is_day() {
            day.at(0, 0, 0, 0)
        } else {
            day.at(23, 59, 59, 0)
        };
        return Some(written(last));
    }
    let at = DateTime::strptime("%Y%m%dT%H%M%S", value.trim_end_matches('Z')).ok()?;
    if start.is_day() {
        return Some(written(at.date().at(0, 0, 0, 0)));
    }
    if !value.ends_with('Z') {
        return Some(written(at));
    }
    let at = TimeZone::UTC.to_timestamp(at).ok()?;
    Some(written(zone(start.zone.as_deref()).to_datetime(at)))
}

/// Without the order in which a server happens to write things, which may be another one each time.
pub(super) fn sorted(event: &Object) -> BTreeMap<&str, Value> {
    fn inner(v: &Value) -> Value {
        match v {
            Value::Object(o) => {
                let all: BTreeMap<_, _> = o.iter().map(|(k, v)| (k.clone(), inner(v))).collect();
                all.into_iter().collect::<Object>().into()
            }
            Value::Array(a) => a.iter().map(inner).collect(),
            _ => v.clone(),
        }
    }
    event.iter().map(|(k, v)| (k.as_str(), inner(v))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(v: Value) -> Object {
        v.as_object().unwrap().clone()
    }
    fn berlin(time: &str) -> Wall {
        Wall {
            time: time.into(),
            zone: Some("Europe/Berlin".into()),
        }
    }
    fn choir() -> Object {
        object(json!({
            "@type": "Event", "uid": "u", "title": "Choir", "start": "2026-06-02T19:00:00", "timeZone": "Europe/Berlin", "duration": "PT2H",
            "recurrenceRule": { "frequency": "weekly", "byDay": [{ "day": "tu" }] }, "example.org:x": { "deep": 1 },
            "locations": { "l": { "name": "Hall", "coordinates": "geo:1,2" } },
            "alerts": { "a": { "trigger": { "@type": "OffsetTrigger", "offset": "-PT15M" } }, "e": { "trigger": { "offset": "PT5M", "relativeTo": "end" } }, "x": 1 },
            "recurrenceOverrides": {
                "2026-06-09T19:00:00": { "excluded": true }, "2026-06-11T19:00:00": {},
                "2026-06-16T19:00:00": { "title": "Outside", "locations/x": { "name": "Park" }, "locations/l": null, "example.org:y": 2 }
            }
        }))
    }

    #[test]
    fn a_series_there_and_back() {
        let event = choir();
        let d = read(&event);
        assert_eq!(
            (d.start.clone(), d.end.clone()),
            (berlin("2026-06-02T19:00:00"), berlin("2026-06-02T21:00:00"))
        );
        assert_eq!(
            (d.location.as_str(), d.reminders.as_slice()),
            ("Hall", &[900][..])
        );
        assert_eq!(d.rules, ["FREQ=WEEKLY;BYDAY=TU"]);
        assert_eq!(
            (d.except[0].time.as_str(), d.more[0].time.as_str()),
            ("2026-06-09T19:00:00", "2026-06-11T19:00:00")
        );
        let (_, one) = &d.overrides[0];
        assert_eq!(
            (one.title.as_str(), one.location.as_str()),
            ("Outside", "Park")
        );
        assert_eq!(one.end, berlin("2026-06-16T21:00:00"));
        assert_eq!(
            patch(&event, Some(&d), &d).unwrap(),
            json!({}),
            "nothing changed, nothing written"
        );
        // Everything into an empty place says the same thing.
        let new = patch(&Object::new(), None, &d).unwrap();
        let again = read(&object(new));
        assert_eq!(
            (again.overrides, again.rules, again.except),
            (d.overrides.clone(), d.rules.clone(), d.except.clone())
        );
    }

    #[test]
    fn only_what_has_changed_is_written() {
        let event = choir();
        let old = read(&event);
        let mut new = old.clone();
        new.title = "Choir practice".into();
        let p = patch(&event, Some(&old), &new).unwrap();
        assert_eq!(p["title"], "Choir practice");
        // The one in between keeps its own title and what nobody here knows.
        assert_eq!(
            p[OVERRIDES]["2026-06-16T19:00:00"],
            json!({ "title": "Outside", "locations": { "place": { "@type": "Location", "name": "Park" } }, "example.org:y": 2 })
        );
        assert_eq!(p.as_object().unwrap().len(), 2);

        let mut new = old.clone();
        new.overrides[0].1.start = berlin("2026-06-17T08:00:00");
        new.overrides[0].1.end = berlin("2026-06-17T10:00:00");
        new.except.clear();
        let p = patch(&event, Some(&old), &new).unwrap();
        let all = &p[OVERRIDES];
        assert_eq!(all["2026-06-16T19:00:00"]["start"], "2026-06-17T08:00:00");
        assert!(
            all["2026-06-16T19:00:00"].get("duration").is_none()
                && all.get("2026-06-09T19:00:00").is_none()
        );
        assert_eq!(p.as_object().unwrap().len(), 1);
    }

    #[test]
    fn rules_there_and_back() {
        let start = berlin("2026-06-02T19:00:00");
        for rule_text in [
            "FREQ=YEARLY;UNTIL=20300602T170000Z;BYDAY=1TU,-1MO;BYMONTH=6",
            "FREQ=MONTHLY;INTERVAL=2;COUNT=9;BYMONTHDAY=-1;BYSETPOS=1;WKST=SU",
            "FREQ=DAILY;BYHOUR=9,17",
        ] {
            let there = rule_of(rule_text, &start).unwrap();
            assert_eq!(rule(there.as_object().unwrap(), &start).unwrap(), rule_text);
        }
        let day = Wall {
            time: "2026-06-02".into(),
            zone: None,
        };
        assert_eq!(
            rule_of("FREQ=DAILY;UNTIL=20260607", &day).unwrap()["until"],
            "2026-06-07T00:00:00"
        );
        for bad in [
            "x",
            "FREQ=DAILY;NEW=1",
            "BYDAY=ö",
            "BYDAY=1ö",
            "COUNT=many",
            "UNTIL=soon",
        ] {
            assert!(rule_of(bad, &day).is_err(), "{bad}");
        }
        // Nothing can be smuggled into the text.
        assert_eq!(
            rule(&object(json!({ "frequency": "daily\r\nX:1" })), &day),
            None
        );
        assert_eq!(rule(&object(json!({ "frequency": "daily", "byDay": [{ "day": "mo;X=1" }], "byMonth": ["6L"], "bySecond": [[1]] })), &day).unwrap(), "FREQ=DAILY;BYMONTH=6L");
    }

    #[test]
    fn whole_days_and_summer_time() {
        let holiday = object(
            json!({ "start": "2026-06-02T00:00:00", "duration": "P3D", "showWithoutTime": true }),
        );
        let d = read(&holiday);
        assert_eq!(
            (
                d.start.time.as_str(),
                d.end.time.as_str(),
                d.start.zone.clone()
            ),
            ("2026-06-02", "2026-06-05", None)
        );
        assert_eq!(duration(&d).unwrap(), "P3D");
        // A day by the calendar has 23 hours when the clocks go forward.
        let night = |length: &str| {
            read(&object(json!({ "start": "2026-03-28T12:00:00", "timeZone": "Europe/Berlin", "duration": length }))).end.time
        };
        assert_eq!(
            (night("P1D"), night("PT24H")),
            ("2026-03-29T12:00:00".into(), "2026-03-29T13:00:00".into())
        );
        assert_eq!(night("P999999999999D"), "2026-03-28T12:00:00");
    }

    #[test]
    fn answers_and_guests() {
        let event = object(
            json!({ "start": "2026-06-02T19:00:00", "isOrigin": false, "participants": {
            "a/b": { "calendarAddress": "mailto:me@example.com", "participationStatus": "needs-action", "language": "de" },
            "o": { "sendTo": { "imip": "mailto:boss@example.com" }, "name": "Boss", "roles": { "owner": true } } } }),
        );
        let old = read(&event);
        assert_eq!(
            (
                old.guests.len(),
                old.organizer.as_ref().unwrap().email.as_str()
            ),
            (1, "boss@example.com")
        );
        assert!(!tells(&event));
        let mut new = old.clone();
        new.guests[0].1 = Some(InviteResponse::Accepted);
        assert_eq!(
            patch(&event, Some(&old), &new).unwrap(),
            json!({ "participants/a~1b/participationStatus": "accepted" })
        );
        new.guests.push((
            Address {
                name: None,
                email: "new@example.com".into(),
            },
            None,
        ));
        let p = patch(&event, Some(&old), &new).unwrap();
        let all = p["participants"].as_object().unwrap();
        assert_eq!((all.len(), &all["a/b"]["language"]), (3, &json!("de")));
    }

    #[test]
    fn nonsense_does_no_harm() {
        for v in [
            json!({}),
            json!({ "start": 5, "duration": [], "recurrenceRules": [1, {}], "recurrenceOverrides": { "x": {}, "2026-06-02T19:00:00": { "a/b/c/d": 1, "": 2, "/": 3, "title/x": 4 } } }),
            json!({ "title": null, "participants": [1], "alerts": { "a": { "trigger": 1 } }, "timeZone": "Mars/Base" }),
            json!({ "start": "9999-12-31T23:59:59", "duration": "P9999999D" }),
        ] {
            read(&object(v));
        }
    }
}
