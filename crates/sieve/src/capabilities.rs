//! What a server says about itself (RFC 5804, 1.7).

use crate::reply::Word;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// More extensions than exist.
const MAX: usize = 500;

/// What a server can do. Worth keeping, to tell without a connection which filters it could run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// The server's name for itself, such as `Dovecot Pigeonhole`.
    pub implementation: String,
    /// The extensions of the filter language, such as `fileinto`.
    pub extensions: BTreeSet<String>,
    /// To how many addresses a message can be forwarded. `None` if the server does not say.
    pub max_redirects: Option<u32>,
    /// A script can be checked without storing it.
    pub can_check: bool,
    /// Ways to sign in. Only interesting before that.
    #[serde(skip)]
    pub(crate) sasl: Vec<String>,
    #[serde(skip)]
    pub(crate) starttls: bool,
}

impl Capabilities {
    /// Whether the filter language has this extension.
    #[must_use]
    pub fn has(&self, extension: &str) -> bool {
        self.extensions.contains(extension)
    }

    /// The regular expressions of this server see characters. With all others it is safer to think
    /// that they see bytes.
    pub(crate) fn knows_characters(&self) -> bool {
        self.implementation
            .to_ascii_lowercase()
            .contains("stalwart")
    }

    pub(crate) fn add(&mut self, line: &[Word]) {
        let (Some(Word::String(name)), value) = (line.first(), line.get(1)) else {
            return;
        };
        let value = match value {
            Some(Word::String(value)) => value.as_str(),
            _ => "",
        };
        let words = || value.split_ascii_whitespace().take(MAX);
        match name.to_ascii_uppercase().as_str() {
            "IMPLEMENTATION" => value.clone_into(&mut self.implementation),
            "SIEVE" => self.extensions = words().map(str::to_ascii_lowercase).collect(),
            "SASL" => self.sasl = words().map(str::to_owned).collect(),
            "STARTTLS" => self.starttls = true,
            "MAXREDIRECTS" => self.max_redirects = value.parse().ok(),
            "VERSION" => self.can_check = true,
            _ => {}
        }
    }
}
