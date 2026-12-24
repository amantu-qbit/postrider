//! A real GNOME Keyring on the private bus.

use super::{Desk, until};
use std::io::Write as _;
use std::process::Stdio;

const PASSWORD: &str = "open sesame";

impl Desk {
    /// As after logging in with the password.
    pub fn start_keyring(&mut self) {
        self.keyring(&["--unlock"], PASSWORD);
        until("the keyring to be unlocked", || {
            self.dir
                .join("share/keyrings/login.keyring")
                .exists()
                .then_some(())
        });
    }

    /// As after logging in without a password. Needs one that has been used before. A program that wants
    /// something from it makes a window ask for the password.
    pub fn start_locked_keyring(&mut self) {
        let service = "[D-BUS Service]\nName=org.gnome.keyring.SystemPrompter\nExec=/usr/libexec/gcr-prompter\n";
        std::fs::write(
            self.dir
                .join("services/org.gnome.keyring.SystemPrompter.service"),
            service,
        )
        .unwrap();
        // The bus looks at the folder only when it is told to.
        self.tool(
            "dbus-send",
            &[
                "--session",
                "--print-reply",
                "--dest=org.freedesktop.DBus",
                "/",
                "org.freedesktop.DBus.ReloadConfig",
            ],
        );
        self.keyring(&[], "");
    }

    pub fn stop_keyring(&mut self) {
        let mut child = self.take_child("gnome-keyring-d");
        let _ = child.kill();
        let _ = child.wait();
    }

    #[track_caller]
    pub fn wait_for_keyring_question(&self) {
        until("the question for the password", || {
            let found = self.tool(
                "xdotool",
                &["search", "--onlyvisible", "--class", "gcr-prompter"],
            );
            (!found.trim().is_empty()).then_some(())
        });
        std::thread::sleep(std::time::Duration::from_millis(500));
    }

    /// Type the password into the window that asks for it.
    #[track_caller]
    pub fn answer_keyring(&self) {
        self.wait_for_keyring_question();
        self.type_text(PASSWORD);
        self.keys(&["Return"]);
    }

    #[track_caller]
    pub fn refuse_keyring(&self) {
        self.wait_for_keyring_question();
        self.keys(&["Escape"]);
    }

    /// The program's entries, as `secret-tool` prints them.
    pub fn entries(&self) -> String {
        self.tool(
            "secret-tool",
            &["search", "--all", "application", "org.postrider.Postrider"],
        )
    }

    fn keyring(&mut self, args: &[&str], password: &str) {
        let mut child = self
            .command("gnome-keyring-daemon")
            .args(["--foreground", "--components=secrets"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(password.as_bytes())
            .unwrap();
        self.keep(child);
        until("the keyring", || {
            let names = self.tool(
                "dbus-send",
                &[
                    "--session",
                    "--print-reply",
                    "--dest=org.freedesktop.DBus",
                    "/",
                    "org.freedesktop.DBus.ListNames",
                ],
            );
            names.contains("org.freedesktop.secrets").then_some(())
        });
    }
}
