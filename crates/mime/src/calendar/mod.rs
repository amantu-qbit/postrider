//! Events in calendars: when they take place, what they say, and how that is changed.
//!
//! A [`CalendarFile`] is one event with all of its repetitions, as iCalendar text has it (RFC 5545).
//! What it says is read when somebody asks, and only for the time they ask about. A change touches the
//! lines that it is about, and leaves alone what we do not know.
//!
//! Points in time are seconds since the epoch. Whole days are midnight UTC, and the end of an event is
//! then its last day, as in [`Invite`](pr_types::api::Invite).

mod data;
mod edit;
mod merge;
mod recur;
#[cfg(test)]
mod tests;
mod tree;
mod zone;

pub use merge::Merged;

use crate::headers::field::clean_line;
use crate::invite::time::{Custom, Duration, Moment, Place, Zone, Zones, parse_duration};
use crate::invite::{is_own, person, response, rule};
use crate::lines::Line;
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use pr_types::api::{EventFields, InviteAttendee, InviteResponse, Repeat, RepeatRule, RepeatUnit};
use pr_types::{Address, EventStatus, MAX_EVENT, Timestamp};
use recur::{Freq, Rule, days_between};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;
use tree::Block;

const DAY: i64 = 86_400;
const MAX_TITLE: usize = 1_000;
const MAX_TEXT: usize = 256 << 10;
const MAX_GUESTS: usize = 2_000;
const MAX_ALARMS: usize = 50;
/// `RDATE` and `EXDATE` values.
const MAX_DATES: usize = 10_000;
/// Of one event in one answer. Somebody who repeats something every second does not want to see it.
const MAX_AT_ONCE: usize = 1_000;
/// Nothing is announced earlier than this.
const MAX_BEFORE: i64 = 60 * DAY;

/// How much work may still be done to find out when events take place. Shared by all events of a page,
/// so that a calendar full of strange rules takes no longer than an ordinary one.
#[derive(Debug, Clone, Copy)]
pub struct Budget(recur::Budget);

impl Budget {
    /// For one page: some tenths of a second at most.
    pub fn new() -> Self {
        Self(recur::Budget(4_000_000))
    }
    /// It was not enough, so something may be missing.
    pub fn is_spent(&self) -> bool {
        self.0.is_spent()
    }
}

impl Default for Budget {
    fn default() -> Self {
        Self::new()
    }
}

/// An event with all of its repetitions.
#[derive(Debug, Clone)]
pub struct CalendarFile {
    root: Block,
    here: TimeZone,
}

/// One time at which an event takes place.
#[derive(Debug, Clone, PartialEq)]
pub struct Happening {
    /// Which one of a series: when it would begin if it had never been moved.
    pub instance: Option<Timestamp>,
    /// When it begins.
    pub start: Timestamp,
    /// When it ends; for whole days the last of them.
    pub end: Timestamp,
    /// It has days and no times.
    pub all_day: bool,
    /// In one line.
    pub title: String,
    /// In one line.
    pub location: String,
    /// Whether it takes place.
    pub status: EventStatus,
    /// The user has no time for anything else.
    pub busy: bool,
    /// What the user has answered to an invitation.
    pub my_response: Option<InviteResponse>,
    /// Somebody else has invited the user.
    pub invited: bool,
}

/// Everything about one of them.
#[derive(Debug, Clone, PartialEq)]
pub struct Details {
    /// What can be edited.
    pub fields: EventFields,
    /// Whether it takes place.
    pub status: EventStatus,
    /// Who has invited. `None` for an event without guests.
    pub organizer: Option<Address>,
    /// Who is invited, the user among them.
    pub guests: Vec<InviteAttendee>,
    /// What the user has answered.
    pub my_response: Option<InviteResponse>,
    /// Somebody else has invited the user.
    pub invited: bool,
}

/// An event that is to be announced.
#[derive(Debug, Clone, PartialEq)]
pub struct Reminder {
    /// When to do so.
    pub at: Timestamp,
    /// When the event is over where the user is, also for whole days.
    pub over: Timestamp,
    /// What is announced.
    pub event: Happening,
}

