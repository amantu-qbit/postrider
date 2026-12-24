//! Telling the user something while they look elsewhere.
//!
//! The settings, quiet hours and the lock decide here, and nowhere else, whether anything is said and how
//! much of it. What is said was written by strangers, and it is shown outside of the program among
//! messages of the system: so it is one line each, of limited length, without characters that nobody
//! sees or that change the order of others.

use crate::account::read;
use crate::session::Session;
use jiff::tz::TimeZone;
use pr_store::Woken;
use pr_types::api::{
    AppEvent, EventRef, NotificationMode, NotifyKind, OutboxItem, OutboxState, Settings,
};
use pr_types::{AccountId, Address, Category, MessageHeaders, ThreadId, Timestamp};
use std::collections::BTreeMap;

/// More than this no desktop shows.
const LONGEST_NAME: usize = 80;
const LONGEST_SUBJECT: usize = 120;
const LONGEST_TEXT: usize = 200;

/// What a notification can say about a message.
#[derive(Debug, Clone)]
pub(crate) struct Headline {
    /// When it was received.
    pub at: Timestamp,
    pub thread: ThreadId,
    pub from: Option<Address>,
    pub subject: String,
    /// Beginning of the text, if it is here.
    pub snippet: String,
}

impl Headline {
    /// Nothing that was inside an encryption is said here, although we may know it: many systems write down what
    /// they have announced, and nobody has encrypted that.
    pub fn new(thread: ThreadId, at: Timestamp, headers: &MessageHeaders) -> Self {
        let is_sealed =
            pr_store::says_nothing(&headers.subject) && read::is_protected(headers, &[]);
        Self {
            at,
            thread,
            from: headers.from.first().cloned(),
            subject: if is_sealed {
                "Encrypted message".into()
            } else {
                headers.subject.clone()
            },
            snippet: String::new(),
        }
    }
}

/// Whether the user wants to hear of new mail in this tab.
pub(crate) fn wants(settings: &Settings, tab: Category) -> bool {
    match settings.notifications {
        NotificationMode::All => true,
        // Without tabs, everything in the inbox is in the same place.
        NotificationMode::Primary => !settings.category_tabs || tab == Category::Primary,
        NotificationMode::Off => false,
    }
}

/// New mail, of which this is the newest, and how many others there are.
pub(crate) fn new_mail(s: &Session, account: AccountId, newest: &Headline, more: u32) {
    let title = newest
        .from
        .as_ref()
        .map_or_else(|| "Unknown sender".into(), name);
    let body = about(&newest.subject, &newest.snippet);
    say(
        s,
        NotifyKind::NewMail,
        (account, newest.thread),
        Words { title, body },
        more,
    );
}

/// Conversations have come back from being snoozed.
pub(crate) fn snoozes_ended(s: &Session, woken: Vec<Woken>) {
    let mut accounts: BTreeMap<AccountId, Vec<Woken>> = BTreeMap::new();
    for w in woken {
        accounts.entry(w.account_id).or_default().push(w);
    }
    for (account, all) in accounts {
        let more = u32::try_from(all.len().saturating_sub(1)).unwrap_or(u32::MAX);
        if let Some(w) = all.first() {
            let title = if w.from.email.is_empty() {
                "Snoozed mail".into()
            } else {
                name(&w.from)
            };
            let words = Words {
                title,
                body: about(&w.subject, &w.snippet),
            };
            say(
                s,
                NotifyKind::SnoozeEnded,
                (account, w.thread_id),
                words,
                more,
            );
        }
    }
}

/// A message could not be sent, or nobody knows whether it was. The user believes that it is on its way,
/// so this is said whatever the settings are.
pub(crate) fn send_failed(s: &Session, item: &OutboxItem) {
    let title = match item.state {
        OutboxState::Uncertain => "A message may not have been sent",
        OutboxState::Sent if !item.rejected.is_empty() => "A message did not reach everybody",
        _ => occasion(NotifyKind::SendFailed),
    };
    let reason = item.error.as_ref().map_or("", |e| &e.message);
    let words = Words {
        title: title.into(),
        body: about(&item.subject, reason),
    };
    say(
        s,
        NotifyKind::SendFailed,
        (item.account_id, item.thread_id),
        words,
        0,
    );
}

