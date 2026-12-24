//! The notification centre. Checked by the compiler against its interface, but never run.

use super::{Note, Occasion, Place, Reaction, react};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{Bool, ProtocolObject};
use objc2::{AnyThread, DefinedClass as _, define_class, msg_send};
use objc2_foundation::{
    NSArray, NSBundle, NSError, NSObject, NSObjectProtocol, NSSet, NSString, ns_string,
};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotification, UNNotificationAction,
    UNNotificationActionOptions, UNNotificationCategory, UNNotificationCategoryOptions,
    UNNotificationDefaultActionIdentifier, UNNotificationPresentationOptions,
    UNNotificationRequest, UNNotificationResponse, UNNotificationSound, UNUserNotificationCenter,
    UNUserNotificationCenterDelegate,
};
use std::collections::HashMap;
use std::sync::{Mutex, Once, PoisonError};

/// The kind of notification that has buttons.
const WITH_BUTTONS: &str = "mail";

/// Shows notifications and reports what the user does with them.
pub struct Notifier {
    /// `None` when the program was started without its bundle, as while it is developed. Asking for
    /// the notification centre would end it.
    listener: Option<Retained<Listener>>,
    ask: Once,
}

struct Heard {
    act: Box<dyn Fn(Reaction) + Send + Sync>,
    shown: Mutex<HashMap<String, Note>>,
}

impl Notifier {
    /// `act` must not block.
    pub fn new(act: impl Fn(Reaction) + Send + Sync + 'static) -> Self {
        let listener = NSBundle::mainBundle().bundleIdentifier().map(|_| {
            let this = Listener::alloc().set_ivars(Heard {
                act: Box::new(act),
                shown: Mutex::default(),
            });
            // SAFETY: `init` of `NSObject` takes nothing and always works.
            #[expect(unsafe_code)]
            let listener: Retained<Listener> = unsafe { msg_send![super(this), init] };
            let centre = UNUserNotificationCenter::currentNotificationCenter();
            centre.setDelegate(Some(ProtocolObject::from_ref(&*listener)));
            centre.setNotificationCategories(&NSSet::from_retained_slice(&[category()]));
            listener
        });
        Self {
            listener,
            ask: Once::new(),
        }
    }

    pub fn show(&self, note: Note) {
        let Some(listener) = &self.listener else {
            return;
        };
        let centre = UNUserNotificationCenter::currentNotificationCenter();
        // With the first mail and not before, so that the user knows what the question is about.
        self.ask.call_once(|| {
            let what = UNAuthorizationOptions::Alert
                | UNAuthorizationOptions::Sound
                | UNAuthorizationOptions::Badge;
            centre.requestAuthorizationWithOptions_completionHandler(
                what,
                &RcBlock::new(|_: Bool, _: *mut NSError| {}),
            );
        });
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str(&note.title));
        content.setBody(&NSString::from_str(&note.body));
        if note.sound {
            content.setSound(Some(&UNNotificationSound::defaultSound()));
        }
        if note.buttons {
            content.setCategoryIdentifier(&NSString::from_str(WITH_BUTTONS));
        }
        // A new one with the same name takes the place of the one before.
        let name = name(note.place);
        let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
            &NSString::from_str(&name),
            &content,
            None,
        );
        listener
            .ivars()
            .shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(name, note);
        centre.addNotificationRequest_withCompletionHandler(&request, None);
    }

    /// Take everything back: what is written there is nobody's business while the app is locked.
    pub fn close_all(&self) {
        if let Some(listener) = &self.listener {
            listener
                .ivars()
                .shown
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
            UNUserNotificationCenter::currentNotificationCenter().removeAllDeliveredNotifications();
        }
    }

    /// The same before the program ends, when nobody would hear a click any more.
    pub async fn finish(&self) {
        self.close_all();
    }
}

define_class!(
    // SAFETY: `NSObject` can be subclassed freely, and there is no `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = Heard]
    struct Listener;

    unsafe impl NSObjectProtocol for Listener {}

    unsafe impl UNUserNotificationCenterDelegate for Listener {
        /// Also while our own window is in front.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _: &UNUserNotificationCenter,
            _: &UNNotification,
            done: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            done.call((UNNotificationPresentationOptions::Banner
                | UNNotificationPresentationOptions::List
                | UNNotificationPresentationOptions::Sound,));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            done: &block2::DynBlock<dyn Fn()>,
        ) {
            let name = response.notification().request().identifier().to_string();
            let note = self
                .ivars()
                .shown
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&name);
            if let Some(reaction) = note.and_then(|n| react(&n, &key(response), None)) {
                (self.ivars().act)(reaction);
            }
            done.call(());
        }
    }
);

/// In the words `react` understands.
fn key(response: &UNNotificationResponse) -> String {
    let action = response.actionIdentifier();
    // SAFETY: a constant of the system.
    #[expect(unsafe_code)]
    let default = unsafe { UNNotificationDefaultActionIdentifier };
    if &*action == default {
        "default".into()
    } else {
        action.to_string()
    }
}

fn category() -> Retained<UNNotificationCategory> {
    let button = |key: &str, label: &str| {
        let (key, label) = (NSString::from_str(key), NSString::from_str(label));
        UNNotificationAction::actionWithIdentifier_title_options(
            &key,
            &label,
            UNNotificationActionOptions::empty(),
        )
    };
    UNNotificationCategory::categoryWithIdentifier_actions_intentIdentifiers_options(
        ns_string!("mail"),
        &NSArray::from_retained_slice(&[
            button("archive", crate::language::say("Archive")),
            button("read", crate::language::say("Mark as read")),
        ]),
        &NSArray::new(),
        UNNotificationCategoryOptions::empty(),
    )
}

fn name(place: Place) -> String {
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
