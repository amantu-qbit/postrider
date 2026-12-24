//! gromox, the Exchange server of grommunio, if one is running here. `GROMOX_ENV` names a file
//! with lines `KEY=value`:
//!
//! - `GROMOX_URL`: where it speaks Exchange Web Services, with basic authentication.
//! - `GROMOX_LMTP`: host and port where it takes messages.
//! - `GROMOX_CA`: a PEM file with the certificate to trust.
//! - `GROMOX_DOMAIN`: the domain of its users.
//! - `GROMOX_USER`: a program that makes a user, given a name and a password.

use super::lmtp;
use super::{PASSWORD, Quirks, User};
use pr_net::{NetContext, NetOptions, roots_from_pem};
use std::collections::HashMap;
use std::net::TcpStream;

pub struct Gromox {
    env: HashMap<String, String>,
}

impl Gromox {
    /// `None`, with a note, if there is none.
    pub fn find() -> Option<Self> {
        let path = std::env::var("GROMOX_ENV").unwrap_or_default();
        let text = std::fs::read_to_string(&path).unwrap_or_default();
        let env: HashMap<String, String> = text
            .lines()
            .filter_map(|line| line.split_once('='))
            .map(|(key, value)| (key.to_owned(), value.to_owned()))
            .collect();
        let gromox = Self { env };
        let runs = gromox
            .env
            .get("GROMOX_LMTP")
            .is_some_and(|at| TcpStream::connect(at).is_ok());
        if !runs {
            eprintln!("skipped: gromox is not running (GROMOX_ENV={path})");
        }
        runs.then_some(gromox)
    }

    fn get(&self, key: &str) -> &str {
        self.env
            .get(key)
            .unwrap_or_else(|| panic!("{key} is not set"))
    }

    pub fn user(&self, name: &str) -> User {
        let name = lmtp::new_name(name);
        let made = std::process::Command::new(self.get("GROMOX_USER"))
            .args([&name, PASSWORD])
            .output()
            .unwrap();
        assert!(
            made.status.success(),
            "{}",
            String::from_utf8_lossy(&made.stderr)
        );
        let extra_roots = roots_from_pem(&std::fs::read(self.get("GROMOX_CA")).unwrap()).unwrap();
        let options = NetOptions {
            extra_roots,
            ..NetOptions::default()
        };
        let address = format!("{name}@{}", self.get("GROMOX_DOMAIN"));
        let (server, to) = (self.get("GROMOX_LMTP").to_owned(), address.clone());
        User {
            address,
            password: PASSWORD.into(),
            url: self.get("GROMOX_URL").to_owned(),
            net: NetContext::new(options).unwrap(),
            deliver: Box::new(move |message| lmtp::deliver(&server, &to, message)),
            quirks: Quirks {
                no_text_search: true,
                no_preview: true,
                nothing_is_inline: true,
                no_category_search: true,
                last_writer_wins: true,
                shows_hidden_recipients: true,
                ..Quirks::default()
            },
        }
    }
}
