//! Events for servers that do not speak iCalendar, there and back.

use super::edit::line as write_line;
use super::tree::{Block, Item};
use super::{
    Alarm, CalendarFile, DAY, MAX_GUESTS, MAX_TITLE, alarms, is_busy, long_text, moments,
    organizer, status, text,
};
use crate::invite::time::{Moment, Place, Zone, Zones};
use crate::invite::{person, response, utc};
use crate::lines::{Line, escape};
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use pr_types::api::InviteResponse;
use pr_types::{Address, Error, EventData, EventStatus, Result, Timestamp, Wall};

/// Overrides in one series.
const MAX_CHANGED: usize = 2_000;

impl CalendarFile {
    /// The same without the syntax. Things that no field is made for are missing.
    pub fn data(&self) -> EventData {
        let series = self.series();
        let zones = &series.zones;
        let mut out = match series
            .master
            .or_else(|| series.changed.values().next().copied())
        {
            Some(block) => data(block, zones),
            None => EventData::default(),
        };
        if let Some(master) = series.master {
            out.rules = master
                .all("RRULE")
                .take(5)
                .map(|l| l.value.trim().to_owned())
                .collect();
            out.more = moments(master, "RDATE").map(|m| wall(&m, zones)).collect();
            out.except = moments(master, "EXDATE").map(|m| wall(&m, zones)).collect();
            out.overrides = series
                .changed
                .values()
                .take(MAX_CHANGED)
                .filter_map(|b| {
                    let id = b.line("RECURRENCE-ID").and_then(Moment::parse)?;
                    Some((wall(&id, zones), data(b, zones)))
                })
                .collect();
        }
        out.uid = self.uid();
        out
    }

    /// `Protocol` if there is no time in it that makes sense.
    pub fn from_data(d: &EventData, here: &TimeZone, now: Timestamp) -> Result<Self> {
        let mut root = Block::new("VCALENDAR");
        root.push(Line::new("VERSION", "2.0"));
        root.push(Line::new("PRODID", "-//Postrider//Calendar//EN"));
        let mut master = block(d, &d.uid, now)?;
        for rule in d.rules.iter().take(5) {
            master.push(Line::new("RRULE", rule.clone()));
        }
        for (name, dates) in [("RDATE", &d.more), ("EXDATE", &d.except)] {
            for date in dates.iter().take(super::MAX_DATES) {
                master.push(write_line(name, &moment(date)?));
            }
        }
        let start = moment(&d.start)?;
        root.items.push(Item::Block(master));
        for (id, one) in d.overrides.iter().take(MAX_CHANGED) {
            let mut one = block(one, &d.uid, now)?;
            one.push(write_line("RECURRENCE-ID", &moment(id)?));
            root.items.push(Item::Block(one));
        }
        let mut file = Self {
            root,
            here: here.clone(),
        };
        file.add_zone(&start);
        Ok(file)
    }
}

fn data(block: &Block, zones: &Zones) -> EventData {
    let start = block.line("DTSTART").and_then(Moment::parse);
    let start = start.unwrap_or(Moment {
        local: DateTime::constant(1970, 1, 1, 0, 0, 0, 0),
        zone: Zone::Utc,
    });
    let own_end = block.line("DTEND").and_then(Moment::parse);
    let end = own_end.unwrap_or_else(|| {
        let length = block
            .value("DURATION")
            .and_then(crate::invite::time::parse_duration)
            .and_then(|d| start.plus(d, zones));
        let begin = zones.resolve(&start);
        let end = length.unwrap_or(if start.is_day() { begin + DAY } else { begin });
        let place = if start.is_day() {
            Place::Utc
        } else {
            zones.place(&start.zone)
        };
        Moment {
            local: place.wall(end).unwrap_or(start.local),
            zone: start.zone.clone(),
        }
    });
    let (organizer, _) = organizer(block, &[]);
    EventData {
        uid: String::new(),
        title: text(block, "SUMMARY", MAX_TITLE),
        location: text(block, "LOCATION", MAX_TITLE),
        description: long_text(block, "DESCRIPTION"),
        url: text(block, "URL", 4_000),
        start: wall(&start, zones),
        end: wall(&end, zones),
        reminders: alarms(block)
            .filter(|a: &Alarm| !a.from_end)
            .map(|a| a.before)
            .collect(),
        status: status(block),
        busy: is_busy(block),
        private: block
            .value("CLASS")
            .is_some_and(|c| !c.eq_ignore_ascii_case("PUBLIC")),
        organizer,
        guests: block
            .all("ATTENDEE")
            .take(MAX_GUESTS)
            .filter_map(|l| Some((person(l)?, response(l))))
            .collect(),
        ..EventData::default()
    }
}

