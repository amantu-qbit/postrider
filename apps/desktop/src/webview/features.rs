//! Switches off parts of WebKit the interface does not use. Each is code that a message could try to
//! attack, and some of them talk to servers on their own.

use std::ffi::CStr;
use webkit2gtk::Settings;
use webkit2gtk::glib::translate::ToGlibPtr as _;
use webkit2gtk_sys as ffi;

/// Names WebKit does not know (they come and go with its versions) are ignored.
const OFF: &[&str] = &[
    // Reach out without anybody having clicked.
    "BeaconAPI",
    "LinkDNSPrefetch",
    "LinkPreconnect",
    "LinkPreconnectEarlyHints",
    "LinkPrefetch",
    "LinkPreload",
    "PrivateClickMeasurement",
    "PrivateClickMeasurementDebugModeEnabled",
    "SpeculationRulesPrefetch",
    "WebSocket",
    "WebTransport",
    // Storage and workers. `LocalStorage` is what the interface uses.
    "CacheAPI",
    "IndexedDBAPI",
    "ServiceWorkers",
    "SharedWorker",
    "StorageAccessAPI",
    "StorageAPI",
    // Media.
    "EncryptedMediaAPI",
    "ManagedMediaSource",
    "MediaCapabilities",
    "MediaDevices",
    "MediaRecorder",
    "MediaSession",
    "MediaSource",
    "MediaStream",
    "PeerConnection",
    "ScreenCapture",
    "SpeechRecognition",
    "SpeechSynthesisAPI",
    "WebAudio",
    "WebCodecsAV1",
    "WebCodecsAudio",
    "WebCodecsVideo",
    // Devices and the desktop.
    "Gamepads",
    "GeolocationAPI",
    "GeolocationPermission",
    "NotificationEvent",
    "Notifications",
    "PushAPI",
    "ScreenWakeLockAPI",
    "WebShare",
    "WebXR",
    // Drawing that nobody asked for.
    "OffscreenCanvas",
    "OffscreenCanvasInWorkers",
    "PDFJSViewer",
    "WebGL",
    "WebGPU",
    // Memory for pages one could go back to. There is only one page.
    "UsesBackForwardCache",
];

/// How many of them this WebKit knows.
#[allow(unsafe_code)]
pub fn switch_off(settings: &Settings) -> usize {
    let mut known = 0;
    // SAFETY: the list belongs to us until it is given back, its items live as long as the list, and
    // the settings outlive the calls. The functions exist since WebKitGTK 2.42.
    unsafe {
        let list = ffi::webkit_settings_get_all_features();
        if list.is_null() {
            return 0;
        }
        for i in 0..ffi::webkit_feature_list_get_length(list) {
            let feature = ffi::webkit_feature_list_get(list, i);
            let name = ffi::webkit_feature_get_identifier(feature);
            if !name.is_null()
                && CStr::from_ptr(name)
                    .to_str()
                    .is_ok_and(|n| OFF.contains(&n))
            {
                ffi::webkit_settings_set_feature_enabled(settings.to_glib_none().0, feature, 0);
                known += 1;
            }
        }
        ffi::webkit_feature_list_unref(list);
    }
    known
}
