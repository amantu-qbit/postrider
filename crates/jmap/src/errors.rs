//! From the errors of JMAP to ours.
//!
//! There are three levels. The whole request fails with an HTTP status and *problem details*
//! (RFC 7807), a method call fails with an `error` response, and a single object fails with a
//! `SetError`. The names are ours to translate; what the server says beyond that goes into
//! [`Error::detail`].

use pr_types::{Error, ErrorKind};
use serde::Deserialize;
use std::time::Duration;

/// An `error` response in place of a method's own (RFC 8620, 3.6.2).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct MethodError {
    #[serde(rename = "type", deserialize_with = "crate::wire::or_default")]
    pub kind: String,
    #[serde(deserialize_with = "crate::wire::lenient")]
    pub description: Option<String>,
}

impl MethodError {
    /// The server left out what we asked for.
    pub fn missing() -> Self {
        Self {
            kind: "missing".into(),
            description: None,
        }
    }
    pub fn is(&self, kind: &str) -> bool {
        self.kind == kind
    }
    /// The state we have is of no use to the server any more. A state it cannot even read is
    /// reported as an invalid argument.
    pub fn state_expired(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "cannotCalculateChanges" | "invalidArguments"
        )
    }
    /// Asking for less at once may help: too many objects, or one among them the server fails on.
    pub fn smaller_may_work(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "requestTooLarge" | "serverFail" | "serverPartialFail"
        )
    }
}

impl From<MethodError> for Error {
    fn from(e: MethodError) -> Self {
        let (kind, message) = match e.kind.as_str() {
            "serverUnavailable" => (
                ErrorKind::Network,
                "The mail server is temporarily unavailable",
            ),
            "serverFail" | "serverPartialFail" => (
                ErrorKind::Protocol,
                "The mail server reported an internal error",
            ),
            "unknownMethod" | "accountNotSupportedByMethod" => {
                (ErrorKind::Unsupported, "The mail server cannot do this")
            }
            "unsupportedFilter" | "unsupportedSort" => (
                ErrorKind::Unsupported,
                "The mail server cannot search this way",
            ),
            "invalidArguments" => (
                ErrorKind::Invalid,
                "The mail server did not accept the request",
            ),
            "forbidden" => (ErrorKind::Permission, "The mail server does not allow this"),
            "accountReadOnly" => (ErrorKind::Permission, "This account can only be read"),
            // Not `NotFound`: that would sound as if a mailbox or a message were gone.
            "accountNotFound" => (
                ErrorKind::Permission,
                "The sign-in no longer gives access to this account",
            ),
            "stateMismatch" => (
                ErrorKind::Conflict,
                "The mailbox was changed at the same time",
            ),
            "cannotCalculateChanges" | "tooManyChanges" => (
                ErrorKind::StateExpired,
                "The mail server no longer knows what has changed since the last time",
            ),
            "rateLimit" => (ErrorKind::RateLimited, "The mail server asks to slow down"),
            "requestTooLarge" => (
                ErrorKind::Quota,
                "The request was larger than the mail server accepts",
            ),
            "overQuota" => (ErrorKind::Quota, "The mailbox is full"),
            "missing" => (
                ErrorKind::Protocol,
                "The mail server left a question unanswered",
            ),
            _ => (
                ErrorKind::Protocol,
                "The mail server reported an error we do not know",
            ),
        };
        with(Error::new(kind, message), e.description)
    }
}

/// Why a single object was not created, changed or destroyed (RFC 8620, 5.3; RFC 8621, 2.5, 4.6 and
/// 7.5).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct SetError {
    #[serde(rename = "type", deserialize_with = "crate::wire::or_default")]
    pub kind: String,
    #[serde(deserialize_with = "crate::wire::lenient")]
    pub description: Option<String>,
    #[serde(deserialize_with = "crate::wire::lenient")]
    pub properties: Option<Vec<String>>,
    #[serde(deserialize_with = "crate::wire::lenient")]
    pub existing_id: Option<String>,
    #[serde(deserialize_with = "crate::wire::lenient")]
    pub invalid_recipients: Option<Vec<String>>,
}