fn wall(m: &Moment, zones: &Zones) -> Wall {
    if m.is_day() {
        return Wall {
            time: m.local.strftime("%Y-%m-%d").to_string(),
            zone: None,
        };
    }
    let time = |local: DateTime| local.strftime("%Y-%m-%dT%H:%M:%S").to_string();
    if let Place::Custom(_) = zones.place(&m.zone) {
        // Nobody else knows this zone.
        let there = Place::Utc.wall(zones.resolve(m)).unwrap_or(m.local);
        return Wall {
            time: time(there),
            zone: Some("UTC".to_owned()),
        };
    }
    Wall {
        time: time(m.local),
        zone: zones.name(&m.zone),
    }
}

fn moment(w: &Wall) -> Result<Moment> {
    let odd = || Error::protocol("The server sent a date that makes no sense");
    if w.is_day() {
        let date: Date = w.time.parse().map_err(|_| odd())?;
        return Ok(Moment {
            local: date.at(0, 0, 0, 0),
            zone: Zone::Day,
        });
    }
    // Graph writes seconds with seven digits after them.
    let whole = w.time.split('.').next().unwrap_or_default();
    Ok(Moment {
        local: whole.trim_end_matches('Z').parse().map_err(|_| odd())?,
        zone: match w.zone.as_deref() {
            None => Zone::Floating,
            Some("UTC" | "Etc/UTC" | "GMT") => Zone::Utc,
            Some(id) => Zone::Named(id.to_owned()),
        },
    })
}

fn block(d: &EventData, uid: &str, now: Timestamp) -> Result<Block> {
    let mut out = Block::new("VEVENT");
    out.push(Line::new("UID", uid));
    out.push(Line::new("DTSTAMP", utc(now)));
    out.push(write_line("DTSTART", &moment(&d.start)?));
    if !d.end.time.is_empty() {
        out.push(write_line("DTEND", &moment(&d.end)?));
    }
    for (name, value) in [
        ("SUMMARY", &d.title),
        ("LOCATION", &d.location),
        ("DESCRIPTION", &d.description),
    ] {
        if !value.is_empty() {
            out.push(Line::new(name, escape(value)));
        }
    }
    if !d.url.is_empty() {
        out.push(Line::new("URL", d.url.clone()));
    }
    if !d.busy {
        out.push(Line::new("TRANSP", "TRANSPARENT"));
    }
    if d.private {
        out.push(Line::new("CLASS", "PRIVATE"));
    }
    match d.status {
        EventStatus::Confirmed => {}
        EventStatus::Tentative => out.push(Line::new("STATUS", "TENTATIVE")),
        EventStatus::Cancelled => out.push(Line::new("STATUS", "CANCELLED")),
    }
    let who = |name: &str, a: &Address| {
        let line = Line::new(name, format!("mailto:{}", a.email));
        match &a.name {
            Some(name) => line.with("CN", name),
            None => line,
        }
    };
    if let Some(o) = &d.organizer {
        out.push(who("ORGANIZER", o));
    }
    for (address, answer) in d.guests.iter().take(MAX_GUESTS) {
        let partstat = match answer {
            None => "NEEDS-ACTION",
            Some(InviteResponse::Accepted) => "ACCEPTED",
            Some(InviteResponse::Tentative) => "TENTATIVE",
            Some(InviteResponse::Declined) => "DECLINED",
        };
        out.push(who("ATTENDEE", address).with("PARTSTAT", partstat));
    }
    for before in d.reminders.iter().take(super::MAX_ALARMS) {
        let mut alarm = Block::new("VALARM");
        alarm.push(Line::new("ACTION", "DISPLAY"));
        alarm.push(Line::new("DESCRIPTION", "Reminder"));
        let sign = if *before > 0 { "-" } else { "" };
        alarm.push(Line::new(
            "TRIGGER",
            format!("{sign}PT{}S", before.unsigned_abs()),
        ));
        out.items.push(Item::Block(alarm));
    }
    Ok(out)
}