/// The time an event covers from its first to its last day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// Nothing is before this.
    pub first: Timestamp,
    /// `None` if there is no end, or if finding it would take too long.
    pub last: Option<Timestamp>,
}

/// A `VEVENT`, and which one of the series it is about.
#[derive(Clone, Copy)]
struct Found<'a> {
    block: &'a Block,
    instance: Option<Timestamp>,
    start: Timestamp,
    end: Timestamp,
    all_day: bool,
}

/// What is needed to work out dates.
struct Series<'a> {
    zones: Zones,
    master: Option<&'a Block>,
    /// By the time at which they would have begun.
    changed: BTreeMap<Timestamp, &'a Block>,
}

impl CalendarFile {
    /// `None` if there is no event in it, or if it is damaged or too large. `here` is the time zone of
    /// the user, for events that take place wherever they are.
    pub fn parse(text: &str, here: TimeZone) -> Option<Self> {
        if text.len() > MAX_EVENT {
            return None;
        }
        let root = Block::parse(text)?;
        let file = Self { root, here };
        let has_start = |b: &Block| b.line("DTSTART").and_then(Moment::parse).is_some();
        let is_event = file.events().any(has_start);
        is_event.then_some(file)
    }

    /// As it is stored and sent.
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        self.root.write(&mut out);
        out
    }

    /// The name of the event, the same in every calendar it is in. Empty if it has none.
    pub fn uid(&self) -> String {
        let mut all = self.root.blocks("VEVENT").filter_map(|b| b.value("UID"));
        all.next().unwrap_or_default().to_owned()
    }

    /// Those that belong to one event. Files with others in it come from exports.
    fn events(&self) -> impl Iterator<Item = &Block> {
        let uid = self.root.blocks("VEVENT").find_map(|b| b.value("UID"));
        self.root
            .blocks("VEVENT")
            .filter(move |b| b.value("UID").is_none_or(|u| Some(u) == uid))
    }

    fn series(&self) -> Series<'_> {
        let zones = self.zones();
        let mut master = None;
        let mut changed = BTreeMap::new();
        for block in self.events() {
            if block.line("DTSTART").and_then(Moment::parse).is_none() {
                continue;
            }
            match block.line("RECURRENCE-ID").and_then(Moment::parse) {
                Some(id) => {
                    changed.insert(zones.resolve(&id), block);
                }
                None => master = master.or(Some(block)),
            }
        }
        Series {
            zones,
            master,
            changed,
        }
    }

    fn zones(&self) -> Zones {
        let custom = self.root.blocks("VTIMEZONE").take(50).map(|b| {
            let mut zone = Custom::default();
            zone.id = b.value("TZID").unwrap_or_default().to_owned();
            for part in ["STANDARD", "DAYLIGHT"] {
                for rules in b.blocks(part) {
                    let lines: Vec<Line> = rules.props().map(|p| p.line.clone()).collect();
                    zone.add(&lines);
                }
            }
            zone
        });
        Zones {
            custom: custom.collect(),
            here: self.here.clone(),
        }
    }

    /// What it is called, in one line.
    pub fn title(&self) -> String {
        self.first()
            .map(|b| text(b, "SUMMARY", MAX_TITLE))
            .unwrap_or_default()
    }

    /// What the user has answered to the invitation, if it is one.
    pub fn answer_of(&self, own: &[String]) -> Option<InviteResponse> {
        self.first().and_then(|b| my_response(b, own))
    }

    /// The whole series, or an invitation to one of them.
    fn first(&self) -> Option<&Block> {
        let series = self.series();
        series
            .master
            .or_else(|| series.changed.values().next().copied())
    }

    /// Whether it takes place more than once.
    pub fn repeats(&self) -> bool {
        self.series().is_series()
    }

    /// From the first to the last day, with some room for time zones.
    pub fn span(&self) -> Span {
        let series = self.series();
        let own = series.changed.values().filter_map(|b| series.once(b, None));
        let (mut first, mut last) = (Timestamp::MAX, Timestamp::MIN);
        for f in own.chain(series.master.and_then(|m| series.once(m, None))) {
            first = first.min(f.start);
            last = last.max(f.end.max(f.start));
        }
        let end = series
            .master
            .filter(|m| m.line("RRULE").is_some() || m.line("RDATE").is_some())
            .map_or(Some(last), |m| Some(series.last(m)?.max(last)));
        Span {
            first: first.saturating_sub(DAY),
            last: end.map(|e| e.saturating_add(2 * DAY)),
        }
    }

    /// All that take place between these two, or in part, in no special order.
    pub fn between(
        &self,
        from: Timestamp,
        until: Timestamp,
        own: &[String],
        budget: &mut Budget,
    ) -> Vec<Happening> {
        let series = self.series();
        let found = series.between(from, until, &mut budget.0);
        found.iter().map(|f| series.describe(f, own)).collect()
    }

    /// Those to be announced after `from`, and no later than `until`.
    pub fn reminders(
        &self,
        from: Timestamp,
        until: Timestamp,
        own: &[String],
        budget: &mut Budget,
    ) -> Vec<Reminder> {
        let series = self.series();
        let alarms: Vec<(&Block, Vec<Alarm>)> = series
            .master
            .iter()
            .chain(series.changed.values())
            .map(|b| (*b, alarms(b).collect::<Vec<_>>()))
            .filter(|(_, a)| !a.is_empty())
            .collect();
        if alarms.is_empty() {
            return Vec::new();
        }
        let (mut before, mut after) = (0, 0);
        for a in alarms.iter().flat_map(|(_, a)| a) {
            before = before.max(a.before);
            after = after.max(-a.before);
        }
        let mut out = Vec::new();
        // Whoever is reminded after the end wants to hear of events that are over.
        let found = series.between(
            from.saturating_sub(after),
            until.saturating_add(before).saturating_add(DAY),
            &mut budget.0,
        );
        for f in found {
            let Some((_, alarms)) = alarms.iter().find(|(b, _)| std::ptr::eq(*b, f.block)) else {
                continue;
            };
            let (begins, over) = series.here(&f);
            let mut times: Vec<Timestamp> = alarms
                .iter()
                .map(|a| if a.from_end { over } else { begins }.saturating_sub(a.before))
                .filter(|at| *at > from && *at <= until)
                .collect();
            times.sort_unstable();
            times.dedup();
            for at in times {
                out.push(Reminder {
                    at,
                    over,
                    event: series.describe(&f, own),
                });
            }
        }
        out
    }

    /// Whether any of it is ever announced.
    pub fn has_reminders(&self) -> bool {
        self.events().any(|b| alarms(b).next().is_some())
    }

    /// The event, or one of the series. `None` if there is none at this time.
    pub fn details(&self, instance: Option<Timestamp>, own: &[String]) -> Option<Details> {
        let series = self.series();
        let found = series.find(instance)?;
        Some(series.details(&found, own))
    }
}

