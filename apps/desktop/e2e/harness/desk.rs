//! The desktop: screen, window manager, buses and folders.

use super::bus::{self, StandIns};
use super::process::processes_below;
use super::until;
use serde_json::Value;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Condvar, Mutex};

/// Everything the tests start, so that a computer without it hears a reason instead of a panic.
/// `apps/desktop/README.md` names the packages.
const TOOLS: &[&str] = &[
    "Xvfb",
    "openbox",
    "dbus-daemon",
    "dbus-send",
    "gnome-keyring-daemon",
    "secret-tool",
    "WebKitWebDriver",
    "xdotool",
    "wmctrl",
    "xclip",
    "import",
    "convert",
];
/// Each one starts four or more processes.
const AT_ONCE: usize = 2;

pub struct Desk {
    pub dir: PathBuf,
    display: String,
    /// On both buses, for the tests to look at and to pull strings.
    pub others: StandIns,
    /// End in this order.
    children: Vec<Child>,
    _place: Place,
}

/// A child that ends with the test.
pub struct Program {
    pub child: Child,
    pub log: PathBuf,
}

/// Where a program that was given nothing else keeps its data.
pub fn data_dir(desk: &Desk) -> PathBuf {
    desk.dir.join("data")
}

impl Desk {
    /// `None`, with a note, if this computer lacks something.
    pub fn new() -> Option<Self> {
        Self::with(|_| {})
    }

