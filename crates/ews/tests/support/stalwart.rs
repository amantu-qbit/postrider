//! Stalwart, which can speak Exchange Web Services, too. The testbed has one, but this part of it
//! has to be switched on with one more request at the end of `testbed/conf/stalwart.json.in`:
//! `[["x:Exchange/set", { "update": { "singleton": { "enable": true } } }]]`. `STALWART_ENV` names a
//! file like `testbed/run/env` with the addresses of another one.

use super::lmtp;
use super::{Quirks, User};
use pr_net::{NetContext, NetOptions, roots_from_pem};
use pr_types::MailProvider;
use std::collections::HashMap;

pub struct Stalwart {
    env: HashMap<String, String>,
}

impl Stalwart {
    /// `None`, with a note, if there is none.
    pub async fn find() -> Option<Self> {
        let testbed = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testbed/run/env");
        let other = std::env::var("STALWART_ENV").unwrap_or_default();
        for path in [&other, testbed] {
            let text = std::fs::read_to_string(path).unwrap_or_default();
            let env: HashMap<String, String> = text
                .lines()
                .filter_map(|line| line.split_once('='))
                .map(|(key, value)| (key.to_owned(), value.to_owned()))
                .collect();
            let stalwart = Self { env };
            if stalwart
                .env
                .contains_key("POSTRIDER_TESTBED_STALWART_HTTPS")
                && MailProvider::verify(&stalwart.user("probe").provider())
                    .await
                    .is_ok()
            {
                return Some(stalwart);
            }
        }
        eprintln!("skipped: there is no Stalwart with Exchange Web Services");
        None
    }

    fn get(&self, key: &str) -> &str {
        self.env
            .get(&format!("POSTRIDER_TESTBED_{key}"))
            .unwrap_or_else(|| panic!("{key} is not set"))
    }

    /// Every name is a user.
    pub fn user(&self, name: &str) -> User {
        let extra_roots = roots_from_pem(&std::fs::read(self.get("CA")).unwrap()).unwrap();
        let options = NetOptions {
            extra_roots,
            ..NetOptions::default()
        };
        let address = format!("{}@stalwart.test", lmtp::new_name(name));
        let port = self.get("STALWART_LMTP");
        let (server, to) = (format!("{}:{port}", self.get("HOST")), address.clone());
        User {
            address,
            password: self.get("PASSWORD").to_owned(),
            url: format!(
                "https://localhost:{}/EWS/Exchange.asmx",
                self.get("STALWART_HTTPS")
            ),
            net: NetContext::new(options).unwrap(),
            deliver: Box::new(move |message| lmtp::deliver(&server, &to, message)),
            quirks: Quirks {
                no_category_search: true,
                no_search_key: true,
                replies_to_everybody: true,
                ..Quirks::default()
            },
        }
    }
}
