//! Declares the commands the interface may call, so that everything not granted in
//! `capabilities/main.json` is refused, and embeds the interface.

use std::path::Path;

const COMMANDS: &[&str] = &[
    "rpc",
    "pick_files",
    "pick_folder",
    "pick_save",
    "user_active",
    "copy_text",
    "set_badge",
    "zoom",
    "window_close",
    "window_stay",
    "window_renew",
];

/// Shown by programs that were built without the interface.
const MISSING: &str = "<!doctype html><meta charset=utf-8><title>Postrider</title><body>\
    <p>The interface was not there when this program was built. Run <code>npm --prefix ui run build</code>, then build again.";

fn main() {
    let ui = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ui/dist");
    // The macro that embeds the files does not notice when they change.
    println!("cargo:rerun-if-changed={}", ui.display());
    if !ui.join("index.html").exists() {
        assert!(
            std::env::var("PROFILE").is_ok_and(|p| p == "debug"),
            "ui/dist is missing: run `npm --prefix ui run build` first"
        );
        // Checks and tests of the Rust code should not need Node.
        println!(
            "cargo:warning=ui/dist is missing, so this build has no interface: run `npm --prefix ui run build`"
        );
        let stand_in =
            Path::new(&std::env::var("OUT_DIR").expect("set by cargo")).join("no-interface");
        std::fs::create_dir_all(&stand_in).expect("OUT_DIR can be written");
        std::fs::write(stand_in.join("index.html"), MISSING).expect("OUT_DIR can be written");
        let config = serde_json::json!({ "build": { "frontendDist": stand_in } }).to_string();
        println!("cargo:rustc-env=TAURI_CONFIG={config}");
    }
    let attributes = tauri_build::Attributes::new()
        .app_manifest(tauri_build::AppManifest::new().commands(COMMANDS));
    if let Err(e) = tauri_build::try_build(attributes) {
        panic!("{e:#}");
    }
}
