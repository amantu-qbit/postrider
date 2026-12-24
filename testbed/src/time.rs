//! Just enough calendar to read and write the dates in mail.

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];

/// A moment as people write it, in some zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Civil {
    pub year: i64,
    /// 1 to 12.
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// Days since the epoch, modulo a week.
    weekday: usize,
}

/// Days since 1970-01-01, for any date in the Gregorian calendar.
///
/// The method is Howard Hinnant's: years start in March, so the leap day is the last one.
pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

impl Civil {
    /// `offset` in minutes east of Greenwich.
    pub(crate) fn new(timestamp: i64, offset: i32) -> Self {
        let local = timestamp + i64::from(offset) * 60;
        let days = local.div_euclid(86_400);
        let secs = local.rem_euclid(86_400) as u32;
        let z = days + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z.rem_euclid(146_097);
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        Self {
            year: yoe + era * 400 + i64::from(month <= 2),
            month,
            day: (doy - (153 * mp + 2) / 5 + 1) as u32,
            hour: secs / 3600,
            minute: secs / 60 % 60,
            second: secs % 60,
            weekday: days.rem_euclid(7) as usize,
        }
    }

    pub(crate) fn month_name(&self) -> &'static str {
        MONTHS[self.month as usize - 1]
    }
    pub(crate) fn weekday_name(&self) -> &'static str {
        WEEKDAYS[self.weekday]
    }
}

fn zone(offset: i32) -> String {
    let sign = if offset < 0 { '-' } else { '+' };
    format!("{sign}{:02}{:02}", offset.abs() / 60, offset.abs() % 60)
}

/// `Tue, 01 Dec 2026 09:30:00 +0100`
pub(crate) fn rfc5322(timestamp: i64, offset: i32) -> String {
    let c = Civil::new(timestamp, offset);
    format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} {}",
        c.weekday_name(),
        c.day,
        c.month_name(),
        c.year,
        c.hour,
        c.minute,
        c.second,
        zone(offset)
    )
}

/// IMAP date-time, `01-Dec-2026 08:30:00 +0000`.
pub(crate) fn imap(timestamp: i64) -> String {
    let c = Civil::new(timestamp, 0);
    format!(
        "{:02}-{}-{:04} {:02}:{:02}:{:02} +0000",
        c.day,
        c.month_name(),
        c.year,
        c.hour,
        c.minute,
        c.second
    )
}

/// The inverse of [`imap`], for any zone. The day may be padded with a blank.
pub(crate) fn parse_imap(text: &str) -> Option<i64> {
    let mut parts = text.split_whitespace();
    let (date, time, zone) = (parts.next()?, parts.next()?, parts.next()?);
    let mut date = date.split('-');
    let day = date.next()?.parse().ok()?;
    let name = date.next()?;
    let month = MONTHS.iter().position(|m| m.eq_ignore_ascii_case(name))? as u32 + 1;
    let year = date.next()?.parse().ok()?;
    let mut time = time.split(':').map(|n| n.parse::<i64>().ok());
    let (h, m, s) = (time.next()??, time.next()??, time.next()??);
    let (sign, digits) = match zone.split_at_checked(1)? {
        ("+", d) => (1, d),
        ("-", d) => (-1, d),
        _ => return None,
    };
    let digits: i64 = digits.parse().ok()?;
    let offset = sign * (digits / 100 * 3600 + digits % 100 * 60);
    Some(days_from_civil(year, month, day) * 86_400 + h * 3600 + m * 60 + s - offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values from `date -u -d @N`.
    #[test]
    fn matches_known_dates() {
        assert_eq!(rfc5322(0, 0), "Thu, 01 Jan 1970 00:00:00 +0000");
        assert_eq!(rfc5322(951_782_400, 0), "Tue, 29 Feb 2000 00:00:00 +0000");
        assert_eq!(rfc5322(1_798_012_800, 0), "Wed, 23 Dec 2026 08:00:00 +0000");
        assert_eq!(
            rfc5322(1_798_012_800, -330),
            "Wed, 23 Dec 2026 02:30:00 -0530"
        );
        assert_eq!(rfc5322(-1, 60), "Thu, 01 Jan 1970 00:59:59 +0100");
        assert_eq!(imap(1_798_012_800), "23-Dec-2026 08:00:00 +0000");
    }

    #[test]
    fn every_day_of_several_centuries_survives_the_round_trip() {
        for day in (-60_000..80_000).step_by(1) {
            let c = Civil::new(day * 86_400 + 3661, 0);
            assert_eq!(days_from_civil(c.year, c.month, c.day), day);
            assert_eq!(
                parse_imap(&imap(day * 86_400 + 3661)),
                Some(day * 86_400 + 3661)
            );
        }
    }

    #[test]
    fn reads_what_servers_send() {
        assert_eq!(
            parse_imap(" 1-Dec-2026 09:30:00 +0130"),
            Some(1_796_112_000)
        );
        assert_eq!(parse_imap("01-Foo-2026 09:30:00 +0130"), None);
        assert_eq!(parse_imap(""), None);
    }
}
