//! Fetching files with settings.
//!
//! What a file says is believed only if it came from the domain of the address, and only that domain
//! hears the part before the @. Both depend on every server on the way, so redirects to other servers
//! are followed here and not by the HTTP client.

use crate::address::{Address, server_name};
use bytes::Bytes;
use pr_net::{NetContext, http};
use pr_types::{Error, Result};
use reqwest::{
    StatusCode,
    header::{ACCEPT, HeaderMap, WWW_AUTHENTICATE},
};
use url::{Url, form_urlencoded};

const MAX_REDIRECTS: usize = 5;

/// What a server answered in the end.
pub(crate) struct Page {
    pub url: Url,
    pub status: StatusCode,
    headers: HeaderMap,
    pub body: Bytes,
    /// Every server on the way belongs to the domain of the address.
    pub home: bool,
}

/// Fetches `url` without signing in. Any status is a success; only the first `limit` bytes that a
/// server could send are acceptable, and more is an error.
///
/// `url` may contain the address if its host belongs to the domain. Another server gets to see it
/// without the part before the @.
pub(crate) async fn get(net: &NetContext, who: &Address, url: Url, limit: usize) -> Result<Page> {
    let mut url = url;
    let mut home = true;
    for _ in 0..=MAX_REDIRECTS {
        let host = url.host_str().and_then(server_name);
        if !host.is_some_and(|h| who.is_home(&h)) {
            home = false;
            url = without_name(url, who).ok_or_else(|| {
                Error::protocol("The server redirects to an address that tells who asks")
            })?;
        }
        let request = net.http().get(url).header(
            ACCEPT,
            "application/json, application/xml, text/xml, */*;q=0.1",
        );
        // Redirects within one server have been followed when this returns.
        let response = request.send().await.map_err(http::error)?;
        if let Some(next) = http::redirect_target(&response) {
            url = next;
            continue;
        }
        return Ok(Page {
            url: response.url().clone(),
            status: response.status(),
            headers: response.headers().clone(),
            // A redirect to an unencrypted address ends here with an empty page, which helps nobody.
            body: http::read_body(response, limit).await?,
            home,
        });
    }
    Err(Error::protocol("The server redirects too many times"))
}

impl Page {
    /// The body, if this is a page at all and not an error message.
    pub(crate) fn found(self) -> Option<Bytes> {
        (self.status == StatusCode::OK).then_some(self.body)
    }

    /// The ways to sign in that the server names together with "401 Unauthorized", in lower case.
    /// `None` if it does not ask to sign in.
    pub(crate) fn wants_sign_in(&self) -> Option<Vec<String>> {
        if self.status != StatusCode::UNAUTHORIZED {
            return None;
        }
        // One header can name several, separated by commas like their parameters. Those contain a "=",
        // or are the word after a scheme that takes a single token.
        let values = self
            .headers
            .get_all(WWW_AUTHENTICATE)
            .iter()
            .filter_map(|v| v.to_str().ok());
        let schemes = values.flat_map(|v| v.split(',')).filter_map(|part| {
            let word = part.split_ascii_whitespace().next()?;
            (!word.contains('=')).then(|| word.to_ascii_lowercase())
        });
        Some(schemes.take(16).collect())
    }
}

/// The same address without anything that names the user. `None` if that is not possible.
fn without_name(mut url: Url, who: &Address) -> Option<Url> {
    let name = who.local().to_lowercase();
    let address = format!("{name}@");
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    url.set_fragment(None);
    if let Some(query) = url.query() {
        let mut rest = form_urlencoded::Serializer::new(String::new());
        for (key, value) in form_urlencoded::parse(query.as_bytes()) {
            if value.to_lowercase().contains(&address) {
                rest.append_pair(&key, &format!("@{}", who.domain()));
            } else if value.to_lowercase() != name {
                rest.append_pair(&key, &value);
            }
        }
        let rest = rest.finish();
        url.set_query((!rest.is_empty()).then_some(rest.as_str()));
    }
    // This also undoes percent signs.
    let clean = form_urlencoded::parse(url.as_str().as_bytes()).all(|(key, value)| {
        !key.to_lowercase().contains(&address) && !value.to_lowercase().contains(&address)
    });
    clean.then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cleaned(url: &str) -> Option<String> {
        let who = Address::parse("Jo.Doe@example.com").unwrap();
        without_name(Url::parse(url).unwrap(), &who).map(Into::into)
    }

    #[test]
    fn strangers_do_not_hear_the_part_before_the_at_sign() {
        let clean = [
            (
                "https://a.test/x?emailaddress=jo.doe%40example.com&v=1",
                "https://a.test/x?emailaddress=%40example.com&v=1",
            ),
            (
                "https://a.test/x?emailaddress=JO.DOE@Example.com",
                "https://a.test/x?emailaddress=%40example.com",
            ),
            (
                "https://a.test/x?user=jo.doe&domain=example.com",
                "https://a.test/x?domain=example.com",
            ),
            (
                "https://jo.doe:pw@a.test/x#jo.doe@example.com",
                "https://a.test/x",
            ),
            ("https://a.test/x?user=jo.doe", "https://a.test/x"),
            ("https://a.test/x", "https://a.test/x"),
        ];
        for (url, expected) in clean {
            assert_eq!(cleaned(url).as_deref(), Some(expected), "{url}");
        }
        for url in [
            "https://a.test/jo.doe@example.com/x",
            "https://a.test/jo%2Edoe%40example.com",
            "https://a.test/?jo.doe%40example.com",
        ] {
            assert_eq!(cleaned(url), None, "{url}");
        }
    }
}
