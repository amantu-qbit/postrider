//! Repetition in words.

use super::time::{Moment, parse_weekday};
use crate::lines::Line;
use jiff::civil::{DateTime, Weekday};

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

#[derive(Default)]
struct Rule {
    freq: String,
    interval: u32,
    count: Option<u32>,
    until: Option<Moment>,
    days: Vec<(i8, Weekday)>,
    month_days: Vec<i8>,
    months: Vec<usize>,
    position: Option<i8>,
    /// There is a part that the words below do not cover.
    is_odd: bool,
}

impl Rule {
    fn parse(value: &str) -> Self {
        let mut r = Self {
            interval: 1,
            ..Self::default()
        };
        fn list<T>(value: &str, parse: impl Fn(&str) -> Option<T>) -> (Vec<T>, bool) {
            let all: Vec<Option<T>> = value
                .split(',')
                .take(400)
                .map(|v| parse(v.trim()))
                .collect();
            let is_odd = all.iter().any(Option::is_none);
            (all.into_iter().flatten().collect(), is_odd)
        }
        for (name, value) in value.split(';').filter_map(|p| p.split_once('=')) {
            let mut is_odd = false;
            match name.trim().to_ascii_uppercase().as_str() {
                "FREQ" => r.freq = value.trim().to_ascii_uppercase(),
                "INTERVAL" => r.interval = value.trim().parse().unwrap_or(1).max(1),
                "COUNT" => r.count = value.trim().parse().ok(),
                "UNTIL" => r.until = Moment::parse(&Line::new("UNTIL", value)),
                "BYDAY" => (r.days, is_odd) = list(value, parse_weekday),
                "BYMONTHDAY" => (r.month_days, is_odd) = list(value, |v| v.parse().ok()),
                "BYMONTH" => {
                    let month =
                        |v: &str| v.parse::<usize>().ok()?.checked_sub(1).filter(|m| *m < 12);
                    (r.months, is_odd) = list(value, month);
                }
                "BYSETPOS" => {
                    r.position = value.trim().parse().ok();
                    is_odd = r.position.is_none();
                }
                "WKST" => {}
                _ => is_odd = true,
            }
            r.is_odd |= is_odd;
        }
        r
    }

    fn is_workdays(&self) -> bool {
        use Weekday::{Friday, Monday, Thursday, Tuesday, Wednesday};
        let all = [Monday, Tuesday, Wednesday, Thursday, Friday];
        self.days.len() == 5 && all.iter().all(|d| self.days.contains(&(0, *d)))
    }

    /// `every`: "Weekly" or "Every 2 weeks".
    fn frequency(&self, adverb: &str, unit: &str) -> String {
        if self.interval == 1 {
            adverb.to_owned()
        } else {
            format!("Every {} {unit}s", self.interval)
        }
    }

    /// "the last Friday", "the 15th", or `None` if it takes more words than that.
    fn day_of_month(&self, start: DateTime) -> Option<String> {
        let ordinal_day = |n: i8, day: Weekday| Some(format!("the {} {}", ordinal(n)?, name(day)));
        match (
            self.days.as_slice(),
            self.month_days.as_slice(),
            self.position,
        ) {
            ([], [], None) => Some(format!("day {}", start.day())),
            ([], [-1], None) => Some("the last day".to_owned()),
            ([], days, None) if days.iter().all(|d| *d > 0) => {
                let days: Vec<String> = days.iter().map(i8::to_string).collect();
                Some(format!(
                    "day{} {}",
                    if days.len() > 1 { "s" } else { "" },
                    and(&days)
                ))
            }
            ([(0, day)], [], Some(n)) => ordinal_day(n, *day),
            ([(n, day)], [], None) => ordinal_day(*n, *day),
            (_, [], Some(n)) if self.is_workdays() => Some(format!("the {} weekday", ordinal(n)?)),
            _ => None,
        }
    }

    fn describe(&self, start: DateTime) -> Option<String> {
        let has_numbers = self.days.iter().any(|(n, _)| *n != 0);
        let only_days = self.month_days.is_empty()
            && self.months.is_empty()
            && self.position.is_none()
            && !has_numbers;
        let text = match self.freq.as_str() {
            "DAILY" | "WEEKLY" if only_days && self.interval == 1 && self.is_workdays() => {
                "Every weekday".to_owned()
            }
            "DAILY" if self.days.len() == 7 || (only_days && self.days.is_empty()) => {
                self.frequency("Daily", "day")
            }
            "WEEKLY" if only_days => {
                let days = match self.days.as_slice() {
                    [] => vec![name(start.weekday()).to_owned()],
                    days => days.iter().map(|(_, d)| name(*d).to_owned()).collect(),
                };
                format!("{} on {}", self.frequency("Weekly", "week"), and(&days))
            }
            "MONTHLY" if self.months.is_empty() => {
                format!(
                    "{} on {}",
                    self.frequency("Monthly", "month"),
                    self.day_of_month(start)?
                )
            }
            "YEARLY" => {
                let months = match self.months.as_slice() {
                    [] => vec![usize::try_from(start.month()).ok()?.checked_sub(1)?],
                    months => months.to_vec(),
                };
                let months: Vec<String> = months
                    .iter()
                    .filter_map(|m| MONTHS.get(*m))
                    .map(|m| (*m).to_owned())
                    .collect();
                let months = and(&months);
                let every = self.frequency("Annually", "year");
                match self.day_of_month(start)?.strip_prefix("day ") {
                    Some(day) => format!("{every} on {months} {day}"),
                    None => format!("{every} on {} of {months}", self.day_of_month(start)?),
                }
            }
            _ => return None,
        };
        Some(text)
    }
}

