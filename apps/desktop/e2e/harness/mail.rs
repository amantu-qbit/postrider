//! A real account on one of the servers of the testbed (`testbed/README.md`), in the real program.

use super::desk::binary;
use super::{Desk, Driven, Page, until};
use pr_testbed::{Server, Testbed, User, lag::Lag};
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;

/// The interface shows mail.
pub const MAIL: &str = "document.querySelector('.app') && document.querySelector('nav')";

/// The mail servers.
pub struct Servers(pub Testbed);

impl Servers {
    /// `None`, with a note, where they do not run.
    pub fn get() -> Option<Self> {
        let found = Testbed::get();
        if found.is_none() {
            eprintln!("skipped: the testbed is not running");
        }
        found.map(Self)
    }

    /// Somebody new on the server with every extension.
    pub fn user(&self, name: &str) -> User {
        self.0.user_on(Server::Full, name)
    }

    /// Makes a program trust their certificates, the way an administrator adds an authority to a system.
    pub fn trusted(&self) -> impl Fn(&mut Command) + use<> {
        let ca = self.0.ca_file().to_owned();
        move |command| {
            command.env("SSL_CERT_FILE", &ca);
        }
    }

    pub fn deliver(&self, user: &User, subject: &str, text: &str) {
        let id = format!("{:016x}", rand::random::<u64>());
        self.0.deliver(user, format!(
            "From: Ada Lovelace <ada@example.org>\r\nTo: {}\r\nSubject: {subject}\r\nMessage-ID: <{id}@example.org>\r\n\
             MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{text}\r\n",
            user.name
        ).as_bytes());
    }

    /// A message with a file.
    pub fn deliver_file(&self, user: &User, subject: &str, text: &str, name: &str, content: &str) {
        let id = format!("{:016x}", rand::random::<u64>());
        self.0.deliver(user, format!(
            "From: Ada Lovelace <ada@example.org>\r\nTo: {}\r\nSubject: {subject}\r\nMessage-ID: <{id}@example.org>\r\n\
             MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b1\r\n\r\n\
             --b1\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{text}\r\n\
             --b1\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n\r\n{content}\r\n\
             --b1--\r\n",
            user.name
        ).as_bytes());
    }

    pub fn deliver_html(&self, user: &User, subject: &str, html: &str) {
        let id = format!("{:016x}", rand::random::<u64>());
        self.0.deliver(user, format!(
            "From: Ada Lovelace <ada@example.org>\r\nTo: {}\r\nSubject: {subject}\r\nMessage-ID: <{id}@example.org>\r\n\
             MIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{}\r\n",
            user.name, html.replace('\n', "\r\n")
        ).as_bytes());
    }

    /// Subjects in a folder, as another device sees them.
    pub fn subjects(&self, user: &User, folder: &str) -> Vec<String> {
        let mut imap = self.0.imap(user);
        if !imap.folders().iter().any(|f| f.name == folder) {
            return Vec::new();
        }
        let uids = imap.uids(folder);
        uids.into_iter()
            .filter_map(|uid| {
                let raw = String::from_utf8_lossy(&imap.raw(folder, uid)).into_owned();
                let line = raw.lines().find_map(|l| l.strip_prefix("Subject: "))?;
                Some(line.trim().to_owned())
            })
            .collect()
    }

    /// What the program has to know about an account. With lines of one's own in front of the servers.
    pub fn config(&self, user: &User, incoming: Option<&Lag>, outgoing: Option<&Lag>) -> Value {
        let server = |port: u16| json!({ "host": self.0.host(), "port": port, "tls": "implicit", "username": user.name, "auth": "auto" });
        json!({
            "incoming": { "protocol": "imap", "server": server(incoming.map_or(self.0.full().imaps, Lag::port)) },
            "outgoing": { "protocol": "smtp", "server": server(outgoing.map_or(self.0.postfix().submissions, Lag::port)) },
            "sieve": null,
            "sign_in": { "type": "password" },
        })
    }
}

impl Desk {
    /// The program with scripts for the page and with this account, which shows its inbox.
    pub fn with_account(&self, servers: &Servers, user: &User) -> Driven {
        self.with_account_as(&binary(), servers, user)
    }

    /// The same with a program that starts the one under test in its own place.
    pub fn with_account_as(&self, program: &Path, servers: &Servers, user: &User) -> Driven {
        let app = self.driven_as(program, &[], servers.trusted());
        app.page
            .wait("the interface", "document.querySelector('.app')");
        app.page.add(user, &servers.config(user, None, None));
        app
    }
}

impl Page {
    /// An answer that is no refusal.
    #[track_caller]
    pub fn ask(&self, method: &str, params: &Value) -> Value {
        let answer = self.rpc(method, params);
        assert!(answer.get("rejected").is_none(), "{method}: {answer}");
        answer
    }

    /// Adds an account past the interface, and shows its inbox.
    #[track_caller]
    pub fn add(&self, user: &User, config: &Value) {
        self.ask(
            "accounts.add",
            &json!({
                "email": user.name, "name": "", "display_name": "Ada Lovelace", "color": null, "config": config,
                "password": user.password, "smtp_password": null, "oauth_flow": null,
            }),
        );
        self.change("onboarding_done", &json!(true));
        self.run("window.isOld = true; location.hash = '#/inbox'; location.reload(); return 0");
        self.wait("the new page", "!window.isOld");
        self.wait("the inbox", MAIL);
    }

    /// Changes one of the settings.
    #[track_caller]
    pub fn change(&self, name: &str, value: &Value) {
        let mut settings = self.ask("app.bootstrap", &json!({}))["settings"].take();
        settings[name] = value.clone();
        self.ask("settings.set", &settings);
    }

    /// Until there is a conversation with these words in the list.
    #[track_caller]
    pub fn row(&self, words: &str) {
        self.wait(
            &format!("a conversation about {words}"),
            &format!("[...document.querySelectorAll('[role=row]')].some((r) => r.textContent.includes({words:?}))"),
        );
    }

    /// Opens the conversation with these words in the list.
    #[track_caller]
    pub fn open(&self, words: &str) {
        self.row(words);
        self.run(&format!(
            "[...document.querySelectorAll('[role=row]')].find((r) => r.textContent.includes({words:?})).click(); return 0"
        ));
        self.wait("the message", "document.querySelector('article iframe')");
    }

    /// Presses a button by its name, as a user would find it.
    #[track_caller]
    pub fn press(&self, name: &str) {
        let find = format!(
            "[...document.querySelectorAll('button, a, [role=menuitem]')].filter((b) => b.checkVisibility())
                .find((b) => (b.getAttribute('aria-label') ?? b.textContent).trim().startsWith({name:?}))"
        );
        self.wait(name, &find);
        self.run(&format!("{find}.click(); return 0"));
    }
}

/// Until the server says so.
#[track_caller]
pub fn on_server(what: &str, mut check: impl FnMut() -> bool) {
    until(what, || check().then_some(()));
}
