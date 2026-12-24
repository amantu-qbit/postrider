//! Invitations: `text/calendar` with a `METHOD` (iTIP, RFC 5546).

pub(crate) mod rule;
pub(crate) mod time;

use crate::build::Calendar;
use crate::headers::address::clean_email;
use crate::headers::field::clean_line;
use crate::lines::{Line, escape, lines};
use jiff::tz::TimeZone;
use pr_types::api::{Invite, InviteAttendee, InviteResponse};
use pr_types::{Address, Timestamp};
use time::{Custom, Moment, Zone, Zones, parse_duration};

/// More than any real calendar has.
const MAX_LINES: usize = 200_000;
const MAX_ATTENDEES: usize = 2000;
const MAX_TITLE: usize = 1000;
const MAX_TEXT: usize = 64 << 10;
/// `VTIMEZONE` blocks in one calendar.
const MAX_ZONES: usize = 50;

/// Reads the first event of a calendar. `own` are the addresses of the user, to find the answer
/// given so far. `None` if there is no event in it.
///
/// `Invite::part` is left empty, since the text does not know where it came from. A cancelled event
/// has the method `CANCEL`, whether the calendar says so at the top or in the event.
pub fn parse_invite(ics: &str, own: &[String]) -> Option<Invite> {
    let calendar = VCalendar::parse(ics);
    let event = calendar.event()?;
    let zones = calendar.zones(TimeZone::system());
    let start = event.moment("DTSTART")?;

    let cancelled = event
        .value("STATUS")
        .is_some_and(|s| s.eq_ignore_ascii_case("CANCELLED"));
    let method = if cancelled {
        "CANCEL".to_owned()
    } else {
        calendar.method()
    };
    let attendees: Vec<InviteAttendee> = event
        .all("ATTENDEE")
        .filter_map(|l| {
            Some(InviteAttendee {
                address: person(l)?,
                response: response(l),
            })
        })
        .take(MAX_ATTENDEES)
        .collect();
    let mine = attendees.iter().find(|a| is_own(&a.address, own));
    let description = match method.as_str() {
        // What the other side has to say about it.
        "REPLY" | "COUNTER" | "DECLINECOUNTER" => event.long_text("COMMENT"),
        _ => None,
    };
    let title = event.text("SUMMARY").unwrap_or_default();
    Some(Invite {
        in_calendar: None,
        uid: event.value("UID").unwrap_or_default().trim().to_owned(),
        part: None,
        title: if title.is_empty() {
            "(No title)".to_owned()
        } else {
            title
        },
        start: zones.resolve(&start),
        end: event.end(&start, &zones),
        all_day: start.is_day(),
        location: event.text("LOCATION"),
        description: description.or_else(|| event.long_text("DESCRIPTION")),
        organizer: event.line("ORGANIZER").and_then(person),
        recurrence: event.recurrence(&start),
        my_response: mine.and_then(|a| a.response).filter(|_| method != "REPLY"),
        attendees,
        method,
    })
}

/// What the user answers to an invitation.
#[derive(Debug, Clone, Copy)]
pub struct InviteAnswer<'a> {
    /// Whether the user takes part.
    pub response: InviteResponse,
    /// A few words for the organizer.
    pub comment: Option<&'a str>,
    /// The addresses of the user. The answer is given by the first one that was invited.
    pub own: &'a [String],
    /// The name of the user, and the address that is used if none of the others was invited, as with
    /// an invitation to a mailing list.
    pub me: &'a Address,
    /// Lets the organizer's calendar see which of several answers is the last.
    pub now: Timestamp,
}

/// An answer to an invitation, ready to be sent.
#[derive(Debug, Clone, PartialEq)]
pub struct InviteReply {
    /// The invited address, which has to be the sender: the organizer looks for it in the list. The
    /// name is that of the user, whatever the organizer calls them. Otherwise anybody could put
    /// words into their mouth: `"I agree to pay" has accepted this invitation.`
    pub from: Address,
    /// The organizer.
    pub to: Address,
    /// Such as `Accepted: Lunch`.
    pub subject: String,
    /// For people without a calendar.
    pub text: String,
    /// The same for programs, as [`Content::calendar`](crate::Content::calendar).
    pub calendar: Calendar,
}

