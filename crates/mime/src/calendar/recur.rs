//! When something that repeats takes place (RFC 5545, 3.3.10).
//!
//! A rule is worked through day by day, or for `HOURLY` and shorter ones also hour by hour within a day,
//! from the first day that can matter. What it may cost is bounded: every day looked at and every date
//! found takes something from a [`Budget`] that whoever asks has set for everything together.

use crate::invite::time::{Moment, Zone, parse_weekday};
use crate::lines::Line;
use jiff::civil::{Date, DateTime, Time, Weekday};
use jiff::{SignedDuration, ToSpan};
use pr_types::Timestamp;
use std::ops::ControlFlow;

/// Values in one part of a rule. `BYYEARDAY` can have 366.
const MAX_VALUES: usize = 400;
/// `INTERVAL` beyond this is a mistake, or somebody who wants to see what happens.
const MAX_INTERVAL: i64 = 10_000;

/// How much work is left.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Budget(pub u32);

impl Budget {
    fn spend(&mut self, n: u32) -> ControlFlow<()> {
        match self.0.checked_sub(n) {
            Some(rest) => {
                self.0 = rest;
                ControlFlow::Continue(())
            }
            None => {
                self.0 = 0;
                ControlFlow::Break(())
            }
        }
    }
    pub fn is_spent(self) -> bool {
        self.0 == 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Freq {
    Secondly,
    Minutely,
    Hourly,
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Debug, Clone)]
pub(crate) struct Rule {
    pub freq: Freq,
    pub interval: i64,
    pub count: Option<u32>,
    pub until: Option<Moment>,
    pub months: Vec<i64>,
    pub weeks: Vec<i64>,
    pub year_days: Vec<i64>,
    pub month_days: Vec<i64>,
    pub weekdays: Vec<(i8, Weekday)>,
    pub hours: Vec<i64>,
    pub minutes: Vec<i64>,
    pub seconds: Vec<i64>,
    pub positions: Vec<i64>,
    pub week_start: Weekday,
}

impl Rule {
    /// `None` for one that is damaged, or that we do not know: a wrong date is worse than none.
    pub fn parse(text: &str) -> Option<Self> {
        let mut freq = None;
        let mut r = Self {
            freq: Freq::Daily,
            interval: 1,
            count: None,
            until: None,
            months: Vec::new(),
            weeks: Vec::new(),
            year_days: Vec::new(),
            month_days: Vec::new(),
            weekdays: Vec::new(),
            hours: Vec::new(),
            minutes: Vec::new(),
            seconds: Vec::new(),
            positions: Vec::new(),
            week_start: Weekday::Monday,
        };
        for part in text.split(';').filter(|p| !p.trim().is_empty()) {
            let (name, value) = part.split_once('=')?;
            let value = value.trim();
            match name.trim().to_ascii_uppercase().as_str() {
                "FREQ" => {
                    freq = Some(match value.to_ascii_uppercase().as_str() {
                        "SECONDLY" => Freq::Secondly,
                        "MINUTELY" => Freq::Minutely,
                        "HOURLY" => Freq::Hourly,
                        "DAILY" => Freq::Daily,
                        "WEEKLY" => Freq::Weekly,
                        "MONTHLY" => Freq::Monthly,
                        "YEARLY" => Freq::Yearly,
                        _ => return None,
                    });
                }
                "INTERVAL" => r.interval = value.parse().unwrap_or(1).clamp(1, MAX_INTERVAL),
                "COUNT" => r.count = Some(value.parse().ok()?),
                "UNTIL" => r.until = Some(Moment::parse(&Line::new("UNTIL", value))?),
                "BYMONTH" => r.months = numbers(value, 1, 12)?,
                "BYWEEKNO" => r.weeks = signed(value, 53)?,
                "BYYEARDAY" => r.year_days = signed(value, 366)?,
                "BYMONTHDAY" => r.month_days = signed(value, 31)?,
                "BYDAY" => {
                    r.weekdays = value
                        .split(',')
                        .take(MAX_VALUES)
                        .map(parse_weekday)
                        .collect::<Option<_>>()?;
                }
                "BYHOUR" => r.hours = numbers(value, 0, 23)?,
                "BYMINUTE" => r.minutes = numbers(value, 0, 59)?,
                "BYSECOND" => r.seconds = numbers(value, 0, 60)?,
                "BYSETPOS" => r.positions = signed(value, 366)?,
                "WKST" => r.week_start = parse_weekday(value)?.1,
                // Extensions of single programs are said not to matter; what the standard adds does.
                name if name.starts_with("X-") => {}
                _ => return None,
            }
        }
        r.freq = freq?;
        // Within hours nobody uses it, and it would mean something else there.
        (r.positions.is_empty() || r.freq >= Freq::Daily).then_some(r)
    }