impl<'a> Series<'a> {
    fn is_series(&self) -> bool {
        !self.changed.is_empty()
            || self
                .master
                .is_some_and(|m| m.line("RRULE").is_some() || m.line("RDATE").is_some())
    }

    /// One `VEVENT` as it stands there.
    fn once(&self, block: &'a Block, instance: Option<Timestamp>) -> Option<Found<'a>> {
        let start = block.line("DTSTART").and_then(Moment::parse)?;
        let begin = self.zones.resolve(&start);
        Some(Found {
            block,
            instance,
            start: begin,
            end: self.end(block, &start, begin),
            all_day: start.is_day(),
        })
    }

    /// For whole days the last one.
    fn end(&self, block: &Block, start: &Moment, begin: Timestamp) -> Timestamp {
        let end = match block.line("DTEND").and_then(Moment::parse) {
            Some(end) => Some(self.zones.resolve(&end)),
            None => block
                .value("DURATION")
                .and_then(parse_duration)
                .and_then(|d: Duration| start.plus(d, &self.zones)),
        };
        if start.is_day() {
            end.map_or(begin, |e| e.saturating_sub(DAY)).max(begin)
        } else {
            end.unwrap_or(begin).max(begin)
        }
    }

    /// The first and the last moment where the user is.
    fn here(&self, f: &Found<'_>) -> (Timestamp, Timestamp) {
        if !f.all_day {
            return (f.start, f.end);
        }
        let midnight = |at: Timestamp| {
            let day = Place::Utc.wall(at)?;
            Some(Place::Known(self.zones.here.clone()).at(day))
        };
        (
            midnight(f.start).unwrap_or(f.start),
            midnight(f.end.saturating_add(DAY)).unwrap_or(f.end),
        )
    }

    fn overlaps(&self, f: &Found<'_>, from: Timestamp, until: Timestamp) -> bool {
        let (begin, over) = self.here(f);
        begin < until && (over > from || over == begin && begin >= from)
    }

    /// Calls `found` for every date of the series from `from` on: when it begins on the clock there, and
    /// when that is. Those that were changed or left out are among them.
    fn dates(
        &self,
        master: &Block,
        from: Timestamp,
        budget: &mut recur::Budget,
        mut found: impl FnMut(Timestamp) -> ControlFlow<()>,
    ) {
        let Some(start) = master.line("DTSTART").and_then(Moment::parse) else {
            return;
        };
        let place = self.zones.place(&start.zone);
        let rules: Vec<Rule> = master
            .all("RRULE")
            .take(5)
            .filter_map(|l| Rule::parse(&l.value))
            .collect();
        if rules.is_empty() {
            let _ = found(place.at(start.local));
        }
        // A day earlier, since clocks may have been changed in between.
        let first = place.wall(from.saturating_sub(DAY)).unwrap_or(start.local);
        // Every date has to be found in the rules of the time zone, and a file can have a lot of them.
        let cost = place.cost();
        let mut rest = recur::Budget(budget.0 / cost);
        for rule in &rules {
            rule.run(
                start.local,
                first,
                &mut rest,
                |d| place.at(d),
                |d| found(place.at(d)),
            );
        }
        budget.0 = rest.0 * cost;
        // Nobody has to write them in order, but `found` stops at the first that is too late.
        let mut single: Vec<_> = moments(master, "RDATE")
            .map(|date| self.zones.resolve(&date))
            .collect();
        single.sort_unstable();
        for date in single {
            if found(date).is_break() {
                break;
            }
        }
    }

    fn between(
        &self,
        from: Timestamp,
        until: Timestamp,
        budget: &mut recur::Budget,
    ) -> Vec<Found<'a>> {
        let mut out: Vec<Found<'a>> = self
            .changed
            .iter()
            .filter_map(|(id, b)| self.once(b, Some(*id)))
            .filter(|f| self.overlaps(f, from, until))
            .take(MAX_AT_ONCE)
            .collect();
        let Some(first) = self.master.and_then(|m| self.once(m, None)) else {
            return out;
        };
        let length = first.end.saturating_sub(first.start);
        let is_series = self.is_series();
        let left_out = self.left_out(first.block);
        let mut seen = BTreeSet::new();
        // For whole days the last one is counted, too, and midnight is not the same everywhere.
        let reach = length.saturating_add(2 * DAY);
        self.dates(first.block, from.saturating_sub(reach), budget, |start| {
            if start > until.saturating_add(DAY) || seen.len() >= MAX_AT_ONCE {
                return ControlFlow::Break(());
            }
            let f = Found {
                instance: is_series.then_some(start),
                start,
                end: start.saturating_add(length),
                ..first
            };
            if !self.changed.contains_key(&start)
                && !left_out.contains(&start)
                && self.overlaps(&f, from, until)
                && seen.insert(start)
            {
                out.push(f);
            }
            ControlFlow::Continue(())
        });
        out
    }

