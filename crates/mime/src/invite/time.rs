//! Points in time as calendars write them, and the time zones they come with.

use crate::headers::date::days_from_civil;
use crate::lines::Line;
use jiff::civil::{Date, DateTime, Weekday};
use jiff::tz::{TimeZone, TimeZoneDatabase};
use jiff::{SignedDuration, Span};
use pr_types::Timestamp;
use std::sync::LazyLock;
use windows_timezones::WindowsTimezone;

/// Rules in one `VTIMEZONE`. Apple lists every change since 1893.
const MAX_OBSERVANCES: usize = 500;
/// Dates in all of them.
const MAX_ONSETS: usize = 2000;

/// The value of `DTSTART` and its relatives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Moment {
    pub local: DateTime,
    pub zone: Zone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Zone {
    /// A whole day, the same everywhere.
    Day,
    Utc,
    Named(String),
    /// Where the reader is.
    Floating,
}

impl Moment {
    pub(crate) fn parse(line: &Line) -> Option<Self> {
        let value = line.value.trim();
        let (date, time) = value
            .split_once(['T', 't'])
            .map_or((value, None), |(d, t)| (d, Some(t)));
        let date = parse_date(date)?;
        let Some(time) = time else {
            return Some(Self {
                local: date.at(0, 0, 0, 0),
                zone: Zone::Day,
            });
        };
        let (time, is_utc) = match time.strip_suffix(['Z', 'z']) {
            Some(t) => (t, true),
            None => (time, false),
        };
        let two = |at: usize| time.get(at..at + 2).and_then(|d| d.parse::<i8>().ok());
        // Leap seconds are written, but no clock has them.
        let (hour, minute, second) = (two(0)?, two(2)?, two(4).unwrap_or(0).min(59));
        let local = DateTime::new(
            date.year(),
            date.month(),
            date.day(),
            hour,
            minute,
            second,
            0,
        )
        .ok()?;
        let zone = match line.param("TZID") {
            _ if is_utc => Zone::Utc,
            Some(id) if !id.is_empty() => Zone::Named(id.to_owned()),
            _ => Zone::Floating,
        };
        Some(Self { local, zone })
    }

    pub(crate) fn is_day(&self) -> bool {
        self.zone == Zone::Day
    }

    /// Later by a duration: days are days of the calendar, hours are exact.
    pub(crate) fn plus(&self, duration: Duration, zones: &Zones) -> Option<Timestamp> {
        let days = Span::new().try_days(duration.days).ok()?;
        let later = Self {
            local: self.local.checked_add(days).ok()?,
            zone: self.zone.clone(),
        };
        zones.resolve(&later).checked_add(duration.seconds)
    }
}

/// `20240131`, and `2024-01-31` as some write it.
pub(crate) fn parse_date(text: &str) -> Option<Date> {
    let digits: String = text.trim().chars().filter(|c| *c != '-').collect();
    if digits.len() != 8 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Date::new(
        digits.get(..4)?.parse().ok()?,
        digits.get(4..6)?.parse().ok()?,
        digits.get(6..8)?.parse().ok()?,
    )
    .ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Duration {
    pub days: i64,
    pub seconds: i64,
}

/// `P1W`, `P1DT2H30M`, `-PT15M`
pub(crate) fn parse_duration(text: &str) -> Option<Duration> {
    let text = text.trim().to_ascii_uppercase();
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text.strip_prefix('+').unwrap_or(&text)),
    };
    let mut out = Duration::default();
    let mut number = String::new();
    for c in rest.strip_prefix('P')?.chars() {
        if c.is_ascii_digit() {
            number.push(c);
            continue;
        }
        if c == 'T' {
            continue;
        }
        let n = sign * i64::from(number.parse::<u32>().ok()?);
        number.clear();
        match c {
            'W' => out.days += n * 7,
            'D' => out.days += n,
            'H' => out.seconds += n * 3600,
            'M' => out.seconds += n * 60,
            'S' => out.seconds += n,
            _ => return None,
        }
    }
    Some(out)
}

/// Standard or daylight time of a `VTIMEZONE`.
#[derive(Debug, Clone)]
struct Observance {
    start: DateTime,
    from: i64,
    to: i64,
    yearly: Option<Yearly>,
    more: Vec<DateTime>,
}

