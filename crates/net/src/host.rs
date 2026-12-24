//! Server names in one canonical form, and what kind of address an address is.

use pr_types::{Error, Result};
use rustls::pki_types::ServerName;
use std::{
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

/// A server in the one form used for lookups, certificate checks and comparisons.
///
/// Names are lower-case, in ASCII (punycode) and without the root dot. Address literals are parsed
/// the way browsers do, so `127.1` and `0x7f000001` cannot pass as names.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Host {
    Name(String),
    Ip(IpAddr),
}

impl Host {
    pub(crate) fn parse(input: &str) -> Result<Self> {
        let input = input.trim_matches(|c: char| c.is_ascii_whitespace());
        let bare = input
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(input);
        if let Ok(ip) = bare.parse::<IpAddr>() {
            return Ok(Self::Ip(ip.to_canonical()));
        }
        // The URL parser would decode percent escapes, which have no place in a server name.
        if input.contains('%') {
            return Err(invalid());
        }
        match url::Host::parse(input).map_err(|_| invalid())? {
            url::Host::Ipv4(ip) => Ok(Self::Ip(ip.into())),
            url::Host::Ipv6(ip) => Ok(Self::Ip(IpAddr::from(ip).to_canonical())),
            url::Host::Domain(name) => {
                let name = name.strip_suffix('.').unwrap_or(&name).to_ascii_lowercase();
                // Checks the lengths and characters that DNS and certificates allow.
                match ServerName::try_from(name.as_str()) {
                    Ok(ServerName::DnsName(_)) => Ok(Self::Name(name)),
                    _ => Err(invalid()),
                }
            }
        }
    }

    /// The name to check the certificate against and to send as SNI.
    pub(crate) fn server_name(&self) -> Result<ServerName<'static>> {
        match self {
            Self::Ip(ip) => Ok(ServerName::from(*ip)),
            Self::Name(name) => ServerName::try_from(name.clone()).map_err(|_| invalid()),
        }
    }

    /// A name that does not lead to the public internet anywhere: a single word, or something below a
    /// domain reserved for local networks (RFC 6761, 6762, 8375).
    pub(crate) fn is_local_name(&self) -> bool {
        const DOMAINS: [&str; 9] = [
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
        let Self::Name(name) = self else {
            return false;
        };
        // The name itself and every domain above it.
        let mut domains = std::iter::successors(Some(name.as_str()), |domain| {
            domain.split_once('.').map(|(_, above)| above)
        });
        !name.contains('.') || domains.any(|domain| DOMAINS.contains(&domain))
    }

    /// `localhost`, anything below it (RFC 6761) or a loopback literal: this machine, whatever DNS
    /// or a proxy would say.
    pub(crate) fn is_this_machine(&self) -> bool {
        match self {
            Self::Ip(ip) => is_loopback(*ip),
            Self::Name(name) => name == "localhost" || name.ends_with(".localhost"),
        }
    }
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name(name) => f.write_str(name),
            Self::Ip(ip) => ip.fmt(f),
        }
    }
}

fn invalid() -> Error {
    Error::invalid("This is not a valid server name")
}

/// Loopback, also when written as an IPv4-mapped IPv6 address.
pub(crate) fn is_loopback(ip: IpAddr) -> bool {
    ip.to_canonical().is_loopback()
}

/// True for addresses on the public internet.
///
/// Everything the IANA special-purpose registries list as not globally reachable is refused, and
/// for IPv6 everything outside the range handed out for global unicast. Where an IPv6 address
/// carries an IPv4 address that a translator would connect to, that address decides.
pub(crate) fn is_global(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_global_v4(ip),
        IpAddr::V6(ip) => is_global_v6(ip),
    }
}

fn is_global_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !matches!(
        (a, b, c),
        (0 | 10 | 127, ..)              // this network, private, loopback
            | (100, 64..=127, _)        // carrier-grade NAT
            | (169, 254, _)             // link-local, cloud metadata services
            | (172, 16..=31, _)         // private
            | (192, 0, 0 | 2)           // protocol assignments, documentation
            | (192, 88, 99)             // 6to4 relays
            | (192, 168, _)             // private
            | (198, 18 | 19, _)         // benchmarking
            | (198, 51, 100)            // documentation
            | (203, 0, 113)             // documentation
            | (224..=255, ..) // multicast, reserved, broadcast
    )
}

