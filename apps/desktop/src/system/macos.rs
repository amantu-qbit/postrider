//! Waking up, the lock of the screen, the network, and signals. The end of the session arrives as `RunEvent::Exit`. Checked by
//! the compiler, but never run.

use super::Event;
use block2::{Block, RcBlock};
use dispatch2::DispatchQueue;
use objc2_app_kit::{NSWorkspace, NSWorkspaceDidWakeNotification};
use objc2_foundation::{NSDistributedNotificationCenter, NSNotification, ns_string};
use std::ffi::{c_int, c_void};
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};

/// Runs for ever. `tell` must not block.
pub async fn watch(tell: impl Fn(Event) + Clone + Send + 'static) {
    register(tell.clone());
    watch_screen(tell.clone());
    watch_network(tell.clone());
    super::signals(tell).await;
}

fn register(tell: impl Fn(Event) + Send + 'static) {
    let awake = RcBlock::new(move |_: NonNull<NSNotification>| tell(Event::Awake));
    let centre = NSWorkspace::sharedWorkspace().notificationCenter();
    // SAFETY: a constant of the system, and a block that may run on any thread.
    #[expect(unsafe_code)]
    let observer = unsafe {
        centre.addObserverForName_object_queue_usingBlock(
            Some(NSWorkspaceDidWakeNotification),
            None,
            None,
            &awake,
        )
    };
    // It listens until the program ends.
    std::mem::forget(observer);
}

/// Apple does not document the name, but it has been the same since 10.7, and password managers rely on it.
fn watch_screen(tell: impl Fn(Event) + Send + 'static) {
    let away = RcBlock::new(move |_: NonNull<NSNotification>| tell(Event::Away));
    let centre = NSDistributedNotificationCenter::defaultCenter();
    // SAFETY: a name that stays, and a block that may run on any thread.
    #[expect(unsafe_code)]
    let observer = unsafe {
        centre.addObserverForName_object_queue_usingBlock(
            Some(ns_string!("com.apple.screenIsLocked")),
            None,
            None,
            &away,
        )
    };
    // It listens until the program ends.
    std::mem::forget(observer);
}

// No crate has these yet. As in `Network/path_monitor.h` and `Network/path.h`, since macOS 10.14.
#[expect(unsafe_code)]
#[link(name = "Network", kind = "framework")]
unsafe extern "C" {
    fn nw_path_monitor_create() -> *mut c_void;
    fn nw_path_monitor_set_queue(monitor: *mut c_void, queue: &DispatchQueue);
    fn nw_path_monitor_set_update_handler(
        monitor: *mut c_void,
        handler: &Block<dyn Fn(*mut c_void)>,
    );
    fn nw_path_monitor_start(monitor: *mut c_void);
    fn nw_path_get_status(path: *mut c_void) -> c_int;
}
/// `nw_path_status_satisfied`: there is a way to the internet.
const SATISFIED: c_int = 1;

fn watch_network(tell: impl Fn(Event) + Send + 'static) {
    // The first report comes at once and says how things are.
    let was_there = AtomicBool::new(true);
    let changed = RcBlock::new(move |path: *mut c_void| {
        // SAFETY: the path is valid during this call.
        #[expect(unsafe_code)]
        let there = unsafe { nw_path_get_status(path) } == SATISFIED;
        let before = was_there.swap(there, Ordering::AcqRel);
        if there && !before {
            tell(Event::Awake);
        }
    });
    let queue = DispatchQueue::new("org.postrider.network", None);
    // SAFETY: the monitor keeps the queue and a copy of the block, which may run on any thread. It is
    // never given back, so it goes on until the program ends.
    #[expect(unsafe_code)]
    unsafe {
        let monitor = nw_path_monitor_create();
        if !monitor.is_null() {
            nw_path_monitor_set_queue(monitor, &queue);
            nw_path_monitor_set_update_handler(monitor, &changed);
            nw_path_monitor_start(monitor);
        }
    }
}
