//! Who has signed in? The browser may know several accounts, and picks the wrong one more often than
//! one would think. Mail of one address in the account of another is worse than an error.
//!
//! Depending on the provider, the answer is in the ID token, in Microsoft Graph, in the JMAP session or
//! at the endpoint for user information. The first that names the right address ends the search.

use super::{service::Service, token::Tokens};
use crate::address::{Address, is_within};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use pr_net::{NetContext, http};
use pr_types::{AccountConfig, Error, Incoming, OAuthProvider, Result};
use reqwest::{RequestBuilder, header::ACCEPT};
use secrecy::ExposeSecret;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::time::timeout;
use url::Url;

const MAX_SIZE: usize = 1 << 20;
const LIMIT: Duration = Duration::from_secs(20);
/// Clocks are not exact, and that of this computer may be the one that is wrong.
const MAX_SKEW: Duration = Duration::from_secs(600);
const GRAPH: &str = "https://graph.microsoft.com/v1.0/me";
const FASTMAIL: &str = "https://api.fastmail.com/jmap/session";

pub(super) struct Question<'a> {
    pub net: &'a NetContext,
    pub service: &'a Service,
    pub config: &'a AccountConfig,
    pub provider: &'a OAuthProvider,
    pub client_id: &'a str,
    pub nonce: &'a str,
    pub tokens: &'a Tokens,
    /// The address of the account.
    pub who: &'a Address,
    pub aliases: &'a [String],
}