/// The only kind of rule that time zones use: some day in some month of every year.
#[derive(Debug, Clone)]
struct Yearly {
    month: i8,
    /// `-1SU`: the last Sunday. Without a number, the first one among `days`.
    weekday: Option<(i8, Weekday)>,
    days: Vec<i8>,
    until: Option<DateTime>,
}

impl Yearly {
    fn parse(rule: &str, start: DateTime, from: i64) -> Option<Self> {
        let mut out = Self {
            month: start.month(),
            weekday: None,
            days: Vec::new(),
            until: None,
        };
        for (name, value) in rule.split(';').filter_map(|p| p.split_once('=')) {
            match name.trim().to_ascii_uppercase().as_str() {
                "FREQ" if !value.eq_ignore_ascii_case("YEARLY") => return None,
                "BYMONTH" => out.month = value.split(',').next()?.trim().parse().ok()?,
                "BYDAY" => out.weekday = parse_weekday(value.split(',').next()?),
                "BYMONTHDAY" => {
                    out.days = value
                        .split(',')
                        .filter_map(|d| d.trim().parse().ok())
                        .take(31)
                        .collect()
                }
                "UNTIL" => {
                    let until = Moment::parse(&Line::new("UNTIL", value))?;
                    // In UTC, while everything else here is local time.
                    let shift = if until.zone == Zone::Utc { from } else { 0 };
                    out.until = until
                        .local
                        .checked_add(SignedDuration::from_secs(shift))
                        .ok();
                }
                _ => {}
            }
        }
        (1..=12).contains(&out.month).then_some(out)
    }

    fn onset(&self, year: i16, start: DateTime) -> Option<DateTime> {
        let first = Date::new(year, self.month, 1).ok()?;
        let date = match self.weekday {
            Some((n, weekday)) if n != 0 => first.nth_weekday_of_month(n, weekday).ok()?,
            Some((_, weekday)) => {
                let days = self
                    .days
                    .iter()
                    .filter_map(|d| Date::new(year, self.month, *d).ok());
                let mut days = days.filter(|d| d.weekday() == weekday);
                match days.next() {
                    Some(d) => d,
                    None => first.nth_weekday_of_month(1, weekday).ok()?,
                }
            }
            None => {
                let day = self.days.first().copied().unwrap_or(start.day());
                Date::new(year, self.month, day).ok()?
            }
        };
        let onset = date.to_datetime(start.time());
        let ended = self.until.is_some_and(|u| onset > u);
        (onset >= start && !ended).then_some(onset)
    }
}

/// `MO`, `2MO`, `-1SU`; 0 if there is no number.
pub(crate) fn parse_weekday(text: &str) -> Option<(i8, Weekday)> {
    let text = text.trim();
    let (number, name) = text.split_at_checked(text.len().checked_sub(2)?)?;
    let weekday = match name.to_ascii_uppercase().as_str() {
        "MO" => Weekday::Monday,
        "TU" => Weekday::Tuesday,
        "WE" => Weekday::Wednesday,
        "TH" => Weekday::Thursday,
        "FR" => Weekday::Friday,
        "SA" => Weekday::Saturday,
        "SU" => Weekday::Sunday,
        _ => return None,
    };
    let number = if number.is_empty() {
        0
    } else {
        number.strip_prefix('+').unwrap_or(number).parse().ok()?
    };
    (-53..=53).contains(&number).then_some((number, weekday))
}

/// `+0130`, `-053000`
fn parse_offset(text: &str) -> Option<i64> {
    let text = text.trim();
    let (sign, digits) = match text.strip_prefix('-') {
        Some(d) => (-1, d),
        None => (1, text.strip_prefix('+').unwrap_or(text)),
    };
    let two = |at: usize| digits.get(at..at + 2).and_then(|d| d.parse::<i64>().ok());
    let seconds = two(0)? * 3600 + two(2)? * 60 + two(4).unwrap_or(0);
    (seconds <= 26 * 3600).then_some(sign * seconds)
}

