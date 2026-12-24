//! Descriptions of messages, as many per request as the server allows and as few as it can cope
//! with.
//!
//! A server can fail on a single message: it crashes while taking it apart, or the answer gets too
//! large. Such a message must not keep the others from being read, so a request that fails for a
//! reason of this kind is repeated in halves until the message is found.

use crate::email::{Email, MUTABLE, all_properties};
use crate::errors::MethodError;
use crate::provider::JmapProvider;
use crate::session::Session;
use crate::structure;
use crate::wire::{Call, Few, Reply, Request, result};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use pr_types::{Error, Priority, RemoteChange, RemoteMessage, RemoteRef, Result};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// Complete descriptions per request. One takes about three kilobytes.
pub(crate) const PAGE: usize = 250;
/// Objects in one answer that are looked at.
const MAX_OBJECTS: usize = 10_000;
/// Requests in a row that may fail before the server is blamed and not a message. Finding one
/// among [`PAGE`] takes eight.
const MAX_FAILURES: usize = 12;
/// Messages that may be described without their header, if none works as it should. More, and it is
/// the server again: they would stay like that, because it does not mention them a second time.
const MAX_STUBS: usize = 12;
/// The beginning of a message that is read for its header fields.
const HEADER_SIZE: u32 = 64 * 1024;
/// That many beginnings at once.
const HEADERS_AT_ONCE: usize = 50;

/// How much of a message is wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Detail {
    /// Everything `RemoteMessage` has room for.
    Full,
    /// Mailboxes and keywords.
    Mutable,
    /// When it was received, and whether it is being deleted.
    Date,
    /// What remains when a server fails on more.
    Minimal,
}

impl Detail {
    /// The arguments of `Email/get`. `ids` is the member that says which.
    pub fn arguments(self, ids: (&str, Value)) -> Value {
        let mut arguments = match self {
            Self::Full => {
                json!({ "properties": all_properties(), "bodyProperties": structure::PROPERTIES })
            }
            Self::Mutable => json!({ "properties": MUTABLE }),
            Self::Date => json!({ "properties": ["id", "receivedAt", "keywords"] }),
            Self::Minimal => {
                json!({ "properties": ["id", "threadId", "mailboxIds", "keywords", "receivedAt", "size"] })
            }
        };
        if let Value::Object(members) = &mut arguments {
            members.insert(ids.0.into(), ids.1);
        }
        arguments
    }

    /// `Email/get` for what an earlier call in the same request finds.
    pub fn of_result(self, request: &mut Request, call: Call, method: &str, path: &str) -> Call {
        request.call(
            "Email/get",
            self.arguments(("#ids", result(call, method, path))),
        )
    }
}

/// The answer to `Email/get`, or what several answers have brought together.
#[derive(Debug, Default)]
pub(crate) struct Emails {
    pub found: Vec<Email>,
    pub not_found: HashSet<String>,
    /// Messages that exist, but on which the server fails or about which it says nothing.
    pub left_out: HashSet<String>,
    /// The state in which each part of it was read.
    pub states: HashSet<String>,
}

impl Emails {
    pub fn read(reply: &Reply, call: Call) -> Result<Self, MethodError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Got<'a> {
            // Each message is read on its own, so that a broken one spoils only itself.
            #[serde(borrow)]
            list: Few<&'a RawValue, MAX_OBJECTS>,
            #[serde(default)]
            not_found: Few<String, MAX_OBJECTS>,
            #[serde(default, deserialize_with = "crate::wire::or_default")]
            state: String,
        }
        let got: Got<'_> = reply.get(call, "Email/get")?;
        Ok(Self {
            found: got.list.0.into_iter().filter_map(Email::read).collect(),
            not_found: got.not_found.0.into_iter().collect(),
            left_out: HashSet::new(),
            states: HashSet::from([got.state]),
        })
    }

    /// What came along with a list of messages. When that has failed there is still the list, and
    /// they can be asked for in smaller steps.
    pub fn read_or_none(reply: &Reply, call: Call) -> Self {
        Self::read(reply, call).unwrap_or_else(|e| {
            tracing::debug!(error = e.kind, "messages came without a description");
            Self::default()
        })
    }

    fn add(&mut self, more: Self) {
        self.found.extend(more.found);
        self.not_found.extend(more.not_found);
        self.left_out.extend(more.left_out);
        self.states.extend(more.states);
    }

    /// Those of these messages that are still to be asked for.
    pub fn missing(&self, ids: &[String]) -> Vec<String> {
        let found: HashSet<&str> = self.found.iter().map(|e| e.id.as_str()).collect();
        let is_missing = |id: &&String| {
            !found.contains(id.as_str())
                && !self.not_found.contains(*id)
                && !self.left_out.contains(*id)
        };
        ids.iter().filter(is_missing).cloned().collect()
    }
}

