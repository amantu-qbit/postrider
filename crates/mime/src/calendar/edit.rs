//! Changing events. What the user has not touched stays as it is, whoever has written it.

use super::recur::{Rule, shift};
use super::tree::{Block, Item};
use super::{Alarm, CalendarFile, DAY, Details, alarm, days, is_ours, nth_weekday, zone};
use crate::invite::time::{Moment, Place, Zone, Zones, as_utc, known_zone};
use crate::invite::{is_own, person, response, utc};
use crate::lines::{Line, escape};
use jiff::civil::DateTime;
use jiff::tz::TimeZone;
use pr_types::api::{EventFields, InviteResponse, Repeat, RepeatRule, RepeatUnit};
use pr_types::{Error, Result, Timestamp};
use std::collections::BTreeSet;
use std::ops::ControlFlow;

const MAX_REMINDERS: usize = 10;
/// Nobody repeats something for longer than this, and what is longer costs time.
const MAX_COUNT: u32 = 10_000;

impl CalendarFile {
    /// A new event.
    pub fn create(
        uid: &str,
        fields: &EventFields,
        here: &TimeZone,
        now: Timestamp,
    ) -> Result<Self> {
        check(fields)?;
        let mut root = Block::new("VCALENDAR");
        root.push(Line::new("VERSION", "2.0"));
        root.push(Line::new("PRODID", "-//Postrider//Calendar//EN"));
        let mut event = Block::new("VEVENT");
        event.push(Line::new("UID", uid));
        event.push(Line::new("DTSTAMP", utc(now)));
        event.push(Line::new("CREATED", utc(now)));
        let place = zone_of(fields, None, here);
        let zones = Zones {
            custom: Vec::new(),
            here: here.clone(),
        };
        let start = moment(&zones, &place, fields.start, fields.all_day)?;
        set_times(&mut event, &start, fields, &zones)?;
        if let Repeat::Rule(rule) = &fields.repeat {
            event.push(Line::new("RRULE", write_rule(rule, &start, &zones)?));
        }
        // An empty event, so that everything in `fields` is a difference.
        let nothing = EventFields {
            title: String::new(),
            location: String::new(),
            description: String::new(),
            url: String::new(),
            reminders: Vec::new(),
            busy: true,
            private: false,
            ..fields.clone()
        };
        set_words(&mut event, &nothing, fields);
        root.items.push(Item::Block(event));
        let mut out = Self {
            root,
            here: here.clone(),
        };
        out.add_zone(&start);
        Ok(out)
    }

    /// Changes one of a series (`all: false`) or everything. `new` is compared with what
    /// [`details`](Self::details) says about `instance`, and only what is different is written. When all are
    /// changed, they move by as much as this one does.
    pub fn change(
        &mut self,
        instance: Option<Timestamp>,
        all: bool,
        new: &EventFields,
        now: Timestamp,
    ) -> Result<()> {
        check(new)?;
        let gone = || Error::not_found("This event no longer exists");
        let old = self.details(instance, &[]).ok_or_else(gone)?.fields;
        let zones = self.zones();
        if !all && instance.is_some() {
            if old.repeat != new.repeat {
                return Err(Error::invalid(
                    "How often an event repeats can only be changed for all of them",
                ));
            }
            return self.change_one(instance.ok_or_else(gone)?, &old, new, now, &zones);
        }
        self.change_all(&old, new, now, &zones)
    }

    fn change_one(
        &mut self,
        instance: Timestamp,
        old: &EventFields,
        new: &EventFields,
        now: Timestamp,
        zones: &Zones,
    ) -> Result<()> {
        let mut added = None;
        let block = self.single(instance, zones)?;
        if is_moved(old, new) {
            let start = start_of(block)?;
            let place = zone_of(new, Some(&start.zone), &zones.here);
            let start = moment(zones, &place, new.start, new.all_day)?;
            set_times(block, &start, new, zones)?;
            bump(block);
            added = Some(start);
        }
        set_words(block, old, new);
        stamp(block, now);
        if let Some(start) = added {
            self.add_zone(&start);
        }
        Ok(())
    }