/// A `VTIMEZONE`.
#[derive(Debug, Clone, Default)]
pub(crate) struct Custom {
    pub id: String,
    observances: Vec<Observance>,
}

impl Custom {
    fn is_empty(&self) -> bool {
        self.observances.is_empty()
    }

    /// Adds a `STANDARD` or `DAYLIGHT` block.
    pub(crate) fn add(&mut self, lines: &[Line]) {
        let find = |name: &str| lines.iter().find(|l| l.name == name);
        let offset = |name: &str| find(name).and_then(|l| parse_offset(&l.value));
        let Some(to) = offset("TZOFFSETTO") else {
            return;
        };
        let Some(start) = find("DTSTART").and_then(Moment::parse) else {
            return;
        };
        let from = offset("TZOFFSETFROM").unwrap_or(to);
        let yearly = find("RRULE").and_then(|l| Yearly::parse(&l.value, start.local, from));
        let dates = lines
            .iter()
            .filter(|l| l.name == "RDATE")
            .flat_map(|l| l.value.split(','));
        let so_far: usize = self.observances.iter().map(|o| o.more.len()).sum();
        let more = dates
            .filter_map(|d| Moment::parse(&Line::new("RDATE", d)))
            .map(|m| m.local)
            .take(MAX_ONSETS.saturating_sub(so_far))
            .collect();
        if self.observances.len() < MAX_OBSERVANCES {
            self.observances.push(Observance {
                start: start.local,
                from,
                to,
                yearly,
                more,
            });
        }
    }

    /// Offset from UTC in seconds. An hour that is skipped is read with the old offset, one that
    /// comes twice means the first (RFC 5545, 3.3.5).
    fn offset(&self, local: DateTime) -> Option<i64> {
        let mut best: Option<(DateTime, &Observance)> = None;
        for o in &self.observances {
            let year = local.year();
            let yearly = o.yearly.iter().flat_map(|y| {
                [
                    y.onset(year.saturating_sub(1), o.start),
                    y.onset(year, o.start),
                ]
            });
            let onsets = std::iter::once(o.start)
                .chain(o.more.iter().copied())
                .chain(yearly.flatten());
            if let Some(onset) = onsets.filter(|at| *at <= local).max()
                && best.is_none_or(|(at, _)| onset > at)
            {
                best = Some((onset, o));
            }
        }
        let Some((onset, o)) = best else {
            // Before all rules began.
            return self
                .observances
                .iter()
                .min_by_key(|o| o.start)
                .map(|o| o.from);
        };
        let gap = SignedDuration::from_secs(o.to - o.from);
        let is_skipped = o.to > o.from && onset.checked_add(gap).is_ok_and(|end| local < end);
        Some(if is_skipped { o.from } else { o.to })
    }
}

/// All zones of a calendar.
pub(crate) struct Zones {
    pub custom: Vec<Custom>,
    /// Where the reader is.
    pub here: TimeZone,
}

impl Zones {
    /// Whole days are midnight UTC.
    pub(crate) fn resolve(&self, moment: &Moment) -> Timestamp {
        self.place(&moment.zone).at(moment.local)
    }

    /// Finding a zone by its name takes longer than using it.
    pub(crate) fn place(&self, zone: &Zone) -> Place<'_> {
        match zone {
            Zone::Day | Zone::Utc => Place::Utc,
            Zone::Floating => Place::Known(self.here.clone()),
            // The rules of a known zone are kept up to date, those in the message may not be.
            Zone::Named(id) => match known_zone(id) {
                Some(zone) => Place::Known(zone),
                None => match self.custom.iter().find(|c| c.id == *id && !c.is_empty()) {
                    Some(custom) => Place::Custom(custom),
                    None => Place::Known(other_zone(id).unwrap_or_else(|| self.here.clone())),
                },
            },
        }
    }

    /// The name that everybody knows it by. `None` if it has none, or is wherever the reader is.
    pub(crate) fn name(&self, zone: &Zone) -> Option<String> {
        match zone {
            Zone::Day | Zone::Floating => None,
            Zone::Utc => Some("UTC".to_owned()),
            Zone::Named(id) => match self.place(zone) {
                Place::Known(zone) => zone.iana_name().map(str::to_owned),
                Place::Utc => Some("UTC".to_owned()),
                Place::Custom(_) => Some(id.clone()),
            },
        }
    }
}

