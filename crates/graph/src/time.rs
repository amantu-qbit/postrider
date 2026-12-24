//! Points in time as the service writes them.

use jiff::Timestamp;
use pr_types::Timestamp as Seconds;

/// Before this the service has no dates, and a filter with one fails.
const FIRST: Seconds = -11_644_473_600; // 1601-01-01
/// The last one that `jiff` has in every time zone, late in the year 9999.
const LAST: Seconds = 253_402_207_200;

/// `2018-11-12T10:01:02Z`, with any number of decimals. Decimals are cut off, not rounded.
pub(crate) fn parse(s: &str) -> Option<Seconds> {
    let t: Timestamp = s.parse().ok()?;
    let seconds = t.as_second();
    // `as_second` rounds towards zero.
    Some(if t.subsec_nanosecond() < 0 {
        seconds - 1
    } else {
        seconds
    })
}

/// The date in the header of a message, `Mon, 12 Nov 2018 11:01:02 +0100`.
pub(crate) fn parse_header(s: &str) -> Option<Seconds> {
    jiff::fmt::rfc2822::parse(s.trim())
        .ok()
        .map(|t| t.timestamp().as_second())
}

/// For filters, which take dates without quotes.
pub(crate) fn format(seconds: Seconds) -> String {
    let t = Timestamp::from_second(seconds.clamp(FIRST, LAST)).unwrap_or(Timestamp::UNIX_EPOCH);
    t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// A day as `$search` writes it: `11/12/2018`.
pub(crate) fn search_day(seconds: Seconds) -> String {
    let t = Timestamp::from_second(seconds.clamp(FIRST, LAST)).unwrap_or(Timestamp::UNIX_EPOCH);
    t.strftime("%m/%d/%Y").to_string()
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
        assert_eq!(parse("2018-11-12T10:01:02Z"), Some(1_542_016_862));
        assert_eq!(parse("2018-11-12T10:01:02.9999999Z"), Some(1_542_016_862));
        assert_eq!(parse("1969-12-31T23:59:58.5Z"), Some(-2));
        assert_eq!(
            parse("0001-01-01T00:00:00Z").map(format).as_deref(),
            Some("1601-01-01T00:00:00Z")
        );
        for bad in [
            "",
            "x",
            "2018-11-12",
            "2018-13-12T10:01:02Z",
            "2018-11-12T10:01:02",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
        assert_eq!(format(1_542_016_862), "2018-11-12T10:01:02Z");
        assert_eq!(format(i64::MIN), "1601-01-01T00:00:00Z");
        assert_eq!(format(i64::MAX), "9999-12-30T22:00:00Z");
        assert_eq!(search_day(1_542_016_862), "11/12/2018");
        assert_eq!(
            parse_header("Mon, 12 Nov 2018 11:01:02 +0100 (CET)"),
            Some(1_542_016_862)
        );
        assert_eq!(parse_header("yesterday"), None);
    }
}
