//! A forgiving parser for the `Date` header, and for dates elsewhere that are written like it.

use pr_types::Timestamp;

/// Parses RFC 5322 dates and the deviations seen in real mail: missing or named zones, asctime
/// order, full month names, dashes, ISO 8601. Returns `None` rather than guess at a date that does
/// not exist or whose day and month could be confused.
pub fn parse_date(value: &str) -> Option<Timestamp> {
    let mut d = Date::default();
    // Longer input is not a date with comments, it is something else.
    let value = value.get(..value.floor_char_boundary(256)).unwrap_or(value);
    for token in tokens(value) {
        d.token(token);
    }
    d.timestamp()
}

/// Words outside of comments. Commas separate like spaces do.
fn tokens(value: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0usize;
    value
        .split(move |c: char| {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth = depth.saturating_sub(1);
                    return true;
                }
                _ => {}
            }
            depth > 0 || c.is_ascii_whitespace() || c == ','
        })
        .filter(|t| !t.is_empty())
}

#[derive(Default)]
struct Date {
    year: Option<i64>,
    month: Option<i64>,
    day: Option<i64>,
    /// Seconds since midnight.
    time: Option<i64>,
    /// Seconds east of UTC.
    zone: Option<i64>,
    pm: Option<bool>,
    /// A word where the month belongs that is not an English month.
    foreign: bool,
}

