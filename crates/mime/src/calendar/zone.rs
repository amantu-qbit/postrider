//! `VTIMEZONE` for the time zones that events here are written with. Every program that knows the name
//! goes by its own rules; this is for those that do not.

use super::tree::{Block, Item};
use crate::lines::Line;
use jiff::ToSpan;
use jiff::civil::{Date, DateTime};
use jiff::tz::{TimeZone, TimeZoneTransition};

/// How many years ahead a rule has to be right before it is believed.
const YEARS: usize = 8;

/// The rules that hold from about `from` on. `None` if the zone has no name.
pub(super) fn describe(zone: &TimeZone, from: DateTime) -> Option<Block> {
    let id = zone.iana_name()?;
    let start = Date::new(from.year().saturating_sub(1).max(1970), 1, 1)
        .ok()?
        .at(0, 0, 0, 0);
    let start = zone.to_timestamp(start).ok()?;
    let mut offset = zone.to_offset(start).seconds();
    let changes: Vec<_> = zone.following(start).take(YEARS * 2).collect();
    let mut out = Block::new("VTIMEZONE");
    out.push(Line::new("TZID", id));
    let ahead = start.checked_add((24 * 400).hours()).ok()?;
    if changes.first().is_none_or(|c| c.timestamp() > ahead) {
        // Nobody changes clocks here.
        let begin = DateTime::constant(1970, 1, 1, 0, 0, 0, 0);
        out.items
            .push(Item::Block(part("STANDARD", begin, offset, offset, None)));
        if changes.is_empty() {
            return Some(out);
        }
    }
    let mut parts: Vec<(bool, i32, i32, Vec<DateTime>)> = Vec::new();
    for c in &changes {
        let to = c.offset().seconds();
        let local = wall(c, offset)?;
        let is_summer = c.dst().is_dst();
        match parts
            .iter_mut()
            .find(|p| (p.0, p.1, p.2) == (is_summer, offset, to))
        {
            Some(p) => p.3.push(local),
            None => parts.push((is_summer, offset, to, vec![local])),
        }
        offset = to;
    }
    for (is_summer, before, after, dates) in parts {
        let name = if is_summer { "DAYLIGHT" } else { "STANDARD" };
        match yearly(&dates) {
            Some(rule) => {
                let first = *dates.first()?;
                out.items
                    .push(Item::Block(part(name, first, before, after, Some(&rule))));
            }
            None => {
                for date in dates {
                    out.items
                        .push(Item::Block(part(name, date, before, after, None)));
                }
            }
        }
    }
    Some(out)
}

/// What clocks show at the moment when they are changed.
fn wall(change: &TimeZoneTransition<'_>, before: i32) -> Option<DateTime> {
    let shifted = change
        .timestamp()
        .checked_add(i64::from(before).seconds())
        .ok()?;
    Some(TimeZone::UTC.to_datetime(shifted))
}

/// "The last Sunday in March", if all of them are.
fn yearly(dates: &[DateTime]) -> Option<String> {
    let first = dates.first().filter(|_| dates.len() >= 4)?;
    let same = |f: &dyn Fn(&DateTime) -> i32| dates.iter().all(|d| f(d) == f(first));
    let follow = dates
        .iter()
        .zip(dates.iter().skip(1))
        .all(|(a, b)| b.year() == a.year() + 1);
    if !follow
        || !same(&|d| d.month().into())
        || !same(&|d| d.weekday().to_monday_one_offset().into())
        || !dates.iter().all(|d| d.time() == first.time())
    {
        return None;
    }
    let month = first.month();
    let weekday = match first.weekday().to_monday_one_offset() {
        1 => "MO",
        2 => "TU",
        3 => "WE",
        4 => "TH",
        5 => "FR",
        6 => "SA",
        _ => "SU",
    };
    let nth = |d: &DateTime| (i32::from(d.day()) - 1) / 7 + 1;
    let n = if dates.iter().all(|d| d.day() + 7 > d.days_in_month()) {
        -1
    } else if same(&nth) {
        nth(first)
    } else {
        return None;
    };
    Some(format!("FREQ=YEARLY;BYMONTH={month};BYDAY={n}{weekday}"))
}

fn part(name: &str, start: DateTime, from: i32, to: i32, rule: Option<&str>) -> Block {
    let mut out = Block::new(name);
    out.push(Line::new(
        "DTSTART",
        start.strftime("%Y%m%dT%H%M%S").to_string(),
    ));
    out.push(Line::new("TZOFFSETFROM", offset(from)));
    out.push(Line::new("TZOFFSETTO", offset(to)));
    if let Some(rule) = rule {
        out.push(Line::new("RRULE", rule));
    }
    out
}

fn offset(seconds: i32) -> String {
    let sign = if seconds < 0 { '-' } else { '+' };
    let all = seconds.abs();
    let mut out = format!("{sign}{:02}{:02}", all / 3600, all / 60 % 60);
    if all % 60 != 0 {
        out.push_str(&format!("{:02}", all % 60));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zones_as_everybody_writes_them() {
        let text = |id: &str| {
            let zone = TimeZone::get(id).unwrap();
            let mut out = String::new();
            describe(&zone, jiff::civil::date(2026, 3, 1).at(9, 0, 0, 0))
                .unwrap()
                .write(&mut out);
            out
        };
        let berlin = text("Europe/Berlin");
        assert!(
            berlin.contains("RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU"),
            "{berlin}"
        );
        assert!(berlin.contains("RRULE:FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU"));
        assert!(
            berlin.contains("DTSTART:20250330T020000\r\nTZOFFSETFROM:+0100\r\nTZOFFSETTO:+0200")
        );
        let york = text("America/New_York");
        assert!(
            york.contains("RRULE:FREQ=YEARLY;BYMONTH=3;BYDAY=2SU"),
            "{york}"
        );
        assert!(york.contains("RRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=1SU"));
        let kolkata = text("Asia/Kolkata");
        assert_eq!(kolkata.matches("BEGIN:STANDARD").count(), 1);
        assert!(kolkata.contains("TZOFFSETTO:+0530") && !kolkata.contains("RRULE"));
    }
}
