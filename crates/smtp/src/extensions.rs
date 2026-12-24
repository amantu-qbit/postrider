//! What the server can do, from its answer to EHLO.

use crate::reply::Reply;

/// The extensions this crate makes use of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Extensions {
    pub start_tls: bool,
    /// SASL mechanisms (RFC 4954).
    pub auth: Vec<String>,
    /// RFC 1870: the size of a message can be announced.
    pub size: bool,
    /// The largest message the server takes, if it says so.
    pub max_size: Option<u64>,
    /// RFC 2920.
    pub pipelining: bool,
    /// RFC 6152.
    pub eight_bit_mime: bool,
    /// RFC 6531.
    pub smtp_utf8: bool,
    /// RFC 3030.
    pub chunking: bool,
    /// RFC 8689.
    pub require_tls: bool,
}

impl Extensions {
    /// The first line of the reply only greets.
    pub fn parse(reply: &Reply) -> Self {
        let mut found = Self::default();
        for line in reply.lines.iter().skip(1) {
            // Before there was a standard, servers wrote `AUTH=LOGIN PLAIN`. Some still do, for the
            // programs of that time.
            let mut words = line.split(|c: char| c.is_ascii_whitespace() || c == '=');
            let keyword = words.next().unwrap_or_default().to_ascii_uppercase();
            let mut words = words.filter(|w| !w.is_empty());
            match keyword.as_str() {
                "STARTTLS" => found.start_tls = true,
                "PIPELINING" => found.pipelining = true,
                "8BITMIME" => found.eight_bit_mime = true,
                "SMTPUTF8" => found.smtp_utf8 = true,
                "CHUNKING" => found.chunking = true,
                "REQUIRETLS" => found.require_tls = true,
                "SIZE" => {
                    found.size = true;
                    // 0 means that there is no fixed limit.
                    let limit = words.next().and_then(|n| n.parse().ok());
                    found.max_size = limit.filter(|n| *n > 0);
                }
                "AUTH" => {
                    for mechanism in words {
                        if !found.auth.iter().any(|m| m.eq_ignore_ascii_case(mechanism)) {
                            found.auth.push(mechanism.to_owned());
                        }
                    }
                }
                _ => {}
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(lines: &[&str]) -> Extensions {
        Extensions::parse(&Reply {
            code: 250,
            status: None,
            lines: lines.iter().map(|l| (*l).to_owned()).collect(),
        })
    }

    #[test]
    fn what_postfix_says() {
        let found = parse(&[
            "mail.example.org",
            "PIPELINING",
            "SIZE 10485760",
            "ETRN",
            "AUTH PLAIN LOGIN",
            "AUTH=PLAIN LOGIN",
            "ENHANCEDSTATUSCODES",
            "8BITMIME",
            "DSN",
            "SMTPUTF8",
            "CHUNKING",
        ]);
        let expected = Extensions {
            start_tls: false,
            auth: vec!["PLAIN".into(), "LOGIN".into()],
            size: true,
            max_size: Some(10_485_760),
            pipelining: true,
            eight_bit_mime: true,
            smtp_utf8: true,
            chunking: true,
            require_tls: false,
        };
        assert_eq!(found, expected);
    }

    #[test]
    fn spelling_and_limits_vary() {
        let found = parse(&["PIPELINING", "starttls ", "Auth xoauth2", "requiretls"]);
        assert!(!found.pipelining, "the first line is only a greeting");
        assert!(found.start_tls && found.require_tls);
        assert_eq!(found.auth, ["xoauth2"]);
        for (line, size, max) in [
            ("SIZE", true, None),
            ("SIZE 0", true, None),
            ("SIZE many", true, None),
            ("SIZE 99999999999999999999999", true, None),
            ("size  35882577", true, Some(35_882_577)),
            ("SIZEABLE 5", false, None),
        ] {
            let found = parse(&["x", line]);
            assert_eq!((found.size, found.max_size), (size, max), "{line}");
        }
        assert_eq!(parse(&[]), Extensions::default());
    }
}