fn number(s: &str) -> Option<i64> {
    (!s.is_empty() && s.len() <= 5 && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

impl Date {
    fn token(&mut self, t: &str) {
        let first = t.bytes().next().unwrap_or_default();
        let iso = t
            .split_once(['T', 't'])
            .is_some_and(|(date, _)| date.contains('-'));
        if t.contains(':') && first.is_ascii_digit() && self.time.is_none() && !iso {
            self.time_token(t);
        } else if matches!(first, b'+' | b'-') {
            if self.time.is_some() {
                self.zone = self.zone.or_else(|| offset(t));
            }
        } else if first.is_ascii_digit() {
            self.date_token(t);
        } else if let Some(m) = month(t) {
            self.month = self.month.or(Some(m));
        } else if t.eq_ignore_ascii_case("am") || t.eq_ignore_ascii_case("pm") {
            self.pm = Some(t.eq_ignore_ascii_case("pm"));
        } else if self.time.is_some() {
            self.zone_token(t);
        } else if self.day.is_some() && t.len() > 2 {
            // "mar. 1 juil. 2003" is not in March.
            self.foreign = true;
        }
    }

    /// `10:52`, `10:52:37`, `10:52:37.123`, each possibly with a zone attached.
    fn time_token(&mut self, t: &str) {
        let len = t
            .bytes()
            .position(|b| !(b.is_ascii_digit() || b == b':' || b == b'.'))
            .unwrap_or(t.len());
        let (clock, rest) = t.split_at_checked(len).unwrap_or((t, ""));
        let mut parts = clock.split(':');
        let h = parts.next().and_then(number);
        let m = parts.next().and_then(number);
        let s = match parts.next() {
            Some(s) => number(s.split('.').next().unwrap_or_default()),
            None => Some(0),
        };
        if let (Some(h @ 0..=23), Some(m @ 0..=59), Some(s @ 0..=60)) = (h, m, s) {
            // A leap second counts as the one before it.
            self.time = Some(h * 3600 + m * 60 + s.min(59));
            if !rest.is_empty() {
                self.zone_token(rest);
            }
        }
    }

    /// A day, a year, or both with a month in between.
    fn date_token(&mut self, t: &str) {
        if let Some((date, time)) = t.split_once(['T', 't'])
            && time.contains(':')
            && self.time.is_none()
        {
            self.date_token(date);
            self.time_token(time);
            return;
        }
        let mut parts = t.split('-');
        if let (Some(a), Some(b), Some(c), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        {
            // 01-Jul-2003 or 2003-07-01.
            let (day, year) = if a.len() == 4 { (c, a) } else { (a, c) };
            let month = month(b).or_else(|| number(b).filter(|_| a.len() == 4));
            if self.day.is_none()
                && let (Some(d), Some(m), Some(y)) = (number(day), month, number(year))
            {
                self.day = Some(d);
                self.month = Some(m);
                self.year = Some(full_year(y, year.len()));
            }
            return;
        }
        let digits = t.trim_end_matches(|c: char| !c.is_ascii_digit());
        let Some(n) = number(digits) else { return };
        // The asctime order puts the year last, where it has four digits.
        if self.day.is_none() && n <= 31 && digits.len() <= 2 {
            self.day = Some(n);
        } else if self.year.is_none() {
            self.year = Some(full_year(n, digits.len()));
        }
    }

    fn zone_token(&mut self, t: &str) {
        if self.zone.is_some() {
            return;
        }
        let len = t
            .bytes()
            .position(|b| !b.is_ascii_alphabetic())
            .unwrap_or(t.len());
        let (name, rest) = t.split_at_checked(len).unwrap_or((t, ""));
        // "GMT+0200" means what it looks like, not what the name alone says.
        if let Some(o) = offset(rest) {
            self.zone = Some(o);
        } else if let Some(h) = named_zone(name) {
            self.zone = Some(h);
        }
    }

    fn timestamp(&self) -> Option<Timestamp> {
        let (y, m, d) = (self.year?, self.month?, self.day?);
        if self.foreign
            || !(1900..=9999).contains(&y)
            || !(1..=12).contains(&m)
            || d < 1
            || d > days_in(y, m)
        {
            return None;
        }
        let mut time = self.time.unwrap_or(0);
        match (self.pm, time / 3600) {
            (Some(true), 0..=11) => time += 12 * 3600,
            (Some(false), 12) => time -= 12 * 3600,
            _ => {}
        }
        Some(days_from_civil(y, m, d) * 86_400 + time - self.zone.unwrap_or(0))
    }
}

/// RFC 5322 section 4.3.
fn full_year(n: i64, digits: usize) -> i64 {
    match digits {
        0..=2 if n < 50 => n + 2000,
        0..=3 => n + 1900,
        _ => n,
    }
}

/// `+0200`, `-08:00`, `+2`.
fn offset(t: &str) -> Option<i64> {
    let (sign, rest) = match t.split_at_checked(1)? {
        ("+", r) => (1, r),
        ("-", r) => (-1, r),
        _ => return None,
    };
    let digits: String = rest.chars().filter(|c| *c != ':').take(5).collect();
    let n = number(&digits)?;
    let (h, m) = match digits.len() {
        1 | 2 => (n, 0),
        3 | 4 => (n / 100, n % 100),
        _ => return None,
    };
    (h <= 15 && m <= 59).then_some(sign * (h * 3600 + m * 60))
}

fn month(t: &str) -> Option<i64> {
    const FULL: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    let t = t.trim_end_matches('.').to_ascii_lowercase();
    if t.len() < 3 {
        return None;
    }
    let i = FULL
        .iter()
        .position(|m| m.starts_with(&t) || (t == "sept" && *m == "september"))?;
    i64::try_from(i + 1).ok()
}

fn named_zone(name: &str) -> Option<i64> {
    let hours = match name.to_ascii_uppercase().as_str() {
        "GMT" | "UT" | "UTC" | "Z" | "WET" => 0.0,
        "EST" => -5.0,
        "EDT" => -4.0,
        "CST" => -6.0,
        "CDT" => -5.0,
        "MST" => -7.0,
        "MDT" => -6.0,
        "PST" => -8.0,
        "PDT" => -7.0,
        "AKST" => -9.0,
        "AKDT" => -8.0,
        "HST" => -10.0,
        "BST" | "WEST" | "CET" | "MET" => 1.0,
        "CEST" | "MEST" | "MESZ" | "EET" | "SAST" => 2.0,
        "EEST" | "MSK" => 3.0,
        "IST" => 5.5,
        "HKT" | "SGT" | "AWST" => 8.0,
        "JST" | "KST" => 9.0,
        "AEST" => 10.0,
        "AEDT" => 11.0,
        "NZST" => 12.0,
        "NZDT" => 13.0,
        _ => return None,
    };
    Some((hours * 3600.0) as i64)
}

pub(crate) fn days_in(y: i64, m: i64) -> i64 {
    match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 in the proleptic Gregorian calendar (Howard Hinnant's algorithm).
/// The caller has checked the ranges.
pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: i64 = 1_057_049_557; // 2003-07-01 10:52:37 +0200

    #[test]
    fn standard_forms() {
        for s in [
            "Tue, 1 Jul 2003 10:52:37 +0200",
            "1 Jul 2003 10:52:37 +0200",
            "Tue,  01  Jul  2003 10:52:37 +0200 (CEST)",
            "Tue(comment (nested)), 1 (x) Jul 2003 10:52:37 +0200",
            "Tue, 1 Jul 2003 08:52:37 GMT",
            "Tue, 1 Jul 2003 08:52:37 -0000",
            "Tue, 1 Jul 2003 04:52:37 EDT",
            "Tue, 1 Jul 2003 01:52:37 PDT",
        ] {
            assert_eq!(parse_date(s), Some(T), "{s}");
        }
    }

    #[test]
    fn deviations_from_real_mailers() {
        for s in [
            "Tue, 1 Jul 03 10:52:37 +0200",
            "Tue, 1 Jul 103 10:52:37 +0200",
            "Tue, 01-Jul-2003 10:52:37 +0200",
            "Tuesday, 1 July 2003 10:52:37 +0200",
            "Tue, 1 Jul 2003 10:52:37 +02:00",
            "Tue, 1 Jul 2003 10:52:37 GMT+0200",
            "Tue, 1 Jul 2003 10:52:37+0200",
            "Tue, 1 Jul 2003 08:52:37",
            "Tue Jul  1 08:52:37 2003",
            "Tue Jul  1 10:52:37 CEST 2003",
            "2003-07-01T10:52:37+02:00",
            "2003-07-01T08:52:37.123Z",
            "2003-07-01 08:52:37",
            "Jul 1, 2003 10:52:37 AM +0200",
            "Di, 1 Jul 2003 10:52:37 +0200",
        ] {
            assert_eq!(parse_date(s), Some(T), "{s}");
        }
        assert_eq!(
            parse_date("1 Jul 2003 10:52:37 PM +0200"),
            Some(T + 12 * 3600)
        );
        assert_eq!(parse_date("1 Jul 2003 10:52 +0200"), Some(T - 37));
    }

    #[test]
    fn impossible_or_ambiguous_dates_are_refused() {
        for s in [
            "",
            "garbage",
            "Tue, 32 Jul 2003 10:52:37 +0200",
            "31 Feb 2003 10:52:37 +0000",
            "29 Feb 2023 10:52:37 +0000",
            "01/07/2003 10:52:37",
            "Tue, 1 Jul 99999 10:52:37 +0200",
            "1 Jul 0000 10:52:37 +0200",
            "10:52:37",
            "Jul 2003",
            "mar. 1 juil. 2003 10:52:37 +0200",
        ] {
            assert_eq!(parse_date(s), None, "{s}");
        }
    }

    #[test]
    fn broken_clock_or_zone_does_not_lose_the_day() {
        let midnight = T - (8 * 3600 + 52 * 60 + 37);
        assert_eq!(parse_date("Tue, 1 Jul 2003 25:61:61 +0200"), Some(midnight));
        assert_eq!(parse_date("Tue, 1 Jul 2003 08:52:37 +9999"), Some(T));
        assert_eq!(parse_date("Tue, 1 Jul 2003 08:52:37 XYZ"), Some(T));
    }

    #[test]
    fn calendar_arithmetic_matches_jiff() {
        for y in [1900, 1970, 1999, 2000, 2004, 2026, 2100, 9999] {
            for m in 1..=12 {
                for d in [1, 15, days_in(y, m)] {
                    let date = jiff::civil::date(y as i16, m as i8, d as i8);
                    let epoch = jiff::civil::date(1970, 1, 1);
                    let days = (date - epoch).get_days();
                    assert_eq!(days_from_civil(y, m, d), i64::from(days), "{date}");
                }
            }
        }
    }

    #[test]
    fn leap_second() {
        assert_eq!(
            parse_date("Sat, 30 Jun 2012 23:59:60 +0000"),
            parse_date("30 Jun 2012 23:59:59 +0000")
        );
    }
}
