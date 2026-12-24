//! Points in time, as scripts write them: `2026-12-24` and `08:00:00`, in UTC.

use pr_types::Timestamp;

const DAY: i64 = 86_400;
/// The end of the year 9999, after which a date has more digits.
const LAST: i64 = 253_402_300_799;

/// Date and time.
pub(crate) fn write(at: Timestamp) -> (String, String) {
    let at = at.clamp(0, LAST);
    let (days, seconds) = (at / DAY, at % DAY);
    // Howard Hinnant's algorithm. Years begin in March, so that the odd day comes last.
    let shifted = days + 719_468;
    let era = shifted / 146_097;
    let day = shifted % 146_097;
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 {
        (month + 3, 0)
    } else {
        (month - 9, 1)
    };
    let year = year + era * 400 + next;
    let (hour, minute, second) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    (
        format!("{year:04}-{month:02}-{day:02}"),
        format!("{hour:02}:{minute:02}:{second:02}"),
    )
}

/// Midnight in UTC at the beginning of a day such as `2026-12-24`.
pub(crate) fn day(text: &str) -> Option<Timestamp> {
    let mut parts = text.splitn(3, '-').map(|part| {
        let is_number = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        part.parse::<i64>().ok().filter(|_| is_number)
    });
    let (year, month, day) = (parts.next()??, parts.next()??, parts.next()??);
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (year, month) = if month > 2 {
        (year, month - 3)
    } else {
        (year - 1, month + 9)
    };
    let days = 365 * year + year / 4 - year / 100 + year / 400;
    Some((days + (153 * month + 2) / 5 + day - 1 - 719_468) * DAY)
}

/// Seconds since midnight for `08:00` or `08:00:00`.
pub(crate) fn time(text: &str) -> Option<i64> {
    let mut seconds = 0;
    let mut parts = text.split(':');
    for (limit, unit) in [(24, 3600), (60, 60), (60, 1)] {
        let part = match parts.next() {
            Some(part) => part.parse::<u32>().ok()?,
            None if unit == 1 => 0,
            None => return None,
        };
        if part >= limit {
            return None;
        }
        seconds += i64::from(part) * unit;
    }
    parts.next().is_none().then_some(seconds)
}

/// Seconds east of Greenwich for `+0100` or `+01:00`.
pub(crate) fn zone(text: &str) -> Option<i64> {
    let digits = text.get(1..)?.replace(':', "");
    let number: i64 = (digits.len() == 4)
        .then(|| digits.parse::<u32>().ok())??
        .into();
    let seconds = (number / 100) * 3600 + (number % 100) * 60;
    match text.as_bytes().first()? {
        b'+' => Some(seconds),
        b'-' => Some(-seconds),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_moments() {
        for (at, date, time) in [
            (0, "1970-01-01", "00:00:00"),
            (951_782_399, "2000-02-28", "23:59:59"),
            (951_782_400, "2000-02-29", "00:00:00"),
            (1_798_106_400, "2026-12-24", "10:00:00"),
            (4_107_542_400, "2100-03-01", "00:00:00"),
            (i64::MAX, "9999-12-31", "23:59:59"),
            (i64::MIN, "1970-01-01", "00:00:00"),
        ] {
            assert_eq!(write(at), (date.into(), time.into()));
        }
    }

    #[test]
    fn dates_come_back() {
        for n in 0..60_000 {
            let at = n * DAY * 3;
            let (date, _) = write(at);
            assert_eq!(day(&date), Some(at).filter(|at| *at <= LAST), "{date}");
        }
        for odd in [
            "",
            "2026",
            "2026-13-01",
            "2026-00-01",
            "2026-01-32",
            "x-1-1",
            "+2026-1-1",
            "99999-1-1",
        ] {
            assert_eq!(day(odd), None, "{odd}");
        }
        assert_eq!(
            (time("08:30"), time("08:30:01")),
            (Some(30_600), Some(30_601))
        );
        for odd in ["", "8", "24:00", "1:60", "1:1:60", "1:1:1:1", "-1:00"] {
            assert_eq!(time(odd), None, "{odd}");
        }
        assert_eq!((zone("+0130"), zone("-01:00")), (Some(5400), Some(-3600)));
        for odd in ["", "+", "0100", "+1", "+01000", "é0100", "+ab00"] {
            assert_eq!(zone(odd), None, "{odd}");
        }
    }
}
