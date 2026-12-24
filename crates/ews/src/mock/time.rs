//! Milliseconds since 1970. Exchange keeps fractions of a second but does not show them.

use jiff::Timestamp;

pub(super) type Millis = i64;

pub(super) fn now() -> Millis {
    Timestamp::now().as_millisecond()
}

pub(super) fn parse(text: &str) -> Option<Millis> {
    let text = text.trim();
    let zoned = text
        .parse::<Timestamp>()
        .or_else(|_| format!("{text}Z").parse());
    zoned.ok().map(Timestamp::as_millisecond)
}

pub(super) fn format(time: Millis) -> String {
    let time = Timestamp::from_second(time.div_euclid(1000)).unwrap_or(Timestamp::UNIX_EPOCH);
    time.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()
}