/// An event is about to begin.
pub(crate) fn remind(s: &Session, event: EventRef, title: &str, body: &str) {
    let settings = s.settings();
    let quiet = is_quiet(&settings, time_of_day(s.now(), TimeZone::system()));
    if !settings.event_reminders || quiet {
        return;
    }
    let may_tell = settings.notification_content && !s.is_shut();
    let title = Some(line(title, 100)).filter(|t| may_tell && !t.is_empty());
    s.send(AppEvent::Remind {
        event,
        title: title.unwrap_or_else(|| "An event is about to begin".into()),
        body: match may_tell {
            true => line(body, 160),
            false => String::new(),
        },
        sound: is_heard(&settings, quiet),
    });
}

/// All that is said if nobody else may read what the message is about.
fn occasion(kind: NotifyKind) -> &'static str {
    match kind {
        NotifyKind::NewMail => "New mail",
        NotifyKind::SnoozeEnded => "A conversation is back in your inbox",
        NotifyKind::SendFailed => "A message could not be sent",
    }
}

struct Words {
    title: String,
    body: String,
}

fn say(
    s: &Session,
    kind: NotifyKind,
    (account_id, thread_id): (AccountId, ThreadId),
    words: Words,
    more: u32,
) {
    let settings = s.settings();
    let quiet = is_quiet(&settings, time_of_day(s.now(), TimeZone::system()));
    if !is_said(&settings, kind, quiet) {
        return;
    }
    let may_tell = settings.notification_content && !s.is_shut();
    let nothing = || Words {
        title: occasion(kind).into(),
        body: String::new(),
    };
    let Words { title, body } = if may_tell { words } else { nothing() };
    s.send(AppEvent::Notify {
        kind,
        account_id,
        thread_id,
        title,
        body,
        more,
        sound: is_heard(&settings, quiet),
    });
}

fn is_said(settings: &Settings, kind: NotifyKind, quiet: bool) -> bool {
    kind == NotifyKind::SendFailed || settings.notifications != NotificationMode::Off && !quiet
}

/// Whether a notification may be heard as well.
fn is_heard(settings: &Settings, quiet: bool) -> bool {
    settings.notification_sound && !quiet
}

/// Minutes since midnight, as a clock on the wall shows them. When clocks are changed, quiet hours are
/// therefore an hour shorter or longer, but they begin and end when the user has said.
fn time_of_day(now: Timestamp, zone: TimeZone) -> u32 {
    let time = jiff::Timestamp::from_second(now)
        .unwrap_or_default()
        .to_zoned_datetime(zone)
        .time();
    u32::try_from(i32::from(time.hour()) * 60 + i32::from(time.minute())).unwrap_or(0)
}

fn is_quiet(settings: &Settings, now: u32) -> bool {
    let (from, until) = (settings.quiet_from, settings.quiet_until);
    if from <= until {
        (from..until).contains(&now)
    } else {
        now >= from || now < until
    }
}

// ── Words ──

/// Who it is. A name that pretends to be an address would be believed, so then it is the address.
fn name(who: &Address) -> String {
    let name = who
        .name
        .as_deref()
        .map(|n| line(n, LONGEST_NAME))
        .unwrap_or_default();
    let email = line(&who.email, LONGEST_NAME);
    match (
        name.is_empty() || name.contains(['@', '\u{ff20}', '\u{fe6b}']),
        email.is_empty(),
    ) {
        (true, false) => email,
        (false, _) => name,
        (true, true) => "Unknown sender".into(),
    }
}

