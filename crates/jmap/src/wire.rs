//! Requests and responses (RFC 8620, 3): several method calls in one round trip, where a later one
//! can refer to the result of an earlier one.
//!
//! A response is kept as the bytes that arrived plus the position of each method's answer. Every
//! answer is then read straight into a type that has only the members we need, so there is never a
//! tree of a whole response in memory.

use crate::errors::MethodError;
use crate::session::{BLOB, CALENDARS, CORE, MAIL, QUOTA, SUBMISSION, Session, VACATION};
use bytes::Bytes;
use pr_types::{Error, Result};
use serde::de::{DeserializeOwned, Deserializer, IgnoredAny, SeqAccess, Visitor};
use serde::ser::SerializeSeq;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use std::marker::PhantomData;
use std::ops::Range;
use std::sync::Arc;

/// The number of a call within its request, which also serves as its id.
pub(crate) type Call = usize;

/// Method calls that go out together.
#[derive(Debug)]
pub(crate) struct Request {
    pub session: Arc<Session>,
    calls: Vec<(&'static str, Value)>,
    using: Vec<&'static str>,
}

impl Request {
    pub fn new(session: Arc<Session>) -> Self {
        Self {
            session,
            calls: Vec::new(),
            using: vec![CORE, MAIL],
        }
    }

    /// Adds a call. `arguments` is an object without the account.
    pub fn call(&mut self, method: &'static str, mut arguments: Value) -> Call {
        let capability = match method.split('/').next().unwrap_or_default() {
            "EmailSubmission" | "Identity" => SUBMISSION,
            "VacationResponse" => VACATION,
            "Quota" => QUOTA,
            "Blob" => BLOB,
            "Calendar" | "CalendarEvent" => CALENDARS,
            _ => MAIL,
        };
        let session = &self.session;
        let calendars = session.calendars.as_ref();
        let account = calendars.filter(|_| capability == CALENDARS);
        if let Value::Object(members) = &mut arguments {
            let account = account.unwrap_or(&session.account).clone();
            members.insert("accountId".into(), account.into());
        }
        self.uses(capability);
        self.calls.push((method, arguments));
        self.calls.len().saturating_sub(1)
    }

    /// Announces that the request makes use of this extension.
    pub fn uses(&mut self, capability: &'static str) {
        if !self.using.contains(&capability) {
            self.using.push(capability);
        }
    }

    /// Whether another call fits into what the server accepts.
    pub fn has_room(&self) -> bool {
        self.calls.len() < self.session.limits.calls
    }

    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }

    pub fn body(&self) -> Result<Bytes> {
        Ok(Bytes::from(serde_json::to_vec(&Body {
            request: self,
            kind: None,
            id: None,
        })?))
    }

    /// The form in which a request goes over a WebSocket (RFC 8887, 4.3.2).
    pub fn message(&self, id: &str) -> Result<Vec<u8>> {
        Ok(serde_json::to_vec(&Body {
            request: self,
            kind: Some("Request"),
            id: Some(id),
        })?)
    }
}

#[derive(Serialize)]
struct Body<'a> {
    #[serde(rename = "@type", skip_serializing_if = "Option::is_none")]
    kind: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<&'a str>,
    #[serde(flatten, serialize_with = "calls")]
    request: &'a Request,
}

fn calls<S: Serializer>(request: &Request, s: S) -> Result<S::Ok, S::Error> {
    struct Calls<'a>(&'a [(&'static str, Value)]);
    impl Serialize for Calls<'_> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            let mut out = s.serialize_seq(Some(self.0.len()))?;
            for (n, (method, arguments)) in self.0.iter().enumerate() {
                out.serialize_element(&(method, arguments, n.to_string()))?;
            }
            out.end()
        }
    }
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Both<'a> {
        using: &'a [&'static str],
        method_calls: Calls<'a>,
    }
    Both {
        using: &request.using,
        method_calls: Calls(&request.calls),
    }
    .serialize(s)
}

/// The value of an argument whose name begins with `#`: what the call `of` has returned at `path`.
pub(crate) fn result(of: Call, method: &str, path: &str) -> Value {
    json!({ "resultOf": of.to_string(), "name": method, "path": path })
}

/// An object with one member per item.
pub(crate) fn object<K: Into<String>, V: Into<Value>>(
    members: impl IntoIterator<Item = (K, V)>,
) -> Value {
    Value::Object(
        members
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect::<Map<_, _>>(),
    )
}