impl JmapProvider {
    /// Descriptions of these messages in any order, without those that do not exist.
    pub(crate) async fn fetch_emails(
        &self,
        ids: &[String],
        detail: Detail,
        priority: Priority,
    ) -> Result<Emails> {
        self.fetch_rest(Emails::default(), ids, detail, priority)
            .await
    }

    /// The same when some of the descriptions are there already.
    pub(crate) async fn fetch_rest(
        &self,
        mut emails: Emails,
        ids: &[String],
        detail: Detail,
        priority: Priority,
    ) -> Result<Emails> {
        let session = self.client.session().await?;
        let mut missing = emails.missing(ids);
        while !missing.is_empty() {
            self.fetch_missing(&session, &missing, detail, priority, &mut emails)
                .await?;
            let left = emails.missing(&missing);
            if left.len() == missing.len() {
                tracing::warn!(
                    messages = left.len(),
                    "the server says nothing about messages it has listed"
                );
                emails.left_out.extend(left);
                break;
            }
            missing = left;
        }
        if detail == Detail::Full {
            self.complete(&session, &mut emails.found, priority).await?;
        }
        Ok(emails)
    }

    /// Asks for each of these once, or more often if the server fails on some of them. Those are
    /// left out, unless it fails on all: then it is not about them.
    async fn fetch_missing(
        &self,
        session: &Arc<Session>,
        ids: &[String],
        detail: Detail,
        priority: Priority,
        emails: &mut Emails,
    ) -> Result<()> {
        let step = session
            .limits
            .objects_in_get
            .min(self.stamina.part_of(PAGE));
        let mut left: Vec<&[String]> = ids.chunks(step).rev().collect();
        let mut suspects: Vec<&String> = Vec::new();
        let mut reason = None;
        let mut worked = !emails.found.is_empty();
        let mut works_fully = worked;
        let (mut failures, mut stubs) = (0_usize, 0_usize);
        while let Some(chunk) = left.pop() {
            let error = match self.try_fetch(session, chunk, detail, priority).await {
                Ok(got) => {
                    emails.add(got);
                    (worked, works_fully, failures) = (true, true, 0);
                    continue;
                }
                Err((error, false)) => return Err(error),
                Err((error, true)) => error,
            };
            failures = failures.saturating_add(1);
            if failures > MAX_FAILURES {
                return Err(error);
            }
            if chunk.len() > 1 {
                let (first, second) = chunk.split_at(chunk.len().div_ceil(2));
                left.extend([second, first]);
                continue;
            }
            match self
                .try_fetch(session, chunk, Detail::Minimal, priority)
                .await
            {
                Ok(stub) => {
                    stubs = stubs.saturating_add(1);
                    if stubs > MAX_STUBS && !works_fully {
                        return Err(error);
                    }
                    tracing::warn!(
                        "the server fails on a message, which is shown without its header"
                    );
                    emails.add(stub);
                    (worked, failures) = (true, 0);
                }
                Err((error, true)) => {
                    suspects.extend(chunk);
                    reason.get_or_insert(error);
                }
                Err((error, false)) => return Err(error),
            }
        }
        match reason {
            Some(error) if !worked => return Err(error),
            Some(_) => tracing::warn!(
                messages = suspects.len(),
                "the server fails on messages, which are left out"
            ),
            None => {}
        }
        emails.left_out.extend(suspects.into_iter().cloned());
        Ok(())
    }

    /// One request. With an error it says whether fewer messages could work.
    async fn try_fetch(
        &self,
        session: &Arc<Session>,
        ids: &[String],
        detail: Detail,
        priority: Priority,
    ) -> Result<Emails, (Error, bool)> {
        let mut request = Request::new(session.clone());
        let call = request.call("Email/get", detail.arguments(("ids", json!(ids))));
        let reply = self
            .client
            .send(&request, priority)
            .await
            .map_err(|f| (f.error, f.smaller_may_work))?;
        Emails::read(&reply, call).map_err(|e| {
            let smaller_may_work = e.smaller_may_work() || e.is("unreadable");
            (e.into(), smaller_may_work)
        })
    }