/// Builds the answer to an invitation (RFC 5546, 3.2.3). `None` if there is nobody to send it to.
pub fn reply_to_invite(ics: &str, answer: &InviteAnswer<'_>) -> Option<InviteReply> {
    let calendar = VCalendar::parse(ics);
    let event = calendar.event()?;
    let start = event.moment("DTSTART")?;
    let organizer = event.line("ORGANIZER")?;
    let to = person(organizer)?;
    let (partstat, verb, word) = match answer.response {
        InviteResponse::Accepted => ("ACCEPTED", "accepted", "Accepted"),
        InviteResponse::Tentative => ("TENTATIVE", "tentatively accepted", "Tentative"),
        InviteResponse::Declined => ("DECLINED", "declined", "Declined"),
    };

    let invited = event
        .all("ATTENDEE")
        .find(|l| person(l).is_some_and(|a| is_own(&a, answer.own)));
    let from = Address {
        name: answer.me.name.clone(),
        email: invited
            .and_then(person)
            .map_or_else(|| answer.me.email.clone(), |a| a.email),
    };
    // The address as the organizer wrote it.
    let value = invited.map_or_else(
        || format!("mailto:{}", answer.me.email),
        |l| l.value.clone(),
    );
    let mut attendee = Line::new("ATTENDEE", value).with("PARTSTAT", partstat);
    if let Some(name) = &from.name {
        attendee = attendee.with("CN", name);
    }
    let comment = answer.comment.map(str::trim).filter(|c| !c.is_empty());

    let mut out = String::new();
    let mut put = |line: Line| line.write(&mut out);
    put(Line::new("BEGIN", "VCALENDAR"));
    // Has to be there, and is nobody's business.
    put(Line::new("PRODID", "-//Calendar//Reply//EN"));
    put(Line::new("VERSION", "2.0"));
    put(Line::new("METHOD", "REPLY"));
    for zone in calendar.blocks_used_by(event) {
        zone.iter().cloned().for_each(&mut put);
    }
    put(Line::new("BEGIN", "VEVENT"));
    put(Line::new("DTSTAMP", utc(answer.now)));
    for name in [
        "UID",
        "RECURRENCE-ID",
        "SEQUENCE",
        "DTSTART",
        "DTEND",
        "DURATION",
        "SUMMARY",
    ] {
        if let Some(line) = event.line(name) {
            put(line.clone());
        }
    }
    let plain = Line {
        params: Vec::new(),
        ..organizer.clone()
    };
    put(match organizer.param("CN") {
        Some(name) => plain.with("CN", name),
        None => plain,
    });
    put(attendee);
    if let Some(comment) = comment {
        put(Line::new("COMMENT", escape(comment)));
    }
    put(Line::new("END", "VEVENT"));
    put(Line::new("END", "VCALENDAR"));

    let title = event
        .text("SUMMARY")
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "(No title)".to_owned());
    let who = from.name.as_deref().unwrap_or(&from.email);
    let when = if start.is_day() {
        start.local.strftime("%a, %b %-d, %Y")
    } else {
        start.local.strftime("%a, %b %-d, %Y, %H:%M")
    };
    let mut text = format!("{who} has {verb} this invitation.\n\n{title}\n{when}");
    match &start.zone {
        Zone::Utc => text.push_str(" (UTC)"),
        Zone::Named(zone) => text.push_str(&format!(" ({})", clean_line(zone))),
        Zone::Day | Zone::Floating => {}
    }
    text.push('\n');
    if let Some(comment) = comment {
        text.push_str(&format!("\n{comment}\n"));
    }
    Some(InviteReply {
        from,
        to,
        subject: format!("{word}: {title}"),
        text,
        calendar: Calendar {
            method: "REPLY".to_owned(),
            ics: out,
        },
    })
}

/// The lines between `BEGIN` and `END`, without blocks further inside.
#[derive(Default)]
struct Event {
    lines: Vec<Line>,
}

impl Event {
    fn line(&self, name: &str) -> Option<&Line> {
        self.lines.iter().find(|l| l.name == name)
    }

