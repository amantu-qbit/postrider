//! Toasts. Checked by the compiler against the interface of Windows, but never run.
//!
//! Windows shows them only for programs with an entry in the start menu that carries the same
//! identity. The installer makes one. The process takes the same identity, so that its window belongs
//! to that entry however the program was started.

use super::{Note, Occasion, Place, Reaction, react};
use crate::language::say;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{
    ToastActivatedEventArgs, ToastNotification, ToastNotificationManager,
};
use windows::core::{HSTRING, IInspectable, Interface as _, Result};

/// As in `tauri.conf.json`, from where the installer has it.
const APP: &str = "org.postrider.Postrider";

type Act = Arc<dyn Fn(Reaction) + Send + Sync>;

/// Shows notifications and reports what the user does with them.
pub struct Notifier {
    act: Act,
    /// Their handlers live as long as they do.
    shown: Arc<Mutex<HashMap<Place, ToastNotification>>>,
}

impl Notifier {
    /// `act` must not block.
    pub fn new(act: impl Fn(Reaction) + Send + Sync + 'static) -> Self {
        introduce();
        Self {
            act: Arc::new(act),
            shown: Arc::default(),
        }
    }

    pub fn show(&self, note: Note) {
        let place = note.place;
        match show(note, self.act.clone()) {
            Ok(toast) => {
                self.shown
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(place, toast);
            }
            Err(_) => tracing::info!("the desktop did not take a notification"),
        }
    }

    /// Take everything back: what is written there is nobody's business while the app is locked.
    pub fn close_all(&self) {
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        let _ =
            ToastNotificationManager::History().and_then(|h| h.ClearWithId(&HSTRING::from(APP)));
    }

    /// The same before the program ends, when nobody would hear a click any more.
    pub async fn finish(&self) {
        self.close_all();
    }
}

/// Has to happen before there is a window.
fn introduce() {
    let name = HSTRING::from(APP);
    // SAFETY: a text that ends with a zero and outlives the call.
    #[expect(unsafe_code)]
    unsafe {
        windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(name.as_ptr());
    }
}

fn show(note: Note, act: Act) -> Result<ToastNotification> {
    let content = XmlDocument::new()?;
    content.LoadXml(&HSTRING::from(xml(&note)))?;
    let toast = ToastNotification::CreateToastNotification(&content)?;
    // A new one with the same tag takes the place of the one before.
    toast.SetTag(&HSTRING::from(tag(note.place)))?;
    toast.Activated(&TypedEventHandler::new(
        move |_, args: windows::core::Ref<'_, IInspectable>| {
            let clicked = args
                .as_ref()
                .and_then(|a| a.cast::<ToastActivatedEventArgs>().ok())
                .and_then(|a| a.Arguments().ok());
            if let Some(reaction) = react(&note, &clicked.unwrap_or_default().to_string(), None) {
                act(reaction);
            }
            Ok(())
        },
    ))?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP))?.Show(&toast)?;
    Ok(toast)
}

/// At most 64 characters.
fn tag(place: Place) -> String {
    match place {
        Place::Account(account, occasion) => {
            let occasion = match occasion {
                Occasion::NewMail => "new",
                Occasion::SnoozeEnded => "snooze",
                Occasion::SendFailed => "failed",
            };
            format!("{}-{occasion}", account.0)
        }
        Place::Event(event) => format!("event-{}", event.0),
        Place::App => "app".into(),
    }
}

fn xml(note: &Note) -> String {
    let sound = if note.sound {
        r#"src="ms-winsoundevent:Notification.Mail""#
    } else {
        r#"silent="true""#
    };
    let buttons = if note.buttons {
        format!(
            r#"<actions><action content="{}" arguments="archive"/><action content="{}" arguments="read"/></actions>"#,
            escape(say("Archive")),
            escape(say("Mark as read"))
        )
    } else {
        String::new()
    };
    format!(
        r#"<toast launch="default"><visual><binding template="ToastGeneric"><text>{}</text><text>{}</text></binding></visual><audio {sound}/>{buttons}</toast>"#,
        escape(&note.title),
        escape(&note.body)
    )
}

/// The text has no control characters, which XML could not carry at all.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notify::About;
    use pr_types::{AccountId, ThreadId};

    #[test]
    fn a_hostile_subject_stays_text() {
        let place = Place::Account(AccountId(i64::MIN), Occasion::SendFailed);
        let note = Note {
            place,
            title: "</text><image src='http://x'/>".into(),
            body: "a & b".into(),
            sound: true,
            about: Some(About::Thread(ThreadId(1))),
            buttons: true,
        };
        let content = XmlDocument::new().unwrap();
        content.LoadXml(&HSTRING::from(xml(&note))).unwrap();
        assert_eq!(
            content
                .GetElementsByTagName(&HSTRING::from("image"))
                .unwrap()
                .Length()
                .unwrap(),
            0
        );
        assert!(tag(place).len() <= 64);
    }
}