    /// Asks for what is needed for a few messages only, and too expensive to ask for about all.
    pub(crate) async fn complete(
        &self,
        session: &Arc<Session>,
        emails: &mut [Email],
        priority: Priority,
    ) -> Result<()> {
        let calendars: Vec<usize> = positions(emails, |e| {
            e.structure.as_ref().is_some_and(|s| s.has_calendar())
        });
        let damaged: Vec<usize> = positions(emails, |e| {
            session.blob && e.blob_id.is_some() && e.is_damaged()
        });
        let mut calendars = calendars
            .chunks(session.limits.objects_in_get.min(PAGE))
            .peekable();
        let mut damaged = damaged.chunks(HEADERS_AT_ONCE).peekable();
        while calendars.peek().is_some() || damaged.peek().is_some() {
            let mut request = Request::new(session.clone());
            let structures = calendars.next().map(|some| {
                let ids: Vec<&str> = some.iter().filter_map(|i| Some(emails.get(*i)?.id.as_str())).collect();
                let of_parts: Vec<&str> =
                    structure::PROPERTIES.into_iter().chain([structure::CONTENT_TYPE]).collect();
                request.call(
                    "Email/get",
                    json!({ "ids": ids, "properties": ["id", "bodyStructure"], "bodyProperties": of_parts }),
                )
            });
            let some = if request.has_room() {
                damaged.next()
            } else {
                None
            };
            let headers = some.map(|some| {
                let blobs: BTreeSet<&str> =
                    some.iter().filter_map(|i| emails.get(*i)?.blob_id.as_deref()).collect();
                request.call(
                    "Blob/get",
                    json!({ "ids": blobs, "properties": ["data:asBase64"], "offset": 0, "length": HEADER_SIZE }),
                )
            });
            let reply = match self.client.send(&request, priority).await {
                Ok(reply) => reply,
                // Better to come back than to be without an invitation for good.
                Err(f) if f.error.is_transient() => return Err(f.error),
                Err(f) => {
                    tracing::debug!(error = %f.error, "messages remain without some details");
                    continue;
                }
            };
            if let Some(Ok(mut got)) = structures.map(|call| Emails::read(&reply, call)) {
                let mut found: HashMap<String, _> = got
                    .found
                    .drain(..)
                    .filter_map(|e| Some((e.id, e.structure?)))
                    .collect();
                for email in emails.iter_mut() {
                    if let Some(structure) = found.remove(&email.id) {
                        email.structure = Some(structure);
                    }
                }
            }
            if let Some(Ok(blobs)) = headers.map(|call| Blobs::read(&reply, call)) {
                for email in emails.iter_mut().filter(|e| e.is_damaged()) {
                    if let Some(start) = email.blob_id.as_ref().and_then(|b| blobs.get(b)) {
                        email.repair(start);
                    }
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn describe_messages(&self, refs: &[RemoteRef]) -> Result<Vec<RemoteMessage>> {
        let emails = self
            .fetch_emails(&ids_of(refs), Detail::Full, Priority::Interactive)
            .await?
            .found;
        self.fleeting.remember(emails.iter().map(|e| e.id.clone()));
        Ok(emails
            .into_iter()
            .filter(|e| !e.keywords.deleted)
            .map(Email::into_message)
            .collect())
    }
}

fn positions(emails: &[Email], is: impl Fn(&Email) -> bool) -> Vec<usize> {
    emails
        .iter()
        .enumerate()
        .filter(|(_, e)| is(e))
        .map(|(i, _)| i)
        .collect()
}

/// The answer to `Blob/get` (RFC 9404, 4.2): what was read, by blob.
pub(crate) struct Blobs(HashMap<String, Blob>);

/// The beginning of a blob, or all of it.
pub(crate) struct Blob {
    pub data: Vec<u8>,
    pub is_complete: bool,
}

impl Blobs {
    pub fn read(reply: &Reply, call: Call) -> Result<Self, MethodError> {
        #[derive(Deserialize)]
        struct Wire {
            id: String,
            #[serde(rename = "data:asBase64", default)]
            data: Option<String>,
            #[serde(default)]
            size: Option<u64>,
        }
        #[derive(Deserialize)]
        struct Got {
            list: Few<Wire, MAX_OBJECTS>,
        }
        let got: Got = reply.get(call, "Blob/get")?;
        let decode = |b: Wire| {
            let data = BASE64.decode(b.data?).ok()?;
            Some((
                b.id,
                Blob {
                    is_complete: b.size == Some(data.len() as u64),
                    data,
                },
            ))
        };
        Ok(Self(got.list.0.into_iter().filter_map(decode).collect()))
    }
    pub fn get(&self, id: &str) -> Option<&[u8]> {
        self.0.get(id).map(|b| b.data.as_slice())
    }
    pub fn take(&mut self, id: &str) -> Option<Blob> {
        self.0.remove(id)
    }
}

/// The ids in these references, each once. Others than JMAP's own cannot come from us.
pub(crate) fn ids_of(refs: &[RemoteRef]) -> Vec<String> {
    let mut seen = HashSet::new();
    refs.iter()
        .filter_map(|r| match r {
            RemoteRef::Id(id) => Some(id),
            RemoteRef::Uid { .. } => None,
        })
        .filter(|id| seen.insert(id.as_str()))
        .cloned()
        .collect()
}

/// Introduces the keyword labels that these messages carry, for every batch anew: whether an
/// earlier one was ever committed, only the store knows.
pub(crate) fn introduce_labels<'a>(emails: impl Iterator<Item = &'a Email>) -> Vec<RemoteChange> {
    let labels: BTreeSet<&String> = emails.flat_map(|e| &e.keywords.labels).collect();
    labels
        .into_iter()
        .map(|l| RemoteChange::Mailbox(Box::new(crate::keywords::mailbox(l))))
        .collect()
}
