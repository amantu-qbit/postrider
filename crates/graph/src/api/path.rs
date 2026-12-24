//! Addresses of requests.

use pr_types::{Error, Result};
use std::fmt::Write;
use url::{Host, Url};

/// Longest link we accept from the server. Real ones have a few hundred characters.
const MAX_LINK: usize = 16 << 10;

/// A path below the version of the service, e.g. `/me/messages/AAMk…?$select=id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Path(String);

impl Path {
    /// `fixed` is written by us and needs no encoding.
    pub fn new(fixed: &str) -> Self {
        Self(fixed.to_owned())
    }

    /// Appends one segment that may contain anything.
    pub fn id(mut self, id: &str) -> Self {
        self.0.push('/');
        // These would name the level above, encoded or not. No object has such an id.
        let nothing = id.bytes().all(|b| b == b'.');
        encode(if nothing { "-" } else { id }, &mut self.0);
        self
    }

    pub fn then(mut self, fixed: &str) -> Self {
        self.0.push_str(fixed);
        self
    }

    pub fn query(mut self, name: &str, value: &str) -> Self {
        self.0.push(if self.0.contains('?') { '&' } else { '?' });
        self.0.push_str(name);
        self.0.push('=');
        encode(value, &mut self.0);
        self
    }

    /// A link that [`Base::own`] has accepted before.
    pub fn link(relative: &str) -> Self {
        Self(relative.to_owned())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// `concepts/query-parameters.md`: everything but unreserved characters is percent-encoded. That
/// includes the plus sign, which would arrive as a space.
fn encode(s: &str, out: &mut String) {
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
}

/// A string literal inside `$filter`. The same document says to double single quotes.
pub(crate) fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Where the service is, and with it where the token may be sent.
#[derive(Debug, Clone)]
pub(crate) struct Base {
    url: Url,
    /// Set by tests. Only then is this machine allowed.
    pub local: bool,
}

impl Base {
    pub fn microsoft() -> Self {
        let url = Url::parse("https://graph.microsoft.com/v1.0").expect("a constant");
        Self { url, local: false }
    }

    /// Another server on this machine.
    pub fn local(url: &str) -> Result<Self> {
        let bad = || Error::invalid("Only a server on this computer can stand in for Microsoft");
        let url = Url::parse(url.trim_end_matches('/')).map_err(|_| bad())?;
        let is_web = matches!(url.scheme(), "http" | "https");
        if !is_web || !is_this_machine(&url) || url.query().is_some() || !url.username().is_empty()
        {
            return Err(bad());
        }
        Ok(Self { url, local: true })
    }

    pub fn host(&self) -> &str {
        self.url.host_str().unwrap_or_default()
    }

    fn text(&self) -> &str {
        self.url.as_str().trim_end_matches('/')
    }

    pub fn join(&self, path: &Path) -> Result<Url> {
        let url = format!("{}{}", self.text(), path.as_str());
        match Url::parse(&url) {
            Ok(url) if url.origin() == self.url.origin() => Ok(url),
            _ => Err(Error::internal("A request has no valid address")),
        }
    }

    /// Checks a `@odata.nextLink` or `@odata.deltaLink` and returns it relative to this address. The
    /// token goes wherever such a link leads, so it has to lead back to the same service.
    pub fn own(&self, link: &str) -> Result<String> {
        let bad =
            || Error::protocol("The server continues its answer at an address that is not its own");
        if link.len() > MAX_LINK {
            return Err(bad());
        }
        let url = Url::parse(link).map_err(|_| bad())?;
        let own = url.origin() == self.url.origin()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none();
        // As text, because the path is matched by its beginning.
        let rest = url
            .as_str()
            .strip_prefix(self.text())
            .filter(|r| r.starts_with('/'));
        match rest {
            Some(rest) if own => Ok(rest.to_owned()),
            _ => Err(bad()),
        }
    }

    /// Checks the address of an upload session. It works without a token, so the message itself is
    /// all that could go astray. `concepts/outlook-large-attachments.md` shows `outlook.office.com`
    /// and says not to rely on it, so other names of Microsoft are accepted as well.
    pub fn upload(&self, link: &str) -> Result<Url> {
        let bad =
            || Error::protocol("The server wants an attachment at an address that is not its own");
        let url = Url::parse(link)
            .ok()
            .filter(|_| link.len() <= MAX_LINK)
            .ok_or_else(bad)?;
        let microsoft = url.scheme() == "https"
            && url.port().is_none()
            && url.host_str().is_some_and(|host| {
                [
                    "office.com",
                    "office365.com",
                    "outlook.com",
                    "microsoft.com",
                ]
                .iter()
                .any(|domain| {
                    host.strip_suffix(domain)
                        .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
                })
            });
        let allowed = if self.local {
            is_this_machine(&url)
        } else {
            microsoft
        };
        if allowed && url.username().is_empty() && url.password().is_none() {
            Ok(url)
        } else {
            Err(bad())
        }
    }
}

fn is_this_machine(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_unusual_is_encoded() {
        let p = Path::new("/me/messages")
            .id("A+/=ü?#%")
            .then("/move")
            .query("$filter", "a eq 'x y'");
        assert_eq!(
            p.as_str(),
            "/me/messages/A%2B%2F%3D%C3%BC%3F%23%25/move?$filter=a%20eq%20%27x%20y%27"
        );
        assert_eq!(
            p.query("$top", "5").as_str().rsplit('&').next(),
            Some("$top=5")
        );
        assert_eq!(quote("it's"), "'it''s'");
    }

    #[test]
    fn an_id_cannot_leave_its_place() {
        let base = Base::microsoft();
        for id in [
            "",
            ".",
            "..",
            "../../v1.0/users/other",
            "//evil.example/",
            "a@evil.example",
            "\\..\\",
        ] {
            let url = base
                .join(&Path::new("/me/messages").id(id).then("/x"))
                .unwrap();
            assert_eq!(url.host_str(), Some("graph.microsoft.com"), "{id}");
            let segments: Vec<_> = url.path_segments().unwrap().collect();
            assert_eq!(segments.len(), 5, "{id}: {url}");
            assert_eq!((segments[2], segments[4]), ("messages", "x"), "{id}: {url}");
        }
    }

    #[test]
    fn links_lead_back_to_the_service() {
        let base = Base::microsoft();
        let link =
            "https://graph.microsoft.com/v1.0/me/mailFolders/A/messages/delta?$skiptoken=x%2By";
        let relative = base.own(link).unwrap();
        assert_eq!(
            relative,
            "/me/mailFolders/A/messages/delta?$skiptoken=x%2By"
        );
        assert_eq!(base.join(&Path::link(&relative)).unwrap().as_str(), link);
        for bad in [
            "https://graph.microsoft.com.evil.example/v1.0/me",
            "https://evil.example/v1.0/me",
            "http://graph.microsoft.com/v1.0/me",
            "https://graph.microsoft.com:444/v1.0/me",
            "https://user@graph.microsoft.com/v1.0/me",
            "https://graph.microsoft.com/v1.0evil/me",
            "https://graph.microsoft.com/v1.0/../beta/me",
            "https://graph.microsoft.com/beta/me",
            "/v1.0/me",
            "",
        ] {
            assert!(base.own(bad).is_err(), "{bad}");
        }
        assert!(
            base.own(&format!("{link}{}", "x".repeat(MAX_LINK)))
                .is_err()
        );
    }

    #[test]
    fn uploads_go_to_microsoft_only() {
        let base = Base::microsoft();
        assert!(
            base.upload("https://outlook.office.com/api/v2.0/Users('a')/x?authtoken=eyJ")
                .is_ok()
        );
        assert!(base.upload("https://attachments.office365.com/x").is_ok());
        for bad in [
            "http://outlook.office.com/x",
            "https://outlook.office.com:8443/x",
            "https://eviloffice.com/x",
            "https://office.com.evil.example/x",
            "https://a@outlook.office.com/x",
            "http://127.0.0.1/x",
            "https://127.0.0.1/x",
        ] {
            assert!(base.upload(bad).is_err(), "{bad}");
        }
        let local = Base::local("http://127.0.0.1:8080/v1.0").unwrap();
        assert!(local.upload("http://127.0.0.1:9090/session/1").is_ok());
        assert!(local.upload("https://outlook.office.com/x").is_err());
    }

    #[test]
    fn only_this_machine_can_stand_in() {
        assert!(Base::local("http://127.0.0.1:1/v1.0/").is_ok());
        assert!(Base::local("http://[::1]:1/v1.0").is_ok());
        for bad in [
            "https://graph.microsoft.com/v1.0",
            "http://10.0.0.1/v1.0",
            "http://127.0.0.1.nip.io/",
            "x",
        ] {
            assert!(Base::local(bad).is_err(), "{bad}");
        }
    }
}