    fn change_all(
        &mut self,
        old: &EventFields,
        new: &EventFields,
        now: Timestamp,
        zones: &Zones,
    ) -> Result<()> {
        let repeat_changed = old.repeat != new.repeat;
        let Some(master) = self
            .events_mut()
            .find(|b| b.line("RECURRENCE-ID").is_none())
        else {
            // Of a series we may have been invited to a few only.
            return Err(Error::unsupported(
                "Only single events of this series are in the calendar, so they can only be changed one by one",
            ));
        };
        let first = start_of(master)?;
        let moved = is_moved(old, new);
        let mut start = first.clone();
        if moved {
            let place = zone_of(new, Some(&first.zone), &zones.here);
            // Clocks go by local time: at nine stays at nine, also after they are changed.
            let from = moment(zones, &first.zone, old.start, old.all_day)?;
            let to = moment(zones, &place, new.start, new.all_day)?;
            let by = as_utc(to.local) - as_utc(from.local);
            let carry = |m: &Moment| -> Option<Moment> {
                let there = if m.zone == first.zone || m.is_day() {
                    m.local
                } else {
                    zones.place(&first.zone).wall(zones.resolve(m))?
                };
                let local = if new.all_day {
                    // Only the days count, and the time that is left over does not.
                    let by = days(from.local, to.local) * DAY;
                    shift(there, by)?.date().at(0, 0, 0, 0)
                } else if old.all_day {
                    shift(there.date().at(0, 0, 0, 0), by)?
                } else {
                    shift(there, by)?
                };
                Some(Moment {
                    local,
                    zone: to.zone.clone(),
                })
            };
            let far = || Error::invalid("This date is too far away");
            start = carry(&first).ok_or_else(far)?;
            let by_days = days(first.local, start.local);
            if by_days != 0 && !repeat_changed && matches!(old.repeat, Repeat::Other { .. }) {
                return Err(Error::unsupported(
                    "This series repeats in a way that cannot be moved to other days here. Move a single event, or change the series where it was made",
                ));
            }
            for block in self.events_mut() {
                let is_master = block.line("RECURRENCE-ID").is_none();
                for name in ["EXDATE", "RDATE", "RECURRENCE-ID"] {
                    carry_dates(block, name, &carry);
                }
                if is_master {
                    set_times(block, &start, new, zones)?;
                    if let (Repeat::Rule(rule), false) = (&new.repeat, repeat_changed) {
                        let mut rule = rule.clone();
                        for d in &mut rule.weekdays {
                            let moved = (i64::from(*d) - 1 + by_days).rem_euclid(7) + 1;
                            *d = u8::try_from(moved).unwrap_or(*d);
                        }
                        // One on the 28th is as much the fourth as the last.
                        block.set(Line::new("RRULE", write_rule(&rule, &start, zones)?));
                    }
                } else if old.all_day != new.all_day {
                    // How it was moved by itself has no meaning any more.
                    let id = block.line("RECURRENCE-ID").and_then(Moment::parse);
                    set_times(block, &id.ok_or_else(far)?, new, zones)?;
                } else {
                    // One that was moved by itself goes along by as much.
                    for name in ["DTSTART", "DTEND"] {
                        carry_dates(block, name, &carry);
                    }
                }
                bump(block);
            }
        }
        if repeat_changed {
            self.set_repeat(&new.repeat, &start, new, zones)?;
        }
        for block in self.events_mut() {
            // Where one of them says something else than the series, that stays.
            let is_same = block.line("RECURRENCE-ID").is_none();
            set_words_if(block, old, new, is_same);
            stamp(block, now);
        }
        self.add_zone(&start);
        Ok(())
    }

