//! The token endpoint (RFC 6749): a code or a refresh token goes in, an access token comes out.

use pr_net::{NetContext, http};
use pr_types::{Error, Result};
use reqwest::{StatusCode, header::ACCEPT};
use secrecy::SecretString;
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;
use tokio::time::timeout;

/// Tokens of some providers contain several kilobytes of claims.
const MAX_SIZE: usize = 256 * 1024;
const LIMIT: Duration = Duration::from_secs(30);
/// If the provider does not say it. Most tokens live for an hour, and a rejected one is replaced.
const USUAL_LIFETIME: Duration = Duration::from_secs(1800);

pub(super) struct Tokens {
    pub access: SecretString,
    pub lifetime: Duration,
    /// `None` if the one there was stays valid.
    pub refresh: Option<SecretString>,
    pub id_token: Option<String>,
    /// Not in the standard, but some say it.
    pub username: Option<String>,
    /// What the tokens allow, if that is not simply what was asked for.
    scope: Option<String>,
}

impl Tokens {
    pub(super) fn allows(&self, scope: &str) -> bool {
        self.scope
            .as_ref()
            .is_none_or(|all| all.split(' ').any(|s| s == scope))
    }
}

/// Why there are no tokens.
#[derive(Debug, Clone)]
pub(super) struct Failure {
    pub error: Error,
    /// The provider said no. Otherwise it may work later.
    pub refused: bool,
    /// The request may have arrived, only the answer did not. Then a refresh token that can be used
    /// once is perhaps used up.
    pub lost: bool,
}

impl Failure {
    fn later(error: Error) -> Self {
        Self {
            error,
            refused: false,
            lost: false,
        }
    }

    fn refused(error: Error) -> Self {
        Self {
            error,
            refused: true,
            lost: false,
        }
    }
}

#[derive(Deserialize)]
struct Answer {
    access_token: SecretString,
    #[serde(default)]
    token_type: String,
    /// Some send a string.
    expires_in: Option<Value>,
    refresh_token: Option<SecretString>,
    id_token: Option<String>,
    username: Option<String>,
    scope: Option<String>,
}

#[derive(Deserialize)]
struct Refusal {
    error: String,
    #[serde(default)]
    error_description: String,
}

/// Sends one request. `form` contains secrets, so it must not be logged.
pub(super) async fn request(
    net: &NetContext,
    endpoint: &str,
    form: &[(&str, &str)],
) -> std::result::Result<Tokens, Failure> {
    let ask = async {
        let request = net
            .http()
            .post(endpoint)
            .header(ACCEPT, "application/json")
            .form(form);
        let response = request.send().await.map_err(|e| {
            let lost = !http::was_not_sent(&e);
            Failure {
                lost,
                ..Failure::later(http::error(e))
            }
        })?;
        let status = response.status();
        let limited = (status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error())
            .then(|| http::status_error(status, response.headers()));
        if let Some(error) = limited {
            return Err(Failure::later(error));
        }
        let body = http::read_body(response, MAX_SIZE)
            .await
            .map_err(|e| Failure {
                lost: true,
                ..Failure::later(e)
            })?;
        if status.is_success() {
            read(&body).map_err(Failure::later)
        } else {
            Err(refusal(&body))
        }
    };
    let late = |_| {
        let error = Error::timeout("The sign-in service did not answer in time");
        Err(Failure {
            lost: true,
            ..Failure::later(error)
        })
    };
    timeout(LIMIT, ask).await.unwrap_or_else(late)
}

fn read(body: &[u8]) -> Result<Tokens> {
    let strange = || Error::protocol("The sign-in service gave an answer that makes no sense");
    let answer: Answer = serde_json::from_slice(body).map_err(|_| strange())?;
    if !answer.token_type.eq_ignore_ascii_case("bearer") || is_empty(&answer.access_token) {
        return Err(strange());
    }
    Ok(Tokens {
        access: answer.access_token,
        lifetime: answer
            .expires_in
            .as_ref()
            .and_then(seconds)
            .unwrap_or(USUAL_LIFETIME),
        refresh: answer.refresh_token.filter(|t| !is_empty(t)),
        id_token: answer.id_token,
        username: answer.username,
        scope: answer.scope,
    })
}

fn is_empty(secret: &SecretString) -> bool {
    use secrecy::ExposeSecret;
    secret.expose_secret().is_empty()
}

/// Between a second and a month, whatever they say.
fn seconds(value: &Value) -> Option<Duration> {
    let seconds = value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())?;
    // The text "NaN" is a number as well, and stays one through all comparisons.
    (!seconds.is_nan()).then(|| Duration::from_secs_f64(seconds.clamp(1.0, 2_592_000.0)))
}

/// Only an answer in the form of the standard is a decision. A page of a firewall that was put in
/// front of the service, for one, says nothing about the account.
fn refusal(body: &[u8]) -> Failure {
    match serde_json::from_slice(body) {
        Ok(Refusal {
            error,
            error_description,
        }) => refused(&error, &error_description),
        Err(_) => Failure::later(Error::network("The sign-in service gave no usable answer")),
    }
}

