//! What an authorization server says about itself (RFC 8414 and OpenID Connect Discovery).

use pr_net::{NetContext, http};
use pr_types::{Error, Result};
use reqwest::{StatusCode, header::ACCEPT};
use serde::Deserialize;
use url::Url;

/// The document of a large provider has about 5 KB.
const MAX_SIZE: usize = 256 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub(crate) struct Metadata {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub registration_endpoint: Option<String>,
    pub revocation_endpoint: Option<String>,
    pub userinfo_endpoint: Option<String>,
    pub scopes_supported: Vec<String>,
    pub code_challenge_methods_supported: Option<Vec<String>>,
    /// It adds its name to every answer (RFC 9207), so an answer without one is forged.
    pub authorization_response_iss_parameter_supported: bool,
    /// The servers that accept its tokens (RFC 9728).
    pub protected_resources: Vec<String>,
}

impl Metadata {
    /// Where a program that nobody there has heard of can introduce itself, if that makes sense.
    ///
    /// The service has to promise its name in every answer, as the profile for open public clients
    /// demands (draft-ietf-mailmaint-oauth-public). Otherwise it could send the user on to the page of
    /// somebody else, and get what the user allows there. Whoever has a client id from a service knows
    /// it, so then this is not asked.
    pub(crate) fn registration(&self) -> Option<&str> {
        self.registration_endpoint
            .as_deref()
            .filter(|_| self.authorization_response_iss_parameter_supported)
    }
}

/// An issuer as it may be written: an encrypted address with nothing behind the path.
pub(crate) fn issuer_url(issuer: &str) -> Result<Url> {
    let invalid = || Error::invalid("The address of the sign-in service is not valid");
    let url = Url::parse(issuer).map_err(|_| invalid())?;
    let plain = url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none();
    if url.scheme() != "https" || !url.has_host() || !plain {
        return Err(invalid());
    }
    Ok(url)
}

/// Asks the issuer for its endpoints. Redirects are not followed: the name of the issuer is all there
/// is to rely on.
pub(crate) async fn fetch(net: &NetContext, issuer: &str) -> Result<Metadata> {
    let url = issuer_url(issuer)?;
    let mut error = None;
    for address in addresses(&url) {
        match ask(net, address).await {
            Ok(metadata) => return check(metadata, issuer),
            Err(e) => error = error.or(Some(e)),
        }
    }
    Err(error.unwrap_or_else(|| Error::internal("There is no address to ask")))
}

/// The first is that of RFC 8414, where the well-known part goes in front of the path. The other two
/// are those of OpenID Connect, as it is written and as it is sometimes understood.
fn addresses(issuer: &Url) -> Vec<Url> {
    let path = issuer.path().trim_end_matches('/');
    let with = |path: String| {
        let mut url = issuer.clone();
        url.set_path(&path);
        url
    };
    let mut all = vec![
        with(format!("/.well-known/oauth-authorization-server{path}")),
        with(format!("{path}/.well-known/openid-configuration")),
    ];
    if !path.is_empty() {
        all.push(with(format!("/.well-known/openid-configuration{path}")));
    }
    all
}

async fn ask(net: &NetContext, address: Url) -> Result<Metadata> {
    let request = net.http().get(address).header(ACCEPT, "application/json");
    let response = request.send().await.map_err(http::error)?;
    if response.status() != StatusCode::OK {
        return Err(http::status_error(response.status(), response.headers()));
    }
    http::read_json(response, MAX_SIZE).await
}

fn check(metadata: Metadata, issuer: &str) -> Result<Metadata> {
    // Otherwise one server could give answers in the name of another. A slash at the end is the one
    // difference that people make without noticing.
    if metadata.issuer.trim_end_matches('/') != issuer.trim_end_matches('/') {
        return Err(Error::protocol(
            "The sign-in service gives another name than the one it was asked under",
        ));
    }
    let endpoints = [&metadata.authorization_endpoint, &metadata.token_endpoint];
    let optional = [
        &metadata.registration_endpoint,
        &metadata.revocation_endpoint,
        &metadata.userinfo_endpoint,
    ];
    if endpoints
        .into_iter()
        .chain(optional.into_iter().flatten())
        .any(|e| !is_encrypted(e))
    {
        return Err(Error::protocol(
            "The sign-in service lists addresses that cannot be used",
        ));
    }
    let s256 = |methods: &Vec<String>| methods.iter().any(|m| m == "S256");
    if !metadata
        .code_challenge_methods_supported
        .as_ref()
        .is_none_or(s256)
    {
        return Err(Error::unsupported(
            "The sign-in service does not support the protection this program needs (PKCE)",
        ));
    }
    Ok(metadata)
}