    /// Calls `found` for every date from `start` on, in order, until it says that this is enough.
    ///
    /// `from`: dates before this one do not matter. They may be left out, and are where nobody has to
    /// count. `at` says when a date is, for comparing it with an `UNTIL` in UTC.
    pub fn run(
        &self,
        start: DateTime,
        from: DateTime,
        budget: &mut Budget,
        at: impl Fn(DateTime) -> Timestamp,
        mut found: impl FnMut(DateTime) -> ControlFlow<()>,
    ) {
        let mut left = self.count;
        if left == Some(0) {
            return;
        }
        let until = self.until.as_ref().map(|u| match u.zone {
            Zone::Utc => Until::Utc(at_utc(u.local)),
            // It holds for all of that day.
            Zone::Day => Until::Local(u.local.date().at(23, 59, 59, 0)),
            _ => Until::Local(u.local),
        });
        let mut give = |date: DateTime| -> ControlFlow<()> {
            let is_over = match &until {
                None => false,
                Some(Until::Local(u)) => date > *u,
                Some(Until::Utc(u)) => at(date) > *u,
            };
            if is_over {
                return ControlFlow::Break(());
            }
            found(date)?;
            if let Some(left) = &mut left {
                *left -= 1;
                if *left == 0 {
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        };
        // The beginning always counts, whatever the rule says about it.
        if give(start).is_break() {
            return;
        }
        let first = if self.count.is_some() {
            start
        } else {
            from.max(start)
        };
        let _ = if self.freq >= Freq::Daily {
            self.days_at_a_time(start, first, budget, &mut give)
        } else {
            self.within_days(start, first, budget, &mut give)
        };
    }

    /// Yearly, monthly, weekly, daily.
    fn days_at_a_time(
        &self,
        start: DateTime,
        first: DateTime,
        budget: &mut Budget,
        give: &mut impl FnMut(DateTime) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        let times = self.times(start);
        let days = Filter::new(self, start.date());
        let mut n = self.periods_before(start.date(), first.date());
        let mut dates = Vec::new();
        loop {
            // Beyond what a calendar can hold.
            let Some((from, until)) = self.period(start.date(), n) else {
                return ControlFlow::Break(());
            };
            n += 1;
            dates.clear();
            let mut day = from;
            while day < until {
                budget.spend(1)?;
                if days.takes(day) {
                    dates.extend(times.iter().map(|t| day.to_datetime(*t)));
                }
                let Ok(next) = day.tomorrow() else { break };
                day = next;
            }
            budget.spend(u32::try_from(dates.len()).unwrap_or(u32::MAX))?;
            if !self.positions.is_empty() {
                let len = i64::try_from(dates.len()).unwrap_or(0);
                let mut chosen: Vec<_> = self
                    .positions
                    .iter()
                    .filter_map(|p| {
                        if *p > 0 {
                            p.checked_sub(1)
                        } else {
                            len.checked_add(*p)
                        }
                    })
                    .filter_map(|i| dates.get(usize::try_from(i).ok()?).copied())
                    .collect();
                chosen.sort_unstable();
                chosen.dedup();
                dates = chosen;
            }
            for date in dates.iter().filter(|d| **d > start) {
                give(*date)?;
            }
        }
    }

    /// The days of the period in which `start` is, `n` periods later: from, and not until.
    fn period(&self, start: Date, n: i64) -> Option<(Date, Date)> {
        let by = n.checked_mul(self.interval)?;
        match self.freq {
            Freq::Yearly => {
                let year = i64::from(start.year()).checked_add(by)?;
                let year = i16::try_from(year).ok()?;
                let next = year.checked_add(1)?;
                Some((Date::new(year, 1, 1).ok()?, Date::new(next, 1, 1).ok()?))
            }
            Freq::Monthly => {
                let first = start.first_of_month();
                let from = first.checked_add(by.try_months()?).ok()?;
                Some((from, from.checked_add(1.month()).ok()?))
            }
            Freq::Weekly => {
                let back = start.weekday().since(self.week_start);
                let from = start.checked_sub(i64::from(back).days()).ok()?;
                let from = from.checked_add(by.checked_mul(7)?.try_days()?).ok()?;
                Some((from, from.checked_add(7.days()).ok()?))
            }
            _ => {
                let from = start.checked_add(by.try_days()?).ok()?;
                Some((from, from.tomorrow().ok()?))
            }
        }
    }

    /// How many periods are over for certain when `first` comes.
    fn periods_before(&self, start: Date, first: Date) -> i64 {
        let days = days_between(start, first);
        let length = match self.freq {
            Freq::Yearly => 366,
            Freq::Monthly => 31,
            Freq::Weekly => 7,
            _ => 1,
        };
        (days / (length * self.interval) - 1).max(0)
    }

    /// The times of a day, in order.
    fn times(&self, start: DateTime) -> Vec<Time> {
        let or = |list: &Vec<i64>, own: i8| -> Vec<i64> {
            if list.is_empty() {
                vec![own.into()]
            } else {
                list.clone()
            }
        };
        let mut all = Vec::new();
        for h in or(&self.hours, start.hour()) {
            for m in or(&self.minutes, start.minute()) {
                for s in or(&self.seconds, start.second()) {
                    all.extend(time_of(h * 3600 + m * 60 + s.min(59)));
                }
            }
        }
        all.sort_unstable();
        all.dedup();
        all
    }

    /// Hourly and shorter. Only days on which there can be one are looked at more closely.
    fn within_days(
        &self,
        start: DateTime,
        first: DateTime,
        budget: &mut Budget,
        give: &mut impl FnMut(DateTime) -> ControlFlow<()>,
    ) -> ControlFlow<()> {
        const DAY: i64 = 86_400;
        let unit = match self.freq {
            Freq::Hourly => 3600,
            Freq::Minutely => 60,
            _ => 1,
        };
        let step = unit * self.interval;
        // Seconds in the day, down to the unit that the rule counts.
        let own = seconds_of(start);
        let days = Filter::new(self, start.date());
        let minutes = if self.minutes.is_empty() && self.freq == Freq::Hourly {
            vec![i64::from(start.minute())]
        } else {
            self.minutes.clone()
        };
        let seconds = if self.seconds.is_empty() && self.freq != Freq::Secondly {
            vec![i64::from(start.second())]
        } else {
            self.seconds.clone()
        };
        let mut day = first.date();
        loop {
            budget.spend(1)?;
            if days.takes(day) {
                let since = days_between(start.date(), day) * DAY - own.div_euclid(unit) * unit;
                // The first beat on this day.
                let mut beat = (-since).rem_euclid(step);
                while beat < DAY {
                    budget.spend(1)?;
                    let fits = |list: &[i64], value: i64| list.is_empty() || list.contains(&value);
                    if fits(&self.hours, beat / 3600)
                        && (self.freq == Freq::Hourly || fits(&minutes, beat / 60 % 60))
                    {
                        for time in within(beat, self.freq, &minutes, &seconds) {
                            budget.spend(1)?;
                            let date = day.to_datetime(time);
                            if date > start {
                                give(date)?;
                            }
                        }
                    }
                    beat += step;
                }
            }
            let Ok(next) = day.tomorrow() else {
                return ControlFlow::Break(());
            };
            day = next;
        }
    }
}

/// The times in one hour, minute or second of a day.
fn within(beat: i64, freq: Freq, minutes: &[i64], seconds: &[i64]) -> Vec<Time> {
    let mut all = Vec::new();
    match freq {
        Freq::Hourly => {
            for m in minutes {
                all.extend(
                    seconds
                        .iter()
                        .filter_map(|s| time_of(beat + m * 60 + s.min(&59))),
                );
            }
        }
        Freq::Minutely => all.extend(seconds.iter().filter_map(|s| time_of(beat + s.min(&59)))),
        _ if seconds.is_empty() || seconds.contains(&(beat % 60)) => all.extend(time_of(beat)),
        _ => {}
    }
    all.sort_unstable();
    all.dedup();
    all
}

enum Until {
    Utc(Timestamp),
    Local(DateTime),
}

/// On which days of its periods a rule takes place.
struct Filter<'a> {
    rule: &'a Rule,
    /// Taken from the beginning where the rule does not say.
    month: Option<i64>,
    month_day: Option<i64>,
    weekday: Option<Weekday>,
}

impl<'a> Filter<'a> {
    fn new(rule: &'a Rule, start: Date) -> Self {
        let says_nothing = rule.weeks.is_empty()
            && rule.year_days.is_empty()
            && rule.month_days.is_empty()
            && rule.weekdays.is_empty();
        let takes = |freq| says_nothing && rule.freq == freq;
        Self {
            rule,
            month: (takes(Freq::Yearly) && rule.months.is_empty()).then(|| start.month().into()),
            month_day: (takes(Freq::Yearly) || takes(Freq::Monthly)).then(|| start.day().into()),
            weekday: takes(Freq::Weekly).then(|| start.weekday()),
        }
    }

