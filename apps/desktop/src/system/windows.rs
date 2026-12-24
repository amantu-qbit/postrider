//! Waking up, the network, Ctrl+C and the end of the session. Checked by the compiler, but never run.

use super::Event;
use ::windows::Networking::Connectivity::{
    NetworkConnectivityLevel, NetworkInformation, NetworkStatusChangedEventHandler,
};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::signal::windows;
use tokio::sync::Notify;
use windows_sys::Win32::System::Power::{
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, PowerRegisterSuspendResumeNotification,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC};

static AWAKE: Notify = Notify::const_new();

/// Runs until the end of the session. `tell` must not block.
///
/// Windows ends programs with a window through a message to that window, which arrives as
/// `RunEvent::Exit`. The signals are for those started in a terminal.
pub async fn watch(tell: impl Fn(Event) + Clone + Send + 'static) {
    register();
    // Asks a service of the system, which may take its time.
    tokio::task::spawn_blocking(watch_network);
    let (Ok(mut c), Ok(mut shutdown), Ok(mut logoff)) = (
        windows::ctrl_c(),
        windows::ctrl_shutdown(),
        windows::ctrl_logoff(),
    ) else {
        return;
    };
    loop {
        tokio::select! {
            () = AWAKE.notified() => tell(Event::Awake),
            _ = c.recv() => break,
            _ = shutdown.recv() => break,
            _ = logoff.recv() => break,
        }
    }
    tell(Event::End);
}

/// The handler stays until the program ends.
fn watch_network() {
    let was_there = AtomicBool::new(is_there());
    let changed = NetworkStatusChangedEventHandler::new(move |_| {
        let there = is_there();
        let before = was_there.swap(there, Ordering::AcqRel);
        if there && !before {
            AWAKE.notify_one();
        }
        Ok(())
    });
    if NetworkInformation::NetworkStatusChanged(&changed).is_err() {
        tracing::debug!("nobody tells when the network comes back");
    }
}

fn is_there() -> bool {
    NetworkInformation::GetInternetConnectionProfile()
        .and_then(|profile| profile.GetNetworkConnectivityLevel())
        .is_ok_and(|level| level == NetworkConnectivityLevel::InternetAccess)
}

#[expect(unsafe_code)]
fn register() {
    unsafe extern "system" fn changed(_: *const c_void, what: u32, _: *const c_void) -> u32 {
        if what == PBT_APMRESUMEAUTOMATIC {
            AWAKE.notify_one();
        }
        0
    }
    let recipient = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
        Callback: Some(changed),
        Context: std::ptr::null_mut(),
    };
    let mut handle = std::ptr::null_mut();
    // SAFETY: with this flag the "handle" is a pointer to the structure, which is read before the call
    // returns. The callback has no context, and it stays registered until the program ends.
    unsafe {
        PowerRegisterSuspendResumeNotification(
            DEVICE_NOTIFY_CALLBACK,
            (&raw const recipient).cast_mut().cast(),
            &mut handle,
        )
    };
}