fn is_encrypted(address: &str) -> bool {
    Url::parse(address).is_ok_and(|u| u.scheme() == "https" && u.has_host())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(issuer: &str) -> Vec<String> {
        addresses(&issuer_url(issuer).unwrap())
            .into_iter()
            .map(Into::into)
            .collect()
    }

    #[test]
    fn the_well_known_part_goes_in_front_of_the_path() {
        assert_eq!(
            asked("https://a.test"),
            [
                "https://a.test/.well-known/oauth-authorization-server",
                "https://a.test/.well-known/openid-configuration",
            ]
        );
        assert_eq!(
            asked("https://a.test:8443/realms/x/"),
            [
                "https://a.test:8443/.well-known/oauth-authorization-server/realms/x",
                "https://a.test:8443/realms/x/.well-known/openid-configuration",
                "https://a.test:8443/.well-known/openid-configuration/realms/x",
            ]
        );
    }

    #[test]
    fn only_a_plain_encrypted_address_is_an_issuer() {
        for bad in [
            "http://a.test",
            "a.test",
            "",
            "https://u@a.test",
            "https://a.test/?x",
            "https://a.test/#x",
            "file:///x",
        ] {
            assert!(issuer_url(bad).is_err(), "{bad}");
        }
    }

    fn metadata(issuer: &str) -> Metadata {
        Metadata {
            issuer: issuer.into(),
            authorization_endpoint: "https://a.test/authorize".into(),
            token_endpoint: "https://a.test/token".into(),
            ..Metadata::default()
        }
    }

    #[test]
    fn damaged_documents_do_no_harm() {
        let sample = r#"{"issuer":"https://a.test","authorization_endpoint":"https://a.test/login",
            "token_endpoint":"https://a.test/token","registration_endpoint":"https://a.test/register",
            "revocation_endpoint":"https://a.test/revoke","scopes_supported":["openid","offline_access"],
            "code_challenge_methods_supported":["S256"],"protected_resources":["https://mail.test/jmap"],
            "authorization_response_iss_parameter_supported":true}"#;
        let mut good = 0;
        for document in crate::damage::damaged(&[sample]) {
            let Ok(read) = serde_json::from_slice::<Metadata>(&document) else {
                continue;
            };
            let Ok(m) = check(read, "https://a.test") else {
                continue;
            };
            good += 1;
            let optional = [m.registration_endpoint, m.revocation_endpoint];
            let endpoints = [m.authorization_endpoint, m.token_endpoint];
            for endpoint in optional.into_iter().flatten().chain(endpoints) {
                assert!(Url::parse(&endpoint).unwrap().scheme() == "https");
            }
        }
        assert!(good > 0);
    }

    #[test]
    fn a_document_in_the_name_of_another_is_refused() {
        assert!(check(metadata("https://a.test"), "https://a.test").is_ok());
        assert!(check(metadata("https://a.test/"), "https://a.test").is_ok());
        for other in [
            "https://b.test",
            "https://a.test/x",
            "",
            "https://a.test.evil.example",
        ] {
            assert!(check(metadata(other), "https://a.test").is_err(), "{other}");
        }
    }

    #[test]
    fn a_document_with_unusable_endpoints_is_refused() {
        let with = |change: fn(&mut Metadata)| {
            let mut m = metadata("https://a.test");
            change(&mut m);
            check(m, "https://a.test")
        };
        assert!(with(|m| m.token_endpoint = "http://a.test/token".into()).is_err());
        assert!(with(|m| m.authorization_endpoint = String::new()).is_err());
        assert!(with(|m| m.registration_endpoint = Some("javascript:alert(1)".into())).is_err());
        assert!(with(|m| m.code_challenge_methods_supported = Some(vec!["plain".into()])).is_err());
        assert!(with(|m| m.code_challenge_methods_supported = Some(vec!["S256".into()])).is_ok());
    }
}