    /// Dates on which it does not take place. Some programs name the day of an event that has a time.
    fn left_out(&self, master: &Block) -> LeftOut {
        let mut out = LeftOut::default();
        let start = master.line("DTSTART").and_then(Moment::parse);
        let is_day = start.as_ref().is_none_or(Moment::is_day);
        for date in moments(master, "EXDATE") {
            let at = self.zones.resolve(&date);
            if date.is_day() && !is_day {
                if let Some(start) = &start {
                    let time = date.local.date().to_datetime(start.local.time());
                    out.0.insert(self.zones.place(&start.zone).at(time));
                }
            } else if !date.is_day() && is_day {
                out.0.insert(at.div_euclid(DAY) * DAY);
            } else {
                out.0.insert(at);
            }
        }
        out
    }

    /// The end of the last one. `None` if there is none.
    fn last(&self, master: &'a Block) -> Option<Timestamp> {
        let first = self.once(master, None)?;
        let length = first.end.saturating_sub(first.start);
        let ends =
            |l: &Line| Rule::parse(&l.value).is_none_or(|r| r.count.is_some() || r.until.is_some());
        if !master.all("RRULE").all(ends) {
            return None;
        }
        let mut budget = recur::Budget(200_000);
        let mut last = first.start;
        self.dates(master, Timestamp::MIN / 4, &mut budget, |at| {
            last = last.max(at);
            ControlFlow::Continue(())
        });
        (!budget.is_spent()).then(|| last.saturating_add(length))
    }