    /// The same with a say in what others there are on the bus.
    pub fn with(choose: impl FnOnce(&mut bus::Choice)) -> Option<Self> {
        if let Some(missing) = TOOLS.iter().find(|t| !in_path(t)) {
            eprintln!("skipped: {missing} is not installed");
            return None;
        }
        let place = Place::take();
        let dir =
            std::env::temp_dir().join(format!("postrider-e2e-{:016x}", rand::random::<u64>()));
        for sub in [
            "", "home", "run", "config", "cache", "share", "shots", "services",
        ] {
            let sub = dir.join(sub);
            std::fs::create_dir(&sub).unwrap();
            std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mut children = Vec::new();
        let mut screen = Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-screen",
                "0",
                "1400x900x24",
                "-nolisten",
                "tcp",
                "-noreset",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut number = String::new();
        BufReader::new(screen.stdout.take().unwrap())
            .read_line(&mut number)
            .unwrap();
        children.push(screen);
        let display = format!(":{}", number.trim());
        for bus in ["session", "system"] {
            children.push(start_bus(&dir, &display, bus));
        }
        let mut choice = bus::Choice::default();
        choose(&mut choice);
        let others = StandIns::start(&dir, &choice);
        let mut desk = Self {
            dir,
            display,
            others,
            children,
            _place: place,
        };
        let manager = desk
            .command("openbox")
            .arg("--sm-disable")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        desk.children.push(manager);
        if choice.keychain {
            desk.start_keyring();
        }
        until("the window manager", || {
            desk.tool("wmctrl", &["-m"])
                .contains("Openbox")
                .then_some(())
        });
        Some(desk)
    }

    /// A program that sees this desktop and nothing of the real one.
    pub fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut c = Command::new(program);
        let at = |sub: &str| self.dir.join(sub);
        c.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            // The first exists everywhere, the second needs no files of its own.
            .env("LANG", "C.UTF-8")
            .env("LANGUAGE", "en_US")
            .env("DISPLAY", &self.display)
            .env("GDK_BACKEND", "x11")
            .env("LIBGL_ALWAYS_SOFTWARE", "1")
            .env("NO_AT_BRIDGE", "1")
            .env("GSETTINGS_BACKEND", "keyfile")
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={}", at("session").display()),
            )
            .env(
                "DBUS_SYSTEM_BUS_ADDRESS",
                format!("unix:path={}", at("system").display()),
            )
            .env("HOME", at("home"))
            .env("XDG_RUNTIME_DIR", at("run"))
            .env("XDG_CONFIG_HOME", at("config"))
            .env("XDG_CACHE_HOME", at("cache"))
            .env("XDG_DATA_HOME", at("share"))
            .env("POSTRIDER_LOG", "debug")
            .stdin(Stdio::null());
        c
    }

    /// End it together with the desktop.
    pub fn keep(&mut self, child: Child) {
        self.children.push(child);
    }

    /// The last child whose name in the process table is this.
    pub fn take_child(&mut self, name: &str) -> Child {
        let is = |c: &Child| {
            std::fs::read_to_string(format!("/proc/{}/comm", c.id()))
                .is_ok_and(|n| n.trim() == name)
        };
        let at = self
            .children
            .iter()
            .rposition(is)
            .unwrap_or_else(|| panic!("{name} does not run"));
        self.children.remove(at)
    }

    /// Start the program like a user would.
    pub fn start(&self, args: &[&str]) -> Program {
        self.start_with(args, |_| {})
    }

    pub fn start_with(&self, args: &[&str], change: impl FnOnce(&mut Command)) -> Program {
        let log = self.dir.join(format!("log-{:08x}", rand::random::<u32>()));
        let out = std::fs::File::create(&log).unwrap();
        let mut command = self.command(binary());
        command
            .arg("--data-dir")
            .arg(data_dir(self))
            .args(args)
            .stdout(out.try_clone().unwrap())
            .stderr(out);
        change(&mut command);
        Program {
            child: command.spawn().unwrap(),
            log,
        }
    }

    /// Run a tool and return what it printed.
    pub fn tool(&self, name: &str, args: &[&str]) -> String {
        let out = self
            .command(name)
            .args(args)
            .stderr(Stdio::null())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Let the running program handle this event as if the engine had sent it. Debug builds only.
    pub fn inject(&self, event: &Value) {
        self.pass_on(&serde_json::json!({ "inject": event }));
    }

    /// Talk to the running program the way a second start does.
    pub fn pass_on(&self, request: &Value) {
        let socket = until("the program's socket", || {
            find(&self.dir.join("run/postrider"), "instance")
        });
        let mut stream = until("a connection", || UnixStream::connect(&socket).ok());
        stream.write_all(format!("{request}\n").as_bytes()).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        assert_eq!(answer, "ok");
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        // The window manager first, the screen last.
        for child in self.children.iter_mut().rev() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if std::env::var_os("E2E_KEEP").is_some() || std::thread::panicking() {
            eprintln!("logs and screenshots are in {}", self.dir.display());
        } else {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

impl Program {
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    /// Itself and what it has started.
    pub fn processes(&self) -> Vec<(u32, String)> {
        processes_below(self.pid())
    }

    pub fn is_running(&mut self) -> bool {
        self.child.try_wait().unwrap().is_none()
    }

    /// Wait for its end.
    pub fn ended(&mut self) -> std::process::ExitStatus {
        until("the program to end", || self.child.try_wait().unwrap())
    }

    pub fn signal(&self, signal: &str) {
        signal_to(self.pid(), signal);
    }
}

pub fn signal_to(pid: u32, signal: &str) {
    assert!(
        Command::new("kill")
            .args([&format!("-{signal}"), &pid.to_string()])
            .status()
            .unwrap()
            .success()
    );
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The build under test.
pub fn binary() -> PathBuf {
    std::env::var_os("POSTRIDER_BIN").map_or(env!("CARGO_BIN_EXE_postrider").into(), PathBuf::from)
}

fn start_bus(dir: &Path, display: &str, name: &str) -> Child {
    let config = dir.join(format!("{name}.conf"));
    let socket = dir.join(name);
    let text = format!(
        r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig><type>session</type><listen>unix:path={}</listen><auth>EXTERNAL</auth><servicedir>{}</servicedir>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>"#,
        socket.display(),
        dir.join("services").display()
    );
    std::fs::write(&config, text).unwrap();
    let child = Command::new("dbus-daemon")
        .args(["--nofork", "--nopidfile", "--config-file"])
        .arg(&config)
        // For the services it starts.
        .env("DISPLAY", display)
        .env("HOME", dir.join("home"))
        .env("XDG_RUNTIME_DIR", dir.join("run"))
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    until("the message bus", || UnixStream::connect(&socket).ok());
    child
}

fn find(dir: &Path, name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?.flatten();
    entries.map(|e| e.path().join(name)).find(|p| p.exists())
}

pub fn in_path(tool: &str) -> bool {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .any(|d| d.join(tool).exists())
}

static TAKEN: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

/// One of a few desktops that may exist at the same time.
struct Place;

impl Place {
    fn take() -> Self {
        let guard = TAKEN.0.lock().unwrap();
        *TAKEN.1.wait_while(guard, |n| *n >= AT_ONCE).unwrap() += 1;
        Self
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        *TAKEN.0.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        TAKEN.1.notify_one();
    }
}
