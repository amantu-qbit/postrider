//! WKWebView. Checked by the compiler against its interface, but never run.
//!
//! WebKit offers no way to change the menu of the right mouse button from outside. What works is what
//! everybody does who makes a subclass: `willOpenMenu:withEvent:` of the view gets the finished menu.
//! The class of our view belongs to wry, so the method is added to it at run time.

use super::{Said, thin_out};
use objc2::ffi::class_addMethod;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
use objc2::{
    ClassType as _, DefinedClass as _, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    sel,
};
use objc2_app_kit::{
    NSApplication, NSEvent, NSMenu, NSMenuItem, NSUserInterfaceItemIdentification as _,
};
use objc2_foundation::{
    NSDictionary, NSNumber, NSObject, NSObjectProtocol, NSString, NSUserDefaults, ns_string,
};
use objc2_web_kit::WKWebView;
use std::sync::{Mutex, Once, PoisonError};
use std::time::{Duration, Instant};
use tauri::WebviewWindow;

/// What stays of WebKit's menu, by the names it gives to its entries: nothing that writes to the disk
/// or connects to anything. What has no name stays as well: suggestions for the spelling, "Cut", and
/// in older versions the submenus for text.
const WANTED: &[&str] = &[
    "WKMenuItemIdentifierCopy",
    "WKMenuItemIdentifierPaste",
    "WKMenuItemIdentifierSpeechMenu",
    "WKMenuItemIdentifierSpellingMenu",
    "WKMenuItemIdentifierSubstitutionsMenu",
];
const OPEN_LINK: &str = "WKMenuItemIdentifierOpenLink";
const COPY_LINK: &str = "WKMenuItemIdentifierCopyLink";
const INSPECT: &str = "WKMenuItemIdentifierInspectElement";

/// Since when the next address the page wants to go to is to be copied instead.
static COPY: Mutex<Option<Instant>> = Mutex::new(None);
/// WebKit asks for the address at once. If it never does, later clicks mean what they always mean.
const AT_ONCE: Duration = Duration::from_secs(2);

/// Whether the link that was just followed was meant to be copied.
pub fn take_copy() -> bool {
    let since = COPY.lock().unwrap_or_else(PoisonError::into_inner).take();
    since.is_some_and(|t| t.elapsed() < AT_ONCE)
}

/// Call it on the main thread right after the window was made. What the page reports arrives through
/// the handlers of the builder and of the app, so nobody is told here.
pub fn prepare(window: &WebviewWindow, _: impl Fn(Said) + Send + 'static) -> tauri::Result<()> {
    check_spelling();
    window.with_webview(|webview| {
        static ONCE: Once = Once::new();
        // SAFETY: Tauri hands out a pointer to the view, which lives as long as the window.
        #[expect(unsafe_code)]
        if let Some(view) = unsafe { webview.inner().cast::<AnyObject>().as_ref() } {
            ONCE.call_once(|| override_menu(view.class()));
        }
    })
}

/// Unless the user has decided otherwise, in the menu of a text field.
fn check_spelling() {
    let key = ns_string!("WebContinuousSpellCheckingEnabled");
    let on = NSNumber::new_bool(true);
    let defaults = NSDictionary::<NSString, AnyObject>::from_slices(&[key], &[on.as_ref()]);
    // SAFETY: a dictionary of names and a number, as the method wants it.
    #[expect(unsafe_code)]
    unsafe {
        NSUserDefaults::standardUserDefaults().registerDefaults(&defaults);
    }
}

fn override_menu(class: &AnyClass) {
    type Method = unsafe extern "C-unwind" fn(&AnyObject, Sel, &NSMenu, &NSEvent);
    let method: Method = will_open_menu;
    // SAFETY: the class is alive as long as the program, the function has the arguments the encoding
    // names (nothing; self, selector, two objects), and the runtime ignores the call if the class has
    // such a method of its own.
    #[expect(unsafe_code)]
    unsafe {
        let imp = std::mem::transmute::<Method, Imp>(method);
        class_addMethod(
            std::ptr::from_ref(class).cast_mut(),
            sel!(willOpenMenu:withEvent:),
            imp,
            c"v@:@@".as_ptr(),
        );
    }
}

#[expect(unsafe_code)]
unsafe extern "C-unwind" fn will_open_menu(
    this: &AnyObject,
    _: Sel,
    menu: &NSMenu,
    event: &NSEvent,
) {
    // SAFETY: only views of a subclass of `WKWebView` have this method.
    let _: () =
        unsafe { msg_send![super(this, WKWebView::class()), willOpenMenu: menu, withEvent: event] };
    tidy(menu);
}

fn tidy(menu: &NSMenu) {
    let mut open = None;
    let mut entries = Vec::new();
    let items = menu.itemArray();
    for item in &items {
        let name = item.identifier().map(|i| i.to_string());
        entries.push(match name.as_deref() {
            _ if item.isSeparatorItem() => None,
            None => Some(true),
            Some(OPEN_LINK) => {
                open = Some(item);
                Some(true)
            }
            // Would copy the number of the link, which only we understand.
            Some(COPY_LINK) => Some(open.take().is_some_and(|open| copy_by(&item, open))),
            Some(INSPECT) => Some(cfg!(debug_assertions)),
            Some(name) => Some(WANTED.contains(&name)),
        });
    }
    for (item, stays) in items.iter().zip(thin_out(&entries)) {
        if !stays {
            menu.removeItem(&item);
        }
    }
}

/// Let `item` copy what `open` would open.
fn copy_by(item: &NSMenuItem, open: Retained<NSMenuItem>) -> bool {
    let Some(copier) = Copier::new(open, item) else {
        return false;
    };
    // SAFETY: the target has this method. An item does not keep its target alive, but it keeps what
    // it represents.
    #[expect(unsafe_code)]
    unsafe {
        item.setTarget(Some(&copier));
        item.setAction(Some(sel!(copyLink:)));
        item.setRepresentedObject(Some(&copier));
    }
    true
}

define_class!(
    /// Finds out where a link leads by following it, with a note not to.
    // SAFETY: `NSObject` can be subclassed freely, and there is no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Retained<NSMenuItem>]
    struct Copier;

    unsafe impl NSObjectProtocol for Copier {}

    impl Copier {
        #[unsafe(method(copyLink:))]
        fn copy_link(&self, _: Option<&AnyObject>) {
            *COPY.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
            choose(self.ivars(), self.mtm());
        }
    }
);

fn choose(item: &NSMenuItem, mtm: MainThreadMarker) {
    if let Some(action) = item.action() {
        // SAFETY: the action and the target of WebKit's own entry, sent as if the user had chosen it.
        #[expect(unsafe_code)]
        unsafe {
            NSApplication::sharedApplication(mtm).sendAction_to_from(
                action,
                item.target().as_deref(),
                Some(item),
            );
        }
    }
}

impl Copier {
    fn new(open: Retained<NSMenuItem>, near: &NSMenuItem) -> Option<Retained<Self>> {
        let mtm = MainThreadMarker::from(near);
        let this = Self::alloc(mtm).set_ivars(open);
        // SAFETY: `init` of `NSObject` takes nothing and always works.
        #[expect(unsafe_code)]
        unsafe {
            msg_send![super(this), init]
        }
    }
}
