//! The session object (RFC 8620, 2): where everything is, what the server can do, and how much of
//! it may be asked for at once.

use crate::hosts::belongs_together;
use crate::wire::or_default;
use pr_types::{Error, Result};
use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny};
use std::collections::HashMap;
use url::Url;

pub(crate) const CORE: &str = "urn:ietf:params:jmap:core";
pub(crate) const MAIL: &str = "urn:ietf:params:jmap:mail";
pub(crate) const SUBMISSION: &str = "urn:ietf:params:jmap:submission";
pub(crate) const VACATION: &str = "urn:ietf:params:jmap:vacationresponse";
pub(crate) const QUOTA: &str = "urn:ietf:params:jmap:quota";
pub(crate) const BLOB: &str = "urn:ietf:params:jmap:blob";
pub(crate) const CALENDARS: &str = "urn:ietf:params:jmap:calendars";
/// Cyrus, and with it Fastmail, stores a colour with each mailbox.
pub(crate) const CYRUS_MAIL: &str = "https://cyrusimap.org/ns/jmap/mail";

/// How much the server accepts at once. Every request respects these.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Limits {
    pub objects_in_get: usize,
    pub objects_in_set: usize,
    pub calls: usize,
    pub request_size: usize,
    pub concurrent_requests: usize,
    pub upload_size: u64,
    pub concurrent_uploads: usize,
}