    fn find(&self, instance: Option<Timestamp>) -> Option<Found<'a>> {
        match instance {
            None if self.is_series() => {
                // The whole series: as its first event says.
                let block = self
                    .master
                    .or_else(|| self.changed.values().next().copied())?;
                self.once(block, None)
            }
            None => self.once(self.master?, None),
            Some(id) => {
                if let Some(block) = self.changed.get(&id) {
                    return self.once(block, Some(id));
                }
                let mut budget = recur::Budget(1_000_000);
                let near =
                    self.between(id.saturating_sub(DAY), id.saturating_add(DAY), &mut budget);
                near.into_iter().find(|f| f.instance == Some(id))
            }
        }
    }

    fn describe(&self, f: &Found<'_>, own: &[String]) -> Happening {
        let (organizer, invited) = organizer(f.block, own);
        Happening {
            instance: f.instance,
            start: f.start,
            end: f.end,
            all_day: f.all_day,
            title: text(f.block, "SUMMARY", MAX_TITLE),
            location: text(f.block, "LOCATION", MAX_TITLE),
            status: status(f.block),
            busy: is_busy(f.block),
            my_response: organizer.and_then(|_| my_response(f.block, own)),
            invited,
        }
    }

    fn details(&self, f: &Found<'a>, own: &[String]) -> Details {
        let block = f.block;
        let (organizer, invited) = organizer(block, own);
        let guests = block.all("ATTENDEE").take(MAX_GUESTS).filter_map(|l| {
            Some(InviteAttendee {
                address: person(l)?,
                response: response(l),
            })
        });
        let start = block.line("DTSTART").and_then(Moment::parse);
        let mut reminders: Vec<i32> = alarms(block)
            .filter(|a| !a.from_end)
            .filter_map(|a| i32::try_from(a.before.div_euclid(60)).ok())
            .collect();
        reminders.sort_unstable();
        reminders.dedup();
        Details {
            fields: EventFields {
                title: text(block, "SUMMARY", MAX_TITLE),
                location: text(block, "LOCATION", MAX_TITLE),
                description: long_text(block, "DESCRIPTION"),
                url: text(block, "URL", 4_000),
                start: f.start,
                end: f.end,
                all_day: f.all_day,
                zone: start.and_then(|s| self.zones.name(&s.zone)),
                repeat: self.master.map_or(Repeat::Never, |m| self.repeat(m)),
                reminders,
                busy: is_busy(block),
                private: block
                    .value("CLASS")
                    .is_some_and(|c| !c.eq_ignore_ascii_case("PUBLIC")),
            },
            status: status(block),
            organizer,
            guests: guests.collect(),
            my_response: my_response(block, own),
            invited,
        }
    }

    /// The rule of the series in the form in which it can be edited.
    fn repeat(&self, master: &Block) -> Repeat {
        let Some(start) = master.line("DTSTART").and_then(Moment::parse) else {
            return Repeat::Never;
        };
        let mut rules = master.all("RRULE");
        let (rule, more) = (rules.next(), rules.next());
        let has_dates = master.line("RDATE").is_some();
        let Some(rule) = rule else {
            return if has_dates {
                Repeat::Other {
                    text: "On several dates".to_owned(),
                }
            } else {
                Repeat::Never
            };
        };
        let simple = Rule::parse(&rule.value)
            .filter(|_| more.is_none() && !has_dates)
            .and_then(|r| self.simple(&r, &start));
        match simple {
            Some(simple) => Repeat::Rule(simple),
            None => Repeat::Other {
                text: rule::describe(&rule.value, start.local)
                    .unwrap_or_else(|| "In a way of its own".to_owned()),
            },
        }
    }

    fn simple(&self, r: &Rule, start: &Moment) -> Option<RepeatRule> {
        let local = start.local;
        let is_odd = !(r.weeks.is_empty()
            && r.year_days.is_empty()
            && r.hours.is_empty()
            && r.minutes.is_empty()
            && r.seconds.is_empty());
        let has_numbers = r.weekdays.iter().any(|(n, _)| *n != 0);
        let mut out = RepeatRule {
            every: RepeatUnit::Day,
            interval: u32::try_from(r.interval).ok()?,
            weekdays: Vec::new(),
            same_weekday: false,
            until: r.until.as_ref().map(|u| match u.zone {
                Zone::Utc => {
                    let place = self.zones.place(&start.zone);
                    let there = place.wall(self.zones.resolve(u)).unwrap_or(u.local);
                    midnight(there)
                }
                _ => midnight(u.local),
            }),
            count: r.count,
        };
        if is_odd || out.interval > 999 {
            return None;
        }
        let days = || -> Vec<u8> {
            let mut days: Vec<u8> = r
                .weekdays
                .iter()
                .filter_map(|(_, d)| u8::try_from(d.to_monday_one_offset()).ok())
                .collect();
            days.sort_unstable();
            days.dedup();
            days
        };
        let only_days = r.months.is_empty()
            && r.month_days.is_empty()
            && r.positions.is_empty()
            && !has_numbers;
        let (day, month) = (i64::from(local.day()), i64::from(local.month()));
        match r.freq {
            Freq::Daily if only_days && r.weekdays.is_empty() => {}
            // "Every weekday" is written in both ways.
            Freq::Daily if only_days && r.interval == 1 => {
                out.every = RepeatUnit::Week;
                out.weekdays = days();
            }
            Freq::Weekly if only_days => {
                out.every = RepeatUnit::Week;
                out.weekdays = days();
            }
            Freq::Monthly if r.months.is_empty() => {
                out.every = RepeatUnit::Month;
                if r.weekdays.is_empty() {
                    let same = r.month_days.is_empty() || r.month_days == [day];
                    if !same || !r.positions.is_empty() {
                        return None;
                    }
                } else {
                    let [(n, weekday)] = r.weekdays.as_slice() else {
                        return None;
                    };
                    let n = match r.positions.as_slice() {
                        [] => i64::from(*n),
                        [p] if *n == 0 => *p,
                        _ => return None,
                    };
                    if !r.month_days.is_empty()
                        || *weekday != local.weekday()
                        || n != nth_weekday(local)
                    {
                        return None;
                    }
                    out.same_weekday = true;
                }
            }
            Freq::Yearly => {
                out.every = RepeatUnit::Year;
                let same_month = r.months.is_empty() || r.months == [month];
                let same_day =
                    r.month_days.is_empty() || r.month_days == [day] && !r.months.is_empty();
                if !(same_month && same_day && r.weekdays.is_empty() && r.positions.is_empty()) {
                    return None;
                }
            }
            _ => return None,
        }
        Some(out)
    }
}

