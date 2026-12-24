//! Which servers may see the credential.
//!
//! The session object names the addresses of everything else, and they can be on other hosts:
//! Fastmail answers at `api.fastmail.com` and lets blobs be downloaded from
//! `www.fastmailusercontent.com`. Whoever can change that object, a proxy with a bug or an entry in
//! a cache, could send the credential anywhere. So it goes only to hosts that evidently belong to
//! the one the account was set up with.

use url::{Host, Url};

/// Services that use several domains.
const FAMILIES: [&[&str]; 1] = [&["fastmail.com", "fastmailusercontent.com"]];

/// Below these, each name belongs to somebody else. The complete list would be the Public Suffix
/// List, with 10 000 entries that change every week. These are the ones people run mail servers
/// under, so that a neighbour is not taken for a relative.
const SHARED: [&str; 30] = [
    "duckdns.org",
    "ddns.net",
    "dyndns.org",
    "dynu.net",
    "freeddns.org",
    "no-ip.org",
    "noip.me",
    "zapto.org",
    "hopto.org",
    "sytes.net",
    "synology.me",
    "myds.me",
    "myqnapcloud.com",
    "mynetgear.com",
    "dedyn.io",
    "nsupdate.info",
    "herokuapp.com",
    "github.io",
    "gitlab.io",
    "pages.dev",
    "workers.dev",
    "web.app",
    "netlify.app",
    "vercel.app",
    "fly.dev",
    "ngrok.io",
    "ngrok.app",
    "azurewebsites.net",
    "cloudfront.net",
    "amazonaws.com",
];
/// Second levels under which countries hand out domains: `co.uk`, `com.au`, `ne.jp`.
const SECOND_LEVELS: [&str; 24] = [
    "ac", "asn", "co", "com", "edu", "gen", "go", "gob", "gov", "gouv", "gv", "id", "ltd", "me",
    "mil", "ne", "net", "nom", "or", "org", "plc", "sch", "school", "web",
];

/// Whether a credential for `ours` may go to `other`. Never without encryption, except within this
/// machine.
pub(crate) fn belongs_together(ours: &Url, other: &Url) -> bool {
    let (Some(us), Some(them)) = (ours.host(), other.host()) else {
        return false;
    };
    let encrypted = |url: &Url| matches!(url.scheme(), "https" | "wss");
    let local = |host: &Host<&str>| match host {
        Host::Domain(name) => *name == "localhost" || name.ends_with(".localhost"),
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => ip.is_loopback(),
    };
    let plain = matches!(other.scheme(), "http" | "ws");
    if !(encrypted(other) || plain && local(&them) && !encrypted(ours)) {
        return false;
    }
    match (us, them) {
        (Host::Domain(us), Host::Domain(them)) => {
            let (us, them) = (us.trim_end_matches('.'), them.trim_end_matches('.'));
            us == them || related(domain(us), domain(them))
        }
        (us, them) => us == them,
    }
}

fn related(us: Option<&str>, them: Option<&str>) -> bool {
    let (Some(us), Some(them)) = (us, them) else {
        return false;
    };
    us == them
        || FAMILIES
            .iter()
            .any(|f| f.contains(&us) && f.contains(&them))
}