impl SetError {
    pub fn is(&self, kind: &str) -> bool {
        self.kind == kind
    }
    /// Another try may succeed. Stalwart gives this reason not only for what is not allowed but also
    /// when something else was changing the same object at the same moment.
    pub fn may_pass(&self) -> bool {
        self.is("forbidden")
    }
    /// One of the values for this property was refused.
    pub fn concerns(&self, property: &str) -> bool {
        self.is("invalidProperties")
            && self
                .properties
                .iter()
                .flatten()
                .any(|p| p == property || p.starts_with(&format!("{property}/")))
    }
}

impl From<SetError> for Error {
    fn from(e: SetError) -> Self {
        let (kind, message) = match e.kind.as_str() {
            "forbidden" => (ErrorKind::Permission, "The mail server does not allow this"),
            "overQuota" => (ErrorKind::Quota, "The mailbox is full"),
            "tooLarge" => (
                ErrorKind::Quota,
                "This is larger than the mail server accepts",
            ),
            "tooManyKeywords" => (
                ErrorKind::Quota,
                "The message has more labels than the mail server accepts",
            ),
            "tooManyMailboxes" => (
                ErrorKind::Quota,
                "The message is in more folders than the mail server accepts",
            ),
            "rateLimit" => (ErrorKind::RateLimited, "The mail server asks to slow down"),
            "notFound" => (
                ErrorKind::NotFound,
                "This does not exist on the mail server any more",
            ),
            "blobNotFound" => (ErrorKind::Network, "The mail server has lost the upload"),
            "willDestroy" | "cannotUnsend" => {
                (ErrorKind::Conflict, "It was changed at the same time")
            }
            "alreadyExists" => (
                ErrorKind::Conflict,
                "This exists on the mail server already",
            ),
            "mailboxHasChild" => (ErrorKind::Invalid, "The folder contains other folders"),
            "mailboxHasEmail" => (ErrorKind::Invalid, "The folder is not empty"),
            "invalidEmail" => (
                ErrorKind::Invalid,
                "The mail server does not take this for a message",
            ),
            "invalidPatch" | "invalidProperties" | "singleton" => (
                ErrorKind::Invalid,
                "The mail server did not accept the change",
            ),
            "noRecipients" => (ErrorKind::Invalid, "The message has no recipients"),
            "invalidRecipients" => (
                ErrorKind::Invalid,
                "The mail server does not accept the recipients",
            ),
            "tooManyRecipients" => (
                ErrorKind::Quota,
                "The message has more recipients than the mail server accepts",
            ),
            "forbiddenFrom" | "forbiddenMailFrom" => (
                ErrorKind::Permission,
                "The mail server does not let this account send from this address",
            ),
            "forbiddenToSend" => (
                ErrorKind::Permission,
                "The mail server does not let this account send mail",
            ),
            _ => (
                ErrorKind::Protocol,
                "The mail server reported an error we do not know",
            ),
        };
        with(Error::new(kind, message), e.description)
    }
}

/// Why a request was turned down as a whole (RFC 8620, 3.6.1).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Problem {
    #[serde(rename = "type", deserialize_with = "crate::wire::or_default")]
    pub kind: String,
    #[serde(deserialize_with = "crate::wire::lenient")]
    pub detail: Option<String>,
    #[serde(deserialize_with = "crate::wire::lenient")]
    pub limit: Option<String>,
}

impl Problem {
    /// Another device of the user, or another program, is asking at the same time.
    pub fn too_many_at_once(&self) -> bool {
        self.is("limit")
            && self
                .limit
                .as_deref()
                .is_some_and(|l| l.starts_with("maxConcurrent"))
    }

    fn is(&self, name: &str) -> bool {
        self.kind.strip_prefix("urn:ietf:params:jmap:error:") == Some(name)
    }

    /// More precise than what the HTTP status alone says.
    pub fn refine(self, by_status: Error) -> Error {
        let error = if self.too_many_at_once() {
            Error::rate_limited("The mail server is busy with other requests")
                .with_retry_after(by_status.retry_after.unwrap_or(Duration::from_secs(1)))
        } else if self.is("limit")
            && self
                .limit
                .as_deref()
                .is_some_and(|l| l.starts_with("maxSize"))
        {
            Error::quota("The request was larger than the mail server accepts")
        } else if self.is("unknownCapability") {
            Error::unsupported("The mail server cannot do this")
        } else if ["notJSON", "notRequest", "limit"]
            .iter()
            .any(|n| self.is(n))
        {
            Error::protocol("The mail server did not accept the request")
        } else {
            by_status
        };
        with(error, self.detail)
    }
}

