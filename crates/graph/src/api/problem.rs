//! What went wrong on the other side.
//!
//! `concepts/errors.md`: the object `error` has a `code` and may contain an `innererror` with a more
//! specific one, and so on. Apps are to use the most specific code they understand and never the
//! `message`, which goes into [`Error::detail`].

use bytes::Bytes;
use pr_types::{Error, ErrorKind};
use reqwest::header::HeaderMap;
use reqwest::{Response, StatusCode};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

/// Enough for any error. What is longer is a web page.
const MAX_BODY: usize = 64 << 10;
const MAX_NESTING: usize = 10;

/// An answer that is not a success.
#[derive(Debug, Clone)]
pub(crate) struct Problem {
    pub status: StatusCode,
    /// From the general to the specific.
    codes: Vec<String>,
    /// The service's own words.
    said: String,
    pub retry_after: Option<Duration>,
}

#[derive(Deserialize)]
struct Body {
    #[serde(default)]
    error: Value,
}

impl Problem {
    pub async fn read(response: Response) -> Self {
        let status = response.status();
        let headers = response.headers().clone();
        let body = pr_net::http::read_body(response, MAX_BODY)
            .await
            .unwrap_or_default();
        Self::new(status, &headers, &body)
    }

    pub fn new(status: StatusCode, headers: &HeaderMap, body: &Bytes) -> Self {
        let error = serde_json::from_slice::<Body>(body)
            .map(|b| b.error)
            .unwrap_or_default();
        Self {
            retry_after: pr_net::http::retry_after(headers),
            ..Self::from_value(status, &error)
        }
    }

    /// `error` is the object of that name.
    pub fn from_value(status: StatusCode, error: &Value) -> Self {
        let mut codes = Vec::new();
        let mut at = Some(error);
        while let Some(e) = at.filter(|_| codes.len() < MAX_NESTING) {
            let Some(code) = e.get("code").and_then(Value::as_str) else {
                break;
            };
            codes.push(code.to_owned());
            // Both spellings are in use.
            at = e
                .get("innerError")
                .or_else(|| e.get("innererror"))
                .or_else(|| e.get("innerException"));
        }
        let said = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        Self {
            status,
            codes,
            said,
            retry_after: None,
        }
    }

    pub fn is(&self, code: &str) -> bool {
        self.codes.iter().any(|c| c.eq_ignore_ascii_case(code))
    }

    fn any(&self, codes: &[&str]) -> bool {
        codes.iter().any(|c| self.is(c))
    }

    /// The token was not accepted. Another one may be.
    pub fn is_auth(&self) -> bool {
        self.status == StatusCode::UNAUTHORIZED
    }

    /// The account makes too many requests. The request was not carried out. 509 is the limit for
    /// the amount of data.
    pub fn is_throttled(&self) -> bool {
        match self.status.as_u16() {
            429 | 509 => true,
            503 => self.retry_after.is_some() || self.any(THROTTLED),
            _ => false,
        }
    }

    /// A passing weakness of the service. Whether the request was carried out is not known.
    pub fn is_transient(&self) -> bool {
        matches!(self.status.as_u16(), 500 | 502 | 503 | 504 | 408)
    }

    /// The service fails, and not because there is too much to do.
    pub fn is_failure(&self) -> bool {
        self.is_transient() && !self.is_throttled()
    }

    /// The object does not exist. Other things are answered with 404 as well, a mailbox that is not
    /// in the cloud for example, and they do not mean that a message was deleted.
    pub fn is_gone(&self) -> bool {
        self.any(GONE)
    }

    /// The state behind a delta link is not there any more. The documents about delta queries name
    /// both forms: 410, and a status 40X with this code.
    pub fn is_state_expired(&self) -> bool {
        self.status == StatusCode::GONE || self.any(EXPIRED)
    }

    /// The service does not understand the request or a part of it, so that asking in another way
    /// may help. It does not help if the id is what it cannot understand.
    pub fn is_not_understood(&self) -> bool {
        let id = |c: &String| c.to_ascii_lowercase().starts_with("errorinvalidid");
        matches!(self.status.as_u16(), 400 | 405 | 501)
            && !self.is_state_expired()
            && !self.codes.iter().any(id)
    }

    pub fn into_error(self) -> Error {
        let (kind, message) = self.meaning();
        let mut e = Error::new(kind, message);
        // The code says more than the message, and does not depend on the language.
        let said = match (self.codes.last(), self.said.as_str()) {
            (Some(code), "") => code.clone(),
            (Some(code), said) => format!("{code}: {said}"),
            (None, said) => said.to_owned(),
        };
        if !said.is_empty() {
            e = e.with_detail(said);
        }
        if e.kind == ErrorKind::RateLimited
            && let Some(wait) = self.retry_after
        {
            e = e.with_retry_after(wait);
        }
        e
    }

