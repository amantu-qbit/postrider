//! What WebKit has to be told through the environment, because it has no setting for it or one that
//! comes too late.
//!
//! A sandbox for the process that shows the page. It reads what strangers have sent, and somebody
//! will find another hole in WebKit one day. In the sandbox that process sees neither the network nor
//! the files of the user, our mail store included. WebKit ends the whole program if it cannot make
//! one, which some systems forbid, so that is tried first.
//!
//! No graphics card. For lists and text it gains little and costs a lot: with it WebKit needs twice
//! the memory, and its drivers stay in our own process also when the window is long closed. Where
//! there is none (virtual machines, remote desktops) it takes seconds until something is on the
//! screen, and with some drivers nothing ever is. Whoever wants it starts the program with
//! `WEBKIT_DISABLE_DMABUF_RENDERER=0`.

use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

type Variable = (&'static str, &'static str);

const SANDBOX: Variable = ("WEBKIT_FORCE_SANDBOX", "1");
const NO_GRAPHICS_CARD: Variable = ("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
/// GTK and WebKit load the drivers also if nobody is going to use them, the one to look what they
/// can do, the other to find out which device they belong to.
const NO_DRIVERS_FOR_GTK: Variable = ("GDK_GL", "disable");
/// Only together with the sandbox. WebKit begins to listen to GTK's settings when it makes one, or
/// else when it looks for the device. With neither the page would never hear of dark colours, of the
/// fonts, or that the user wants no animations.
const NO_DRIVERS_FOR_WEBKIT: Variable = ("WEBKIT_WEB_RENDER_DEVICE_FILE", "/dev/null");

/// The two programs WebKit's sandbox consists of, where it looks for them.
const TOOL: &str = "/usr/bin/bwrap";
const PROXY: &str = "/usr/bin/xdg-dbus-proxy";
/// Normally it takes a few milliseconds.
const PATIENCE: Duration = Duration::from_secs(2);

static OURS: OnceLock<Vec<Variable>> = OnceLock::new();

/// Call it before other threads exist.
pub fn prepare() {
    let is_open = |v: &Variable| std::env::var_os(v.0).is_none();
    let mut ours = Vec::new();
    let sandbox = if is_open(&SANDBOX) {
        sandbox_works()
    } else {
        std::env::var_os(SANDBOX.0).is_some_and(|v| v == SANDBOX.1)
    };
    if sandbox {
        ours.push(SANDBOX);
    } else {
        tracing::warn!("the process that shows mail runs without a sandbox");
    }
    if is_open(&NO_GRAPHICS_CARD) {
        ours.extend([NO_GRAPHICS_CARD, NO_DRIVERS_FOR_GTK]);
        if sandbox {
            ours.push(NO_DRIVERS_FOR_WEBKIT);
        }
    }
    ours.retain(is_open);
    if crate::image::ours().is_some() {
        // The script in the image decides between light and dark before we start, and for good. What it
        // is really about is done in `theme`.
        // SAFETY: only this thread runs, so nobody else reads the environment.
        #[expect(unsafe_code)]
        unsafe {
            std::env::remove_var("GTK_THEME");
        }
    }
    for (name, value) in &ours {
        // SAFETY: only this thread runs, so nobody else reads the environment.
        #[expect(unsafe_code)]
        unsafe {
            std::env::set_var(name, value);
        }
    }
    let _ = OURS.set(ours);
}

/// What we have set and the user has not. Other programs must not hear of it.
pub fn ours() -> &'static [Variable] {
    OURS.get().map_or(&[], Vec::as_slice)
}

pub fn is_without_graphics_card() -> bool {
    ours().contains(&NO_GRAPHICS_CARD)
}

/// Do what WebKit is going to do: new namespaces of every kind, and a new `/proc`, which is what
/// containers forbid.
fn sandbox_works() -> bool {
    // In an AppImage all paths in WebKit's library lead into the image. There are no such programs,
    // and the sandbox would lack the libraries of the system.
    if crate::image::ours().is_some() || !std::path::Path::new(PROXY).exists() {
        return false;
    }
    let mut tool = Command::new(TOOL);
    tool.args(["--unshare-all", "--die-with-parent", "--ro-bind", "/", "/"])
        .args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"])
        // Any program that exists for certain.
        .args(["--", TOOL, "--version"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let Ok(mut child) = tool.spawn() else {
        return false;
    };
    let start = Instant::now();
    while start.elapsed() < PATIENCE {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => std::thread::sleep(Duration::from_millis(1)),
            Err(_) => return false,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    false
}