    fn takes(&self, day: Date) -> bool {
        let r = self.rule;
        let month = i64::from(day.month());
        if self.month.is_some_and(|m| m != month)
            || self.month_day.is_some_and(|d| d != i64::from(day.day()))
            || self.weekday.is_some_and(|w| w != day.weekday())
            || !(r.months.is_empty() || r.months.contains(&month))
        {
            return false;
        }
        let either = |list: &[i64], from_start: i64, length: i64| {
            list.is_empty()
                || list.contains(&from_start)
                || list.contains(&(from_start - length - 1))
        };
        either(&r.month_days, day.day().into(), day.days_in_month().into())
            && either(
                &r.year_days,
                day.day_of_year().into(),
                day.days_in_year().into(),
            )
            && (r.weeks.is_empty() || self.is_in_week(day))
            && (r.weekdays.is_empty() || self.is_weekday(day))
    }

    fn is_weekday(&self, day: Date) -> bool {
        let r = self.rule;
        r.weekdays.iter().any(|(n, weekday)| {
            if *weekday != day.weekday() {
                return false;
            }
            let n = i64::from(*n);
            // A number means something only within a month or a year.
            let (at, length) = match r.freq {
                _ if n == 0 => return true,
                Freq::Monthly => (day.day().into(), i64::from(day.days_in_month())),
                Freq::Yearly if !r.months.is_empty() => {
                    (day.day().into(), i64::from(day.days_in_month()))
                }
                Freq::Yearly => (day.day_of_year().into(), i64::from(day.days_in_year())),
                _ => return true,
            };
            let at: i64 = at;
            n == (at - 1) / 7 + 1 || n == -((length - at) / 7 + 1)
        })
    }