    fn meaning(&self) -> (ErrorKind, &'static str) {
        use ErrorKind as K;
        if self.is_state_expired() {
            return (
                K::StateExpired,
                "Microsoft no longer knows what has changed since the last time",
            );
        }
        // The specific ones win.
        for code in self.codes.iter().rev() {
            if let Some(known) = known(code) {
                return known;
            }
        }
        match self.status.as_u16() {
            400 | 411 | 416 | 422 => (K::Protocol, "Microsoft did not understand the request"),
            401 => (K::Auth, "Microsoft did not accept the sign-in"),
            402 | 403 | 451 => (K::Permission, "Microsoft does not allow this"),
            404 => (K::NotFound, "This does not exist in the mailbox any more"),
            408 | 504 => (K::Timeout, "Microsoft did not answer in time"),
            409 | 412 => (K::Conflict, "It was changed at the same time"),
            413 => (K::Quota, "This is larger than Microsoft accepts"),
            423 => (K::Permission, "The mailbox is locked"),
            405 | 406 | 415 | 501 | 505 => (K::Unsupported, "Microsoft cannot do this"),
            429 | 509 => (K::RateLimited, "Microsoft asks to slow down"),
            503 if self.is_throttled() => (K::RateLimited, "Microsoft asks to slow down"),
            507 => (K::Quota, "The mailbox is full"),
            500..=599 => (K::Network, "Microsoft has a temporary problem"),
            _ => (K::Protocol, "Microsoft sent an answer we do not understand"),
        }
    }
}

/// Whether an error says nothing about the message that a request was for, so that the others would
/// fail as well.
pub(crate) fn concerns_account(e: &Error) -> bool {
    use ErrorKind as K;
    matches!(
        e.kind,
        K::Auth
            | K::Network
            | K::Timeout
            | K::RateLimited
            | K::Certificate
            | K::TlsRequired
            | K::Cancelled
    )
}

impl From<Problem> for Error {
    fn from(p: Problem) -> Self {
        p.into_error()
    }
}

const EXPIRED: &[&str] = &[
    "syncStateNotFound",
    "syncStateInvalid",
    "resyncRequired",
    "ErrorInvalidSyncStateData",
];
const GONE: &[&str] = &["ErrorItemNotFound", "itemNotFound", "ErrorFolderNotFound"];
const THROTTLED: &[&str] = &[
    "ErrorServerBusy",
    "ApplicationThrottled",
    "TooManyRequests",
    "activityLimitReached",
];

/// The codes with a meaning of their own. Those that begin with `Error` come from Exchange.
const KNOWN: &[(ErrorKind, &str, &[&str])] = &[
    (
        ErrorKind::Auth,
        "Microsoft did not accept the sign-in",
        &[
            "InvalidAuthenticationToken",
            "AuthenticationError",
            "unauthenticated",
            "tokenNotFound",
        ],
    ),
    // concepts/errors.md: conditional access wants a new sign-in with more proof.
    (
        ErrorKind::Auth,
        "The organisation wants you to sign in again",
        &["insufficient_claims"],
    ),
    (
        ErrorKind::Unsupported,
        "This mailbox is not in Exchange Online, so Microsoft Graph cannot open it",
        &[
            "MailboxNotEnabledForRESTAPI",
            "MailboxNotSupportedForRESTAPI",
        ],
    ),
    (
        ErrorKind::NotFound,
        "This does not exist in the mailbox any more",
        GONE,
    ),
    (
        ErrorKind::NotFound,
        "This does not exist in the mailbox any more",
        &["ErrorInvalidMailboxItemId"],
    ),
    (
        ErrorKind::Permission,
        "This account may not send with that sender address",
        &["ErrorSendAsDenied", "ErrorSendOnBehalfOfDenied"],
    ),
    (
        ErrorKind::Permission,
        "Microsoft does not allow this",
        &[
            "ErrorAccessDenied",
            "accessDenied",
            "Authorization_RequestDenied",
            "ErrorCannotDeleteObject",
        ],
    ),
    (
        ErrorKind::Quota,
        "The mailbox is full",
        &["ErrorQuotaExceeded", "quotaLimitReached"],
    ),
    (
        ErrorKind::Quota,
        "The message is larger than Microsoft accepts",
        &["ErrorMessageSizeExceeded", "RequestBodyTooLarge"],
    ),
    (
        ErrorKind::Quota,
        "This account has sent as many messages as it may for now",
        &["ErrorExceededMessageLimit", "ErrorSubmissionQuotaExceeded"],
    ),
    (
        ErrorKind::Quota,
        "The message has more recipients than Microsoft accepts",
        &["ErrorTooManyRecipients", "ErrorExceededRecipientLimit"],
    ),
    (
        ErrorKind::Invalid,
        "Microsoft does not accept the recipients",
        &[
            "ErrorInvalidRecipients",
            "ErrorNoRecipients",
            "ErrorInvalidSmtpAddress",
            "ErrorMailRecipientNotFound",
        ],
    ),
    (
        ErrorKind::Conflict,
        "This exists already",
        &["ErrorFolderExists", "nameAlreadyExists"],
    ),
    (
        ErrorKind::Conflict,
        "It was changed at the same time",
        &[
            "ErrorIrresolvableConflict",
            "ErrorStaleObject",
            "PreconditionFailed",
        ],
    ),
    (
        ErrorKind::RateLimited,
        "Microsoft asks to slow down",
        THROTTLED,
    ),
    (
        ErrorKind::Timeout,
        "Microsoft did not answer in time",
        &["ErrorTimeoutExpired"],
    ),
    (
        ErrorKind::Network,
        "The mailbox cannot be reached at the moment",
        &[
            "ErrorMailboxMoveInProgress",
            "ErrorMailboxStoreUnavailable",
            "ErrorConnectionFailed",
        ],
    ),
];

