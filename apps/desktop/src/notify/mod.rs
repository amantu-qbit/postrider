//! Notifications of the desktop.
//!
//! The engine decides whether to notify and what to say. Here it is decided how: one notification
//! per account and occasion, replaced by the next one instead of piling up, with buttons for what
//! one does most with new mail.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use linux::Notifier;
#[cfg(target_os = "macos")]
pub use macos::Notifier;
#[cfg(windows)]
pub use windows::Notifier;

use crate::language::{fill, from_engine, say};
use pr_types::api::{AppEvent, EventRef, NotifyKind};
use pr_types::{AccountId, EventId, ThreadId};

/// No desktop shows more, and a mail with an endless subject must not get in the way.
const LONGEST_TITLE: usize = 120;
const LONGEST_BODY: usize = 400;

/// Where a notification belongs. The next one of the same place replaces it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    /// New mail must not hide that a message could not be sent, so each occasion has its own place.
    Account(AccountId, Occasion),
    /// An event is about to begin. Two that begin together are both of interest.
    Event(EventId),
    /// About the program itself.
    App,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Occasion {
    NewMail,
    SnoozeEnded,
    SendFailed,
}

/// What a click on a notification leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum About {
    Thread(ThreadId),
    Event(EventRef),
}

/// What is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub place: Place,
    pub title: String,
    pub body: String,
    pub sound: bool,
    /// A click opens it.
    pub about: Option<About>,
    /// Offer to archive the conversation and to mark it as read.
    pub buttons: bool,
}

/// What the user did with a notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reaction {
    Open {
        about: Option<About>,
        token: Option<String>,
    },
    Archive {
        account: AccountId,
        thread: ThreadId,
    },
    MarkRead {
        account: AccountId,
        thread: ThreadId,
    },
}

impl Note {
    /// `None` for every other event. While the app is `locked` nothing of the content is shown, and
    /// nothing can be done with it.
    pub fn from_event(event: &AppEvent, locked: bool) -> Option<Self> {
        if let AppEvent::Remind {
            event,
            title,
            body,
            sound,
        } = event
        {
            let (title, body) = match locked {
                true => (say("An event is about to begin").into(), String::new()),
                false => (
                    clean(from_engine(title), LONGEST_TITLE),
                    clean(body, LONGEST_BODY),
                ),
            };
            return Some(Self {
                place: Place::Event(event.event_id),
                title,
                body,
                sound: *sound,
                about: Some(About::Event(*event)),
                buttons: false,
            });
        }
        let AppEvent::Notify {
            kind,
            account_id,
            thread_id,
            title,
            body,
            more,
            sound,
        } = event
        else {
            return None;
        };
        let occasion = match kind {
            NotifyKind::NewMail => Occasion::NewMail,
            NotifyKind::SnoozeEnded => Occasion::SnoozeEnded,
            NotifyKind::SendFailed => Occasion::SendFailed,
        };
        let place = Place::Account(*account_id, occasion);
        if locked {
            let title = match occasion {
                Occasion::NewMail => "New mail",
                Occasion::SnoozeEnded => "A conversation is back in your inbox",
                Occasion::SendFailed => "A message could not be sent",
            };
            return Some(Self {
                place,
                title: say(title).into(),
                body: String::new(),
                sound: *sound,
                about: Some(About::Thread(*thread_id)),
                buttons: false,
            });
        }
        // In the first line may stand what the engine says about a message without a subject.
        let subject = body.split('\n').next().unwrap_or_default();
        let body = format!("{}{}", from_engine(subject), &body[subject.len()..]);
        let mut body = clean(&body, LONGEST_BODY);
        if *more > 0 {
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(&fill("and {n} more", &[("n", &more.to_string())]));
        }
        Some(Self {
            place,
            title: clean(from_engine(title), LONGEST_TITLE),
            body,
            sound: *sound,
            about: Some(About::Thread(*thread_id)),
            // With several messages it would not be clear which of them a button means.
            buttons: occasion != Occasion::SendFailed && *more == 0,
        })
    }

    /// Mail cannot arrive until the user has typed the passphrase.
    pub fn locked_at_start() -> Self {
        Self {
            place: Place::App,
            title: say("Postrider is locked").into(),
            body: say("Unlock it to receive mail.").into(),
            sound: false,
            about: None,
            buttons: false,
        }
    }
}

/// What a click on a button means. `key` is `default` for the notification itself.
fn react(note: &Note, key: &str, token: Option<String>) -> Option<Reaction> {
    let about = match (note.place, note.about) {
        (Place::Account(account, _), Some(About::Thread(thread))) => Some((account, thread)),
        _ => None,
    };
    match (key, about) {
        ("default", _) => Some(Reaction::Open {
            about: note.about,
            token,
        }),
        ("archive", Some((account, thread))) if note.buttons => {
            Some(Reaction::Archive { account, thread })
        }
        ("read", Some((account, thread))) if note.buttons => {
            Some(Reaction::MarkRead { account, thread })
        }
        _ => None,
    }
}