fn about(subject: &str, text: &str) -> String {
    let mut out = line(subject, LONGEST_SUBJECT);
    if out.is_empty() {
        out.push_str("(no subject)");
    }
    let text = line(text, LONGEST_TEXT);
    if !text.is_empty() {
        out.push('\n');
        out.push_str(&text);
    }
    out
}

/// One line without anything invisible, and not longer than this.
fn line(text: &str, longest: usize) -> String {
    let mut out = String::new();
    let (mut length, mut gap) = (0, false);
    for c in text.chars() {
        if c.is_whitespace() || c.is_control() {
            gap = true;
            continue;
        }
        if is_invisible(c) {
            continue;
        }
        let space = gap && length > 0;
        gap = false;
        if length + usize::from(space) >= longest {
            out.push('\u{2026}');
            break;
        }
        if space {
            out.push(' ');
            length += 1;
        }
        out.push(c);
        length += 1;
    }
    out
}

/// Marks that turn the direction of text, and characters without a picture. Those that join letters and
/// emoji stay: some scripts cannot be read without them.
pub(crate) fn is_invisible(c: char) -> bool {
    matches!(c,
        '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}' | '\u{180e}'
        | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
        | '\u{3164}' | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quiet_between(from: u32, until: u32) -> Settings {
        Settings {
            quiet_from: from * 60,
            quiet_until: until * 60,
            ..Settings::default()
        }
    }

    #[test]
    fn quiet_hours_can_go_across_midnight() {
        let quiet = |s: &Settings, h: u32, m: u32| is_quiet(s, h * 60 + m);
        let night = quiet_between(22, 7);
        assert!(
            !quiet(&night, 21, 59)
                && quiet(&night, 22, 0)
                && quiet(&night, 23, 59)
                && quiet(&night, 0, 0)
        );
        assert!(quiet(&night, 6, 59) && !quiet(&night, 7, 0) && !quiet(&night, 12, 0));
        let nap = quiet_between(13, 15);
        assert!(
            !quiet(&nap, 12, 59)
                && quiet(&nap, 13, 0)
                && quiet(&nap, 14, 59)
                && !quiet(&nap, 15, 0)
        );
        // The same time twice switches them off, whatever time that is.
        for h in [0, 8, 23] {
            assert!((0..24).all(|now| !quiet(&quiet_between(h, h), now, 0)));
        }
        // Nobody can set this, but it has been read from somewhere.
        assert!(
            !is_quiet(&quiet_between(30, 7), 12 * 60) && !is_quiet(&quiet_between(9, 100), 8 * 60)
        );
    }

    /// The clock on the wall, minute after minute, beginning at this time.
    fn quiet_minutes(zone: &str, start: &str, settings: &Settings) -> u32 {
        let zone = TimeZone::get(zone).unwrap();
        let start = zone
            .to_timestamp(start.parse().unwrap())
            .unwrap()
            .as_second();
        let is_quiet_at = |m: &i64| is_quiet(settings, time_of_day(start + m * 60, zone.clone()));
        u32::try_from((0..24 * 60).filter(is_quiet_at).count()).unwrap()
    }

    #[test]
    fn quiet_hours_begin_and_end_with_the_clock_on_the_wall_when_it_is_changed() {
        let night = quiet_between(22, 7);
        // An ordinary night, and the ones in which an hour is missing or comes twice.
        assert_eq!(
            quiet_minutes("Europe/Berlin", "2026-12-23T12:00", &night),
            9 * 60
        );
        assert_eq!(
            quiet_minutes("Europe/Berlin", "2026-03-28T12:00", &night),
            8 * 60
        );
        assert_eq!(
            quiet_minutes("Europe/Berlin", "2026-10-24T12:00", &night),
            10 * 60
        );
        // The hour that is missing is the only quiet one, and half an hour is enough in some places.
        assert_eq!(
            quiet_minutes("Europe/Berlin", "2026-03-28T12:00", &quiet_between(2, 3)),
            0
        );
        assert_eq!(
            quiet_minutes(
                "Australia/Lord_Howe",
                "2026-04-04T12:00",
                &quiet_between(1, 2)
            ),
            90
        );
        // The end of the day is not midnight everywhere.
        let time = |zone, at| time_of_day(at, TimeZone::get(zone).unwrap());
        assert_eq!(
            (time("Asia/Kathmandu", 0), time("America/New_York", 0)),
            (5 * 60 + 30, 19 * 60)
        );
        assert_eq!((time("UTC", -60), time("UTC", i64::MAX)), (23 * 60 + 59, 0));
    }

    #[test]
    fn what_is_said_depends_on_mode_and_time_and_failed_sending_is_always_said() {
        let settings = |notifications| Settings {
            notifications,
            ..Settings::default()
        };
        for (mode, quiet, said) in [
            (NotificationMode::All, false, true),
            (NotificationMode::Primary, false, true),
            (NotificationMode::Off, false, false),
            (NotificationMode::All, true, false),
        ] {
            for kind in [NotifyKind::NewMail, NotifyKind::SnoozeEnded] {
                assert_eq!(
                    is_said(&settings(mode), kind, quiet),
                    said,
                    "{mode:?} {kind:?} {quiet}"
                );
            }
            assert!(is_said(&settings(mode), NotifyKind::SendFailed, quiet));
        }
        let loud = Settings {
            notification_sound: true,
            ..Settings::default()
        };
        let silent = Settings {
            notification_sound: false,
            ..Settings::default()
        };
        assert!(is_heard(&loud, false) && !is_heard(&loud, true) && !is_heard(&silent, false));
    }

    #[test]
    fn a_name_is_what_it_seems() {
        let who = |display: &str, email: &str| {
            name(&Address {
                name: Some(display.into()),
                email: email.into(),
            })
        };
        assert_eq!(who("Ann Example", "ann@example.org"), "Ann Example");
        assert_eq!(
            who("  Ann \r\n\t Example ", "ann@example.org"),
            "Ann Example"
        );
        assert_eq!(who("", "ann@example.org"), "ann@example.org");
        assert_eq!(
            who("\u{200b}\u{2060}", "ann@example.org"),
            "ann@example.org"
        );
        // Whoever has an address for a name wants to be taken for somebody else.
        assert_eq!(
            who("service@bank.example", "x@evil.example"),
            "x@evil.example"
        );
        assert_eq!(
            who("service\u{ff20}bank.example", "x@evil.example"),
            "x@evil.example"
        );
        assert_eq!(who("", ""), "Unknown sender");
        assert_eq!(name(&Address::default()), "Unknown sender");
        // Text in the other direction stays, but nobody can turn the direction of what follows.
        assert_eq!(
            who("\u{202e}\u{5d0}\u{5e0}\u{5d4}\u{2066}", "a@x.example"),
            "\u{5d0}\u{5e0}\u{5d4}"
        );
    }

    #[test]
    fn a_text_is_short_and_has_no_surprises() {
        assert_eq!(
            about("Trip", "Where to?\r\n\r\n  To the\tsea"),
            "Trip\nWhere to? To the sea"
        );
        assert_eq!(about(" \u{200b}\u{0}\u{7} ", ""), "(no subject)");
        // An emoji made of several people stays one.
        let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
        assert_eq!(line(family, 80), family);
        let long = "x".repeat(1_000_000);
        for (text, longest) in [
            (long.as_str(), 120),
            (&"a ".repeat(100_000), 121),
            (&"\u{1f468}".repeat(500), 80),
        ] {
            let out = line(text, longest);
            assert!(
                out.ends_with('\u{2026}') && out.chars().count() <= longest + 1,
                "{}",
                out.chars().count()
            );
        }
        assert_eq!(
            (line("abc", 3), line("abcd", 3), line("ab d", 3)),
            ("abc".into(), "abc\u{2026}".into(), "ab\u{2026}".into())
        );
        // Nobody writes a second line into the subject to be taken for the text.
        assert_eq!(about("Hi\nFrom the bank", "x").lines().count(), 2);
    }
}
