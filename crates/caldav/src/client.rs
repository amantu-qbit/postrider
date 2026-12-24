//! Requests with the sign-in, and where that may go.

use crate::xml::{self, Response};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use pr_net::{NetContext, http};
use pr_types::{Credential, CredentialSource, Error, ErrorKind, Result};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue};
use reqwest::{Method, StatusCode, Url};
use secrecy::ExposeSecret;
use std::sync::Arc;

/// Largest answer. A list of a hundred thousand events is smaller.
const MAX_ANSWER: usize = 48 << 20;
/// What an error says about itself.
const MAX_PROBLEM: usize = 64 << 10;
const MAX_REDIRECTS: usize = 3;

pub(crate) struct Client {
    pub net: NetContext,
    pub username: String,
    pub credentials: Arc<dyn CredentialSource>,
}

/// An answer that was read, whatever it says.
pub(crate) struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: String,
    /// Who has answered in the end.
    pub url: Url,
}

impl Answer {
    pub fn etag(&self) -> Option<String> {
        etag(self.headers.get("etag")?.to_str().ok()?)
    }

    /// An error unless the server has done what it was asked for.
    pub fn check(self) -> Result<Self> {
        if self.status.is_success() {
            return Ok(self);
        }
        Err(http::status_error(self.status, &self.headers))
    }

    pub fn has_problem(&self, name: &str) -> bool {
        !self.status.is_success() && xml::problems(&self.body).iter().any(|p| p == name)
    }

    /// The answer to a question about several things.
    pub fn multistatus(self, each: impl FnMut(Response)) -> Result<Option<String>> {
        let answer = self.check()?;
        if answer.status != StatusCode::MULTI_STATUS {
            return Err(Error::unsupported(
                "This server has no calendars at this address",
            ));
        }
        xml::multistatus(&answer.body, each)
    }
}

/// A version that can be used in conditions. Weak ones cannot (RFC 9110, 13.1.1).
pub(crate) fn etag(text: &str) -> Option<String> {
    let text = text.trim();
    let is_usable = !text.is_empty()
        && !text.starts_with("W/")
        && text.len() < 1000
        && text.bytes().all(|b| (b' '..=b'~').contains(&b));
    is_usable.then(|| text.to_owned())
}

/// Whether two servers have the same owner, so that one may send us to the other with the sign-in.
pub fn belongs_to(asked: &Url, other: &Url) -> bool {
    if asked.origin() == other.origin() {
        return true;
    }
    if other.scheme() != "https" {
        return false;
    }
    let (Some(a), Some(b)) = (asked.domain(), other.domain()) else {
        // Numbers have no owner that we could know.
        return false;
    };
    let owner = |d: &str| {
        let d = d.trim_end_matches('.').to_ascii_lowercase();
        psl::domain(d.as_bytes())
            .filter(|domain| domain.suffix().is_known())
            .map(|domain| domain.as_bytes().to_vec())
    };
    a.eq_ignore_ascii_case(b) || owner(a).is_some_and(|a| owner(b) == Some(a))
}

