//! What a server can do.

use crate::wire::cursor::{lossy, parse_number};
use std::collections::BTreeSet;

/// The words of a CAPABILITY response, in upper case.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Caps(BTreeSet<String>);

impl Caps {
    pub fn parse(words: &[u8]) -> Self {
        let words = words
            .split(u8::is_ascii_whitespace)
            .filter(|w| !w.is_empty() && w.len() <= 100);
        Self(
            words
                .take(300)
                .map(|w| lossy(w).to_ascii_uppercase())
                .collect(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn has(&self, name: &str) -> bool {
        self.0.contains(name)
    }

    /// The server said that it can do something, and it cannot.
    pub fn remove(&mut self, name: &str) {
        self.0.remove(name);
    }

    /// The values of `NAME=value`.
    fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.0
            .iter()
            .filter_map(move |w| w.strip_prefix(name)?.strip_prefix('='))
    }

    /// SASL mechanisms.
    pub fn auth(&self) -> Vec<&str> {
        self.values("AUTH").collect()
    }

    /// The largest message the server takes, where it says so (RFC 7889).
    pub fn append_limit(&self) -> Option<u64> {
        self.values("APPENDLIMIT")
            .find_map(|v| parse_number(v.as_bytes()))
    }

    /// Mod-sequences. QRESYNC includes them.
    pub fn condstore(&self) -> bool {
        self.has("CONDSTORE") || self.has("QRESYNC")
    }

    /// Whether a literal of this size can be sent without asking.
    pub fn literal_at_once(&self, size: usize) -> bool {
        // RFC 7888: LITERAL- and IMAP4rev2 allow it up to this size. But Exchange Online announces
        // the latter without knowing it, so it only counts where there is nothing else.
        self.has("LITERAL+") || size <= 4096 && (self.has("LITERAL-") || self.is_rev2_only())
    }

    /// An extension that is part of IMAP4rev2, where only that is spoken.
    pub fn has_or_rev2(&self, name: &str) -> bool {
        self.has(name) || self.is_rev2_only()
    }

    /// Names are in UTF-8, without anybody having asked for it.
    pub fn is_rev2_only(&self) -> bool {
        self.has("IMAP4REV2") && !self.has("IMAP4REV1") && !self.has("IMAP4")
    }

    pub fn is_google(&self) -> bool {
        self.has("X-GM-EXT-1")
    }

    /// What is worth showing on a page about the connection.
    pub fn notable(&self) -> Vec<String> {
        const NOTABLE: [&str; 25] = [
            "IMAP4REV2",
            "QRESYNC",
            "CONDSTORE",
            "NOTIFY",
            "IDLE",
            "OBJECTID",
            "OBJECTID+",
            "MOVE",
            "UIDPLUS",
            "ESEARCH",
            "SORT",
            "LIST-EXTENDED",
            "LIST-STATUS",
            "SPECIAL-USE",
            "COMPRESS=DEFLATE",
            "LITERAL+",
            "LITERAL-",
            "PREVIEW",
            "QUOTA",
            "UTF8=ACCEPT",
            "UTF8=ONLY",
            "ID",
            "NAMESPACE",
            "X-GM-EXT-1",
            "BINARY",
        ];
        NOTABLE
            .iter()
            .filter(|n| self.has(n))
            .map(|n| (*n).to_owned())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_servers_say() {
        let c = Caps::parse(
            b"IMAP4rev1 sasl-ir AUTH=PLAIN auth=Login  LITERAL- APPENDLIMIT=35651584 IDLE",
        );
        assert!(c.has("SASL-IR") && c.has("IDLE") && !c.has("MOVE"));
        assert_eq!(c.auth(), ["LOGIN", "PLAIN"]);
        assert_eq!(c.append_limit(), Some(35_651_584));
        assert!(c.literal_at_once(4096) && !c.literal_at_once(4097));
        assert!(!c.is_rev2_only());
        assert_eq!(Caps::parse(b"APPENDLIMIT").append_limit(), None);
        assert!(Caps::parse(b"IMAP4rev2").is_rev2_only());
        assert!(Caps::parse(b"LITERAL+").literal_at_once(1 << 30));
        assert!(Caps::parse(b"QRESYNC").condstore());
    }
}