/// What clocks show somewhere.
#[derive(Debug, Clone)]
pub(crate) enum Place<'a> {
    Utc,
    Known(TimeZone),
    Custom(&'a Custom),
}

impl Place<'_> {
    /// How much longer it takes to use this one than one that is known.
    pub(crate) fn cost(&self) -> u32 {
        let Self::Custom(custom) = self else { return 1 };
        let all: usize = custom.observances.iter().map(|o| o.more.len() + 4).sum();
        u32::try_from(all / 50)
            .unwrap_or(u32::MAX)
            .saturating_add(1)
    }

    pub(crate) fn at(&self, local: DateTime) -> Timestamp {
        let known = match self {
            Self::Utc => None,
            Self::Known(zone) => zone
                .to_timestamp(local)
                .map(jiff::Timestamp::as_second)
                .ok(),
            Self::Custom(custom) => custom.offset(local).map(|o| as_utc(local) - o),
        };
        known.unwrap_or_else(|| as_utc(local))
    }

    /// The other way round.
    pub(crate) fn wall(&self, at: Timestamp) -> Option<DateTime> {
        let utc = jiff::Timestamp::from_second(at).ok()?;
        let shifted = |offset: i64| {
            let there = jiff::Timestamp::from_second(at.checked_add(offset)?).ok()?;
            Some(TimeZone::UTC.to_datetime(there))
        };
        match self {
            Self::Utc => shifted(0),
            Self::Known(zone) => Some(zone.to_datetime(utc)),
            Self::Custom(custom) => {
                let offsets = custom.observances.iter().flat_map(|o| [o.to, o.from]);
                let mut fits = offsets.filter_map(shifted);
                fits.find(|local| self.at(*local) == at)
                    .or_else(|| shifted(0))
            }
        }
    }
}

pub(crate) fn as_utc(local: DateTime) -> Timestamp {
    let days = days_from_civil(
        local.year().into(),
        local.month().into(),
        local.day().into(),
    );
    days * 86400
        + i64::from(local.hour()) * 3600
        + i64::from(local.minute()) * 60
        + i64::from(local.second())
}

/// `Europe/Berlin`, also at the end of a path as in `/mozilla.org/20050126_1/Europe/Berlin`.
pub(crate) fn known_zone(id: &str) -> Option<TimeZone> {
    if id.len() > 200 {
        return None;
    }
    let id = id.trim().trim_matches('/');
    if matches!(
        id.to_ascii_uppercase().as_str(),
        "UTC" | "GMT" | "Z" | "ETC/UTC" | "ETC/GMT"
    ) {
        return Some(TimeZone::UTC);
    }
    let mut parts: Vec<&str> = id.rsplit('/').take(3).collect();
    parts.reverse();
    // Zones without a slash are abbreviations such as `EST`, which often mean something else.
    while parts.len() > 1 {
        if let Some(zone) = lookup(&parts.join("/")) {
            return Some(zone);
        }
        parts.remove(0);
    }
    None
}

/// `W. Europe Standard Time`, or as a last resort something like `CET`.
fn other_zone(id: &str) -> Option<TimeZone> {
    let id = id.trim();
    match id {
        // Newer than the table.
        "Alberta Standard Time" => lookup("America/Edmonton"),
        "British Columbia Standard Time" => lookup("America/Vancouver"),
        "Manitoba Standard Time" => lookup("America/Winnipeg"),
        _ => match id.parse::<WindowsTimezone>() {
            Ok(zone) => lookup(zone.tzdb_id()),
            Err(_) => lookup(id),
        },
    }
}

/// Asks the system first, which is kept up to date. Many no longer have the old names such as
/// `US/Eastern` or `Asia/Calcutta`, which calendars still use.
fn lookup(id: &str) -> Option<TimeZone> {
    static BUNDLED: LazyLock<TimeZoneDatabase> = LazyLock::new(TimeZoneDatabase::bundled);
    TimeZone::get(id).or_else(|_| BUNDLED.get(id)).ok()
}