/// `None` if there is no usable rule. Something that is too complicated for a short text is
/// called custom rather than described wrongly.
pub(super) fn describe(rule: &str, start: DateTime) -> Option<String> {
    let rule = Rule::parse(rule);
    let mut text = match rule.describe(start).filter(|_| !rule.is_odd) {
        Some(text) => text,
        None => match rule.freq.as_str() {
            "SECONDLY" | "MINUTELY" | "HOURLY" => "Several times a day".to_owned(),
            "DAILY" => format!("{} (custom)", rule.frequency("Daily", "day")),
            "WEEKLY" => format!("{} (custom)", rule.frequency("Weekly", "week")),
            "MONTHLY" => format!("{} (custom)", rule.frequency("Monthly", "month")),
            "YEARLY" => format!("{} (custom)", rule.frequency("Annually", "year")),
            _ => return None,
        },
    };
    if let Some(until) = &rule.until {
        text.push_str(&until.local.strftime(", until %b %-d, %Y").to_string());
    } else if let Some(count) = rule.count {
        text.push_str(&format!(
            ", {count} time{}",
            if count == 1 { "" } else { "s" }
        ));
    }
    Some(text)
}

fn name(day: Weekday) -> &'static str {
    match day {
        Weekday::Monday => "Monday",
        Weekday::Tuesday => "Tuesday",
        Weekday::Wednesday => "Wednesday",
        Weekday::Thursday => "Thursday",
        Weekday::Friday => "Friday",
        Weekday::Saturday => "Saturday",
        Weekday::Sunday => "Sunday",
    }
}

fn ordinal(n: i8) -> Option<&'static str> {
    Some(match n {
        1 => "first",
        2 => "second",
        3 => "third",
        4 => "fourth",
        5 => "fifth",
        -1 => "last",
        -2 => "second to last",
        _ => return None,
    })
}

/// "a, b and c"
fn and(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_in_words() {
        // A Wednesday.
        let start = jiff::civil::date(2025, 1, 15).at(10, 0, 0, 0);
        for (rule, want) in [
            ("FREQ=DAILY", "Daily"),
            ("FREQ=DAILY;INTERVAL=3;COUNT=10", "Every 3 days, 10 times"),
            ("FREQ=DAILY;BYDAY=MO,TU,WE,TH,FR", "Every weekday"),
            ("FREQ=WEEKLY;BYDAY=FR,TH,WE,TU,MO;WKST=SU", "Every weekday"),
            ("FREQ=WEEKLY", "Weekly on Wednesday"),
            ("FREQ=WEEKLY;BYDAY=MO", "Weekly on Monday"),
            (
                "freq=weekly;interval=2;byday=MO,WE,FR",
                "Every 2 weeks on Monday, Wednesday and Friday",
            ),
            (
                "FREQ=WEEKLY;UNTIL=20251231T225959Z;BYDAY=TU",
                "Weekly on Tuesday, until Dec 31, 2025",
            ),
            ("FREQ=MONTHLY", "Monthly on day 15"),
            ("FREQ=MONTHLY;BYMONTHDAY=1,15", "Monthly on days 1 and 15"),
            ("FREQ=MONTHLY;BYMONTHDAY=-1", "Monthly on the last day"),
            ("FREQ=MONTHLY;BYDAY=3FR", "Monthly on the third Friday"),
            (
                "FREQ=MONTHLY;BYDAY=-1MO;INTERVAL=3",
                "Every 3 months on the last Monday",
            ),
            (
                "FREQ=MONTHLY;BYDAY=TH;BYSETPOS=2",
                "Monthly on the second Thursday",
            ),
            (
                "FREQ=MONTHLY;BYDAY=MO,TU,WE,TH,FR;BYSETPOS=-1",
                "Monthly on the last weekday",
            ),
            ("FREQ=YEARLY", "Annually on January 15"),
            (
                "FREQ=YEARLY;BYMONTH=12;BYMONTHDAY=24",
                "Annually on December 24",
            ),
            (
                "FREQ=YEARLY;BYMONTH=11;BYDAY=4TH",
                "Annually on the fourth Thursday of November",
            ),
            (
                "FREQ=YEARLY;INTERVAL=2;COUNT=1",
                "Every 2 years on January 15, 1 time",
            ),
            // Not described, but not wrong either.
            ("FREQ=YEARLY;BYWEEKNO=20", "Annually (custom)"),
            ("FREQ=MONTHLY;BYDAY=MO,TU;BYSETPOS=1", "Monthly (custom)"),
            ("FREQ=WEEKLY;BYDAY=XX", "Weekly (custom)"),
            ("FREQ=DAILY;BYHOUR=9,17", "Daily (custom)"),
            ("FREQ=HOURLY", "Several times a day"),
            ("FREQ=DAILY;INTERVAL=0", "Daily"),
        ] {
            assert_eq!(describe(rule, start).as_deref(), Some(want), "{rule}");
        }
        for rule in ["", "FREQ=", "COUNT=3", "FREQ=NEVER", ";;;=;"] {
            assert_eq!(describe(rule, start), None, "{rule}");
        }
    }
}
