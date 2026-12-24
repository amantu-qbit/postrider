//! What the server can do (CAPA, RFC 2449).

use std::time::Duration;

/// Nobody has more, and the server decides how many there are.
const MAX_MECHANISMS: usize = 50;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Capabilities {
    /// The server knows the command. If not, everything is found out by trying.
    pub known: bool,
    pub stls: bool,
    pub user: bool,
    /// SASL mechanisms.
    pub sasl: Vec<String>,
    pub top: bool,
    pub uidl: bool,
    pub pipelining: bool,
    /// Messages are sent as they are, with UTF-8 in the header if that is what they have
    /// (RFC 6856).
    pub utf8: bool,
    /// How much time has to pass between two sessions.
    pub login_delay: Option<Duration>,
    /// Whatever has been read is deleted at the end of the session (`EXPIRE 0`).
    pub expires_at_once: bool,
}

impl Capabilities {
    /// Takes a line of the list.
    pub fn add(&mut self, line: &[u8]) {
        let line = String::from_utf8_lossy(line);
        let mut words = line.split_ascii_whitespace();
        let Some(name) = words.next() else { return };
        match name.to_ascii_uppercase().as_str() {
            "STLS" => self.stls = true,
            "USER" => self.user = true,
            "TOP" => self.top = true,
            "UIDL" => self.uidl = true,
            "PIPELINING" => self.pipelining = true,
            "UTF8" => self.utf8 = true,
            "SASL" => {
                let room = MAX_MECHANISMS.saturating_sub(self.sasl.len());
                self.sasl.extend(words.take(room).map(str::to_owned));
            }
            "LOGIN-DELAY" => {
                self.login_delay = words
                    .next()
                    .and_then(|n| n.parse().ok())
                    .map(Duration::from_secs);
            }
            "EXPIRE" => self.expires_at_once = words.next() == Some("0"),
            _ => {}
        }
    }

    /// For the diagnostics page.
    pub fn features(&self) -> Vec<String> {
        let mut features: Vec<String> = [
            (self.stls, "STLS"),
            (self.user, "USER"),
            (self.top, "TOP"),
            (self.uidl, "UIDL"),
            (self.pipelining, "PIPELINING"),
            (self.utf8, "UTF8"),
            (self.expires_at_once, "EXPIRE 0"),
        ]
        .into_iter()
        .filter(|(has, _)| *has)
        .map(|(_, name)| name.to_owned())
        .collect();
        if let Some(delay) = self.login_delay {
            features.push(format!("LOGIN-DELAY {}", delay.as_secs()));
        }
        features.extend(self.sasl.iter().map(|m| format!("SASL {m}")));
        features
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list() {
        let mut caps = Capabilities::default();
        for line in [
            "TOP",
            "user",
            "SASL PLAIN SCRAM-SHA-256",
            "LOGIN-DELAY 900 USER",
            "EXPIRE 0",
            "",
            "IMPLEMENTATION Shlemazle-Plotz-v302",
            "STLS now",
        ] {
            caps.add(line.as_bytes());
        }
        let expected = Capabilities {
            stls: true,
            user: true,
            top: true,
            sasl: vec!["PLAIN".into(), "SCRAM-SHA-256".into()],
            login_delay: Some(Duration::from_secs(900)),
            expires_at_once: true,
            ..Capabilities::default()
        };
        assert_eq!(caps, expected);
        caps.add(b"EXPIRE NEVER");
        caps.add(b"LOGIN-DELAY soon");
        assert!(!caps.expires_at_once && caps.login_delay.is_none());
    }

    #[test]
    fn the_server_does_not_decide_about_our_memory() {
        let mut caps = Capabilities::default();
        for _ in 0..100 {
            caps.add(format!("SASL{}", " X".repeat(100)).as_bytes());
        }
        assert_eq!(caps.sasl.len(), MAX_MECHANISMS);
    }
}