/// Subjects are written by strangers: no control characters that change how the text runs, and no
/// more than fits.
fn clean(text: &str, longest: usize) -> String {
    let mut kept = text
        .chars()
        .filter(|c| *c == '\n' || !(c.is_control() || is_direction(*c)));
    let mut out: String = kept.by_ref().take(longest).collect();
    if kept.next().is_some() {
        out.push('…');
    }
    out.trim().to_owned()
}

/// Marks that turn text around. Hebrew and Arabic are shown correctly without them.
fn is_direction(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: NotifyKind, title: &str, body: &str, more: u32) -> AppEvent {
        AppEvent::Notify {
            kind,
            account_id: AccountId(1),
            thread_id: ThreadId(7),
            title: title.into(),
            body: body.into(),
            more,
            sound: true,
        }
    }

    #[test]
    fn nothing_is_said_while_locked() {
        let e = event(NotifyKind::NewMail, "Ada Lovelace", "The numbers", 2);
        let n = Note::from_event(&e, true).unwrap();
        assert_eq!(
            (n.title.as_str(), n.body.as_str(), n.buttons),
            ("New mail", "", false)
        );
        assert_eq!(
            n.about,
            Some(About::Thread(ThreadId(7))),
            "a click still leads there, after unlocking"
        );
    }

    #[test]
    fn buttons_only_where_it_is_clear_what_they_do() {
        let buttons = |kind, more| {
            Note::from_event(&event(kind, "a", "b", more), false)
                .unwrap()
                .buttons
        };
        assert!(buttons(NotifyKind::NewMail, 0) && buttons(NotifyKind::SnoozeEnded, 0));
        assert!(!buttons(NotifyKind::NewMail, 1) && !buttons(NotifyKind::SendFailed, 0));
    }

    #[test]
    fn says_how_many_more_there_are() {
        let body = |body, more| {
            Note::from_event(&event(NotifyKind::NewMail, "a", body, more), false)
                .unwrap()
                .body
        };
        assert_eq!(body("Subject", 3), "Subject\nand 3 more");
        assert_eq!(body("", 3), "and 3 more");
        assert_eq!(body("Subject", 0), "Subject");
    }

    #[test]
    fn a_hostile_subject_stays_a_line_of_text() {
        assert_eq!(clean("a\u{202e}gpj.exe\u{0}\u{7}\r", 100), "agpj.exe");
        let long = clean(&"ä".repeat(10_000), LONGEST_BODY);
        assert_eq!(long.chars().count(), LONGEST_BODY + 1);
        assert!(long.ends_with('…'));
        assert_eq!(clean("exact", 5), "exact");
    }

    #[test]
    fn a_click_does_what_the_button_says() {
        let note = Note::from_event(&event(NotifyKind::NewMail, "a", "b", 0), false).unwrap();
        let (account, thread) = (AccountId(1), ThreadId(7));
        assert_eq!(
            react(&note, "default", None),
            Some(Reaction::Open {
                about: Some(About::Thread(thread)),
                token: None
            })
        );
        assert_eq!(
            react(&note, "archive", None),
            Some(Reaction::Archive { account, thread })
        );
        assert_eq!(
            react(&note, "read", None),
            Some(Reaction::MarkRead { account, thread })
        );
        assert_eq!(react(&note, "delete", None), None);
        // A button that was not offered.
        let several = Note {
            buttons: false,
            ..note
        };
        assert_eq!(react(&several, "archive", None), None);
        assert_eq!(
            react(&Note::locked_at_start(), "default", None),
            Some(Reaction::Open {
                about: None,
                token: None
            })
        );
    }

    #[test]
    fn a_reminder_leads_to_its_event() {
        let event = EventRef {
            event_id: EventId(3),
            instance: Some(1_780_000_000),
        };
        let remind = AppEvent::Remind {
            event,
            title: "Dentist\u{202e}".into(),
            body: "10:00, Second floor".into(),
            sound: true,
        };
        let note = Note::from_event(&remind, false).unwrap();
        assert_eq!((note.title.as_str(), note.buttons), ("Dentist", false));
        let open = Reaction::Open {
            about: Some(About::Event(event)),
            token: None,
        };
        assert_eq!(react(&note, "default", None), Some(open));
        assert_eq!(react(&note, "archive", None), None);
        let note = Note::from_event(&remind, true).unwrap();
        assert_eq!(note.title, "An event is about to begin");
        assert!(note.body.is_empty() && note.about.is_some());
    }

    #[test]
    fn other_events_are_no_notifications() {
        assert_eq!(Note::from_event(&AppEvent::Locked, false), None);
    }
}