fn is_global_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_global_v4(v4);
    }
    let s = ip.segments();
    match s {
        // The well-known NAT64 prefix. IPv6-only networks reach IPv4 servers through it.
        [0x64, 0xff9b, 0, 0, 0, 0, hi, lo] => {
            let ([a, b], [c, d]) = (hi.to_be_bytes(), lo.to_be_bytes());
            is_global_v4(Ipv4Addr::new(a, b, c, d))
        }
        // 2001::/23 protocol assignments (Teredo, ORCHID, benchmarking), 2001:db8::/32 and
        // 3fff::/20 documentation, 2002::/16 6to4, which can address private IPv4 networks.
        [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, 0..=0xfff, ..] => false,
        [0x2000..=0x3fff, ..] => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(s: &str) -> String {
        Host::parse(s)
            .map(|h| h.to_string())
            .unwrap_or_else(|_| "invalid".into())
    }

    #[test]
    fn spellings_of_one_server_become_equal() {
        assert_eq!(host("IMAP.Example.COM."), "imap.example.com");
        assert_eq!(host("  imap.example.com\n"), "imap.example.com");
        assert_eq!(host("Bücher.example"), "xn--bcher-kva.example");
        assert_eq!(host("my_nas.lan"), "my_nas.lan");
        assert_eq!(host("[::1]"), "::1");
        assert_eq!(host("::FFFF:192.0.2.1"), "192.0.2.1");
        assert_eq!(host("[::ffff:7f00:1]"), "127.0.0.1");
        // The other spellings getaddrinfo would accept for an address.
        for s in ["127.0.0.1", "127.1", "0x7f.1", "2130706433", "0177.0.0.1"] {
            assert_eq!(host(s), "127.0.0.1", "{s}");
        }
    }

    #[test]
    fn nonsense_is_refused() {
        let long_label = format!("{}.example", "a".repeat(64));
        let long_name = "a.".repeat(130) + "example";
        for s in [
            "",
            ".",
            " ",
            "a b",
            "a..b",
            "-a.example",
            "imap.example.com:993",
            "imap.example.com/x",
            "user@imap.example.com",
            "imap%2eexample.com",
            "fe80::1%eth0",
            "[::1",
            "1.2.3.4.5",
            "999.1.1.1",
            "a\r\nb",
            "a\0b",
            long_label.as_str(),
            long_name.as_str(),
        ] {
            assert_eq!(host(s), "invalid", "{s:?}");
        }
    }

    #[test]
    fn this_machine_by_name() {
        for s in [
            "localhost",
            "LOCALHOST.",
            "x.localhost",
            "127.0.0.1",
            "127.9.9.9",
            "::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(Host::parse(s).unwrap().is_this_machine(), "{s}");
        }
        for s in [
            "localhost.example",
            "notlocalhost",
            "128.0.0.1",
            "::2",
            "0.0.0.0",
        ] {
            assert!(!Host::parse(s).unwrap().is_this_machine(), "{s}");
        }
    }

    #[test]
    fn names_that_are_never_public() {
        let local = |s| Host::parse(s).unwrap().is_local_name();
        for s in [
            "localhost",
            "router",
            "NAS.",
            "a.localhost",
            "printer.local",
            "x.y.home.arpa",
            "home.arpa",
            "db.internal",
            "wiki.corp",
            "a.lan",
        ] {
            assert!(local(s), "{s}");
        }
        for s in [
            "example.com",
            "local.example.com",
            "notlocal.xlocal",
            "arpa.com",
            "homelan.org",
            "1.1.1.1",
        ] {
            assert!(!local(s), "{s}");
        }
    }

    #[test]
    fn global_addresses() {
        for s in [
            "1.1.1.1",
            "9.255.255.255",
            "11.0.0.0",
            "100.63.255.255",
            "100.128.0.0",
            "126.255.255.255",
            "128.0.0.0",
            "169.253.255.255",
            "169.255.0.0",
            "172.15.255.255",
            "172.32.0.0",
            "192.0.1.0",
            "192.0.3.0",
            "192.167.255.255",
            "192.169.0.0",
            "198.17.255.255",
            "198.20.0.0",
            "223.255.255.255",
            "2606:4700:4700::1111",
            "2001:200::1",
            "2001:db7::1",
            "2001:db9::1",
            "2003::1",
            "3fff:1000::1",
            "::ffff:1.1.1.1",
            "64:ff9b::1.1.1.1",
        ] {
            assert!(is_global(s.parse().unwrap()), "{s}");
        }
        for s in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.0",
            "10.255.255.255",
            "100.64.0.0",
            "100.127.255.255",
            "127.0.0.1",
            "127.255.255.255",
            "169.254.169.254",
            "172.16.0.0",
            "172.31.255.255",
            "192.0.0.1",
            "192.0.2.1",
            "192.88.99.1",
            "192.168.0.0",
            "192.168.255.255",
            "198.18.0.0",
            "198.19.255.255",
            "198.51.100.1",
            "203.0.113.1",
            "224.0.0.1",
            "239.255.255.255",
            "240.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "::127.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
            "64:ff9b::10.0.0.1",
            "64:ff9b::7f00:1",
            "64:ff9b:1::1.1.1.1",
            "100::1",
            "2001::1",
            "2001:1ff::1",
            "2001:db8::1",
            "2002:7f00:1::",
            "2002:101:101::",
            "3fff::1",
            "3fff:fff:ffff::1",
            "4000::1",
            "5f00::1",
            "fc00::1",
            "fdff::1",
            "fe80::1",
            "fec0::1",
            "ff02::1",
        ] {
            assert!(!is_global(s.parse().unwrap()), "{s}");
        }
    }
}
