//! Tells what is dragged out of our own page from what comes from other programs.
//!
//! A file counts as chosen by the user when it is dropped onto the window, and may be read from then
//! on. But a link in a message can call itself a file, and people drag links by accident. So nothing
//! that started in the page counts when it ends there.

use gtk::prelude::WidgetExt as _;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};
use webkit2gtk::WebView;

/// The drop is reported through the event loop, which can be later than the end of the drag.
const LATE: Duration = Duration::from_secs(1);

static LAST: Mutex<Drag> = Mutex::new(Drag::None);

enum Drag {
    None,
    Running,
    Ended(Instant),
}

pub fn watch(view: &WebView) {
    view.connect_drag_begin(|_, _| set(Drag::Running));
    view.connect_drag_end(|_, _| set(Drag::Ended(Instant::now())));
}

fn set(drag: Drag) {
    *LAST.lock().unwrap_or_else(PoisonError::into_inner) = drag;
}

/// Whether something from the page is being dragged, or was a moment ago.
pub fn is_own_drag() -> bool {
    match *LAST.lock().unwrap_or_else(PoisonError::into_inner) {
        Drag::None => false,
        Drag::Running => true,
        Drag::Ended(at) => at.elapsed() < LATE,
    }
}
