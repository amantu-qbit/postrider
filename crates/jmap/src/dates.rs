//! `UTCDate` (RFC 8620, 1.4), the only form in which JMAP writes a time.

use pr_types::Timestamp;
use std::time::{SystemTime, UNIX_EPOCH};

const DAY: i64 = 86_400;
/// The years 0000 to 9999, which is all that four digits can say.
const RANGE: std::ops::RangeInclusive<i64> = -62_167_219_200..=253_402_300_799;

pub(crate) fn now() -> Timestamp {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

/// Reads `2014-10-30T06:12:00Z`. Fractions of a second are cut off, not rounded, because
/// [`RetainIds`](pr_types::RemoteChange::RetainIds) compares whole seconds. An offset in place of
/// the `Z` is accepted, although the standard does not allow one here.
pub(crate) fn parse(text: &str) -> Option<Timestamp> {
    let (date, time) = text.trim().split_once(['T', 't', ' '])?;
    let (year, month, day) = three(date, '-')?;
    let zone = time.find(['Z', 'z', '+', '-'])?;
    let (clock, zone) = time.split_at_checked(zone)?;
    let (hour, minute, second) = three(clock.split('.').next()?, ':')?;
    let valid = (0..=9999).contains(&year)
        && (1..=12).contains(&month)
        && (1..=days_in(year, month)).contains(&day)
        && hour < 24
        && minute < 60
        && second <= 60;
    if !valid {
        return None;
    }
    // All parts are small by now, so none of this overflows.
    let local = days_from_civil(year, month, day) * DAY + hour * 3600 + minute * 60 + second;
    Some(local - offset(zone)?)
}

/// The inverse of [`parse`]. Times outside the years that can be written are moved to the nearest
/// one that can.
pub(crate) fn format(time: Timestamp) -> String {
    let time = time.clamp(*RANGE.start(), *RANGE.end());
    let (days, second) = (time.div_euclid(DAY), time.rem_euclid(DAY));
    let (year, month, day) = civil_from_days(days);
    let (hour, minute, second) = (second / 3600, second / 60 % 60, second % 60);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn three(text: &str, separator: char) -> Option<(i64, i64, i64)> {
    let mut parts = text.split(separator).map(number);
    let three = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(three)
}

/// Digits only: `str::parse` would accept a sign.
fn number(text: &str) -> Option<i64> {
    let digits = !text.is_empty() && text.len() <= 4 && text.bytes().all(|b| b.is_ascii_digit());
    digits.then(|| text.parse().ok())?
}

fn offset(zone: &str) -> Option<i64> {
    let sign = match zone {
        "Z" | "z" => return Some(0),
        _ if zone.starts_with('+') => 1,
        _ => -1,
    };
    let (hours, minutes) = zone.get(1..)?.split_once(':')?;
    let (hours, minutes) = (number(hours)?, number(minutes)?);
    (hours < 24 && minutes < 60).then_some(sign * (hours * 3600 + minutes * 60))
}

fn days_in(year: i64, month: i64) -> i64 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 in the Gregorian calendar, after Howard Hinnant's `days_from_civil`.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let of_era = days.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_servers_write() {
        assert_eq!(parse("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse("2014-10-30T06:12:00Z"), Some(1_414_649_520));
        assert_eq!(
            parse("2024-02-29T23:59:59.999Z"),
            Some(1_709_251_199),
            "cut off, not rounded"
        );
        assert_eq!(
            parse("1969-12-31T23:59:59.5Z"),
            Some(-1),
            "also before 1970"
        );
        assert_eq!(parse("2024-01-01T02:00:00+02:00"), Some(1_704_067_200));
        assert_eq!(parse("2023-12-31T19:00:00-05:00"), Some(1_704_067_200));
        assert_eq!(
            parse("0001-01-01T00:00:00Z"),
            Some(-62_135_596_800),
            "what Exchange calls no date"
        );
    }

    #[test]
    fn refuses_what_is_no_date() {
        for bad in [
            "",
            "2024-01-01",
            "2024-13-01T00:00:00Z",
            "2023-02-29T00:00:00Z",
            "2024-01-01T24:00:00Z",
            "2024-01-01T00:00:00",
            "2024-01-01T00:00Z",
            "+024-01-01T00:00:00Z",
            "99999-01-01T00:00:00Z",
            "2024-01-01T00:00:00+99:00",
            "2024-01-01T00:00:00+é",
            "é-01-01T00:00:00Z",
            "T:Z",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn writes_what_it_reads() {
        // A step that is no multiple of a day, through four thousand years.
        let mut t = -62_135_596_800;
        while t < 64_000_000_000 {
            assert_eq!(parse(&format(t)), Some(t), "{}", format(t));
            t += 1_234_567;
        }
        assert_eq!(format(i64::MIN), "0000-01-01T00:00:00Z");
        assert_eq!(format(i64::MAX), "9999-12-31T23:59:59Z");
    }
}