fn with(error: Error, said: Option<String>) -> Error {
    match said {
        Some(said) => error.with_detail(said),
        None => error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn method(kind: &str) -> ErrorKind {
        Error::from(MethodError {
            kind: kind.into(),
            description: None,
        })
        .kind
    }

    #[test]
    fn a_retry_follows_only_where_it_can_help() {
        for transient in ["serverUnavailable", "rateLimit"] {
            assert!(method(transient).is_transient(), "{transient}");
        }
        for lasting in [
            "serverFail",
            "forbidden",
            "accountReadOnly",
            "invalidArguments",
            "whatever",
            "",
            "missing",
        ] {
            assert!(!method(lasting).is_transient(), "{lasting}");
        }
        assert_eq!(method("cannotCalculateChanges"), ErrorKind::StateExpired);
        assert_eq!(method("stateMismatch"), ErrorKind::Conflict);
        assert_eq!(method("unknownMethod"), ErrorKind::Unsupported);
        assert_ne!(
            method("accountNotFound"),
            ErrorKind::NotFound,
            "the engine would remove mailboxes"
        );
    }

    #[test]
    fn the_words_of_the_server_stay_out_of_the_message() {
        let e: MethodError = serde_json::from_str(
            r#"{"type":"serverFail","description":"bob@example.org\r\n is over"}"#,
        )
        .unwrap();
        let e = Error::from(e);
        assert!(!e.message.contains("bob"));
        assert_eq!(e.detail.as_deref(), Some("bob@example.org is over"));
        let e: SetError =
            serde_json::from_str(r#"{"type":"forbiddenFrom","description":"no eve@x"}"#).unwrap();
        assert!(e.is("forbiddenFrom"));
        assert!(!format!("{:?}", Error::from(e)).contains("eve"));
    }

    #[test]
    fn errors_with_odd_members_are_still_errors() {
        let e: SetError =
            serde_json::from_str(r#"{"type":null,"description":7,"properties":"x","existingId":{},"invalidRecipients":[1]}"#)
                .unwrap();
        assert!(e.kind.is_empty() && e.properties.is_none() && e.invalid_recipients.is_none());
        assert_eq!(Error::from(e).kind, ErrorKind::Protocol);
        let e: SetError =
            serde_json::from_str(r#"{"type":"invalidProperties","properties":["mailboxIds/x"]}"#)
                .unwrap();
        assert!(e.concerns("mailboxIds") && !e.concerns("mailbox") && !e.concerns("keywords"));
    }

    #[test]
    fn problems_refine_the_status() {
        let problem = |json: &str| serde_json::from_str::<Problem>(json).unwrap();
        let bad_request = || Error::protocol("The server answered 400 Bad Request");
        let busy = problem(
            r#"{"type":"urn:ietf:params:jmap:error:limit","limit":"maxConcurrentRequests","status":400}"#,
        );
        assert!(busy.too_many_at_once());
        let e = busy.refine(bad_request());
        assert_eq!(
            (e.kind, e.retry_after),
            (ErrorKind::RateLimited, Some(Duration::from_secs(1)))
        );
        let size =
            problem(r#"{"type":"urn:ietf:params:jmap:error:limit","limit":"maxSizeRequest"}"#);
        assert_eq!(size.refine(bad_request()).kind, ErrorKind::Quota);
        let unknown =
            problem(r#"{"type":"urn:ietf:params:jmap:error:unknownCapability","detail":"urn:x"}"#);
        let e = unknown.refine(bad_request());
        assert_eq!(
            (e.kind, e.detail.as_deref()),
            (ErrorKind::Unsupported, Some("urn:x"))
        );
        let blank = problem(r#"{"type":"about:blank","detail":"Not today"}"#);
        let e = blank.refine(Error::permission("The server answered 403 Forbidden"));
        assert_eq!(
            (e.kind, e.detail.as_deref()),
            (ErrorKind::Permission, Some("Not today"))
        );
    }
}