    fn all(&self, name: &str) -> impl Iterator<Item = &Line> {
        self.lines.iter().filter(move |l| l.name == name)
    }

    fn value(&self, name: &str) -> Option<&str> {
        self.line(name).map(|l| l.value.as_str())
    }

    fn moment(&self, name: &str) -> Option<Moment> {
        self.line(name).and_then(Moment::parse)
    }

    /// In one line. `None` if it is empty.
    fn text(&self, name: &str) -> Option<String> {
        let text = clean_line(&self.line(name)?.text());
        let text = crate::charset::truncate_str(&text, MAX_TITLE);
        (!text.is_empty()).then(|| text.to_owned())
    }

    fn long_text(&self, name: &str) -> Option<String> {
        let text = self.line(name)?.text();
        let text = crate::charset::truncate_str(text.trim(), MAX_TEXT);
        (!text.is_empty()).then(|| text.to_owned())
    }

    fn end(&self, start: &Moment, zones: &Zones) -> Option<Timestamp> {
        let duration = self.value("DURATION").and_then(parse_duration);
        let end = match (self.moment("DTEND"), duration) {
            (Some(end), _) => zones.resolve(&end),
            (None, Some(d)) => start.plus(d, zones)?,
            (None, None) => return None,
        };
        let begin = zones.resolve(start);
        // The end of a whole day is the day after the last one.
        let end = if start.is_day() {
            end.saturating_sub(86400).max(begin)
        } else {
            end
        };
        (end >= begin).then_some(end)
    }

    fn recurrence(&self, start: &Moment) -> Option<String> {
        if self.line("RECURRENCE-ID").is_some() {
            return Some("One event of a series".to_owned());
        }
        let rule = self
            .value("RRULE")
            .and_then(|r| rule::describe(r, start.local));
        rule.or_else(|| self.line("RDATE").map(|_| "On several dates".to_owned()))
    }
}

#[derive(Default)]
struct VCalendar {
    lines: Vec<Line>,
    events: Vec<Event>,
    zones: Vec<Custom>,
    /// The same as in `zones`, as they were sent.
    zone_blocks: Vec<Vec<Line>>,
}

impl VCalendar {
    fn parse(text: &str) -> Self {
        let mut out = Self::default();
        let mut path: Vec<String> = Vec::new();
        let mut event = Event::default();
        let mut zone = Custom::default();
        let mut block = Vec::new();
        let mut observance = Vec::new();
        // Calendars have no groups, so others would read such a line as something else than we do.
        let lines = lines(text).take(MAX_LINES);
        for mut line in lines.filter(|l| l.group.is_none()) {
            if matches!(line.name.as_str(), "BEGIN" | "END") {
                line.params.clear();
            }
            let in_zone = path.iter().any(|p| p == "VTIMEZONE");
            match line.name.as_str() {
                "BEGIN" => {
                    let name = line.value.trim().to_ascii_uppercase();
                    match name.as_str() {
                        "VEVENT" => event = Event::default(),
                        "VTIMEZONE" => (zone, block) = (Custom::default(), vec![line]),
                        _ if in_zone => {
                            observance.clear();
                            block.push(line);
                        }
                        _ => {}
                    }
                    // Deeper than any block that means something here.
                    if path.len() < 20 {
                        path.push(name);
                    }
                }
                "END" => {
                    let name = line.value.trim().to_ascii_uppercase();
                    if in_zone {
                        block.push(line);
                    }
                    match name.as_str() {
                        "VEVENT" => out.events.push(std::mem::take(&mut event)),
                        "VTIMEZONE" if out.zones.len() < MAX_ZONES => {
                            out.zones.push(std::mem::take(&mut zone));
                            out.zone_blocks.push(std::mem::take(&mut block));
                        }
                        "STANDARD" | "DAYLIGHT" if in_zone => zone.add(&observance),
                        _ => {}
                    }
                    // Also closes what somebody forgot to close.
                    if let Some(at) = path.iter().rposition(|p| *p == name) {
                        path.truncate(at);
                    }
                }
                _ if in_zone => {
                    if line.name == "TZID" {
                        line.value.trim().clone_into(&mut zone.id);
                    }
                    block.push(line.clone());
                    observance.push(line);
                }
                _ => match path.last().map(String::as_str) {
                    Some("VEVENT") => event.lines.push(line),
                    Some("VCALENDAR") | None => out.lines.push(line),
                    // An alarm, for example.
                    _ => {}
                },
            }
        }
        // Cut off before the end.
        if path.iter().any(|p| p == "VEVENT") {
            out.events.push(event);
        }
        out
    }

