//! The one address that requests go to.

use pr_types::{Error, Result, TlsMode};
use url::Url;

/// Where Exchange has its web services unless the administrator moved them.
const DEFAULT_PATH: &str = "/EWS/Exchange.asmx";

/// The address of the web services, taken apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Endpoint {
    pub host: String,
    pub port: u16,
    pub tls: TlsMode,
    /// Path and query.
    pub target: String,
    /// The value of the `Host` header.
    pub authority: String,
}

impl Endpoint {
    /// Takes a complete address, or one that ends with the server's name.
    ///
    /// Without TLS only this machine can be reached. The check is made where the connection is, so
    /// that it sees the address and not just a name.
    pub fn parse(address: &str) -> Result<Self> {
        let invalid = || Error::invalid("The address of the Exchange server is not valid");
        let url = Url::parse(address.trim()).map_err(|_| invalid())?;
        let tls = match url.scheme() {
            "https" => TlsMode::Implicit,
            "http" => TlsMode::None,
            _ => return Err(invalid()),
        };
        if !url.username().is_empty() || url.password().is_some() {
            return Err(invalid());
        }
        let host = url
            .host_str()
            .filter(|host| !host.is_empty())
            .ok_or_else(invalid)?;
        let port = url.port_or_known_default().ok_or_else(invalid)?;
        let mut target = match url.path() {
            "" | "/" => DEFAULT_PATH.to_owned(),
            path => path.to_owned(),
        };
        if let Some(query) = url.query() {
            target.push('?');
            target.push_str(query);
        }
        Ok(Self {
            host: host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_owned(),
            port,
            tls,
            target,
            authority: match url.port() {
                Some(port) => format!("{host}:{port}"),
                None => host.to_owned(),
            },
        })
    }

    /// The same server under the address of a redirect. `None` if it leads elsewhere.
    pub fn redirected(&self, location: &str) -> Option<Self> {
        let scheme = if self.tls == TlsMode::None {
            "http"
        } else {
            "https"
        };
        let base = Url::parse(&format!("{scheme}://{}{}", self.authority, self.target)).ok()?;
        let new = Self::parse(base.join(location).ok()?.as_str()).ok()?;
        let same = (&new.host, new.port, new.tls) == (&self.host, self.port, self.tls);
        same.then_some(new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_addresses_apart() {
        let full = Endpoint::parse(" https://Mail.Example.org/ews/exchange.asmx?a=b#c ").unwrap();
        assert_eq!((full.host.as_str(), full.port), ("mail.example.org", 443));
        assert_eq!(full.target, "/ews/exchange.asmx?a=b");
        assert_eq!(full.authority, "mail.example.org");
        let short = Endpoint::parse("https://mail.example.org:8443").unwrap();
        assert_eq!(
            (short.target.as_str(), short.port),
            ("/EWS/Exchange.asmx", 8443)
        );
        assert_eq!(short.authority, "mail.example.org:8443");
        let v6 = Endpoint::parse("http://[::1]:81/x").unwrap();
        assert_eq!(
            (v6.host.as_str(), v6.authority.as_str()),
            ("::1", "[::1]:81")
        );
        assert_eq!(v6.tls, TlsMode::None);
        for bad in [
            "",
            "mail.example.org",
            "ftp://a/b",
            "https://user:pw@a/b",
            "https://user@a/b",
        ] {
            assert!(Endpoint::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn redirects_stay_on_the_server() {
        let here = Endpoint::parse("https://mail.example.org/ews").unwrap();
        for (location, target) in [
            ("/ews/", "/ews/"),
            ("https://mail.example.org:443/x?y", "/x?y"),
            ("//MAIL.example.org/z", "/z"),
        ] {
            assert_eq!(here.redirected(location).unwrap().target, target);
        }
        for elsewhere in [
            "http://mail.example.org/ews/",
            "https://mail.example.org:444/ews/",
            "https://mail.example.org.evil.example/ews/",
            "//evil.example/",
            "https://mail.example.org@evil.example/",
            "javascript:alert(1)",
        ] {
            assert_eq!(here.redirected(elsewhere), None, "{elsewhere}");
        }
    }
}