impl Question<'_> {
    /// The address that has signed in. `None` if a service that is not built in does not say it, or
    /// Fastmail without JMAP: then it is up to the mail server, which gets the address together with the
    /// token.
    ///
    /// Fails with `Invalid` if it is somebody else. The names are in `Error::detail`, because messages
    /// are logged.
    pub(super) async fn answer(&self) -> Result<Option<String>> {
        let mut seen = Vec::new();
        if let Some(token) = &self.tokens.id_token {
            seen.extend(claims(token)?.check(self)?);
        }
        if self.fits(&seen) {
            return Ok(self.best(seen));
        }
        match &self.config.incoming {
            Incoming::Graph => {
                seen.extend(self.graph(GRAPH).await?);
                if !self.fits(&seen) {
                    // Only organisations have these, so for others this may well fail.
                    seen.extend(
                        self.graph(&format!("{GRAPH}?$select=proxyAddresses"))
                            .await
                            .unwrap_or_default(),
                    );
                }
            }
            Incoming::Jmap { session_url, .. } => seen.extend(self.jmap(session_url, &seen).await?),
            _ => {
                seen.extend(
                    self.tokens
                        .username
                        .clone()
                        .filter(|name| name.contains('@')),
                );
                if let Some(url) = self.service.userinfo.as_deref().filter(|_| seen.is_empty()) {
                    let claims: Claims = self.get(self.net.http().get(url)).await?;
                    seen.extend(claims.addresses());
                }
                if seen.is_empty() && *self.provider == OAuthProvider::Fastmail {
                    // The session has the name, but perhaps a token for IMAP does not open it.
                    seen.extend(self.jmap(FASTMAIL, &seen).await.unwrap_or_default());
                }
            }
        }
        seen.retain(|a| a.contains('@'));
        // An organisation can give a mailbox another address than the account, and only Graph would tell.
        // The server for IMAP compares them itself: it lets nobody in under an address that is not his.
        let is_checked_later =
            *self.provider == OAuthProvider::Microsoft && self.config.incoming != Incoming::Graph;
        let may_be_unknown = match self.provider {
            OAuthProvider::Custom { .. } => true,
            OAuthProvider::Fastmail => !matches!(self.config.incoming, Incoming::Jmap { .. }),
            _ => false,
        };
        if seen.is_empty() && !may_be_unknown && !is_checked_later {
            return Err(Error::protocol(
                "The provider does not say who has signed in",
            ));
        }
        if seen.is_empty() || is_checked_later || self.fits(&seen) {
            return Ok(self.best(seen));
        }
        let names = seen.into_iter().take(3).collect::<Vec<_>>().join(", ");
        let detail = format!("Signed in: {names}. Expected: {}", self.who.full());
        Err(
            Error::invalid("You signed in with another address than that of the account")
                .with_detail(detail),
        )
    }

    fn fits(&self, seen: &[String]) -> bool {
        self.position(seen).is_some()
    }

    fn position(&self, seen: &[String]) -> Option<usize> {
        let account = self.who.full();
        let wanted: Vec<_> = std::iter::once(&account)
            .chain(self.aliases)
            .filter_map(|a| normal(a))
            .collect();
        seen.iter()
            .position(|a| normal(a).is_some_and(|a| wanted.contains(&a)) || self.is_in_pattern(a))
    }

    /// JMAP servers write `*@example.com` for somebody who has the whole domain.
    fn is_in_pattern(&self, address: &str) -> bool {
        let domain = address
            .strip_prefix("*@")
            .and_then(crate::address::server_name);
        domain.is_some_and(|d| d == self.who.domain())
    }

    fn best(&self, mut seen: Vec<String>) -> Option<String> {
        let i = self.position(&seen).unwrap_or(0);
        (i < seen.len()).then(|| seen.swap_remove(i))
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, request: RequestBuilder) -> Result<T> {
        let request = request
            .bearer_auth(self.tokens.access.expose_secret())
            .header(ACCEPT, "application/json");
        let ask = async {
            http::read_json(
                http::check(request.send().await.map_err(http::error)?)?,
                MAX_SIZE,
            )
            .await
        };
        let late = |_| {
            Err(Error::timeout(
                "The provider did not say in time who has signed in",
            ))
        };
        timeout(LIMIT, ask).await.unwrap_or_else(late)
    }

    async fn graph(&self, url: &str) -> Result<Vec<String>> {
        #[derive(Default, Deserialize)]
        #[serde(default, rename_all = "camelCase")]
        struct Me {
            mail: Option<String>,
            user_principal_name: Option<String>,
            /// Like `SMTP:jo@example.com`, and in lower case for all but the first.
            proxy_addresses: Vec<String>,
        }
        let me: Me = self.get(self.net.http().get(url)).await?;
        let others = me.proxy_addresses.into_iter().filter_map(|a| {
            let (kind, address) = a.split_once(':')?;
            kind.eq_ignore_ascii_case("smtp")
                .then(|| address.to_owned())
        });
        Ok(me
            .mail
            .into_iter()
            .chain(me.user_principal_name)
            .chain(others)
            .collect())
    }

    async fn jmap(&self, session_url: &str, seen: &[String]) -> Result<Vec<String>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Session {
            #[serde(default)]
            username: String,
            api_url: String,
            #[serde(default)]
            primary_accounts: std::collections::HashMap<String, String>,
        }
        const SUBMISSION: &str = "urn:ietf:params:jmap:submission";
        // This is the server of the account, so the user's decisions about its certificate count.
        let client = self.net.http_account();
        let session: Session = self.get(client.get(session_url)).await?;
        let mut found = vec![session.username];
        if self.fits(&found) || self.fits(seen) {
            return Ok(found);
        }
        // The user may have more addresses than the one he signs in with.
        let api = Url::parse(session_url)
            .and_then(|u| u.join(&session.api_url))
            .ok();
        let api = api.filter(|a| Url::parse(session_url).is_ok_and(|s| s.origin() == a.origin()));
        if let (Some(api), Some(account)) = (api, session.primary_accounts.get(SUBMISSION)) {
            let call = json!({
                "using": ["urn:ietf:params:jmap:core", SUBMISSION],
                "methodCalls": [["Identity/get", { "accountId": account, "ids": null }, "0"]],
            });
            let answer: Value = self.get(client.post(api).json(&call)).await?;
            let list = answer
                .pointer("/methodResponses/0/1/list")
                .and_then(Value::as_array);
            let addresses = list
                .into_iter()
                .flatten()
                .take(1000)
                .filter_map(|i| i.get("email")?.as_str());
            found.extend(addresses.map(str::to_owned));
        }
        Ok(found)
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Claims {
    iss: String,
    /// One name or a list.
    aud: Value,
    exp: f64,
    nonce: Option<String>,
    email: Option<String>,
    preferred_username: Option<String>,
    upn: Option<String>,
}

