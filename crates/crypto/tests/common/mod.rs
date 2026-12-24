//! Runs other people's implementations, so that tests do not only agree with themselves.
#![allow(dead_code)]

pub mod pki;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

/// 2026-12-01, the "today" of most tests.
pub const NOW: i64 = 1_796_083_200;
pub const DAY: i64 = 86_400;

/// Whether a program is installed. Set `PR_REQUIRE_TOOLS` where a missing one must not go
/// unnoticed.
///
/// Only on Linux: elsewhere these are often other programs with the same names (LibreSSL as `openssl`), or cannot cope
/// with the paths. What is tested with them is the same on all systems.
pub fn have(program: &str) -> bool {
    if !cfg!(target_os = "linux") {
        eprintln!("skipped: {program} is used on Linux only");
        return false;
    }
    // Programs differ in how they tell their version; it is enough that this one can be started.
    let asked = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let found = asked.is_ok();
    assert!(
        found || std::env::var_os("PR_REQUIRE_TOOLS").is_none(),
        "{program} is not installed"
    );
    if !found {
        eprintln!("skipped: {program} is not installed");
    }
    found
}

/// The same for programs that hardly any system offers: whoever runs all tests need not have them.
pub fn installed(program: &str) -> bool {
    let found = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok();
    if !found {
        eprintln!("skipped: {program} is not installed");
    }
    found
}

/// A directory that disappears with the value.
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        // Short, because gpg puts sockets there and their paths may only have 107 characters.
        let name = format!(
            "prc-{}-{}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn write(&self, name: &str, data: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, data).unwrap();
        path
    }

    pub fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.0.join(name)).unwrap()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs a program with `input` and returns everything it said.
pub fn run(command: &mut Command, input: &[u8]) -> Output {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("cannot start program");
    let mut stdin = child.stdin.take().unwrap();
    std::thread::scope(|s| {
        // A program that has seen enough closes its input early.
        s.spawn(move || {
            let _ = stdin.write_all(input);
        });
        child.wait_with_output().unwrap()
    })
}

/// Runs a program and returns its output. Panics if it fails.
pub fn succeed(command: &mut Command, input: &[u8]) -> Vec<u8> {
    let out = run(command, input);
    assert!(
        out.status.success(),
        "{command:?} failed:\n{}",
        text(&out.stderr)
    );
    out.stdout
}

pub fn text(data: &[u8]) -> String {
    String::from_utf8_lossy(data).into_owned()
}

/// GnuPG with a home directory of its own.
pub struct Gpg {
    pub home: TempDir,
}

impl Gpg {
    pub fn new() -> Option<Self> {
        have("gpg").then(|| Self {
            home: TempDir::new(),
        })
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new("gpg");
        c.arg("--homedir").arg(self.home.path());
        c.args([
            "--batch",
            "--yes",
            "--no-tty",
            "--pinentry-mode",
            "loopback",
            "--trust-model",
            "always",
        ]);
        c.args([
            "--status-fd",
            "2",
            "--no-auto-key-locate",
            "--with-subkey-fingerprint",
        ]);
        c.args(args);
        c
    }

    pub fn try_run(&self, args: &[&str], input: &[u8]) -> Output {
        run(&mut self.command(args), input)
    }

    /// Runs gpg and returns its output. Panics if it fails.
    pub fn run(&self, args: &[&str], input: &[u8]) -> Vec<u8> {
        self.run_full(args, input).stdout
    }

    /// Like `run`, with the status lines in `stderr`.
    pub fn run_full(&self, args: &[&str], input: &[u8]) -> Output {
        let out = self.try_run(args, input);
        assert!(
            out.status.success(),
            "gpg {args:?} failed:\n{}",
            text(&out.stderr)
        );
        out
    }

    /// Creates a key without password from the lines of a parameter file.
    pub fn generate(&self, user: &str, parameters: &str) -> String {
        let (name, email) = user.trim_end_matches('>').split_once(" <").unwrap();
        let script = format!(
            "%no-protection\n{parameters}\nName-Real: {name}\nName-Email: {email}\n%commit\n"
        )
        .replace("; ", "\n");
        let out = self.run_full(&["--full-generate-key"], script.as_bytes());
        let status = text(&out.stderr);
        let line = status.lines().find(|l| l.contains("KEY_CREATED")).unwrap();
        line.split_whitespace().last().unwrap().to_owned()
    }

    pub fn import(&self, key: &[u8]) {
        self.run(&["--import"], key);
    }
}

impl Drop for Gpg {
    fn drop(&mut self) {
        let _ = Command::new("gpgconf")
            .arg("--homedir")
            .arg(self.home.path())
            .args(["--kill", "all"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

pub const CURVE25519: &str = "Key-Type: EDDSA; Key-Curve: ed25519; Key-Usage: sign; Subkey-Type: ECDH; Subkey-Curve: cv25519; Subkey-Usage: encrypt; Expire-Date: 0";
pub const RSA3072: &str = "Key-Type: RSA; Key-Length: 3072; Key-Usage: sign; Subkey-Type: RSA; Subkey-Length: 3072; Subkey-Usage: encrypt; Expire-Date: 0";
pub const RSA1024: &str = "Key-Type: RSA; Key-Length: 1024; Key-Usage: sign; Subkey-Type: RSA; Subkey-Length: 1024; Subkey-Usage: encrypt; Expire-Date: 0";
pub const P256: &str = "Key-Type: ECDSA; Key-Curve: nistp256; Key-Usage: sign; Subkey-Type: ECDH; Subkey-Curve: nistp256; Subkey-Usage: encrypt; Expire-Date: 0";
pub const P384: &str = "Key-Type: ECDSA; Key-Curve: nistp384; Key-Usage: sign; Subkey-Type: ECDH; Subkey-Curve: nistp384; Subkey-Usage: encrypt; Expire-Date: 0";
pub const P521: &str = "Key-Type: ECDSA; Key-Curve: nistp521; Key-Usage: sign; Subkey-Type: ECDH; Subkey-Curve: nistp521; Subkey-Usage: encrypt; Expire-Date: 0";
pub const BRAINPOOL256: &str = "Key-Type: ECDSA; Key-Curve: brainpoolP256r1; Key-Usage: sign; Subkey-Type: ECDH; Subkey-Curve: brainpoolP256r1; Subkey-Usage: encrypt; Expire-Date: 0";
pub const DSA_ELGAMAL: &str = "Key-Type: DSA; Key-Length: 2048; Key-Usage: sign; Subkey-Type: ELG-E; Subkey-Length: 2048; Subkey-Usage: encrypt; Expire-Date: 0";
