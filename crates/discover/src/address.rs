//! Addresses and server names in one form each, so that they can be compared.

use pr_types::{Error, Result};
use std::fmt;

/// An address as the user typed it, taken apart. The two halves have different rules: the domain may
/// be looked up anywhere, the part before the @ goes to nobody but servers of that domain.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Address {
    local: String,
    domain: String,
    shown: String,
}

impl Address {
    pub(crate) fn parse(text: &str) -> Result<Self> {
        let invalid = || Error::invalid("This is not an email address");
        let text = text.trim();
        // 64 bytes for the name, 255 for the domain. Nobody has more, so more is not an address.
        if text.len() > 320 || text.chars().any(char::is_control) {
            return Err(invalid());
        }
        let (local, domain) = text.rsplit_once('@').ok_or_else(invalid)?;
        let quoted = local.len() > 2 && local.starts_with('"') && local.ends_with('"');
        if local.is_empty() || !quoted && local.contains(|c: char| c.is_whitespace() || c == '@') {
            return Err(invalid());
        }
        Ok(Self {
            local: local.to_owned(),
            domain: server_name(domain).ok_or_else(invalid)?,
            shown: domain.trim_end_matches('.').to_lowercase(),
        })
    }

    /// The whole address, the way servers know it as a user name: with the domain in ASCII. Only a
    /// name that is not ASCII itself goes with a domain that is not (RFC 6531).
    pub(crate) fn full(&self) -> String {
        let domain = if self.local.is_ascii() {
            &self.domain
        } else {
            &self.shown
        };
        format!("{}@{domain}", self.local)
    }

    pub(crate) fn local(&self) -> &str {
        &self.local
    }

    /// In ASCII, for looking it up.
    pub(crate) fn domain(&self) -> &str {
        &self.domain
    }

    /// As it was typed, for showing it.
    pub(crate) fn shown_domain(&self) -> &str {
        &self.shown
    }

    /// Whether a server belongs to the domain of the address. A certificate for such a name says that
    /// whoever runs the domain wants this server.
    ///
    /// Not so below `com` or `co.uk`, which is what a typing error can leave of an address: every name
    /// there belongs to somebody else.
    pub(crate) fn is_home(&self, host: &str) -> bool {
        // Fewer than in `is_registry`, because people do have addresses at `net.hr` and `gov.si`.
        const SECOND: [&str; 6] = ["ac", "co", "com", "ne", "or", "org"];
        let is_shared = match self.domain.split_once('.') {
            None => !has_local_ending(&self.domain),
            Some((second, top)) => top.len() == 2 && SECOND.contains(&second),
        };
        host == self.domain || !is_shared && is_within(host, &self.domain)
    }

    /// A domain that means nothing outside this network, so nobody outside should hear of it.
    pub(crate) fn is_local(&self) -> bool {
        !self.domain.contains('.') || has_local_ending(&self.domain)
    }
}

fn has_local_ending(domain: &str) -> bool {
    const LOCAL: [&str; 9] = [
        "localhost",
        "local",
        "home.arpa",
        "internal",
        "intranet",
        "private",
        "corp",
        "home",
        "lan",
    ];
    LOCAL.iter().any(|d| is_within(domain, d))
}

/// Addresses do not belong in logs, so not even `{:?}` shows one.
impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Address(…)")
    }
}