/// What this client needs to know from the session object.
#[derive(Debug, Clone)]
pub(crate) struct Session {
    /// The account the user's mail is in.
    pub account: String,
    pub username: String,
    /// Changes whenever something in the session object does.
    pub state: String,
    pub limits: Limits,
    pub read_only: bool,
    /// Mailboxes can be created at the top level.
    pub top_level: bool,
    pub submission: Option<Submission>,
    pub vacation: bool,
    pub quota: bool,
    /// Small blobs can be read and looked up with API requests (RFC 9404).
    pub blob: bool,
    pub colors: bool,
    /// The account with the user's calendars, if there are any.
    pub calendars: Option<String>,
    pub api: Url,
    upload: Option<String>,
    download: Option<String>,
    events: Option<String>,
    websocket: Option<String>,
    /// The address the user entered, which decides who may get the credential.
    entered: Url,
    /// Where the session object came from in the end. Relative addresses refer to it.
    base: Url,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Submission {
    pub require_tls: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Wire {
    #[serde(default)]
    capabilities: Capabilities,
    #[serde(default)]
    accounts: HashMap<String, WireAccount>,
    #[serde(default)]
    primary_accounts: HashMap<String, String>,
    #[serde(default, deserialize_with = "or_default")]
    username: String,
    api_url: String,
    #[serde(default)]
    download_url: Option<String>,
    #[serde(default)]
    upload_url: Option<String>,
    #[serde(default)]
    event_source_url: Option<String>,
    #[serde(default, deserialize_with = "or_default")]
    state: String,
}

#[derive(Default, Deserialize)]
struct Capabilities {
    #[serde(rename = "urn:ietf:params:jmap:core", default)]
    core: Option<Core>,
    #[serde(rename = "urn:ietf:params:jmap:mail", default)]
    mail: Option<IgnoredAny>,
    #[serde(rename = "urn:ietf:params:jmap:vacationresponse", default)]
    vacation: Option<IgnoredAny>,
    #[serde(rename = "urn:ietf:params:jmap:quota", default)]
    quota: Option<IgnoredAny>,
    #[serde(rename = "urn:ietf:params:jmap:blob", default)]
    blob: Option<IgnoredAny>,
    #[serde(rename = "urn:ietf:params:jmap:websocket", default)]
    websocket: Option<WebSocket>,
    #[serde(rename = "https://cyrusimap.org/ns/jmap/mail", default)]
    cyrus_mail: Option<IgnoredAny>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Core {
    #[serde(deserialize_with = "amount")]
    max_size_upload: Option<u64>,
    #[serde(deserialize_with = "amount")]
    max_concurrent_upload: Option<u64>,
    #[serde(deserialize_with = "amount")]
    max_size_request: Option<u64>,
    #[serde(deserialize_with = "amount")]
    max_concurrent_requests: Option<u64>,
    #[serde(deserialize_with = "amount")]
    max_calls_in_request: Option<u64>,
    #[serde(deserialize_with = "amount")]
    max_objects_in_get: Option<u64>,
    #[serde(deserialize_with = "amount")]
    max_objects_in_set: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct WebSocket {
    url: String,
    supports_push: bool,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct WireAccount {
    is_personal: bool,
    is_read_only: bool,
    account_capabilities: AccountCapabilities,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AccountCapabilities {
    #[serde(rename = "urn:ietf:params:jmap:mail")]
    mail: Option<MailCapability>,
    #[serde(rename = "urn:ietf:params:jmap:submission")]
    submission: Option<SubmissionCapability>,
    #[serde(rename = "urn:ietf:params:jmap:vacationresponse")]
    vacation: Option<IgnoredAny>,
    #[serde(rename = "urn:ietf:params:jmap:quota")]
    quota: Option<IgnoredAny>,
    #[serde(rename = "urn:ietf:params:jmap:blob")]
    blob: Option<IgnoredAny>,
    #[serde(rename = "urn:ietf:params:jmap:calendars")]
    calendars: Option<IgnoredAny>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct MailCapability {
    may_create_top_level_mailbox: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct SubmissionCapability {
    /// EHLO keywords with their arguments. Some servers send a list instead of an object.
    submission_extensions: Extensions,
}

#[derive(Default)]
struct Extensions(Vec<String>);

impl<'de> Deserialize<'de> for Extensions {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Either {
            Map(HashMap<String, IgnoredAny>),
            List(Vec<String>),
            Other(IgnoredAny),
        }
        Ok(Self(match Either::deserialize(d)? {
            Either::Map(map) => map.into_keys().collect(),
            Either::List(list) => list,
            Either::Other(_) => Vec::new(),
        }))
    }
}

/// A number, however it is written. Anything else is as good as nothing.
fn amount<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Amount {
        Whole(u64),
        Float(f64),
        Other(IgnoredAny),
    }
    Ok(match Amount::deserialize(d)? {
        Amount::Whole(n) => Some(n),
        // Saturates, and takes what is not a number for 0.
        Amount::Float(f) if f >= 1.0 => Some(f as u64),
        Amount::Float(_) | Amount::Other(_) => None,
    })
}

impl Limits {
    fn new(core: &Core) -> Self {
        // Where a server says nothing or nonsense, the minimum that RFC 8620 suggests. The upper
        // ends only keep our own requests and answers at a reasonable size.
        let count = |given: Option<u64>, default: usize, most: usize| {
            given
                .filter(|n| *n > 0)
                .map_or(default, |n| usize::try_from(n).unwrap_or(most))
                .min(most)
        };
        Self {
            objects_in_get: count(core.max_objects_in_get, 500, 5_000),
            objects_in_set: count(core.max_objects_in_set, 500, 5_000),
            calls: count(core.max_calls_in_request, 16, 64),
            request_size: count(core.max_size_request, 10_000_000, 10_000_000),
            concurrent_requests: count(core.max_concurrent_requests, 4, 8),
            upload_size: core
                .max_size_upload
                .filter(|n| *n > 0)
                .unwrap_or(50_000_000),
            concurrent_uploads: count(core.max_concurrent_upload, 4, 4),
        }
    }
}

impl Session {
    /// Reads the session object that `base` answered with. `entered` is the address the account was
    /// set up with.
    pub fn read(body: &[u8], base: &Url, entered: &Url) -> Result<Self> {
        let wire: Wire = serde_json::from_slice(body)
            .map_err(|e| Error::from(e).context("The server did not answer with a JMAP session"))?;
        if wire.capabilities.mail.is_none() && !wire.primary_accounts.contains_key(MAIL) {
            return Err(Error::unsupported(
                "This server offers JMAP, but not for mail",
            ));
        }
        let account = wire.primary_accounts.get(MAIL).cloned().or_else(|| {
            let mut with_mail = wire
                .accounts
                .iter()
                .filter(|(_, a)| a.account_capabilities.mail.is_some());
            let first = with_mail.next()?;
            // Without a primary account there has to be only one that can be meant.
            let only = with_mail.next().is_none() || first.1.is_personal;
            only.then(|| first.0.clone())
        });
        let Some(account) = account else {
            return Err(Error::permission("This sign-in gives no access to mail"));
        };
        let details = wire.accounts.get(&account);
        let caps = details.map(|a| &a.account_capabilities);
        // A capability counts if this very account has it: a message can be sent, for instance, only
        // from the account it is in.
        let primary = |name: &str| {
            wire.primary_accounts
                .get(name)
                .is_some_and(|a| *a == account)
        };
        let submission = caps
            .and_then(|c| c.submission.as_ref())
            .map(|s| Submission {
                require_tls: s
                    .submission_extensions
                    .0
                    .iter()
                    .any(|e| e.eq_ignore_ascii_case("REQUIRETLS")),
            });
        let has = |own: Option<bool>, server: bool, name: &str| {
            own.unwrap_or(false) || server && primary(name)
        };

        let calendars = wire.primary_accounts.get(CALENDARS).cloned().or_else(|| {
            let is_here = caps.is_some_and(|c| c.calendars.is_some());
            is_here.then(|| account.clone())
        });

        let mut session = Self {
            calendars,
            username: wire.username,
            state: wire.state,
            limits: Limits::new(&wire.capabilities.core.unwrap_or_default()),
            read_only: details.is_some_and(|a| a.is_read_only),
            top_level: caps
                .and_then(|c| c.mail.as_ref())
                .and_then(|m| m.may_create_top_level_mailbox)
                .unwrap_or(true),
            submission: submission.or_else(|| primary(SUBMISSION).then(Submission::default)),
            vacation: has(
                caps.map(|c| c.vacation.is_some()),
                wire.capabilities.vacation.is_some(),
                VACATION,
            ),
            quota: has(
                caps.map(|c| c.quota.is_some()),
                wire.capabilities.quota.is_some(),
                QUOTA,
            ),
            blob: has(
                caps.map(|c| c.blob.is_some()),
                wire.capabilities.blob.is_some(),
                BLOB,
            ),
            colors: wire.capabilities.cyrus_mail.is_some(),
            api: base.clone(),
            upload: wire.upload_url.filter(|u| !u.is_empty()),
            download: wire.download_url.filter(|u| !u.is_empty()),
            events: wire.event_source_url.filter(|u| !u.is_empty()),
            websocket: wire
                .capabilities
                .websocket
                .filter(|w| w.supports_push && !w.url.is_empty())
                .map(|w| w.url),
            account,
            entered: entered.clone(),
            base: base.clone(),
        };
        session.api = session.address(&wire.api_url)?;
        Ok(session)
    }

    /// An address from the session object, provided that it may get the credential.
    fn address(&self, text: &str) -> Result<Url> {
        let url = self.base.join(text).map_err(|_| {
            Error::protocol("The JMAP session contains an address that is not valid")
        })?;
        if belongs_together(&self.entered, &url) {
            Ok(url)
        } else {
            tracing::warn!(
                "the JMAP session points to a server that does not belong to the account"
            );
            Err(Error::permission(
                "The mail server wants the sign-in to be sent to another server, which was refused",
            )
            .with_detail(url.host_str().unwrap_or_default()))
        }
    }

    pub fn upload(&self) -> Result<Url> {
        let template = self
            .upload
            .as_deref()
            .ok_or_else(|| Error::unsupported("This server takes no uploads"))?;
        self.address(&expand(template, &[("accountId", &self.account)]))
    }

    pub fn download(&self, blob: &str) -> Result<Url> {
        let template = self
            .download
            .as_deref()
            .ok_or_else(|| Error::unsupported("This server has no downloads"))?;
        // The type and name only end up in the header of the answer.
        self.address(&expand(
            template,
            &[
                ("accountId", &self.account),
                ("blobId", blob),
                ("name", "data"),
                ("type", "application/octet-stream"),
            ],
        ))
    }

    /// Where `text/event-stream` comes from, `None` if the server has none.
    pub fn events(&self, types: &str, ping: u64) -> Option<Result<Url>> {
        let template = self.events.as_deref()?;
        let ping = ping.to_string();
        let variables = [
            ("types", types),
            ("closeafter", "no"),
            ("ping", ping.as_str()),
        ];
        let url = self.address(&expand(template, &variables));
        // Fastmail's address has no variables in it, but understands the parameters.
        Some(url.map(|mut url| {
            if !template.contains("{types}") {
                url.query_pairs_mut().extend_pairs(variables);
            }
            url
        }))
    }

    /// Where the server speaks WebSocket and announces changes that way.
    pub fn websocket(&self) -> Option<Result<Url>> {
        self.websocket.as_deref().map(|url| self.address(url))
    }

    /// What the server offers beyond JMAP mail itself, for the diagnostics page.
    pub fn features(&self) -> Vec<String> {
        let all = [
            ("submission", self.submission.is_some()),
            (
                "REQUIRETLS",
                self.submission.as_ref().is_some_and(|s| s.require_tls),
            ),
            ("vacation", self.vacation),
            ("quota", self.quota),
            ("blob", self.blob),
            ("WebSocket", self.websocket.is_some()),
            ("EventSource", self.events.is_some()),
        ];
        let there = all
            .iter()
            .filter(|(_, there)| *there)
            .map(|(name, _)| (*name).to_owned());
        std::iter::once("JMAP".to_owned()).chain(there).collect()
    }

    /// The server announces changes, one way or the other.
    pub fn push(&self) -> bool {
        self.websocket.is_some() || self.events.is_some()
    }
}

/// Fills in a URI template of level 1 (RFC 6570), which is all that JMAP uses. A variable nobody
/// knows becomes nothing, as the RFC demands.
fn expand(template: &str, variables: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len().saturating_add(64));
    let mut rest = template;
    while let Some((before, after)) = rest.split_once('{') {
        out.push_str(before);
        let Some((name, after)) = after.split_once('}') else {
            // Not a template after all.
            out.push('{');
            rest = after;
            break;
        };
        if let Some((_, value)) = variables.iter().find(|(n, _)| *n == name) {
            escape(value, &mut out);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

fn escape(value: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            out.push('%');
            for digit in [b >> 4, b & 15] {
                out.extend(HEX.get(usize::from(digit)).map(|d| char::from(*d)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_types::ErrorKind;

    /// A session as Fastmail sends it, from the public demo for its API, with another user name.
    const FASTMAIL: &str = r#"{
      "uploadUrl": "https://api.fastmail.com/jmap/upload/{accountId}/",
      "capabilities": {
        "urn:ietf:params:jmap:submission": {}, "urn:ietf:params:jmap:mail": {},
        "urn:ietf:params:jmap:core": {
          "maxObjectsInGet": 4096, "maxSizeUpload": 250000000, "maxCallsInRequest": 50,
          "maxSizeRequest": 10000000, "maxObjectsInSet": 4096, "maxConcurrentUpload": 10,
          "maxConcurrentRequests": 10, "collationAlgorithms": ["i;ascii-numeric", "i;ascii-casemap", "i;octet"]
        }
      },
      "primaryAccounts": {
        "urn:ietf:params:jmap:submission": "u00000000", "urn:ietf:params:jmap:mail": "u00000000",
        "urn:ietf:params:jmap:core": "u00000000"
      },
      "state": "cyrus-0;p-76d3225573;s-6733cc77c8e1cd52",
      "downloadUrl": "https://www.fastmailusercontent.com/jmap/download/{accountId}/{blobId}/{name}?type={type}",
      "eventSourceUrl": "https://api.fastmail.com/jmap/event/",
      "accounts": {"u00000000": {
        "name": "me@example.com",
        "accountCapabilities": {
          "urn:ietf:params:jmap:core": {},
          "urn:ietf:params:jmap:submission": {"maxDelayedSend": 44236800, "submissionExtensions": {}},
          "urn:ietf:params:jmap:mail": {
            "maxSizeMailboxName": 490, "maxMailboxDepth": null, "mayCreateTopLevelMailbox": true,
            "maxSizeAttachmentsPerEmail": 50000000, "maxMailboxesPerEmail": 1000,
            "emailQuerySortOptions": ["receivedAt", "from", "to", "subject", "size", "header.x-spam-score"]
          }
        },
        "isReadOnly": false, "isPersonal": true
      }},
      "apiUrl": "https://api.fastmail.com/jmap/api/",
      "username": "me@example.com"
    }"#;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }
    fn read(body: &str) -> Result<Session> {
        let at = url("https://api.fastmail.com/jmap/session");
        Session::read(body.as_bytes(), &at, &at)
    }

    #[test]
    fn fastmail() {
        let s = read(FASTMAIL).unwrap();
        assert_eq!(s.account, "u00000000");
        assert_eq!(s.api.as_str(), "https://api.fastmail.com/jmap/api/");
        assert_eq!(s.limits.objects_in_get, 4096);
        assert_eq!(s.limits.calls, 50);
        assert_eq!(
            s.limits.concurrent_requests, 8,
            "more than that we never need"
        );
        assert_eq!(s.submission, Some(Submission::default()));
        assert!(s.push() && s.websocket().is_none() && s.top_level && !s.read_only);
        assert!(!s.vacation && !s.quota && !s.blob && !s.colors);
        assert_eq!(
            s.download("Gabc/..?").unwrap().as_str(),
            "https://www.fastmailusercontent.com/jmap/download/u00000000/Gabc%2F..%3F/data?type=application%2Foctet-stream"
        );
        assert_eq!(
            s.upload().unwrap().as_str(),
            "https://api.fastmail.com/jmap/upload/u00000000/"
        );
        assert_eq!(
            s.events("Email,Mailbox", 60).unwrap().unwrap().as_str(),
            "https://api.fastmail.com/jmap/event/?types=Email%2CMailbox&closeafter=no&ping=60"
        );
    }

    #[test]
    fn addresses_elsewhere_are_refused() {
        let evil = |from: &str, to: &str| read(&FASTMAIL.replace(from, to));
        let e = evil(
            "https://api.fastmail.com/jmap/api/",
            "https://evil.example/api",
        )
        .unwrap_err();
        assert_eq!(e.kind, ErrorKind::Permission);
        assert!(!format!("{e:?}").contains("evil"), "{e:?}");
        assert_eq!(e.detail.as_deref(), Some("evil.example"));
        // What does not concern the API leaves the rest usable.
        let s = evil(
            "https://www.fastmailusercontent.com",
            "https://evil.example",
        )
        .unwrap();
        assert_eq!(s.download("x").unwrap_err().kind, ErrorKind::Permission);
        assert!(s.upload().is_ok());
        let s = evil(
            "https://api.fastmail.com/jmap/event/",
            "http://api.fastmail.com/jmap/event/",
        )
        .unwrap();
        assert_eq!(
            s.events("*", 1).unwrap().unwrap_err().kind,
            ErrorKind::Permission
        );
        // The host may come from a variable.
        let s = evil(
            "https://api.fastmail.com/jmap/upload/{accountId}/",
            "https://{accountId}/",
        )
        .unwrap();
        assert_eq!(s.upload().unwrap_err().kind, ErrorKind::Permission);
    }

    #[test]
    fn relative_addresses() {
        let at = url("https://mail.example.org/.well-known/jmap");
        let body = r#"{"capabilities":{"urn:ietf:params:jmap:mail":{}},"primaryAccounts":{"urn:ietf:params:jmap:mail":"a"},
            "apiUrl":"/jmap/","downloadUrl":"/jmap/download/{accountId}/{blobId}/{name}?accept={type}"}"#;
        let s = Session::read(body.as_bytes(), &at, &at).unwrap();
        assert_eq!(s.api.as_str(), "https://mail.example.org/jmap/");
        assert_eq!(
            s.download("b1").unwrap().as_str(),
            "https://mail.example.org/jmap/download/a/b1/data?accept=application%2Foctet-stream"
        );
        assert_eq!(s.upload().unwrap_err().kind, ErrorKind::Unsupported);
        assert!(!s.push() && s.submission.is_none());
        assert_eq!(s.limits, Limits::new(&Core::default()));
    }

    #[test]
    fn odd_values_are_replaced() {
        let odd = FASTMAIL
            .replace(r#""maxObjectsInGet": 4096"#, r#""maxObjectsInGet": 0"#)
            .replace(r#""maxObjectsInSet": 4096"#, r#""maxObjectsInSet": 250.0"#)
            .replace(r#""maxCallsInRequest": 50"#, r#""maxCallsInRequest": null"#)
            .replace(
                r#""maxSizeRequest": 10000000"#,
                r#""maxSizeRequest": 18446744073709551615"#,
            )
            .replace(
                r#""maxConcurrentRequests": 10"#,
                r#""maxConcurrentRequests": "many""#,
            )
            .replace(r#""maxSizeUpload": 250000000"#, r#""maxSizeUpload": -5"#)
            .replace(
                r#""submissionExtensions": {}"#,
                r#""submissionExtensions": ["requiretls"]"#,
            )
            .replace(r#""username": "me@example.com""#, r#""username": null"#);
        let s = read(&odd).unwrap();
        assert_eq!(
            (
                s.limits.objects_in_get,
                s.limits.objects_in_set,
                s.limits.calls,
                s.limits.request_size
            ),
            (500, 250, 16, 10_000_000)
        );
        assert_eq!(
            (s.limits.concurrent_requests, s.limits.upload_size),
            (4, 50_000_000)
        );
        assert!(s.submission.unwrap().require_tls);
    }

    #[test]
    fn what_is_no_session_for_mail() {
        assert_eq!(read("<html>").unwrap_err().kind, ErrorKind::Protocol);
        assert_eq!(read("{}").unwrap_err().kind, ErrorKind::Protocol);
        assert_eq!(read("[]").unwrap_err().kind, ErrorKind::Protocol);
        let contacts =
            r#"{"capabilities":{"urn:ietf:params:jmap:contacts":{}},"accounts":{},"apiUrl":"/x"}"#;
        assert_eq!(read(contacts).unwrap_err().kind, ErrorKind::Unsupported);
        // A token without the right to read mail.
        let no_account = r#"{"capabilities":{"urn:ietf:params:jmap:mail":{}},"accounts":{},"primaryAccounts":{},"apiUrl":"/x"}"#;
        assert_eq!(read(no_account).unwrap_err().kind, ErrorKind::Permission);
        assert_eq!(
            read(&"[".repeat(100_000)).unwrap_err().kind,
            ErrorKind::Protocol
        );
    }

    #[test]
    fn templates() {
        let v = [("a", "x/y z"), ("b", "é")];
        assert_eq!(expand("/{a}/{b}/{c}/", &v), "/x%2Fy%20z/%C3%A9//");
        assert_eq!(expand("no variables", &v), "no variables");
        assert_eq!(expand("{a", &v), "{a");
        assert_eq!(expand("}{a}{", &v), "}x%2Fy%20z{");
    }
}