/// What the error codes mean, those of the page in the browser included (RFC 6749, OpenID Connect).
pub(super) fn refused(code: &str, description: &str) -> Failure {
    let error = match code {
        "temporarily_unavailable" | "server_error" | "slow_down" => {
            return Failure::later(Error::network(
                "The sign-in service is not available at the moment",
            ));
        }
        "invalid_client" | "unauthorized_client" => {
            Error::auth("The provider does not accept the client ID that this program uses")
        }
        "access_denied" => Error::permission("The provider did not give access"),
        "invalid_request"
        | "invalid_scope"
        | "invalid_target"
        | "unsupported_grant_type"
        | "unsupported_response_type"
        | "request_not_supported" => Error::unsupported(
            "The provider does not support the way in which this program signs in",
        ),
        // `invalid_grant` above all: withdrawn, expired, or the password was changed.
        _ => Error::auth("Access has expired or was withdrawn. Sign in again"),
    };
    Failure::refused(error.with_detail(format!("{code}: {description}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::ErrorKind;
    use secrecy::ExposeSecret;

    #[test]
    fn answers_are_read_as_generously_as_is_safe() {
        let lifetime = |expires: &str| {
            let body =
                format!(r#"{{"access_token":"a","token_type":"BEARER","expires_in":{expires}}}"#);
            read(body.as_bytes()).unwrap().lifetime.as_secs()
        };
        assert_eq!(
            [lifetime("3600"), lifetime("\"3599\""), lifetime("null")],
            [3600, 3599, 1800]
        );
        assert_eq!(
            [
                lifetime("0"),
                lifetime("-5"),
                lifetime("1e300"),
                lifetime("\"soon\""),
                lifetime("\"inf\""),
                lifetime("\"NaN\"")
            ],
            [1, 1, 2_592_000, 1800, 2_592_000, 1800]
        );
        for text in ["nan", "-NaN", "+nan", " NAN ", "", "-", "1h", "0x10"] {
            assert_eq!(lifetime(&format!("{text:?}")), 1800, "{text}");
        }
        for (text, expected) in [("-inf", 1), ("1e999", 2_592_000), ("infinity", 2_592_000)] {
            assert_eq!(lifetime(&format!("{text:?}")), expected, "{text}");
        }
        let tokens =
            read(br#"{"access_token":"a","token_type":"bearer","refresh_token":"","more":[1]}"#)
                .unwrap();
        assert!(tokens.refresh.is_none() && tokens.access.expose_secret() == "a");
        for bad in [
            "",
            "[]",
            "{}",
            r#"{"access_token":"","token_type":"bearer"}"#,
            r#"{"access_token":"a"}"#,
            r#"{"access_token":"a","token_type":"mac"}"#,
            r#"{"access_token":1,"token_type":"bearer"}"#,
        ] {
            assert!(read(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn damaged_answers_do_no_harm() {
        let samples = [
            r#"{"access_token":"abc","token_type":"Bearer","expires_in":3600,"refresh_token":"def","scope":"mail offline_access"}"#,
            r#"{"access_token":"abc","token_type":"bearer","expires_in":"3600","id_token":"a.b.c","username":"jo@example.com"}"#,
            r#"{"error":"invalid_grant","error_description":"The token has expired"}"#,
        ];
        let mut good = 0;
        for body in crate::damage::damaged(&samples) {
            if let Ok(tokens) = read(&body) {
                good += 1;
                assert!(!is_empty(&tokens.access) && !tokens.refresh.is_some_and(|t| is_empty(&t)));
                assert!(tokens.lifetime >= Duration::from_secs(1));
            }
            let failure = refusal(&body);
            assert_ne!(failure.refused, failure.error.kind.is_transient());
        }
        assert!(good > 0);
    }

    #[test]
    fn only_the_provider_itself_can_say_no() {
        for page in [
            "<html>403 Forbidden</html>",
            "",
            "{}",
            r#"{"message":"blocked"}"#,
            r#"{"error":{"code":403}}"#,
        ] {
            let failure = refusal(page.as_bytes());
            assert!(
                !failure.refused && failure.error.kind.is_transient(),
                "{page}"
            );
        }
        let kind = |code: &str| {
            let failure = refusal(
                format!(r#"{{"error":"{code}","error_description":"Token of jo@example.com"}}"#)
                    .as_bytes(),
            );
            assert!(!failure.error.message.contains("jo@"));
            assert_eq!(failure.refused, !failure.error.kind.is_transient());
            failure.error.kind
        };
        assert_eq!(kind("invalid_grant"), ErrorKind::Auth);
        assert_eq!(kind("interaction_required"), ErrorKind::Auth);
        assert_eq!(kind("invalid_client"), ErrorKind::Auth);
        assert_eq!(kind("access_denied"), ErrorKind::Permission);
        assert_eq!(kind("invalid_scope"), ErrorKind::Unsupported);
        assert_eq!(kind("temporarily_unavailable"), ErrorKind::Network);
        assert_eq!(kind("something_new"), ErrorKind::Auth);
    }
}