/// The normal form of a server's name: ASCII, lower case, no final dot. `None` for everything that is
/// not a name, numeric addresses included.
pub(crate) fn server_name(text: &str) -> Option<String> {
    let text = text.trim();
    // The parser would decode percent signs, and has no limit of its own.
    if text.is_empty() || text.len() > 1000 || text.contains('%') {
        return None;
    }
    let url::Host::Domain(name) = url::Host::parse(text).ok()? else {
        return None;
    };
    let name = name.strip_suffix('.').unwrap_or(&name).to_ascii_lowercase();
    let label = |l: &str| {
        (1..=63).contains(&l.len())
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    (name.len() <= 253 && name.split('.').all(label)).then_some(name)
}

/// Whether `host` is `domain` or lies below it. Both in normal form.
pub(crate) fn is_within(host: &str, domain: &str) -> bool {
    host.strip_suffix(domain)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// The domains above a server that may belong to the same company, the nearest first. Stops before a
/// name that anybody can register something below, such as `co.uk`.
///
/// There is a public list of those names, but it is long and changes. What is looked up with the
/// result here is never believed without asking, and a token goes there only from a service that seems
/// to speak for the whole domain. So it is enough to stay clear of the usual ones.
pub(crate) fn domains_above(host: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(host.split_once('.').map(|(_, above)| above), |d| {
        d.split_once('.').map(|(_, above)| above)
    })
    .take_while(|d| !is_registry(d))
    .take(2)
}

fn is_registry(domain: &str) -> bool {
    const SECOND: [&str; 34] = [
        "ac", "ad", "asn", "co", "com", "ed", "edu", "firm", "gen", "go", "gob", "gouv", "gov",
        "gr", "id", "in", "ind", "info", "lg", "ltd", "me", "mil", "ne", "net", "nhs", "nom", "or",
        "org", "plc", "pro", "sch", "web", "police", "school",
    ];
    match domain.split_once('.') {
        None => true,
        Some((second, top)) => top.len() == 2 && SECOND.contains(&second),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn domain(text: &str) -> Option<String> {
        Address::parse(text).ok().map(|a| a.domain().to_owned())
    }

    #[test]
    fn an_address_is_taken_apart_at_the_last_at_sign() {
        let a = Address::parse("  Jo.Doe+x@Example.COM. ").unwrap();
        assert_eq!(
            (a.local(), a.domain(), a.shown_domain()),
            ("Jo.Doe+x", "example.com", "example.com")
        );
        assert_eq!(a.full(), "Jo.Doe+x@example.com");
        assert_eq!(
            domain("\"a@b\"@example.org").as_deref(),
            Some("example.org")
        );
    }

    #[test]
    fn international_domains_are_looked_up_in_ascii_and_shown_as_typed() {
        let a = Address::parse("jo@Bücher.example").unwrap();
        assert_eq!(
            (a.domain(), a.shown_domain()),
            ("xn--bcher-kva.example", "bücher.example")
        );
        assert_eq!(a.full(), "jo@xn--bcher-kva.example");
        // With a name that is not ASCII, both halves stay as they are.
        assert_eq!(
            Address::parse("jö@bücher.example").unwrap().full(),
            "jö@bücher.example"
        );
        assert_eq!(
            domain("用户@例子.中国").as_deref(),
            Some("xn--fsqu00a.xn--fiqs8s")
        );
    }

    #[test]
    fn what_is_not_an_address_is_refused() {
        let long = format!("{}@example.com", "a".repeat(400));
        for text in [
            "",
            "@",
            "jo",
            "jo@",
            "@example.com",
            "jo doe@example.com",
            "jo@exa mple.com",
            "jo@example..com",
            "jo@-a.com",
            "jo@[192.0.2.1]",
            "jo@192.0.2.1",
            "jo@1.2",
            "a@b@example.com",
            "jo@example.com\r\nX: y",
            "jo@ex%61mple.com",
            "jo@example.com/x",
            "jo@example.com:25",
            &long,
        ] {
            assert!(Address::parse(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn debug_output_does_not_contain_the_address() {
        let shown = format!("{:?}", Address::parse("jo@example.com").unwrap());
        assert!(
            !shown.contains("jo") && !shown.contains("example"),
            "{shown}"
        );
    }

    #[test]
    fn only_the_domain_and_what_is_below_it_is_home() {
        let a = Address::parse("jo@example.com").unwrap();
        for host in ["example.com", "imap.example.com", "a.b.example.com"] {
            assert!(a.is_home(host), "{host}");
        }
        for host in [
            "badexample.com",
            "example.com.evil.test",
            "com",
            "example.org",
            "",
        ] {
            assert!(!a.is_home(host), "{host}");
        }
    }

    #[test]
    fn what_is_below_a_mere_ending_belongs_to_others() {
        for (address, host, home) in [
            ("jo@com", "com", true),
            ("jo@com", "mail.com", false),
            ("jo@co.uk", "mail.co.uk", false),
            ("jo@example.co.uk", "mail.example.co.uk", true),
            ("jo@net.hr", "mail.net.hr", true),
            // Within a company or a flat, it is the other way round.
            ("jo@corp", "mail.corp", true),
            ("jo@lan", "nas.lan", true),
        ] {
            let who = Address::parse(address).unwrap();
            assert_eq!(who.is_home(host), home, "{address} {host}");
        }
    }

    #[test]
    fn local_domains_are_recognised() {
        for text in [
            "jo@nas",
            "jo@nas.lan",
            "jo@mail.corp",
            "jo@localhost",
            "jo@x.home.arpa",
        ] {
            assert!(Address::parse(text).unwrap().is_local(), "{text}");
        }
        for text in ["jo@example.com", "jo@lan.com", "jo@mylan.net"] {
            assert!(!Address::parse(text).unwrap().is_local(), "{text}");
        }
    }

    #[test]
    fn going_up_ends_before_names_that_anybody_can_register_below() {
        let above = |host| domains_above(host).collect::<Vec<_>>();
        assert_eq!(
            above("mx1.mail.hoster.net"),
            ["mail.hoster.net", "hoster.net"]
        );
        assert_eq!(above("mx.hoster.co.uk"), ["hoster.co.uk"]);
        assert_eq!(above("mx.example.com.au"), ["example.com.au"]);
        assert_eq!(above("example.co.uk"), Vec::<&str>::new());
        assert_eq!(above("example.com"), Vec::<&str>::new());
        assert_eq!(above("localhost"), Vec::<&str>::new());
        // However long the name is, only the nearest two are of interest.
        assert_eq!(above("a.b.c.d.e.example.com").len(), 2);
    }
}