/// The part of a host name that somebody has registered: `example.co.uk` of `mail.example.co.uk`.
/// `None` for names that nobody registers, such as `localhost` or `co.uk`.
fn domain(host: &str) -> Option<&str> {
    let last = |labels: usize| -> Option<&str> {
        let mut from = host.len();
        for _ in 0..labels {
            from = host.get(..from)?.rfind('.')?;
        }
        host.get(from..)?.strip_prefix('.')
    };
    // The name itself counts as well, so ask one level at a time.
    let up_to = |labels: usize| match host.split('.').count() {
        n if n < labels => None,
        n if n == labels => Some(host),
        _ => last(labels),
    };
    let two = up_to(2)?;
    let (second, top) = two.split_once('.')?;
    let country = top.len() == 2 && SECOND_LEVELS.contains(&second);
    if country || SHARED.contains(&two) {
        up_to(3)
    } else {
        Some(two)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(ours: &str, other: &str) -> bool {
        belongs_together(&Url::parse(ours).unwrap(), &Url::parse(other).unwrap())
    }

    #[test]
    fn the_hosts_of_one_provider_belong_together() {
        let fastmail = "https://api.fastmail.com/jmap/session";
        for other in [
            "https://api.fastmail.com/jmap/api/",
            "https://www.fastmail.com/x",
            "https://fastmail.com/x",
            "https://www.fastmailusercontent.com/jmap/download/a/b/c",
            "wss://api.fastmail.com/ws",
            "https://api.fastmail.com:8443/x",
        ] {
            assert!(check(fastmail, other), "{other}");
        }
        assert!(check(
            "https://mail.example.co.uk/s",
            "https://blobs.example.co.uk/d"
        ));
        assert!(check(
            "https://example.org/.well-known/jmap",
            "https://jmap.example.org/session"
        ));
        assert!(check("https://a.b.c.example.org/", "https://example.org/"));
        assert!(check(
            "https://box.duckdns.org/",
            "https://mail.box.duckdns.org/"
        ));
        assert!(check(
            "https://box.duckdns.org/",
            "https://box.duckdns.org:8080/"
        ));
        assert!(check("https://192.0.2.1/s", "https://192.0.2.1:8443/api"));
        assert!(check("https://localhost:1/s", "wss://localhost:2/ws"));
        assert!(check("http://127.0.0.1:1/s", "http://127.0.0.1:2/api"));
    }

    #[test]
    fn nobody_else_gets_the_credential() {
        for (ours, other) in [
            (
                "https://api.fastmail.com/",
                "https://api.fastmail.com.evil.example/",
            ),
            ("https://api.fastmail.com/", "https://notfastmail.com/"),
            (
                "https://api.fastmail.com/",
                "https://fastmailusercontent.com.evil.example/",
            ),
            ("https://example.org/", "https://example.net/"),
            ("https://mail.example.co.uk/", "https://evil.co.uk/"),
            ("https://example.co.uk/", "https://co.uk/"),
            (
                "https://mybox.duckdns.org/",
                "https://neighbour.duckdns.org/",
            ),
            ("https://192.0.2.1/", "https://192.0.2.2/"),
            ("https://192.0.2.1/", "https://2.1/"),
            ("https://mail.example.org/", "https://localhost/"),
            ("https://localhost/", "https://mail.localhost/"),
            (
                "https://user@example.org/",
                "https://evil.example@evil.org/",
            ),
        ] {
            assert!(!check(ours, other), "{ours} {other}");
        }
    }

    #[test]
    fn encryption_is_never_given_up() {
        assert!(!check(
            "https://mail.example.org/",
            "http://mail.example.org/"
        ));
        assert!(!check(
            "https://mail.example.org/",
            "ws://mail.example.org/"
        ));
        assert!(!check(
            "http://mail.example.org/",
            "http://mail.example.org/"
        ));
        assert!(
            !check("https://localhost/", "http://localhost/"),
            "not even here"
        );
        assert!(!check("https://mail.example.org/", "file:///etc/passwd"));
        assert!(!check(
            "https://mail.example.org/",
            "ftp://mail.example.org/"
        ));
    }

    #[test]
    fn registered_domains() {
        assert_eq!(domain("mail.example.org"), Some("example.org"));
        assert_eq!(domain("example.org"), Some("example.org"));
        assert_eq!(domain("a.b.example.com.au"), Some("example.com.au"));
        assert_eq!(domain("com.au"), None);
        assert_eq!(domain("localhost"), None);
        assert_eq!(domain("a.box.synology.me"), Some("box.synology.me"));
        assert_eq!(domain("synology.me"), None);
    }
}
