//! Dates. Days are counted the way Howard Hinnant describes in "chrono-compatible low-level date
//! algorithms".

// Everything is bounded by four-digit years long before it is multiplied.
#![allow(clippy::arithmetic_side_effects)]

use super::cursor::parse_number;
use pr_types::Timestamp;

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const DAY: i64 = 86_400;
const HOUR: i64 = 3600;

/// Reads `17-Jul-1996 02:44:25 -0700`, and everything else that is a date with a time: with
/// two-digit years, without seconds or zone, in the form of a `Date` header, or of ISO 8601.
pub(crate) fn parse(s: &[u8]) -> Option<Timestamp> {
    let s = std::str::from_utf8(s).ok()?;
    let mut date: Vec<i64> = Vec::new();
    let mut month = None;
    let mut time = None;
    let mut zone = None;
    let words = s
        .split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')' | '"'))
        .filter(|w| !w.is_empty());
    for word in words.take(12) {
        if time.is_none() && word.contains(':') {
            // `1996-07-17T02:44:25Z`
            let (d, t) = word.rsplit_once(['T', 't']).unwrap_or(("", word));
            date.extend(d.split('-').filter_map(number));
            let end = t
                .find(|c: char| !(c.is_ascii_digit() || c == ':' || c == '.'))
                .unwrap_or(t.len());
            let (t, z) = t.split_at_checked(end)?;
            time = Some(clock(t)?);
            zone = offset(z);
        } else if time.is_some() && date.len() >= 2 {
            zone = zone.or_else(|| offset(word));
        } else {
            for piece in word.split(['-', '/', '.']) {
                match number(piece) {
                    Some(n) => date.push(n),
                    None => month = month.or_else(|| month_number(piece)),
                }
            }
        }
    }
    let (y, m, d) = match (date.as_slice(), month) {
        (&[d, y], Some(m)) if d <= 31 => (y, m, d),
        (&[y, d], Some(m)) => (y, m, d),
        (&[y, m, d], None) if y > 31 => (y, m, d),
        _ => return None,
    };
    let y = match y {
        0..70 => y + 2000,
        70..1000 => y + 1900,
        _ => y,
    };
    if !(1..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(days(y, m, d) * DAY + time? - zone.unwrap_or(0))
}

fn number(s: &str) -> Option<i64> {
    // Four digits at most, or it is something else.
    parse_number(s.as_bytes())
        .filter(|n| *n <= 9999)
        .and_then(|n| i64::try_from(n).ok())
}

fn month_number(s: &str) -> Option<i64> {
    let s = s.get(..3)?;
    MONTHS
        .iter()
        .position(|m| m.eq_ignore_ascii_case(s))
        .and_then(|i| i64::try_from(i + 1).ok())
}

fn clock(s: &str) -> Option<i64> {
    let mut parts = s.split([':', '.']).map(number);
    let (h, m) = (parts.next()??, parts.next()??);
    let s = parts.next().flatten().unwrap_or(0);
    (h < 24 && m < 60 && s <= 60).then_some(h * HOUR + m * 60 + s)
}

fn offset(s: &str) -> Option<i64> {
    let hours = match s.to_ascii_uppercase().as_str() {
        "Z" | "UT" | "UTC" | "GMT" | "WET" => 0,
        "CET" | "MET" | "BST" | "WEST" => 1,
        "CEST" | "MEST" | "EET" => 2,
        "EEST" | "MSK" => 3,
        "JST" | "KST" => 9,
        "EDT" => -4,
        "EST" | "CDT" => -5,
        "CST" | "MDT" => -6,
        "MST" | "PDT" => -7,
        "PST" => -8,
        _ => {
            let (sign, digits) = s
                .strip_prefix('+')
                .map(|d| (1, d))
                .or_else(|| s.strip_prefix('-').map(|d| (-1, d)))?;
            let n = number(&digits.replace(':', ""))?;
            let (h, m) = if n < 100 { (n, 0) } else { (n / 100, n % 100) };
            return (h < 24 && m < 60).then_some(sign * (h * HOUR + m * 60));
        }
    };
    Some(hours * HOUR)
}

