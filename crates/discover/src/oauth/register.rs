//! Introducing the program to a service that has never heard of it (RFC 7591).

use pr_net::{NetContext, http};
use pr_types::{Error, OAuthProvider, Result, api::OAuthClient};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;
use tokio::time::timeout;

const MAX_SIZE: usize = 256 * 1024;
const LIMIT: Duration = Duration::from_secs(20);
/// Stays the same in all versions, so that a service can recognise the program.
const SOFTWARE_ID: &str = "5f0c6a1e-2b7d-4d0a-9c55-8e3f7f0f3a61";

#[derive(Deserialize)]
struct Answer {
    client_id: String,
    client_secret: Option<String>,
}

#[derive(Deserialize)]
struct Refusal {
    error: String,
    #[serde(default)]
    error_description: String,
}

/// Every sign-in gets an id of its own, which stays with its refresh token. So nothing has to be kept
/// for a service in general, and a service that forgets an id breaks one account and not all.
pub(super) async fn register(
    net: &NetContext,
    endpoint: &str,
    provider: &OAuthProvider,
    redirect: &str,
    scope: &str,
) -> Result<OAuthClient> {
    match attempt(net, endpoint, provider, redirect, scope).await {
        // The port changes with every sign-in, so a service may insist on an address without one, and
        // then ignore it when the browser returns (RFC 8252, section 7.3).
        Err((e, true)) => attempt(net, endpoint, provider, &without_port(redirect), scope)
            .await
            .map_err(|_| e),
        result => result.map_err(|(e, _)| e),
    }
}

/// With an error comes whether it is about the address to return to.
async fn attempt(
    net: &NetContext,
    endpoint: &str,
    provider: &OAuthProvider,
    redirect: &str,
    scope: &str,
) -> std::result::Result<OAuthClient, (Error, bool)> {
    let body = json!({
        "client_name": "Postrider",
        "redirect_uris": [redirect],
        "token_endpoint_auth_method": "none",
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "scope": scope,
        "application_type": "native",
        "software_id": SOFTWARE_ID,
        "software_version": env!("CARGO_PKG_VERSION"),
    });
    let ask = async {
        let response = net
            .http()
            .post(endpoint)
            .json(&body)
            .send()
            .await
            .map_err(|e| (http::error(e), false))?;
        let (status, headers) = (response.status(), response.headers().clone());
        let body = http::read_body(response, MAX_SIZE)
            .await
            .map_err(|e| (e, false))?;
        if status.is_success() {
            let strange = || {
                (
                    Error::protocol("The sign-in service gave this program no usable client ID"),
                    false,
                )
            };
            let answer: Answer = serde_json::from_slice(&body).map_err(|_| strange())?;
            if answer.client_id.is_empty() {
                return Err(strange());
            }
            return Ok(OAuthClient {
                provider: provider.clone(),
                client_id: answer.client_id,
                client_secret: answer.client_secret.filter(|s| !s.is_empty()),
            });
        }
        if status.is_client_error()
            && let Ok(Refusal {
                error,
                error_description,
            }) = serde_json::from_slice(&body)
        {
            let about_redirect = matches!(
                error.as_str(),
                "invalid_redirect_uri" | "invalid_client_metadata"
            );
            let e = Error::unsupported("The sign-in service does not accept this program");
            return Err((
                e.with_detail(format!("{error}: {error_description}")),
                about_redirect,
            ));
        }
        Err((http::status_error(status, &headers), false))
    };
    let late = |_| {
        Err((
            Error::timeout("The sign-in service did not answer in time"),
            false,
        ))
    };
    timeout(LIMIT, ask).await.unwrap_or_else(late)
}

fn without_port(redirect: &str) -> String {
    let mut url = match url::Url::parse(redirect) {
        Ok(url) => url,
        Err(_) => return redirect.to_owned(),
    };
    let _ = url.set_port(None);
    url.into()
}