/// Reads an ID token. The signature is not checked: the token came directly from the provider over an
/// encrypted connection, which proves as much (OpenID Connect Core, 3.1.3.7).
fn claims(token: &str) -> Result<Claims> {
    let mut parts = token.split('.');
    let body = parts
        .nth(1)
        .and_then(|b| URL_SAFE_NO_PAD.decode(b.trim_end_matches('=')).ok());
    body.and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(strange)
}

fn strange() -> Error {
    Error::protocol("The provider's statement about who has signed in is not valid")
}

impl Claims {
    /// The addresses in it, if it was made by this provider for this sign-in.
    fn check(self, q: &Question<'_>) -> Result<Vec<String>> {
        let for_us = match &self.aud {
            Value::String(one) => one == q.client_id,
            Value::Array(list) => list.iter().any(|a| a.as_str() == Some(q.client_id)),
            _ => false,
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let expired = self.exp + MAX_SKEW.as_secs_f64() < now.as_secs_f64();
        let replayed = self.nonce.as_ref().is_some_and(|n| n != q.nonce);
        if !for_us || expired || replayed || !q.service.issuers.accept(&self.iss) {
            return Err(strange());
        }
        Ok(self.addresses())
    }

    fn addresses(self) -> Vec<String> {
        let all = [self.email, self.preferred_username, self.upn];
        all.into_iter()
            .flatten()
            .filter(|a| a.contains('@'))
            .collect()
    }
}

/// The same for all ways to write the address of one mailbox.
fn normal(address: &str) -> Option<String> {
    let address = Address::parse(address).ok()?;
    let mut local = address.local().to_lowercase();
    let mut domain = address.domain();
    // Google ignores dots and everything after a plus sign.
    if ["gmail.com", "googlemail.com"]
        .iter()
        .any(|d| is_within(domain, d))
    {
        local = local.split('+').next().unwrap_or_default().replace('.', "");
        domain = "gmail.com";
    }
    Some(format!("{local}@{domain}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_mailbox_can_be_written_in_several_ways() {
        for (a, b) in [
            ("Jo.Doe@Gmail.com", "jodoe+shop@googlemail.com"),
            ("jo@example.com", "JO@EXAMPLE.COM"),
            ("jo@bücher.example", "jo@xn--bcher-kva.example"),
        ] {
            assert_eq!(normal(a), normal(b));
        }
        for (a, b) in [
            ("jo.doe@example.com", "jodoe@example.com"),
            ("jo+x@example.com", "jo@example.com"),
            ("jo@gmail.com", "jo@example.com"),
        ] {
            assert_ne!(normal(a), normal(b));
        }
        assert_eq!(normal("jo"), None);
    }

    #[test]
    fn damaged_statements_are_refused() {
        for bad in [
            "",
            ".",
            "a.b.c",
            "..",
            "a.e30",
            &format!("a.{}.c", URL_SAFE_NO_PAD.encode("[]")),
        ] {
            // `e30` is an empty object, which nobody has issued.
            assert!(
                claims(bad).is_err() || claims(bad).is_ok_and(|c| c.iss.is_empty()),
                "{bad}"
            );
        }
        let samples = [
            r#"{"iss":"https://a.test","aud":["x","y"],"exp":1.9e9,"nonce":"n","email":"jo@example.com"}"#,
            r#"{"iss":"https://a.test","aud":"x","exp":1900000000,"preferred_username":"jo@example.com","upn":"jo"}"#,
        ];
        let mut good = 0;
        for text in crate::damage::damaged(&samples) {
            if let Ok(claims) = claims(&format!("a.{}.c", URL_SAFE_NO_PAD.encode(&text))) {
                good += 1;
                assert!(claims.addresses().iter().all(|a| a.contains('@')));
            }
        }
        assert!(good > 0);
        // The same with damage to the token itself.
        let token = format!("a.{}.c", URL_SAFE_NO_PAD.encode(samples[0]));
        for text in crate::damage::damaged(&[&token]) {
            let _ = claims(&String::from_utf8_lossy(&text));
        }
    }
}
