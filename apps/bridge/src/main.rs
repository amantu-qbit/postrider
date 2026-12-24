//! Development only: the real engine and the real interface in an ordinary browser.
//!
//! `pr-bridge --ui ui/dist --data <folder>` serves the built interface on 127.0.0.1 together with what
//! the desktop shell would do for it: calls at `POST /rpc/{method}`, events on a WebSocket at
//! `/events`, pictures at the engine's own paths. The first line it prints is the address to open.
//!
//! Every program on this computer and every page in the browser can reach a port on loopback. So the
//! address contains a token that is new at each start. Opening it turns the token into a cookie, and
//! without that nothing is answered; see [`guard`].
//!
//! It is no substitute for the desktop program: the key of the mail store lies in an ordinary file.
//! It is not part of releases.

mod args;
mod files;
mod guard;
mod host;
mod server;

use args::Args;
use guard::Guard;
use host::TestHost;
use pr_engine::{Engine, EngineOptions};
use pr_types::api::Platform;
use std::net::Ipv4Addr;
use std::process::ExitCode;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::{Notify, broadcast};

fn main() -> ExitCode {
    let args = match Args::parse(std::env::args_os().skip(1)) {
        Ok(args) => args,
        Err(text) => {
            eprintln!("{text}\n\n{}", args::USAGE);
            return ExitCode::from(2);
        }
    };
    if let Some(how) = std::env::var_os("POSTRIDER_LOG") {
        let level = if how == "debug" {
            tracing::Level::DEBUG
        } else {
            tracing::Level::INFO
        };
        tracing_subscriber::fmt()
            .with_max_level(level)
            .with_writer(std::io::stderr)
            .init();
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("Cannot start: {e}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(text) => {
            eprintln!("{text}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: Args) -> Result<(), String> {
    if !args.ui.join("index.html").is_file() {
        return Err(format!(
            "{} has no index.html. Run `npm --prefix ui run build`",
            args.ui.display()
        ));
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, args.port))
        .await
        .map_err(|e| format!("No port: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let guard = Guard::new(port);

    private_dir(&args.data).map_err(|e| format!("{}: {e}", args.data.display()))?;
    let data = args.data.canonicalize().map_err(|e| e.to_string())?;
    let extra_roots = match &args.ca {
        Some(file) => std::fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?,
        None => Vec::new(),
    };
    let host = Arc::new(TestHost::new(&data, args.keychain));
    let engine = Engine::start(
        EngineOptions {
            opened_dir: data.join("opened"),
            downloads_dir: data.join("downloads"),
            data_dir: data,
            resource_base: guard.origin(),
            platform: Platform::Web,
            version: env!("CARGO_PKG_VERSION").into(),
            oauth_clients: Vec::new(),
            extra_roots,
        },
        host.clone(),
    );
    let engine = engine
        .await
        .map_err(|e| format!("The engine did not start: {e}"))?;

    println!("{}", guard.address());
    let stop = Arc::new(Notify::new());
    let app = server::router(server::Shared {
        engine: engine.clone(),
        host,
        guard: Arc::new(guard),
        ui: args.ui.into(),
        events: broadcast::channel(64).0,
        stop: stop.clone(),
    });
    let served = tokio::select! {
        served = axum::serve(listener, app).into_future() => served.map_err(|e| e.to_string()),
        () = stop.notified() => Ok(()),
        () = signal() => Ok(()),
    };
    engine.stop().await;
    served
}

/// Ctrl+C, or what a test runner sends at the end.
async fn signal() {
    #[cfg(unix)]
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

fn private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}
