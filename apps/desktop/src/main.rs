//! Postrider, the program people install: a window around `pr-engine`, and what a mail client needs
//! from the desktop.
//!
//! `main` prepares, in an order that matters. [`shell`] holds the parts together, and [`flow`] decides
//! what follows what. Everything that differs between systems is in small modules of its own.
//!
//! The interface runs in the system's webview and is trusted with little: it gets JSON through one
//! command, pictures through one address, and no way to reach a file, a server or another program.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod args;
mod autostart;
mod badge;
#[cfg(target_os = "linux")]
mod bus;
mod clipboard;
mod commands;
mod dialogs;
mod dirs;
mod flow;
mod geometry;
mod harden;
mod host;
#[cfg(target_os = "linux")]
mod image;
mod instance;
mod keychain;
mod language;
mod logging;
mod main_thread;
mod memory;
#[cfg(target_os = "macos")]
mod menu_bar;
mod notify;
mod open;
mod page;
mod pictures;
mod shell;
mod system;
#[cfg(test)]
mod testing;
mod theme;
mod tray;
mod unread;
mod webview;
mod window;

use args::{Args, Stop};
use dirs::Dirs;
use instance::{Claim, Request};
use pr_engine::{Engine, EngineOptions};
use pr_types::api::Platform;
use shell::Shell;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use tauri::{Manager as _, RunEvent};
use tokio::sync::watch;

/// Shown to people.
const NAME: &str = "Postrider";
/// Name of the desktop file, by which desktops recognise the program, its windows and notifications.
#[cfg(target_os = "linux")]
const DESKTOP_ENTRY: &str = "Postrider";

fn main() -> ExitCode {
    // Before any thread, and long before the key is read.
    harden::harden();
    memory::frugal();
    let args = match Args::parse(std::env::args_os().skip(1)) {
        Ok(args) => args,
        Err(Stop::Asked(text)) => {
            println!("{text}");
            return ExitCode::SUCCESS;
        }
        Err(Stop::Wrong(text)) => {
            eprintln!("{text}");
            return ExitCode::from(2);
        }
    };
    logging::start();
    // Until the settings can be read.
    language::choose("");
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(text) => {
            dialogs::complain(&text);
            ExitCode::FAILURE
        }
    }
}

/// The error is a sentence for the user.
fn run(args: Args) -> Result<(), String> {
    let dirs = Dirs::prepare(args.data_dir)?;
    let request = Request {
        background: args.background,
        mailto: args.mailto,
        // Set by the desktop when it starts a program for the user.
        token: ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"]
            .iter()
            .find_map(|n| std::env::var(n).ok())
            .filter(|t| !t.is_empty()),
        inject: None,
    };
    let instance = match instance::claim(&dirs, &request)? {
        Claim::First(instance) => instance,
        Claim::Passed => return Ok(()),
    };

    #[cfg(target_os = "linux")]
    webview::environment::prepare();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .max_blocking_threads(16)
        .thread_keep_alive(Duration::from_secs(3))
        .thread_name("postrider")
        .enable_all()
        .build()
        .map_err(|e| format!("The program cannot start: {}", e.kind()))?;
    tauri::async_runtime::set(runtime.handle().clone());
    let _here = runtime.enter();

    // The engine does not wait for the window, nor the window for the engine.
    let host = Arc::new(host::Desktop::new(&dirs.data));
    let engine = start_engine(&dirs, host.clone());

    #[cfg(target_os = "linux")]
    glib::set_prgname(Some(DESKTOP_ENTRY));
    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    let builder = builder
        .menu(menu_bar::build)
        .on_menu_event(|app, event| menu_bar::chosen(app, &event))
        .on_web_content_process_terminate(|webview| {
            if let Some(shell) = webview.app_handle().try_state::<Arc<Shell>>() {
                window::reload(&shell);
            }
        });
    let app = builder
        .invoke_handler(tauri::generate_handler![
            commands::rpc,
            commands::pick_files,
            commands::pick_folder,
            commands::pick_save,
            commands::user_active,
            commands::copy_text,
            commands::set_badge,
            commands::zoom,
            commands::window_close,
            commands::window_stay,
            commands::window_renew,
        ])
        .register_asynchronous_uri_scheme_protocol(pictures::SCHEME, pictures::serve)
        .setup(move |app| {
            host.set_app(app.handle());
            let shell = Shell::start(app.handle(), dirs, engine, instance, request);
            app.manage(shell);
            Ok(())
        })
        .build(tauri::generate_context!());
    #[cfg_attr(not(target_os = "linux"), expect(unused_mut))]
    let mut app = app.map_err(|_| "The program cannot start. Is there a display?".to_owned())?;
    #[cfg(target_os = "linux")]
    app.wry_plugin(webview::ForgetContexts);
    app.run(|app, event| match event {
        // The last window is gone, which is no reason to leave.
        RunEvent::ExitRequested {
            code: None, api, ..
        } => api.prevent_exit(),
        // Normally the engine has stopped long ago. Some systems end programs without asking.
        RunEvent::Exit => {
            if let Some(shell) = app.try_state::<Arc<Shell>>() {
                tauri::async_runtime::block_on(shell.stop_engine());
            }
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => {
            if let Some(shell) = app.try_state::<Arc<Shell>>() {
                shell.send(flow::Input::Show { token: None });
            }
        }
        #[cfg(target_os = "macos")]
        RunEvent::Opened { urls } => {
            if let Some(shell) = app.try_state::<Arc<Shell>>() {
                for url in urls
                    .iter()
                    .map(|u| u.as_str())
                    .filter(|u| args::is_mailto(u))
                {
                    let from = pr_types::api::ComposeFrom::Mailto {
                        url: url.to_owned(),
                    };
                    let event = pr_types::api::AppEvent::OpenComposer { from };
                    shell.send(flow::Input::ShowFor { event, token: None });
                }
            }
        }
        _ => {}
    });
    Ok(())
}

fn start_engine(dirs: &Dirs, host: Arc<host::Desktop>) -> shell::Started {
    let options = EngineOptions {
        data_dir: dirs.data.clone(),
        opened_dir: dirs.opened.clone(),
        downloads_dir: dirs.downloads.clone(),
        resource_base: pictures::base().into(),
        platform: match std::env::consts::OS {
            "macos" => Platform::Macos,
            "windows" => Platform::Windows,
            _ => Platform::Linux,
        },
        version: env!("CARGO_PKG_VERSION").into(),
        oauth_clients: Vec::new(),
        extra_roots: Vec::new(),
    };
    let (tx, rx) = watch::channel(None);
    tokio::spawn(async move {
        let started = Engine::start(options, host).await;
        match &started {
            Ok(_) => tracing::debug!("the engine has started"),
            Err(e) => tracing::error!(kind = ?e.kind, "the engine did not start"),
        }
        let _ = tx.send(Some(started));
    });
    rx
}
