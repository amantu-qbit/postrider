//! Two changes of one event that nobody has seen together.

use super::CalendarFile;
use super::tree::{Block, Item, Prop};
use crate::invite::person;
use crate::invite::time::Moment;
use crate::lines::Line;
use pr_types::Timestamp;
use std::collections::{BTreeMap, BTreeSet};

/// What came of laying two changes over each other.
#[derive(Debug, Clone)]
pub enum Merged {
    /// Both of them are in it.
    Both(CalendarFile),
    /// They are about the same thing. Somebody has to choose.
    Clash,
}

/// Says nothing about the event, or is different whenever something has written it.
const FLEETING: [&str; 7] = [
    "DTSTAMP",
    "LAST-MODIFIED",
    "CREATED",
    "SEQUENCE",
    "X-MOZ-GENERATION",
    "X-MOZ-LASTACK",
    "X-LIC-ERROR",
];
/// These say together when it takes place. Half of each would be a time nobody has meant.
const WHEN: [&str; 6] = ["DTSTART", "DTEND", "DURATION", "RRULE", "RDATE", "EXRULE"];

impl CalendarFile {
    /// Lays what the user has done to `base` over what others have made of it.
    pub fn merge(base: &Self, mine: &Self, theirs: &Self) -> Merged {
        let (b, m, t) = (base.by_instance(), mine.by_instance(), theirs.by_instance());
        let mut out: Vec<Block> = Vec::new();
        // The series comes first, since `None` is less than any date.
        let all: BTreeSet<_> = b.keys().chain(m.keys()).chain(t.keys()).collect();
        for id in all {
            let (b, m, t) = (b.get(id), m.get(id), t.get(id));
            let result = if same(m, t) || same(m, b) {
                t.cloned()
            } else if same(t, b) {
                m.cloned()
            } else {
                match (b, m, t) {
                    (b, Some(m), Some(t)) => match merge(b, m, t) {
                        Some(block) => Some(block),
                        None => return Merged::Clash,
                    },
                    _ => return Merged::Clash,
                }
            };
            out.extend(result);
        }
        if out.is_empty() {
            return Merged::Clash;
        }
        let mut file = theirs.clone();
        file.root
            .items
            .retain(|i| !matches!(i, Item::Block(b) if b.name == "VEVENT"));
        for zone in mine.root.blocks("VTIMEZONE") {
            let id = zone.value("TZID");
            if !file.root.blocks("VTIMEZONE").any(|z| z.value("TZID") == id) {
                file.root.items.push(Item::Block(zone.clone()));
            }
        }
        file.root.items.extend(out.into_iter().map(Item::Block));
        Merged::Both(file)
    }

    /// Whether they say the same, apart from when they were written.
    pub fn says_the_same(&self, other: &Self) -> bool {
        let (a, b) = (self.by_instance(), other.by_instance());
        a.len() == b.len() && a.iter().all(|(id, block)| same(Some(block), b.get(id)))
    }

    fn by_instance(&self) -> BTreeMap<Option<Timestamp>, Block> {
        let zones = self.zones();
        let events = self.events().map(|e| {
            let id = e.line("RECURRENCE-ID").and_then(Moment::parse);
            (id.map(|id| zones.resolve(&id)), apart(e))
        });
        events.collect()
    }
}

/// One date in a line, so that two people can each leave out another one.
fn apart(block: &Block) -> Block {
    let mut out = Block::new(&block.name);
    for item in &block.items {
        match item {
            Item::Line(p) if p.line.name == "EXDATE" && p.line.value.contains(',') => {
                for value in p.line.value.split(',') {
                    let one = Line {
                        value: value.to_owned(),
                        ..p.line.clone()
                    };
                    out.items.push(Item::Line(one.into()));
                }
            }
            other => out.items.push(other.clone()),
        }
    }
    out
}

/// What can be changed by itself.
fn key(item: &Item) -> Option<String> {
    let line = match item {
        Item::Block(b) => return Some(format!("BEGIN {}", b.name)),
        Item::Line(p) => &p.line,
    };
    let name = line.name.as_str();
    if FLEETING.contains(&name) {
        return None;
    }
    Some(match name {
        _ if WHEN.contains(&name) => "WHEN".to_owned(),
        "ATTENDEE" => {
            let who = person(line).map_or_else(|| line.value.clone(), |a| a.email);
            format!("ATTENDEE {}", who.to_lowercase())
        }
        "EXDATE" => format!("EXDATE {}", line.value.trim()),
        name => name.to_owned(),
    })
}

fn groups(block: &Block) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for item in &block.items {
        if let Some(key) = key(item) {
            out.entry(key).or_default().push(plain(item));
        }
    }
    out.values_mut().for_each(|v| v.sort_unstable());
    out
}

/// In one form, whoever has written it.
fn plain(item: &Item) -> String {
    match item {
        Item::Line(p) => plain_line(p),
        Item::Block(b) => {
            let mut lines: Vec<String> = b
                .items
                .iter()
                // Servers give reminders names, and programs note there that they have been given.
                .filter(|i| {
                    !matches!(i, Item::Line(p) if p.line.name == "UID" || p.line.name == "ACKNOWLEDGED"
                        || p.line.name.starts_with("X-"))
                })
                .map(plain)
                .collect();
            lines.sort_unstable();
            lines.join("\n")
        }
    }
}

fn plain_line(p: &Prop) -> String {
    let line = &p.line;
    let mut params: Vec<String> = line
        .params
        .iter()
        .map(|(n, v)| format!("{n}={v}"))
        .collect();
    params.sort_unstable();
    // `VALUE=DATE-TIME` is what is meant anyway.
    params.retain(|p| p != "VALUE=DATE-TIME");
    let text = if line.value.contains('\\') {
        line.text()
    } else {
        line.value.trim().to_owned()
    };
    format!("{};{}:{text}", line.name, params.join(";"))
}

fn same(a: Option<&Block>, b: Option<&Block>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => groups(a) == groups(b),
        _ => false,
    }
}

/// `None` if both have changed the same thing in different ways.
fn merge(base: Option<&Block>, mine: &Block, theirs: &Block) -> Option<Block> {
    let nothing = BTreeMap::new();
    let b = base.map_or(nothing, groups);
    let (m, t) = (groups(mine), groups(theirs));
    let mut from_me = BTreeSet::new();
    for key in b.keys().chain(m.keys()).chain(t.keys()) {
        let (b, m, t) = (b.get(key), m.get(key), t.get(key));
        if m == t || m == b {
            continue;
        }
        if t != b {
            return None;
        }
        from_me.insert(key.clone());
    }
    let is_mine = |i: &Item| key(i).is_some_and(|k| from_me.contains(&k));
    let mut out = theirs.clone();
    out.items.retain(|i| !is_mine(i));
    for item in mine.items.iter().filter(|i| is_mine(i)) {
        match item {
            Item::Line(p) => {
                let at = out.items.iter().position(|i| matches!(i, Item::Block(_)));
                let at = at.unwrap_or(out.items.len());
                out.items.insert(at, Item::Line(p.clone()));
            }
            Item::Block(_) => out.items.push(item.clone()),
        }
    }
    let sequence = |b: &Block| b.value("SEQUENCE").and_then(|s| s.parse::<u32>().ok());
    if let Some(n) = sequence(mine).max(sequence(theirs)) {
        out.set(Line::new("SEQUENCE", n.to_string()));
    }
    Some(out)
}