    /// The number of a week as in ISO 8601, only that weeks may begin on another day. The first and the
    /// last week of a year may have days in another one, which belong to it if they are in this period.
    fn is_in_week(&self, day: Date) -> bool {
        let year = day.year();
        [year.checked_sub(1), Some(year), year.checked_add(1)]
            .into_iter()
            .flatten()
            .any(|y| {
                let (Some(first), Some(next)) = (
                    self.first_week(y),
                    y.checked_add(1).and_then(|y| self.first_week(y)),
                ) else {
                    return false;
                };
                if day < first || day >= next {
                    return false;
                }
                let week = days_between(first, day) / 7 + 1;
                let weeks = days_between(first, next) / 7;
                self.rule.weeks.contains(&week) || self.rule.weeks.contains(&(week - weeks - 1))
            })
    }

    /// The first one with four days in this year.
    fn first_week(&self, year: i16) -> Option<Date> {
        let fourth = Date::new(year, 1, 4).ok()?;
        let back = fourth.weekday().since(self.rule.week_start);
        fourth.checked_sub(i64::from(back).days()).ok()
    }
}

/// Spans that are too large are an error for `jiff`'s short forms, which panic.
trait TrySpan {
    fn try_days(self) -> Option<jiff::Span>;
    fn try_months(self) -> Option<jiff::Span>;
}
impl TrySpan for i64 {
    fn try_days(self) -> Option<jiff::Span> {
        jiff::Span::new().try_days(self).ok()
    }
    fn try_months(self) -> Option<jiff::Span> {
        jiff::Span::new().try_months(self).ok()
    }
}

fn numbers(value: &str, least: i64, most: i64) -> Option<Vec<i64>> {
    let mut all = value
        .split(',')
        .take(MAX_VALUES)
        .map(|v| v.trim().parse().ok().filter(|n| (least..=most).contains(n)))
        .collect::<Option<Vec<i64>>>()?;
    all.sort_unstable();
    all.dedup();
    Some(all)
}

/// Counted from the end if negative. There is no 0.
fn signed(value: &str, most: i64) -> Option<Vec<i64>> {
    let plain = value.replace('+', "");
    numbers(&plain, -most, most).filter(|all| !all.contains(&0))
}

fn time_of(seconds: i64) -> Option<Time> {
    let part = |n: i64| i8::try_from(n).ok();
    Time::new(
        part(seconds / 3600)?,
        part(seconds / 60 % 60)?,
        part(seconds % 60)?,
        0,
    )
    .ok()
}

fn seconds_of(at: DateTime) -> i64 {
    i64::from(at.hour()) * 3600 + i64::from(at.minute()) * 60 + i64::from(at.second())
}

pub(crate) fn days_between(from: Date, to: Date) -> i64 {
    from.duration_until(to).as_hours() / 24
}

fn at_utc(local: DateTime) -> Timestamp {
    crate::invite::time::as_utc(local)
}

/// Later by whole days and a part of one, as clocks show it.
pub(crate) fn shift(at: DateTime, seconds: i64) -> Option<DateTime> {
    at.checked_add(SignedDuration::from_secs(seconds)).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dates(rule: &str, start: DateTime, from: DateTime, n: usize) -> Vec<DateTime> {
        let mut out = Vec::new();
        Rule::parse(rule)
            .unwrap()
            .run(start, from, &mut Budget(3_000_000), at_utc, |d| {
                if d >= from {
                    out.push(d);
                }
                if out.len() >= n {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            });
        out
    }

    /// Rules at random, with what `dateutil` says about them. See the head of the file.
    #[test]
    fn the_same_dates_as_another_implementation() {
        let cases = include_str!("tests/rules.txt");
        let mut n = 0;
        for case in cases.lines().filter(|l| !l.starts_with('#')) {
            let mut parts = case.split('|');
            let (rule, start, from) = (
                parts.next().unwrap(),
                parts.next().unwrap(),
                parts.next().unwrap(),
            );
            let want: Vec<DateTime> = parts
                .next()
                .unwrap()
                .split(' ')
                .filter(|d| !d.is_empty())
                .map(|d| d.parse().unwrap())
                .collect();
            let (start, from) = (start.parse().unwrap(), from.parse().unwrap());
            assert_eq!(dates(rule, start, from, 12), want, "{case}");
            n += 1;
        }
        assert!(n >= 900, "{n}");
    }

    #[test]
    fn whatever_a_rule_says_it_ends() {
        let start = jiff::civil::date(1970, 1, 1).at(0, 0, 0, 0);
        let from = jiff::civil::date(2026, 1, 1).at(0, 0, 0, 0);
        for rule in [
            "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30",
            "FREQ=SECONDLY;BYMONTH=2;BYMONTHDAY=30",
            "FREQ=SECONDLY",
            "FREQ=SECONDLY;COUNT=4000000000",
            "FREQ=DAILY;BYSETPOS=300",
            "FREQ=WEEKLY;INTERVAL=99999999999999999999",
            "FREQ=YEARLY;INTERVAL=9999;BYWEEKNO=53;BYDAY=MO",
        ] {
            let mut budget = Budget(200_000);
            let mut n = 0u32;
            Rule::parse(rule)
                .unwrap()
                .run(start, from, &mut budget, at_utc, |_| {
                    n += 1;
                    ControlFlow::Continue(())
                });
            assert!(n <= 200_001, "{rule}: {n}");
        }
    }

    #[test]
    fn what_we_do_not_understand_is_no_rule() {
        for rule in [
            "",
            "FREQ=NEVER",
            "INTERVAL=2",
            "FREQ=DAILY;BYMONTH=13",
            "FREQ=DAILY;BYDAY=XX",
            "FREQ=YEARLY;RSCALE=HEBREW",
            "FREQ=MONTHLY;BYMONTHDAY=0",
            "FREQ=DAILY;UNTIL=tomorrow",
            "FREQ",
        ] {
            assert!(Rule::parse(rule).is_none(), "{rule}");
        }
        assert!(Rule::parse("FREQ=DAILY;").is_some());
    }
}