/// The second Tuesday is 2; the fifth of anything counts as the last, or there would be months without.
fn nth_weekday(date: DateTime) -> i64 {
    match (i64::from(date.day()) - 1) / 7 + 1 {
        5 => -1,
        n => n,
    }
}

fn midnight(date: DateTime) -> Timestamp {
    crate::invite::time::as_utc(date.date().at(0, 0, 0, 0))
}

#[derive(Default)]
struct LeftOut(BTreeSet<Timestamp>);

impl LeftOut {
    fn contains(&self, at: &Timestamp) -> bool {
        self.0.contains(at)
    }
}

/// All values of lines with this name.
fn moments(block: &Block, name: &str) -> impl Iterator<Item = Moment> {
    block
        .all(name)
        .flat_map(|l| {
            l.value.split(',').filter_map(|v| {
                // A period has its end after the slash.
                let value = v.split('/').next().unwrap_or_default();
                Moment::parse(&Line {
                    value: value.to_owned(),
                    ..l.clone()
                })
            })
        })
        .take(MAX_DATES)
        .collect::<Vec<_>>()
        .into_iter()
}

/// When to announce an event.
struct Alarm {
    /// Seconds before it begins, or ends.
    before: i64,
    from_end: bool,
}

/// Those that are ours to announce. A mail about it is sent by the server.
fn alarms(block: &Block) -> impl Iterator<Item = Alarm> {
    block
        .blocks("VALARM")
        .take(MAX_ALARMS)
        .filter(|a| is_ours(a))
        .filter_map(alarm)
}

