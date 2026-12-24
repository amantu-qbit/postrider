//! iCalendar text as nested blocks of lines, so that what is not changed is written as it came.

use crate::lines::{self, Line};

/// `VCALENDAR` contains `VEVENT` contains `VALARM`. What is deeper than this is not a calendar.
const MAX_DEPTH: usize = 8;
const MAX_LINES: usize = 50_000;

/// What is between `BEGIN` and `END`.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Block {
    /// Upper-case.
    pub name: String,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Item {
    Line(Prop),
    Block(Block),
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Prop {
    pub line: Line,
    /// The line as it came, without folds. Reading and writing it could change details that matter to
    /// somebody else.
    raw: Option<String>,
}

impl From<Line> for Prop {
    fn from(line: Line) -> Self {
        Self { line, raw: None }
    }
}

impl Block {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            items: Vec::new(),
        }
    }

    /// The first `VCALENDAR` in a text. `None` if there is none, or if it is damaged: a file of which we
    /// have understood only a part must not be written back.
    pub fn parse(text: &str) -> Option<Self> {
        let mut open: Vec<Self> = Vec::new();
        let mut raw = text
            .trim_start_matches('\u{feff}')
            .split('\n')
            .map(|l| l.strip_suffix('\r').unwrap_or(l))
            .take(MAX_LINES)
            .peekable();
        while let Some(first) = raw.next() {
            let mut whole = first.to_owned();
            while let Some(more) = raw.next_if(|l| l.starts_with([' ', '\t'])) {
                whole.push_str(more.get(1..).unwrap_or_default());
            }
            let Some(line) = lines::lines(&whole).next() else {
                continue;
            };
            let kind = line.value.trim().to_ascii_uppercase();
            match line.name.as_str() {
                "BEGIN" if open.is_empty() && kind != "VCALENDAR" => {}
                "BEGIN" if open.len() >= MAX_DEPTH => return None,
                "BEGIN" => open.push(Self::new(&kind)),
                "END" => {
                    let Some(done) = open.pop() else { continue };
                    if done.name != kind {
                        return None;
                    }
                    match open.last_mut() {
                        Some(outer) => outer.items.push(Item::Block(done)),
                        None => return Some(done),
                    }
                }
                _ => {
                    if let Some(block) = open.last_mut() {
                        whole.retain(|c| !c.is_control() || c == '\t');
                        block.items.push(Item::Line(Prop {
                            line,
                            raw: Some(whole),
                        }));
                    }
                }
            }
        }
        None
    }

    pub fn write(&self, out: &mut String) {
        lines::fold(&format!("BEGIN:{}", self.name), out);
        for item in &self.items {
            match item {
                Item::Line(Prop { raw: Some(raw), .. }) => lines::fold(raw, out),
                Item::Line(Prop { line, .. }) => line.write(out),
                Item::Block(b) => b.write(out),
            }
        }
        lines::fold(&format!("END:{}", self.name), out);
    }

    pub fn props(&self) -> impl Iterator<Item = &Prop> {
        self.items.iter().filter_map(|i| match i {
            Item::Line(p) => Some(p),
            Item::Block(_) => None,
        })
    }
    pub fn all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Line> {
        self.props()
            .map(|p| &p.line)
            // Calendars have no groups, so others would read such a line as something else than we do.
            .filter(move |l| l.name == name && l.group.is_none())
    }
    pub fn line(&self, name: &str) -> Option<&Line> {
        self.props()
            .map(|p| &p.line)
            .find(|l| l.name == name && l.group.is_none())
    }
    pub fn value(&self, name: &str) -> Option<&str> {
        self.line(name).map(|l| l.value.trim())
    }
    pub fn blocks<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Block> {
        self.items.iter().filter_map(move |i| match i {
            Item::Block(b) if b.name == name => Some(b),
            _ => None,
        })
    }
    pub fn blocks_mut<'a>(&'a mut self, name: &'a str) -> impl Iterator<Item = &'a mut Block> {
        self.items.iter_mut().filter_map(move |i| match i {
            Item::Block(b) if b.name == name => Some(b),
            _ => None,
        })
    }

    pub fn push(&mut self, line: Line) {
        // Lines first and blocks after them, as everybody writes it.
        let at = self
            .items
            .iter()
            .position(|i| matches!(i, Item::Block(_)))
            .unwrap_or(self.items.len());
        self.items.insert(at, Item::Line(line.into()));
    }
    pub fn remove(&mut self, name: &str) {
        self.items
            .retain(|i| !matches!(i, Item::Line(p) if p.line.name == name));
    }
    /// Puts a line in the place of all with this name.
    pub fn set(&mut self, line: Line) {
        let is_it = |i: &Item| matches!(i, Item::Line(p) if p.line.name == line.name);
        let Some(at) = self.items.iter().position(is_it) else {
            return self.push(line);
        };
        self.remove(&line.name.clone());
        self.items.insert(at, Item::Line(line.into()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_not_changed_is_written_as_it_came() {
        let text = "BEGIN:VCALENDAR\r\nX-A;MEMBER=\"mailto:a@x\",\"mailto:b@x\":1^2\\;\r\n\
                    BEGIN:VEVENT\r\nUID:1\r\nX-ODD;;a=b:c\r\nBEGIN:X-THING\r\nA:1\r\nEND:X-THING\r\n\
                    END:VEVENT\r\nEND:VCALENDAR\r\n";
        let mut out = String::new();
        Block::parse(text).unwrap().write(&mut out);
        assert_eq!(out, text);
    }

    #[test]
    fn half_a_calendar_is_none() {
        for text in [
            "",
            "BEGIN:VEVENT\nEND:VEVENT",
            "BEGIN:VCALENDAR\nBEGIN:VEVENT\nEND:VCALENDAR",
            "BEGIN:VCALENDAR\nBEGIN:VEVENT\n",
            &"BEGIN:VCALENDAR\n".repeat(100_000),
        ] {
            assert!(Block::parse(text).is_none());
        }
    }
}