    fn set_repeat(
        &mut self,
        repeat: &Repeat,
        start: &Moment,
        new: &EventFields,
        zones: &Zones,
    ) -> Result<()> {
        let rule = match repeat {
            Repeat::Rule(rule) => Some(write_rule(rule, start, zones)?),
            Repeat::Never => None,
            // Words cannot be read back.
            Repeat::Other { .. } => return Ok(()),
        };
        let place = zones.place(&start.zone);
        let parsed = rule.as_deref().and_then(Rule::parse);
        let takes_place = |at: Timestamp| {
            let Some(rule) = &parsed else { return false };
            let mut found = false;
            let from = place.wall(at.saturating_sub(DAY)).unwrap_or(start.local);
            rule.run(
                start.local,
                from,
                &mut super::recur::Budget(200_000),
                |d| place.at(d),
                |d| {
                    let date = place.at(d);
                    found |= date == at;
                    if date >= at {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                },
            );
            found
        };
        // What was changed about a date that is none any more goes with it.
        self.root.items.retain(|i| match i {
            Item::Block(b) if b.name == "VEVENT" => b
                .line("RECURRENCE-ID")
                .and_then(Moment::parse)
                .is_none_or(|id| takes_place(zones.resolve(&id))),
            _ => true,
        });
        for block in self.events_mut() {
            if block.line("RECURRENCE-ID").is_some() {
                continue;
            }
            for name in ["RRULE", "RDATE", "EXRULE"] {
                block.remove(name);
            }
            match &rule {
                Some(rule) => block.push(Line::new("RRULE", rule.clone())),
                None => {
                    // The one that the user was looking at stays.
                    block.remove("EXDATE");
                    let start = moment(zones, &start.zone, new.start, new.all_day)?;
                    set_times(block, &start, new, zones)?;
                }
            }
            bump(block);
        }
        Ok(())
    }

    /// Leaves one of a series out. `false` if nothing remains then, and the event has to be deleted.
    pub fn remove_one(&mut self, instance: Timestamp, now: Timestamp) -> Result<bool> {
        let zones = self.zones();
        self.root.items.retain(|i| match i {
            Item::Block(b) if b.name == "VEVENT" => b
                .line("RECURRENCE-ID")
                .and_then(Moment::parse)
                .is_none_or(|id| zones.resolve(&id) != instance),
            _ => true,
        });
        let mut remains = false;
        for block in self.events_mut() {
            remains = true;
            if block.line("RECURRENCE-ID").is_none() {
                let start = start_of(block)?;
                let id = moment(&zones, &start.zone, instance, start.is_day())?;
                block.push(line("EXDATE", &id));
                bump(block);
                stamp(block, now);
            }
        }
        if !remains {
            return Ok(false);
        }
        // Looking for any that is left. A series without an end always has one.
        let series = self.series();
        if !series.changed.is_empty() {
            return Ok(true);
        }
        let Some(master) = series.master else {
            return Ok(false);
        };
        let left_out = series.left_out(master);
        let mut any = false;
        let mut budget = super::recur::Budget(200_000);
        series.dates(master, Timestamp::MIN / 4, &mut budget, |at| {
            any = !left_out.contains(&at);
            if any {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        Ok(any || budget.is_spent())
    }

    /// Writes down the user's answer to an invitation. The answer itself goes out by mail, so the server
    /// is told not to send another one (RFC 6638, 7.1). `false` if the user is not among the guests.
    pub fn answer(&mut self, own: &[String], answer: InviteResponse, now: Timestamp) -> bool {
        let partstat = match answer {
            InviteResponse::Accepted => "ACCEPTED",
            InviteResponse::Tentative => "TENTATIVE",
            InviteResponse::Declined => "DECLINED",
        };
        let mut found = false;
        for block in self.events_mut() {
            let mut is_guest = false;
            for item in &mut block.items {
                let Item::Line(p) = item else { continue };
                if p.line.name != "ATTENDEE" || !person(&p.line).is_some_and(|a| is_own(&a, own)) {
                    continue;
                }
                is_guest = true;
                if response(&p.line) != Some(answer) {
                    let mut line = p.line.clone();
                    line.params.retain(|(n, _)| n != "PARTSTAT" && n != "RSVP");
                    *p = line.with("PARTSTAT", partstat).into();
                }
            }
            if !is_guest {
                continue;
            }
            found = true;
            if let Some(organizer) = block.line("ORGANIZER").cloned() {
                let mut line = organizer;
                line.params.retain(|(n, _)| n != "SCHEDULE-AGENT");
                block.set(line.with("SCHEDULE-AGENT", "CLIENT"));
            }
            stamp(block, now);
        }
        found
    }

    /// An invitation as it is put into a calendar: one event, and nothing that is only for mail. `None`
    /// if the text has no event with a name.
    pub fn from_invitation(text: &str, here: TimeZone) -> Option<Self> {
        let mut file = Self::parse(text, here)?;
        let uid = file.uid();
        if uid.is_empty() {
            return None;
        }
        file.root.remove("METHOD");
        file.root.items.retain(
            |i| !matches!(i, Item::Block(b) if b.name == "VEVENT" && b.value("UID") != Some(&uid)),
        );
        Some(file)
    }

    /// What an invitation says about an event that is in the calendar already: single events take their
    /// places in the series, and a newer version of the whole takes that of the old one. An older one, and
    /// one from somebody else than the organizer, changes nothing.
    pub fn take_over(&mut self, other: &Self) {
        let zones = self.zones();
        let theirs = other.zones();
        if !is_of_same_organizer(self.first(), other.first()) {
            return;
        }
        self.take_over_series(other);
        for block in other.root.blocks("VEVENT") {
            let Some(id) = block.line("RECURRENCE-ID").and_then(Moment::parse) else {
                continue;
            };
            let at = theirs.resolve(&id);
            let is_old = self.events().any(|own| {
                let id = own.line("RECURRENCE-ID").and_then(Moment::parse);
                id.is_some_and(|id| zones.resolve(&id) == at) && sequence(own) > sequence(block)
            });
            if is_old {
                continue;
            }
            self.root.items.retain(|i| match i {
                Item::Block(b) if b.name == "VEVENT" => b
                    .line("RECURRENCE-ID")
                    .and_then(Moment::parse)
                    .is_none_or(|own| zones.resolve(&own) != at),
                _ => true,
            });
            self.root.items.push(Item::Block(block.clone()));
        }
        for zone in other.root.blocks("VTIMEZONE") {
            let id = zone.value("TZID");
            if !self.root.blocks("VTIMEZONE").any(|z| z.value("TZID") == id) {
                self.root.items.insert(0, Item::Block(zone.clone()));
            }
        }
    }

    fn take_over_series(&mut self, other: &Self) {
        let is_whole = |b: &&Block| b.line("RECURRENCE-ID").is_none();
        let Some(new) = other.events().find(is_whole) else {
            return;
        };
        let own = self.events().find(is_whole);
        if own.is_some_and(|own| sequence(own) >= sequence(new)) {
            return;
        }
        let mut new = new.clone();
        if let Some(own) = own {
            // When to be reminded is for the user to say.
            new.items
                .retain(|i| !matches!(i, Item::Block(b) if b.name == "VALARM"));
            let alarms = own.blocks("VALARM").cloned().map(Item::Block);
            new.items.extend(alarms);
        }
        // With other dates, what was different on one of the old ones has no place any more.
        let dates = |b: &Block| {
            ["DTSTART", "RRULE", "RDATE"].map(|n| b.all(n).cloned().collect::<Vec<_>>())
        };
        let same_dates = own.is_none_or(|own| dates(own) == dates(&new));
        self.root.items.retain(|i| match i {
            Item::Block(b) if b.name == "VEVENT" => same_dates && b.line("RECURRENCE-ID").is_some(),
            _ => true,
        });
        let at = self
            .root
            .items
            .iter()
            .position(|i| matches!(i, Item::Block(b) if b.name == "VEVENT"))
            .unwrap_or(self.root.items.len());
        self.root.items.insert(at, Item::Block(new));
    }

    /// Gives the event another name, for a copy that is to be independent of the original.
    pub fn rename(&mut self, uid: &str) {
        for block in self.events_mut() {
            block.set(Line::new("UID", uid));
        }
    }

    fn events_mut(&mut self) -> impl Iterator<Item = &mut Block> {
        let uid = self.uid();
        self.root
            .blocks_mut("VEVENT")
            .filter(move |b| b.value("UID").is_none_or(|u| u == uid))
    }

    /// The block for one of a series. If there is none yet, it is what the series says for that date.
    fn single(&mut self, instance: Timestamp, zones: &Zones) -> Result<&mut Block> {
        let gone = || Error::not_found("This event no longer exists");
        let is_it = |b: &Block| {
            b.line("RECURRENCE-ID")
                .and_then(Moment::parse)
                .is_some_and(|id| zones.resolve(&id) == instance)
        };
        if !self.events().any(is_it) {
            let master = self
                .events()
                .find(|b| b.line("RECURRENCE-ID").is_none())
                .ok_or_else(gone)?;
            let details = self.details(Some(instance), &[]).ok_or_else(gone)?;
            let start = start_of(master)?;
            let id = moment(zones, &start.zone, instance, start.is_day())?;
            let mut one = master.clone();
            for name in ["RRULE", "RDATE", "EXDATE", "EXRULE"] {
                one.remove(name);
            }
            one.set(line("RECURRENCE-ID", &id));
            set_times(&mut one, &id, &details.fields, zones)?;
            let last = self
                .root
                .items
                .iter()
                .rposition(|i| matches!(i, Item::Block(b) if b.name == "VEVENT"));
            self.root
                .items
                .insert(last.map_or(0, |l| l + 1), Item::Block(one));
        }
        self.events_mut().find(|b| is_it(b)).ok_or_else(gone)
    }

    /// The rules for the time zone of an event have to come with it.
    pub(super) fn add_zone(&mut self, start: &Moment) {
        let Zone::Named(id) = &start.zone else { return };
        let is_there = self
            .root
            .blocks("VTIMEZONE")
            .any(|z| z.value("TZID") == Some(id));
        if is_there {
            return;
        }
        let rules = known_zone(id).and_then(|z| zone::describe(&z, start.local));
        if let Some(mut rules) = rules {
            // By the name that the event uses.
            rules.set(Line::new("TZID", id.clone()));
            let at = self
                .root
                .items
                .iter()
                .position(|i| matches!(i, Item::Block(_)))
                .unwrap_or(self.root.items.len());
            self.root.items.insert(at, Item::Block(rules));
        }
    }
}

impl Details {
    /// The same at another time.
    pub fn moved(&self, start: Timestamp, end: Timestamp, all_day: bool) -> EventFields {
        EventFields {
            start,
            end,
            all_day,
            ..self.fields.clone()
        }
    }
}

fn check(f: &EventFields) -> Result<()> {
    if f.end < f.start {
        return Err(Error::invalid("The event ends before it begins"));
    }
    if f.all_day && (f.start.rem_euclid(DAY) != 0 || f.end.rem_euclid(DAY) != 0) {
        return Err(Error::invalid("A whole day begins at midnight"));
    }
    // From 1900 to 2200, give or take.
    if !(-2_208_988_800..=7_258_118_400).contains(&f.start) || f.end - f.start > 3_700 * DAY {
        return Err(Error::invalid("This date is too far away"));
    }
    if f.reminders.len() > MAX_REMINDERS {
        return Err(Error::invalid("An event can have ten reminders at most"));
    }
    let url = f.url.trim();
    if !url.is_empty() && !url.starts_with("https://") && !url.starts_with("http://") {
        return Err(Error::invalid(
            "The address of a web page begins with https://",
        ));
    }
    Ok(())
}

fn is_moved(old: &EventFields, new: &EventFields) -> bool {
    let zone_changed = !new.all_day && new.zone.is_some() && old.zone != new.zone;
    (old.start, old.end, old.all_day) != (new.start, new.end, new.all_day) || zone_changed
}

fn start_of(block: &Block) -> Result<Moment> {
    block
        .line("DTSTART")
        .and_then(Moment::parse)
        .ok_or_else(|| Error::invalid("This event has no beginning"))
}

/// The zone to write an event in: the one it has, unless the user has chosen another one.
fn zone_of(new: &EventFields, own: Option<&Zone>, here: &TimeZone) -> Zone {
    if new.all_day {
        return Zone::Day;
    }
    let named = |id: &str| match id {
        "UTC" => Zone::Utc,
        id => Zone::Named(id.to_owned()),
    };
    let zones = Zones {
        custom: Vec::new(),
        here: here.clone(),
    };
    let asked = new.zone.as_deref().filter(|id| known_zone(id).is_some());
    match (own, asked) {
        (Some(own), None) if *own != Zone::Day => own.clone(),
        (Some(own), Some(id)) if zones.name(own).as_deref() == Some(id) => own.clone(),
        (_, Some(id)) => named(id),
        (_, None) => here.iana_name().map_or(Zone::Utc, named),
    }
}

/// What the clock shows at this time in this zone.
fn moment(zones: &Zones, zone: &Zone, at: Timestamp, all_day: bool) -> Result<Moment> {
    let zone = if all_day { &Zone::Day } else { zone };
    let zone = match zone {
        Zone::Day if !all_day => &Zone::Floating,
        z => z,
    };
    let place = match zone {
        Zone::Day => Place::Utc,
        z => zones.place(z),
    };
    let local = place
        .wall(at)
        .ok_or_else(|| Error::invalid("This date is too far away"))?;
    Ok(Moment {
        local,
        zone: zone.clone(),
    })
}

pub(super) fn line(name: &str, m: &Moment) -> Line {
    if m.is_day() {
        return Line::new(name, m.local.strftime("%Y%m%d").to_string()).with("VALUE", "DATE");
    }
    let time = m.local.strftime("%Y%m%dT%H%M%S").to_string();
    match &m.zone {
        Zone::Utc => Line::new(name, time + "Z"),
        Zone::Named(id) => Line::new(name, time).with("TZID", id),
        _ => Line::new(name, time),
    }
}

fn set_times(block: &mut Block, start: &Moment, new: &EventFields, zones: &Zones) -> Result<()> {
    let length = if new.all_day {
        // The day after the last one.
        new.end - new.start + DAY
    } else {
        new.end - new.start
    };
    let end = moment(
        zones,
        &start.zone,
        zones.resolve(start).saturating_add(length),
        start.is_day(),
    )?;
    block.set(line("DTSTART", start));
    block.remove("DURATION");
    block.set(line("DTEND", &end));
    Ok(())
}

/// Moves all dates in lines with this name.
fn carry_dates(block: &mut Block, name: &str, carry: &impl Fn(&Moment) -> Option<Moment>) {
    let mut out = Vec::new();
    for l in block.all(name) {
        for value in l.value.split(',') {
            let one = Line {
                value: value.split('/').next().unwrap_or_default().to_owned(),
                ..l.clone()
            };
            if let Some(moved) = Moment::parse(&one).as_ref().and_then(carry) {
                out.push(line(name, &moved));
            }
        }
    }
    if out.is_empty() {
        return;
    }
    block.remove(name);
    out.into_iter().for_each(|l| block.push(l));
}

fn set_words(block: &mut Block, old: &EventFields, new: &EventFields) {
    set_words_if(block, old, new, true);
}

/// Everything but the times. With `always: false` only where the block says the same as `old`.
fn set_words_if(block: &mut Block, old: &EventFields, new: &EventFields, always: bool) {
    for (name, old, new) in [
        ("SUMMARY", &old.title, &new.title),
        ("LOCATION", &old.location, &new.location),
        ("DESCRIPTION", &old.description, &new.description),
        ("URL", &old.url, &new.url),
    ] {
        let new = new.trim();
        if old.trim() == new {
            continue;
        }
        if !always && block.line(name).map_or_else(String::new, Line::text).trim() != old.trim() {
            continue;
        }
        match (name, new) {
            (_, "") => block.remove(name),
            ("URL", new) => block.set(Line::new(name, new)),
            (_, new) => block.set(Line::new(name, escape(new))),
        }
        if name == "DESCRIPTION" {
            // The same once more with formatting, which would go on saying what it said.
            block.remove("X-ALT-DESC");
        }
    }
    if old.busy != new.busy && (always || super::is_busy(block) == old.busy) {
        let value = if new.busy { "OPAQUE" } else { "TRANSPARENT" };
        block.set(Line::new("TRANSP", value));
        // Outlook goes by its own word.
        block.remove("X-MICROSOFT-CDO-BUSYSTATUS");
    }
    if old.private != new.private {
        let value = if new.private { "PRIVATE" } else { "PUBLIC" };
        block.set(Line::new("CLASS", value));
    }
    let (was, is): (BTreeSet<i32>, BTreeSet<i32>) = (
        old.reminders.iter().copied().collect(),
        new.reminders.iter().copied().collect(),
    );
    if was != is {
        set_reminders(block, &was, &is, new);
    }
}

fn set_reminders(block: &mut Block, was: &BTreeSet<i32>, is: &BTreeSet<i32>, new: &EventFields) {
    let minutes = |b: &Block| -> Option<i32> {
        let Alarm { before, from_end } = alarm(b).filter(|_| is_ours(b))?;
        i32::try_from(before.div_euclid(60))
            .ok()
            .filter(|_| !from_end)
    };
    block.items.retain(|i| match i {
        Item::Block(b) if b.name == "VALARM" => {
            minutes(b).is_none_or(|m| is.contains(&m) || !was.contains(&m))
        }
        _ => true,
    });
    let there: BTreeSet<i32> = block.blocks("VALARM").filter_map(minutes).collect();
    for m in is.difference(&there) {
        let mut one = Block::new("VALARM");
        one.push(Line::new("ACTION", "DISPLAY"));
        let title = if new.title.is_empty() {
            "Reminder"
        } else {
            &new.title
        };
        one.push(Line::new("DESCRIPTION", escape(title)));
        let sign = if *m > 0 { "-" } else { "" };
        one.push(Line::new(
            "TRIGGER",
            format!("{sign}PT{}M", m.unsigned_abs()),
        ));
        block.items.push(Item::Block(one));
    }
}

fn stamp(block: &mut Block, now: Timestamp) {
    block.set(Line::new("DTSTAMP", utc(now)));
    block.set(Line::new("LAST-MODIFIED", utc(now)));
}

/// Tells guests that the time is another one.
fn bump(block: &mut Block) {
    let n = sequence(block).saturating_add(1);
    block.set(Line::new("SEQUENCE", n.to_string()));
}

/// Goes up with every version that guests are told of.
fn sequence(block: &Block) -> u32 {
    let n = block.value("SEQUENCE").and_then(|s| s.parse().ok());
    n.unwrap_or(0)
}

/// Whoever knows the name of an event can send an invitation to it.
fn is_of_same_organizer(own: Option<&Block>, other: Option<&Block>) -> bool {
    let who = |b: Option<&Block>| Some(person(b?.line("ORGANIZER")?)?.email.to_lowercase());
    who(own) == who(other)
}

/// An `RRULE` for a series that begins at `start`.
pub(super) fn write_rule(rule: &RepeatRule, start: &Moment, zones: &Zones) -> Result<String> {
    if !(1..=999).contains(&rule.interval) || rule.weekdays.iter().any(|d| !(1..=7).contains(d)) {
        return Err(Error::invalid("This way of repeating is not possible"));
    }
    let name = |d: i8| {
        let names = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
        usize::try_from(d - 1)
            .ok()
            .and_then(|d| names.get(d).copied())
            .unwrap_or("MO")
    };
    let own = name(start.local.weekday().to_monday_one_offset());
    let mut out = String::from(match rule.every {
        RepeatUnit::Day => "FREQ=DAILY",
        RepeatUnit::Week => "FREQ=WEEKLY",
        RepeatUnit::Month => "FREQ=MONTHLY",
        RepeatUnit::Year => "FREQ=YEARLY",
    });
    if rule.interval > 1 {
        out.push_str(&format!(";INTERVAL={}", rule.interval));
    }
    match rule.every {
        RepeatUnit::Week if !rule.weekdays.is_empty() => {
            // The first one is on one of the days, or there would be one more than the rule says.
            let mut days: BTreeSet<i8> = rule
                .weekdays
                .iter()
                .filter_map(|d| i8::try_from(*d).ok())
                .collect();
            days.insert(start.local.weekday().to_monday_one_offset());
            let days: Vec<&str> = days.into_iter().map(name).collect();
            out.push_str(&format!(";BYDAY={}", days.join(",")));
        }
        RepeatUnit::Month if rule.same_weekday => {
            out.push_str(&format!(";BYDAY={}{own}", nth_weekday(start.local)));
        }
        _ => {}
    }
    match (rule.until, rule.count) {
        (Some(_), Some(_)) => {
            return Err(Error::invalid(
                "A series ends on a day or after a number of times, not both",
            ));
        }
        (Some(until), None) => {
            let day = Place::Utc
                .wall(until)
                .ok_or_else(|| Error::invalid("This date is too far away"))?;
            if day.date() < start.local.date() {
                return Err(Error::invalid("The series ends before it begins"));
            }
            let end = if start.is_day() {
                day.strftime("%Y%m%d").to_string()
            } else {
                let last = Moment {
                    local: end_of_day(day),
                    zone: start.zone.clone(),
                };
                match start.zone {
                    Zone::Floating => last.local.strftime("%Y%m%dT%H%M%S").to_string(),
                    _ => utc(zones.resolve(&last)),
                }
            };
            out.push_str(&format!(";UNTIL={end}"));
        }
        (None, Some(count)) => {
            if !(1..=MAX_COUNT).contains(&count) {
                return Err(Error::invalid("This way of repeating is not possible"));
            }
            out.push_str(&format!(";COUNT={count}"));
        }
        (None, None) => {}
    }
    Ok(out)
}

fn end_of_day(day: DateTime) -> DateTime {
    day.date().at(23, 59, 59, 0)
}