fn is_ours(alarm: &Block) -> bool {
    alarm.value("ACTION").is_none_or(|a| {
        ["DISPLAY", "AUDIO"]
            .iter()
            .any(|ours| a.eq_ignore_ascii_case(ours))
    })
}

fn alarm(block: &Block) -> Option<Alarm> {
    let trigger = block.line("TRIGGER")?;
    let duration = parse_duration(&trigger.value)?;
    let before = -(duration
        .days
        .checked_mul(DAY)?
        .checked_add(duration.seconds)?);
    (-MAX_BEFORE..=MAX_BEFORE).contains(&before).then(|| Alarm {
        before,
        from_end: trigger
            .param("RELATED")
            .is_some_and(|r| r.eq_ignore_ascii_case("END")),
    })
}

/// In one line.
fn text(block: &Block, name: &str, longest: usize) -> String {
    let Some(line) = block.line(name) else {
        return String::new();
    };
    let text = clean_line(&line.text());
    crate::charset::truncate_str(&text, longest).to_owned()
}

fn long_text(block: &Block, name: &str) -> String {
    let Some(line) = block.line(name) else {
        return String::new();
    };
    crate::charset::truncate_str(&line.text(), MAX_TEXT).to_owned()
}

fn status(block: &Block) -> EventStatus {
    match block.value("STATUS") {
        Some(s) if s.eq_ignore_ascii_case("CANCELLED") => EventStatus::Cancelled,
        Some(s) if s.eq_ignore_ascii_case("TENTATIVE") => EventStatus::Tentative,
        _ => EventStatus::Confirmed,
    }
}

fn is_busy(block: &Block) -> bool {
    block
        .value("TRANSP")
        .is_none_or(|t| !t.eq_ignore_ascii_case("TRANSPARENT"))
}

/// Who has invited, and whether that was somebody else.
fn organizer(block: &Block, own: &[String]) -> (Option<Address>, bool) {
    // Without guests it is only the name of the owner.
    let organizer = block
        .line("ORGANIZER")
        .filter(|_| block.line("ATTENDEE").is_some())
        .and_then(person);
    let invited = organizer.as_ref().is_some_and(|o| !is_own(o, own));
    (organizer, invited)
}

fn my_response(block: &Block, own: &[String]) -> Option<InviteResponse> {
    block
        .all("ATTENDEE")
        .take(MAX_GUESTS)
        .find(|l| person(l).is_some_and(|a| is_own(&a, own)))
        .and_then(response)
}

/// Days from one date to another, both midnight UTC.
fn days(from: DateTime, to: DateTime) -> i64 {
    days_between(from.date(), to.date())
}