/// What came back.
#[derive(Debug)]
pub(crate) struct Reply {
    body: Bytes,
    answers: Vec<Answer>,
    pub session_state: String,
}

#[derive(Debug)]
struct Answer {
    method: String,
    call: Option<Call>,
    /// Where in the body its arguments are.
    arguments: Range<usize>,
}

/// More answers than this to one request make no sense.
const MAX_ANSWERS: usize = 1000;

impl Reply {
    pub fn read(body: Bytes) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            #[serde(borrow)]
            method_responses: Few<(String, &'a RawValue, String), MAX_ANSWERS>,
            #[serde(default, deserialize_with = "or_default")]
            session_state: String,
        }
        let wire: Wire<'_> = serde_json::from_slice(&body)?;
        let start = body.as_ptr().addr();
        let answers = wire
            .method_responses
            .0
            .into_iter()
            .map(|(method, arguments, call)| {
                // The slice lies within `body`, from which it was read without a copy.
                let from = arguments.get().as_ptr().addr().saturating_sub(start);
                let arguments = from..from.saturating_add(arguments.get().len());
                Answer {
                    method,
                    call: call.parse().ok(),
                    arguments,
                }
            })
            .collect();
        Ok(Self {
            answers,
            session_state: wire.session_state,
            body,
        })
    }

    /// The answer of `method` to a call. A call can have several, when it has caused others.
    pub fn get<'a, T: Deserialize<'a>>(
        &'a self,
        call: Call,
        method: &str,
    ) -> Result<T, MethodError> {
        let of_call = || self.answers.iter().filter(|a| a.call == Some(call));
        if let Some(answer) = of_call().find(|a| a.method == method) {
            let arguments = self.body.get(answer.arguments.clone()).unwrap_or_default();
            return serde_json::from_slice(arguments).map_err(|e| {
                tracing::debug!(
                    method,
                    line = e.line(),
                    column = e.column(),
                    "answer not understood"
                );
                MethodError {
                    kind: "unreadable".into(),
                    description: None,
                }
            });
        }
        match of_call().find(|a| a.method == "error") {
            Some(error) => {
                let arguments = self.body.get(error.arguments.clone()).unwrap_or_default();
                let error: MethodError = serde_json::from_slice(arguments).unwrap_or_default();
                tracing::debug!(method, error = error.kind, "method failed");
                Err(error)
            }
            None => Err(MethodError::missing()),
        }
    }
}

// --- Members as servers really write them ---

/// A list of at most `N` items. More are an error: eight bytes of input can become a hundred in
/// memory, so a response that is small enough as text may still be too large.
#[derive(Debug)]
pub(crate) struct Few<T, const N: usize>(pub Vec<T>);

impl<T, const N: usize> Default for Few<T, N> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<'de, T: Deserialize<'de>, const N: usize> Deserialize<'de> for Few<T, N> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Items<T, const N: usize>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>, const N: usize> Visitor<'de> for Items<T, N> {
            type Value = Few<T, N>;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "a list of at most {N} items")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Self::Value, A::Error> {
                let mut out = Vec::new();
                while let Some(item) = items.next_element()? {
                    if out.len() >= N {
                        return Err(serde::de::Error::custom("too many items"));
                    }
                    out.push(item);
                }
                Ok(Few(out))
            }
            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(Few::default())
            }
        }
        d.deserialize_any(Items(PhantomData))
    }
}

/// `null` counts as a missing member.
pub(crate) fn or_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::deserialize(d)?.unwrap_or_default())
}

/// A member of the wrong type counts as a missing one. For members that are only good to have.
pub(crate) fn lenient<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either<T> {
        Good(T),
        Bad(IgnoredAny),
    }
    Ok(match Option::<Either<T>>::deserialize(d)? {
        Some(Either::Good(value)) => Some(value),
        Some(Either::Bad(_)) | None => None,
    })
}