    fn method(&self) -> String {
        let method = self
            .lines
            .iter()
            .find(|l| l.name == "METHOD")
            .map(|l| l.value.trim().to_ascii_uppercase());
        method
            .filter(|m| !m.is_empty() && m.len() <= 20)
            .unwrap_or_else(|| "PUBLISH".to_owned())
    }

    /// The event itself rather than one of its exceptions.
    fn event(&self) -> Option<&Event> {
        let whole = self
            .events
            .iter()
            .find(|e| e.line("RECURRENCE-ID").is_none());
        whole.or_else(|| self.events.first())
    }

    fn zones(&self, here: TimeZone) -> Zones {
        Zones {
            custom: self.zones.clone(),
            here,
        }
    }

    fn blocks_used_by(&self, event: &Event) -> Vec<&Vec<Line>> {
        let is_used = |id: &str| {
            ["DTSTART", "DTEND", "RECURRENCE-ID"]
                .iter()
                .filter_map(|n| event.line(n)?.param("TZID"))
                .any(|used| used == id)
        };
        let mut seen: Vec<&str> = Vec::new();
        self.zones
            .iter()
            .zip(&self.zone_blocks)
            .filter(|(z, block)| is_used(&z.id) && is_complete(block))
            .filter(|(z, _)| {
                !seen.contains(&z.id.as_str()) && {
                    seen.push(&z.id);
                    true
                }
            })
            .map(|(_, block)| block)
            .collect()
    }
}

/// Whether every block in it is closed, so that it does not swallow what comes after it.
fn is_complete(block: &[Line]) -> bool {
    let mut open: Vec<&str> = Vec::new();
    for (i, line) in block.iter().enumerate() {
        match line.name.as_str() {
            "BEGIN" => open.push(line.value.trim()),
            "END" => {
                if !open
                    .pop()
                    .is_some_and(|name| name.eq_ignore_ascii_case(line.value.trim()))
                {
                    return false;
                }
                if open.is_empty() {
                    return i + 1 == block.len();
                }
            }
            _ => {}
        }
    }
    false
}

/// `ORGANIZER` or `ATTENDEE`.
pub(crate) fn person(line: &Line) -> Option<Address> {
    let value = line.value.trim();
    let at = value.to_ascii_lowercase().find("mailto:");
    let email = match at.and_then(|i| value.get(i + 7..)) {
        Some(email) => email,
        // Apple and Google write `EMAIL=` if the value is something of their own.
        None => line.param("EMAIL").unwrap_or(value),
    };
    let email = clean_email(email.split('?').next().unwrap_or_default());
    if !email.contains('@') {
        return None;
    }
    let name = line.param("CN").map(clean_line);
    // Many programs repeat the address as the name.
    let name = name.filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(&email));
    Some(Address::new(name.as_deref(), &email))
}

pub(crate) fn response(line: &Line) -> Option<InviteResponse> {
    match line.param("PARTSTAT")?.to_ascii_uppercase().as_str() {
        "ACCEPTED" => Some(InviteResponse::Accepted),
        "TENTATIVE" => Some(InviteResponse::Tentative),
        "DECLINED" => Some(InviteResponse::Declined),
        _ => None,
    }
}

pub(crate) fn is_own(address: &Address, own: &[String]) -> bool {
    own.iter().any(|o| o.eq_ignore_ascii_case(&address.email))
}

pub(crate) fn utc(at: Timestamp) -> String {
    let time = jiff::Timestamp::from_second(at)
        .unwrap_or_default()
        .to_zoned_datetime(TimeZone::UTC);
    time.strftime("%Y%m%dT%H%M%SZ").to_string()
}

#[cfg(test)]
mod tests;