fn known(code: &str) -> Option<(ErrorKind, &'static str)> {
    KNOWN
        .iter()
        .find(|(_, _, codes)| codes.iter().any(|c| code.eq_ignore_ascii_case(c)))
        .map(|(kind, message, _)| (*kind, *message))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(status: u16, body: &str) -> ErrorKind {
        problem(status, body).into_error().kind
    }
    fn problem(status: u16, body: &str) -> Problem {
        let status = StatusCode::from_u16(status).unwrap();
        Problem::new(
            status,
            &HeaderMap::new(),
            &Bytes::copy_from_slice(body.as_bytes()),
        )
    }
    fn code(code: &str) -> String {
        format!(r#"{{"error":{{"code":"{code}","message":"m"}}}}"#)
    }

    #[test]
    fn codes_and_statuses() {
        use ErrorKind as K;
        for (status, c, expected) in [
            (401, "InvalidAuthenticationToken", K::Auth),
            (401, "whatever", K::Auth),
            (404, "ErrorItemNotFound", K::NotFound),
            (400, "ErrorInvalidMailboxItemId", K::NotFound),
            (403, "ErrorAccessDenied", K::Permission),
            (403, "ErrorSendAsDenied", K::Permission),
            (403, "ErrorQuotaExceeded", K::Quota),
            (507, "x", K::Quota),
            (404, "MailboxNotEnabledForRESTAPI", K::Unsupported),
            (410, "x", K::StateExpired),
            (404, "syncStateNotFound", K::StateExpired),
            (400, "resyncRequired", K::StateExpired),
            (400, "ErrorMessageSizeExceeded", K::Quota),
            (413, "x", K::Quota),
            (429, "ErrorExceededMessageLimit", K::Quota),
            (429, "TooManyRequests", K::RateLimited),
            (509, "x", K::RateLimited),
            (503, "ErrorServerBusy", K::RateLimited),
            (503, "serviceNotAvailable", K::Network),
            (504, "x", K::Timeout),
            (500, "ErrorInternalServerError", K::Network),
            (409, "ErrorFolderExists", K::Conflict),
            (412, "x", K::Conflict),
            (400, "BadRequest", K::Protocol),
        ] {
            assert_eq!(kind(status, &code(c)), expected, "{status} {c}");
        }
    }

    #[test]
    fn the_most_specific_code_we_know_decides() {
        let body = r#"{"error":{"code":"Forbidden","message":"said","innerError":{"code":"ErrorQuotaExceeded",
            "innererror":{"code":"somethingNew"}}}}"#;
        let e = problem(403, body).into_error();
        assert_eq!(e.kind, ErrorKind::Quota);
        assert_eq!(e.detail.as_deref(), Some("somethingNew: said"));
        assert!(!e.message.contains("said"));
        assert_eq!(
            kind(
                403,
                r#"{"error":{"code":"x","innerError":{"code":"insufficient_claims"}}}"#
            ),
            ErrorKind::Auth
        );
    }

    #[test]
    fn answers_that_are_not_errors_of_graph() {
        assert_eq!(kind(502, "<html>Bad Gateway</html>"), ErrorKind::Network);
        assert_eq!(kind(404, ""), ErrorKind::NotFound);
        assert_eq!(kind(403, r#"{"error":"a string"}"#), ErrorKind::Permission);
        assert_eq!(kind(302, ""), ErrorKind::Protocol);
        let deep = format!(
            "{}{}",
            r#"{"error":{"code":"a","innerError":"#.repeat(60),
            "1"
        );
        assert_eq!(kind(500, &deep), ErrorKind::Network);
    }

    #[test]
    fn too_many_requests_say_how_long() {
        let mut headers = HeaderMap::new();
        headers.insert("Retry-After", "12".parse().unwrap());
        let p = Problem::new(StatusCode::SERVICE_UNAVAILABLE, &headers, &Bytes::new());
        assert!(p.is_throttled());
        let e = p.into_error();
        assert_eq!(
            (e.kind, e.retry_after),
            (ErrorKind::RateLimited, Some(Duration::from_secs(12)))
        );
    }
}