/// An error of [`Reply::read`]: the server did answer, only not in JMAP.
pub(crate) fn not_jmap(e: Error) -> Error {
    e.context("The mail server did not answer in JMAP")
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use url::Url;

    pub fn session(limits: &str) -> Arc<Session> {
        let at = Url::parse("https://mail.example.org/s").unwrap();
        let body = format!(
            r#"{{"capabilities":{{"urn:ietf:params:jmap:core":{{{limits}}},"urn:ietf:params:jmap:mail":{{}}}},
                "accounts":{{"a1":{{}}}},"primaryAccounts":{{"urn:ietf:params:jmap:mail":"a1"}},"apiUrl":"/api"}}"#
        );
        Arc::new(Session::read(body.as_bytes(), &at, &at).unwrap())
    }

    #[test]
    fn a_request() {
        let mut r = Request::new(session(r#""maxCallsInRequest":2"#));
        assert!(r.is_empty() && r.has_room());
        let query = r.call("Email/query", json!({ "limit": 5 }));
        r.call(
            "Identity/get",
            json!({ "#ids": result(query, "Email/query", "/ids") }),
        );
        assert!(!r.has_room());
        let expected = json!({
            "using": [CORE, MAIL, SUBMISSION],
            "methodCalls": [
                ["Email/query", { "accountId": "a1", "limit": 5 }, "0"],
                ["Identity/get", {
                    "accountId": "a1",
                    "#ids": { "resultOf": "0", "name": "Email/query", "path": "/ids" }
                }, "1"],
            ],
        });
        assert_eq!(
            serde_json::from_slice::<Value>(&r.body().unwrap()).unwrap(),
            expected
        );
        let mut on_socket = expected;
        on_socket["@type"] = "Request".into();
        on_socket["id"] = "R7".into();
        assert_eq!(
            serde_json::from_slice::<Value>(&r.message("R7").unwrap()).unwrap(),
            on_socket
        );
    }

    #[derive(Debug, Deserialize)]
    struct Ids {
        ids: Vec<String>,
    }

    fn reply(s: &'static str) -> Reply {
        Reply::read(Bytes::from_static(s.as_bytes())).unwrap()
    }

    #[test]
    fn answers_are_found_by_call_and_method() {
        let r = reply(
            r#" {"sessionState":"s1","x":[{}],"methodResponses":[["Email/query",{"ids":["é","b"]},"0"],
               ["error",{"type":"rateLimit","description":"x"},"1"],["Email/set",{"a":1},"2"],["Email/get",{"ids":[]},"2"],
               ["Email/get",{"ids":7},"3"],["error",[],"4"]]}"#,
        );
        assert_eq!(r.session_state, "s1");
        assert_eq!(r.get::<Ids>(0, "Email/query").unwrap().ids, ["é", "b"]);
        assert!(r.get::<Ids>(1, "Email/query").unwrap_err().is("rateLimit"));
        assert!(r.get::<Ids>(2, "Email/get").unwrap().ids.is_empty());
        assert!(r.get::<Ids>(2, "Foo/get").unwrap_err().is("missing"));
        assert!(r.get::<Ids>(3, "Email/get").unwrap_err().is("unreadable"));
        assert_eq!(r.get::<Ids>(4, "Email/get").unwrap_err().kind, "");
        assert!(r.get::<Ids>(9, "Email/get").unwrap_err().is("missing"));
    }

    #[test]
    fn what_is_not_a_response() {
        for bad in [
            "",
            "{}",
            "[]",
            "<html></html>",
            r#"{"methodResponses":{}}"#,
            r#"{"methodResponses":[["a",{}]]}"#,
        ] {
            assert!(Reply::read(Bytes::from(bad)).is_err(), "{bad}");
        }
        let flood = format!(
            r#"{{"methodResponses":[{}["a",{{}},"0"]]}}"#,
            r#"["a",{},"0"],"#.repeat(MAX_ANSWERS)
        );
        assert!(Reply::read(Bytes::from(flood)).is_err());
        // Depth inside an answer does not matter until somebody wants to read it.
        let deep = format!(
            r#"{{"methodResponses":[["a",{}{},"0"]]}}"#,
            "[".repeat(200_000),
            "]".repeat(200_000)
        );
        assert!(
            Reply::read(Bytes::from(deep))
                .unwrap()
                .get::<Ids>(0, "a")
                .is_err()
        );
    }

    #[test]
    fn lists_have_an_end() {
        assert_eq!(
            serde_json::from_str::<Few<u8, 3>>("[1,2,3]").unwrap().0,
            [1, 2, 3]
        );
        assert!(
            serde_json::from_str::<Few<u8, 3>>("null")
                .unwrap()
                .0
                .is_empty()
        );
        assert!(serde_json::from_str::<Few<u8, 3>>("[1,2,3,4]").is_err());
        assert!(serde_json::from_str::<Few<u8, 3>>("7").is_err());
    }
}
