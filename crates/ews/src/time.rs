//! Points in time as Exchange writes them.

use jiff::Timestamp;
use pr_types::Timestamp as Seconds;

/// Windows has no earlier dates.
const FIRST: Seconds = -11_644_473_600; // 1601-01-01
/// Close to where the calendar of `jiff` ends.
const LAST: Seconds = 253_402_128_000; // 9999-12-30

/// `2018-11-12T10:01:02Z`, with any number of decimals. Decimals are cut off, not rounded. Without
/// a zone it is UTC.
pub(crate) fn parse(text: &str) -> Option<Seconds> {
    let text = text.trim();
    let time: Timestamp = text.parse().or_else(|_| format!("{text}Z").parse()).ok()?;
    let seconds = time.as_second();
    // `as_second` rounds towards zero.
    Some(if time.subsec_nanosecond() < 0 {
        seconds - 1
    } else {
        seconds
    })
}

/// Moves dates that Exchange cannot express to the nearest one that it can.
pub(crate) fn format(seconds: Seconds) -> String {
    let time = Timestamp::from_second(seconds.clamp(FIRST, LAST)).unwrap_or(Timestamp::UNIX_EPOCH);
    time.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// `12/31/2026`, the day in UTC, for query strings.
pub(crate) fn us_date(seconds: Seconds) -> String {
    let time = Timestamp::from_second(seconds.clamp(FIRST, LAST)).unwrap_or(Timestamp::UNIX_EPOCH);
    time.strftime("%m/%d/%Y").to_string()
}

pub(crate) fn now() -> Seconds {
    Timestamp::now().as_second()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_ways() {
        assert_eq!(parse("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse(" 2018-11-12T10:01:02Z"), Some(1_542_016_862));
        assert_eq!(parse("2018-11-12T10:01:02.9999999Z"), Some(1_542_016_862));
        assert_eq!(parse("2018-11-12T11:01:02+01:00"), Some(1_542_016_862));
        assert_eq!(parse("2018-11-12T10:01:02"), Some(1_542_016_862));
        assert_eq!(parse("1969-12-31T23:59:58.5Z"), Some(-2));
        for bad in ["", "x", "2018-13-12T10:01:02Z", "2018-11-12T10:61:02Z"] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(format(1_542_016_862), "2018-11-12T10:01:02Z");
        assert_eq!(format(i64::MIN), "1601-01-01T00:00:00Z");
        assert_eq!(format(i64::MAX), "9999-12-30T00:00:00Z");
    }
}
