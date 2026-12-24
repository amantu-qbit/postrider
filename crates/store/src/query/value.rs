//! What may stand behind the colon of an operator.

use super::Term;
use crate::words::is_part;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Span, ZonedDateTime};
use pr_types::{Category, MailboxRole, Timestamp};

/// Why a value says nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Trouble {
    /// It may, once there is more of it.
    Unfinished,
    /// Google knows it, and there is nothing of the kind here.
    Unsupported,
    Unknown,
}

type Names = &'static [(&'static str, Term)];

const ROLES: Names = &[
    ("inbox", Term::Role(MailboxRole::Inbox)),
    ("sent", Term::Role(MailboxRole::Sent)),
    ("draft", Term::Role(MailboxRole::Drafts)),
    ("drafts", Term::Role(MailboxRole::Drafts)),
    ("trash", Term::Role(MailboxRole::Trash)),
    ("bin", Term::Role(MailboxRole::Trash)),
    ("spam", Term::Role(MailboxRole::Junk)),
    ("junk", Term::Role(MailboxRole::Junk)),
    ("archive", Term::Role(MailboxRole::Archive)),
    ("archived", Term::Role(MailboxRole::Archive)),
    ("starred", Term::Starred),
    ("flagged", Term::Starred),
    ("important", Term::Important),
    ("snoozed", Term::Snoozed),
    ("muted", Term::Muted),
    ("unread", Term::Unread(true)),
];

const READ: Names = &[("read", Term::Unread(false))];
const WHOLE: Names = &[
    ("anywhere", Term::Everywhere),
    ("all", Term::Role(MailboxRole::All)),
];

const HAS: Names = &[
    ("attachment", Term::HasAttachment),
    ("attachments", Term::HasAttachment),
    ("star", Term::Starred),
    ("stars", Term::Starred),
    ("yellow-star", Term::Starred),
];

const CATEGORIES: Names = &[
    ("primary", Term::Category(Category::Primary)),
    ("personal", Term::Category(Category::Primary)),
    ("social", Term::Category(Category::Social)),
    ("promotion", Term::Category(Category::Promotions)),
    ("promotions", Term::Category(Category::Promotions)),
    ("update", Term::Category(Category::Updates)),
    ("updates", Term::Category(Category::Updates)),
    ("forum", Term::Category(Category::Forums)),
    ("forums", Term::Category(Category::Forums)),
];

/// Of these Google alone knows what they are.
const NOT_IS: &[&str] = &["chat"];
const NOT_HAS: &[&str] = &[
    "drive",
    "document",
    "spreadsheet",
    "presentation",
    "youtube",
    "userlabels",
    "nouserlabels",
    "orange-star",
    "red-star",
    "purple-star",
    "blue-star",
    "green-star",
    "red-bang",
    "yellow-bang",
    "orange-guillemet",
    "green-check",
    "blue-info",
    "purple-question",
];
const NOT_CATEGORY: &[&str] = &["reservations", "purchases"];

/// `label:` with a name that means more than a label. People do call labels "Read" and "All".
pub(super) fn label(s: &str) -> Option<Term> {
    named(&[ROLES], s)
}

/// The same for `in:`.
pub(super) fn place(s: &str) -> Option<Term> {
    named(&[ROLES, READ, WHOLE], s)
}

fn named(known: &[Names], s: &str) -> Option<Term> {
    let mut all = known.iter().flat_map(|list| list.iter());
    all.find(|(name, _)| name.eq_ignore_ascii_case(s))
        .map(|(_, term)| term.clone())
}

/// `growing`: the user may still be typing it.
pub(super) fn state(s: &str, growing: bool) -> Result<Term, Trouble> {
    pick(&[ROLES, READ], NOT_IS, s, growing)
}

pub(super) fn possession(s: &str, growing: bool) -> Result<Term, Trouble> {
    pick(&[HAS], NOT_HAS, s, growing)
}

pub(super) fn category(s: &str, growing: bool) -> Result<Term, Trouble> {
    pick(&[CATEGORIES], NOT_CATEGORY, s, growing)
}

/// The one of this name, or the only one that begins like this.
fn pick(known: &[Names], unsupported: &[&str], s: &str, growing: bool) -> Result<Term, Trouble> {
    let s = s.to_ascii_lowercase();
    if let Some(term) = named(known, &s) {
        return Ok(term);
    }
    if unsupported.contains(&s.as_str()) {
        return Err(Trouble::Unsupported);
    }
    if !growing {
        return Err(Trouble::Unknown);
    }
    let mut possible = known
        .iter()
        .flat_map(|list| list.iter())
        .filter(|(name, _)| name.starts_with(&s));
    match possible.next() {
        Some((_, first)) if possible.all(|(_, other)| other == first) => Ok(first.clone()),
        None if !unsupported.iter().any(|name| name.starts_with(&s)) => Err(Trouble::Unknown),
        _ => Err(Trouble::Unfinished),
    }
}

/// Without punctuation at both ends, which no comparison looks at.
pub(super) fn bare(s: &str) -> &str {
    s.trim_matches(|c| !is_part(c))
}

