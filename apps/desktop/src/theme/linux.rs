//! The key `color-scheme` that GNOME, Cinnamon, Budgie, Pantheon and others share, and GTK's own
//! settings, which Plasma and Xfce write.
//!
//! WebKit has no switch of its own. It looks at GTK, for all pages and scroll bars at once.

use gio::prelude::*;
use gtk::gdk::prelude::WindowExtManual as _;
use gtk::prelude::WidgetExt as _;
use pr_types::api::Theme;
use std::cell::OnceCell;
use tauri::AppHandle;
use tauri::webview::Color;

const SCHEMA: &str = "org.gnome.desktop.interface";
const KEY: &str = "color-scheme";

struct Desktop {
    settings: Option<gio::Settings>,
    /// What GTK said before we changed it.
    gtk_dark: bool,
}

/// Runs `f` with what is looked up once. On the main thread only.
fn with<T>(f: impl FnOnce(&Desktop) -> T) -> T {
    thread_local!(static DESKTOP: OnceCell<Desktop> = const { OnceCell::new() });
    DESKTOP.with(|cell| {
        f(cell.get_or_init(|| {
            // A missing schema or key would end the program.
            let schema = gio::SettingsSchemaSource::default().and_then(|s| s.lookup(SCHEMA, true));
            let settings = schema
                .filter(|s| s.has_key(KEY))
                .map(|_| gio::Settings::new(SCHEMA));
            let gtk = gtk::Settings::default();
            let prefers = gtk
                .as_ref()
                .is_some_and(|s| s.property::<bool>("gtk-application-prefer-dark-theme"));
            let name = gtk
                .as_ref()
                .and_then(|s| s.property::<Option<String>>("gtk-theme-name"))
                .unwrap_or_default();
            if let Some(gtk) = &gtk
                && crate::image::ours().is_some()
            {
                // GTK's own, because others may need parts that are not in the image.
                gtk.set_property("gtk-theme-name", "Adwaita");
            }
            Desktop {
                settings,
                gtk_dark: prefers || name.to_ascii_lowercase().ends_with("-dark"),
            }
        }))
    })
}

/// On the main thread.
pub fn is_dark(choice: Theme) -> bool {
    match choice {
        Theme::Light => false,
        Theme::Dark => true,
        Theme::System => with(
            |d| match d.settings.as_ref().map(|s| s.string(KEY)).as_deref() {
                Some("prefer-dark") => true,
                Some("prefer-light") => false,
                _ => d.gtk_dark,
            },
        ),
    }
}

/// Dress the title bar, menus, dialogs and the page. On the main thread.
pub fn apply(_: &AppHandle, choice: Theme) {
    let dark = is_dark(choice);
    tracing::debug!(dark, "colours");
    if let Some(gtk) = gtk::Settings::default() {
        // Asks nothing if it is so already, because each change redraws everything.
        if gtk.property::<bool>("gtk-application-prefer-dark-theme") != dark {
            gtk.set_property("gtk-application-prefer-dark-theme", dark);
        }
    }
}

/// X11 puts a window on the screen before anything is drawn, and fills what is new when it grows. It
/// takes black if nobody says otherwise. On the main thread.
pub fn fill(window: &gtk::ApplicationWindow, colour: Color) {
    let part = |c: u8| f64::from(c) / 255.0;
    let pattern =
        gtk::cairo::SolidPattern::from_rgb(part(colour.0), part(colour.1), part(colour.2));
    let fill = move |window: &gtk::ApplicationWindow| {
        if let Some(surface) = window.window() {
            surface.set_background_pattern(Some(&pattern));
        }
    };
    if window.is_realized() {
        fill(window);
    } else {
        window.connect_realize(fill);
    }
}

/// Call `changed` whenever the desktop switches. On the main thread, once.
pub fn watch(changed: impl Fn() + 'static) {
    with(|d| {
        if let Some(settings) = &d.settings {
            settings.connect_changed(Some(KEY), move |_, _| changed());
        }
    });
}