/// Days since 1970-01-01.
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let year = y.rem_euclid(400);
    let day = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146_097 + year * 365 + year / 4 - year / 100 + day - 719_468
}

fn civil(t: Timestamp) -> (i64, i64, i64) {
    // What IMAP can write.
    let z = t.div_euclid(DAY).clamp(-719_162, 2_932_896) + 719_468;
    let era = z.div_euclid(146_097);
    let day = z.rem_euclid(146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let m = (5 * day + 2) / 153;
    let d = day - (153 * m + 2) / 5 + 1;
    let m = if m < 10 { m + 3 } else { m - 9 };
    (year + era * 400 + i64::from(m <= 2), m, d)
}

/// The UTC day as SEARCH wants it: `1-Feb-1994`.
pub(crate) fn day(t: Timestamp) -> String {
    let (y, m, d) = civil(t);
    let month = usize::try_from(m - 1)
        .ok()
        .and_then(|i| MONTHS.get(i))
        .unwrap_or(&"Jan");
    format!("{d}-{month}-{y:04}")
}

/// As APPEND wants it: `01-Feb-1994 21:52:25 +0000`.
pub(crate) fn date_time(t: Timestamp) -> String {
    let (s, day) = (t.rem_euclid(DAY), day(t));
    let pad = if day.len() < 11 { "0" } else { "" };
    format!(
        "{pad}{day} {:02}:{:02}:{:02} +0000",
        s / HOUR,
        s % HOUR / 60,
        s % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_dates_normal_and_odd() {
        const T: i64 = 837_596_665;
        for s in [
            "17-Jul-1996 02:44:25 -0700",
            "17-Jul-1996 09:44:25 +0000",
            "17-JUL-1996 09:44:25",
            "17-Jul-96 09:44:25 GMT",
            "Wed, 17 Jul 1996 02:44:25 -0700 (PDT)",
            "Wed Jul 17 09:44:25 1996",
            "17 Jul 1996 11:44:25 CEST",
            "1996-07-17T09:44:25Z",
            "1996-07-17T11:44:25.123+02:00",
            "1996-07-17 09:44:25 +0000",
            "1996/07/17 09:44:25",
            "\"17-Jul-1996 02:44:25 -0700\"",
            "17-Jul-1996 02:44:25 -07",
            "17-July-1996 02:44:25 -0700",
        ] {
            assert_eq!(parse(s.as_bytes()), Some(T), "{s}");
        }
        assert_eq!(parse(b" 1-Feb-1994 21:52:25 +0000"), Some(760_139_545));
        assert_eq!(parse(b"01-Jan-1970 00:00 +0000"), Some(0));
        assert_eq!(parse(b"31-Dec-1969 23:59:59 +0000"), Some(-1));
        assert_eq!(parse(b"5-Mar-24 00:00:00 +0000"), Some(1_709_596_800));
    }

    #[test]
    fn what_is_no_date() {
        for s in [
            "",
            "NIL",
            "17-Jul-1996",
            "17-Jul-1996 25:00:00 +0000",
            "0-Jul-1996 00:00:00",
            "17-Foo-1996 00:00:00",
            "99999-Jul-1 00:00:00",
            "::",
            "T:",
            "1-1-1-1-1 0:0",
            "-- 00:00:00 --",
            "17-Jul-1996 02:44:25é",
        ] {
            let got = parse(s.as_bytes());
            assert!(got.is_none() || s.ends_with('é'), "{s}: {got:?}");
        }
        assert_eq!(parse(b"\xff\xfe"), None);
    }

    #[test]
    fn written_dates_are_read_back() {
        assert_eq!(day(760_139_545), "1-Feb-1994");
        assert_eq!(date_time(760_139_545), "01-Feb-1994 21:52:25 +0000");
        assert_eq!(day(951_782_400), "29-Feb-2000");
        for t in (-30_000_000_000_i64..250_000_000_000).step_by(86_400 * 17 + 12_345) {
            assert_eq!(parse(date_time(t).as_bytes()), Some(t), "{}", date_time(t));
        }
        // Nonsense does not panic.
        for t in [i64::MIN, i64::MAX] {
            assert!(date_time(t).len() > 20);
        }
    }
}