impl Client {
    /// Sends a request to `url`, and once more to another server of the same owner if it says so.
    pub async fn send(
        &self,
        method: &str,
        url: &Url,
        headers: &[(&'static str, &str)],
        body: Option<(&'static str, &str)>,
    ) -> Result<Answer> {
        let mut url = url.clone();
        for _ in 0..=MAX_REDIRECTS {
            let mut answer = self.once(method, &url, headers, body).await?;
            if answer.0.status() == StatusCode::UNAUTHORIZED {
                // A token may have expired on the way. A password that was wrong stays wrong.
                self.credentials.invalidate().await;
                if matches!(self.credentials.credential().await?, Credential::Bearer(_)) {
                    answer = self.once(method, &url, headers, body).await?;
                }
            }
            let (response, asked) = answer;
            if !response.status().is_redirection() {
                return read(response).await;
            }
            // Those within one origin were followed.
            match http::redirect_target(&response) {
                Some(next) if belongs_to(&asked, &next) => url = next,
                Some(next) => return Err(elsewhere(&next)),
                None => return Err(Error::protocol("The calendar server sent us nowhere")),
            }
        }
        Err(Error::protocol("The server redirects too many times"))
    }

    async fn once(
        &self,
        method: &str,
        url: &Url,
        headers: &[(&'static str, &str)],
        body: Option<(&'static str, &str)>,
    ) -> Result<(reqwest::Response, Url)> {
        let method = Method::from_bytes(method.as_bytes())
            .map_err(|_| Error::internal("A method with an odd name"))?;
        let mut request = self
            .net
            .http_account()
            .request(method, url.clone())
            .header(AUTHORIZATION, self.authorization().await?);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        if let Some((kind, body)) = body {
            request = request.header(CONTENT_TYPE, kind).body(body.to_owned());
        }
        let response = request.send().await.map_err(http::error)?;
        Ok((response, url.clone()))
    }

    async fn authorization(&self) -> Result<HeaderValue> {
        let text = match self.credentials.credential().await? {
            Credential::Bearer(token) => format!("Bearer {}", token.expose_secret()),
            Credential::Password(password) => {
                let both = format!("{}:{}", self.username, password.expose_secret());
                format!("Basic {}", STANDARD.encode(both))
            }
        };
        let mut value = HeaderValue::from_str(&text)
            .map_err(|_| Error::auth("The password has characters that cannot be sent"))?;
        value.set_sensitive(true);
        Ok(value)
    }

    /// `PROPFIND` for these properties.
    pub async fn propfind(&self, url: &Url, depth: &'static str, props: &str) -> Result<Answer> {
        let body = format!("<d:propfind {NAMESPACES}><d:prop>{props}</d:prop></d:propfind>");
        self.send("PROPFIND", url, &[("depth", depth)], Some((XML, &body)))
            .await
    }

    pub async fn report(&self, url: &Url, depth: &'static str, body: &str) -> Result<Answer> {
        self.send("REPORT", url, &[("depth", depth)], Some((XML, body)))
            .await
    }
}

pub(crate) const NAMESPACES: &str = r#"xmlns:d="DAV:" xmlns:c="urn:ietf:params:xml:ns:caldav" xmlns:s="http://calendarserver.org/ns/" xmlns:a="http://apple.com/ns/ical/""#;
const XML: &str = "application/xml; charset=utf-8";

fn elsewhere(to: &Url) -> Error {
    let host = to.host_str().unwrap_or("another server");
    Error::new(
        ErrorKind::Permission,
        format!("The calendar server sends us to {host}. Enter that address if you trust it"),
    )
}

async fn read(response: reqwest::Response) -> Result<Answer> {
    let (status, headers) = (response.status(), response.headers().clone());
    let url = response.url().clone();
    let limit = if status.is_success() {
        MAX_ANSWER
    } else {
        MAX_PROBLEM
    };
    let body = match http::read_body(response, limit).await {
        Ok(body) => body,
        // The status says enough.
        Err(_) if !status.is_success() => Default::default(),
        Err(e) => return Err(e),
    };
    let body = match String::from_utf8(body.to_vec()) {
        Ok(text) => text,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    };
    Ok(Answer {
        status,
        headers,
        body,
        url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sign_in_stays_with_one_owner() {
        let url = |s: &str| Url::parse(s).unwrap();
        let goes = |a: &str, b: &str| belongs_to(&url(a), &url(b));
        assert!(goes(
            "https://caldav.icloud.com/",
            "https://p42-caldav.icloud.com/1/"
        ));
        assert!(goes(
            "https://mail.example.org/",
            "https://example.org:8443/dav"
        ));
        assert!(goes("http://localhost:8080/", "http://localhost:8080/dav"));
        assert!(!goes(
            "https://mail.example.org/",
            "http://mail.example.org/"
        ));
        assert!(!goes("https://mail.example.org/", "https://example.com/"));
        assert!(!goes("https://a.co.uk/", "https://b.co.uk/"));
        assert!(!goes("https://192.0.2.1/", "https://192.0.2.2/"));
        assert!(!goes("https://one.github.io/", "https://two.github.io/"));
        assert!(!goes("https://nas.local/", "https://evil.local/"));
    }

    #[test]
    fn versions_that_mean_something() {
        assert_eq!(etag(" \"a\" ").as_deref(), Some("\"a\""));
        assert_eq!(etag("W/\"a\""), None);
        assert_eq!(etag("a\r\nb"), None);
    }
}