/// Part of an address or of a file name. The `@` of `@example.com` and the dot of `.pdf` say
/// something to a server.
pub(super) fn bare_name(s: &str) -> &str {
    let core = bare(s);
    let start = s.find(core).unwrap_or(0);
    let start = match s.get(..start).and_then(|before| before.chars().next_back()) {
        Some('@' | '.') => start - 1,
        _ => start,
    };
    let rest = s.get(start..).unwrap_or(core);
    let end = rest.trim_end_matches(|c| c != '@' && !is_part(c));
    if core.is_empty() { core } else { end }
}

/// The beginning of a day, month or year: `2026/12/01`, `2026-12-01`, `12/01/2026`, `20261201`,
/// `2026/12`, `2026`. Or a moment in seconds since 1970.
pub(super) fn day(s: &str, zone: &TimeZone) -> Result<Timestamp, Trouble> {
    if !s
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'/' | b'-'))
    {
        return Err(Trouble::Unknown);
    }
    let separator = s.chars().find(|c| !c.is_ascii_digit()).unwrap_or('/');
    let mut parts: Vec<&str> = s.split(separator).take(5).collect();
    // `2026/` on the way to `2026/12`.
    if parts.len() > 1 && parts.last().is_some_and(|p| p.is_empty()) {
        parts.pop();
    }
    let date = match parts[..] {
        [one] => match one.len() {
            4 => date(one, "1", "1"),
            8 => match (one.get(..4), one.get(4..6), one.get(6..)) {
                (Some(y), Some(m), Some(d)) => date(y, m, d).map_err(|_| Trouble::Unfinished),
                _ => Err(Trouble::Unknown),
            },
            // Seconds have had nine digits since 1973.
            9..=12 => return one.parse().map_err(|_| Trouble::Unknown),
            0..=7 => Err(Trouble::Unfinished),
            _ => Err(Trouble::Unknown),
        },
        [y, m] if y.len() == 4 => date(y, m, "1"),
        [y, m, d] if y.len() == 4 => date(y, m, d),
        [m, d, y] if y.len() == 4 => date(y, m, d),
        // The year is missing, or a part of it. The leap year has every day there is.
        [m, d] => date("2000", m, d).and(Err(Trouble::Unfinished)),
        [m, d, y] if y.len() < 4 => date("2000", m, d).and(Err(Trouble::Unfinished)),
        _ => Err(Trouble::Unknown),
    }?;
    let start = date
        .to_zoned_datetime(zone.clone())
        .map_err(|_| Trouble::Unknown)?;
    Ok(start.timestamp().as_second())
}

fn date(y: &str, m: &str, d: &str) -> Result<Date, Trouble> {
    // `2026/0` on the way to `2026/09`.
    if m == "0" || d == "0" {
        return Err(Trouble::Unfinished);
    }
    if m.len() > 2 || d.len() > 2 || y.starts_with('0') {
        return Err(Trouble::Unknown);
    }
    let (Ok(y), Ok(m), Ok(d)) = (y.parse(), m.parse(), d.parse()) else {
        return Err(Trouble::Unknown);
    };
    Date::new(y, m, d).map_err(|_| Trouble::Unknown)
}

/// The moment that was this long ago, by the calendar: `1m` before the 31st of March is the last of
/// February, and a day may have 23 or 25 hours.
pub(super) fn ago(s: &str, now: &ZonedDateTime) -> Result<Timestamp, Trouble> {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    let (number, unit) = s.split_at_checked(digits).ok_or(Trouble::Unknown)?;
    if number.is_empty() || unit.is_empty() {
        return Err(if s.len() == digits {
            Trouble::Unfinished
        } else {
            Trouble::Unknown
        });
    }
    // Before there was a calendar.
    let ever = jiff::Timestamp::MIN.as_second();
    let n: i64 = number.parse().unwrap_or(i64::MAX);
    let span = match unit {
        "h" | "H" => Span::new().try_hours(n),
        "d" | "D" => Span::new().try_days(n),
        "w" | "W" => Span::new().try_weeks(n),
        "m" | "M" => Span::new().try_months(n),
        "y" | "Y" => Span::new().try_years(n),
        _ => return Err(Trouble::Unknown),
    };
    Ok(span
        .and_then(|span| now.checked_sub(span))
        .map_or(ever, |then| then.timestamp().as_second()))
}

/// `10M`, `1.5mb`, `500`. As in many web mailers, K, M and G are thousands.
pub(super) fn size(s: &str) -> Result<u64, Trouble> {
    let lower = s.to_ascii_lowercase();
    let unit = lower
        .find(|c: char| c != '.' && !c.is_ascii_digit())
        .unwrap_or(lower.len());
    let (number, unit) = lower.split_at(unit);
    let factor: u64 = match unit {
        "" | "b" => 1,
        "k" | "kb" => 1000,
        "m" | "mb" => 1_000_000,
        "g" | "gb" => 1_000_000_000,
        _ => return Err(Trouble::Unknown),
    };
    let (whole, fraction) = number.split_once('.').unwrap_or((number, "0"));
    if whole.is_empty() || fraction.is_empty() {
        return Err(Trouble::Unfinished);
    }
    if fraction.contains('.') {
        return Err(Trouble::Unknown);
    }
    // More digits than a number can have are the largest one.
    let whole = whole
        .parse::<u64>()
        .unwrap_or(u64::MAX)
        .saturating_mul(factor);
    let mut place = factor;
    let mut rest = 0;
    for digit in fraction.bytes() {
        place /= 10;
        rest += place * u64::from(digit - b'0');
    }
    Ok(whole.saturating_add(rest))
}
