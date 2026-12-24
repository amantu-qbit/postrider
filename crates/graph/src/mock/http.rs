//! Connections, the sign-in, batches, the limit of four at a time, and faults.

use super::reply::{Content, Reply, refuse};
use super::routes::{self, Request};
use super::state::{UserId, World};
use super::{Fault, Trouble};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};

/// `concepts/outlook-large-attachments.md` allows less than this for a piece of a file, and nothing
/// speaks of larger requests.
const MAX_BODY: usize = 4 * 1024 * 1024;
const PLACES: usize = 4;

pub(super) struct Shared {
    pub world: Mutex<World>,
    pub control: Mutex<Control>,
    pub base: String,
    pub upload_base: String,
}

#[derive(Default)]
pub(super) struct Control {
    pub faults: Vec<Fault>,
    pub violations: Vec<String>,
    pub requests: Vec<String>,
    /// Requests at the moment, by user.
    running: HashMap<UserId, usize>,
    pub chaos: Option<super::Chaos>,
    pub latency: Duration,
}

/// The connection breaks without an answer.
#[derive(Debug)]
pub(super) struct Broken;
impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("broken on purpose")
    }
}
impl std::error::Error for Broken {}

type Response = hyper::Response<Full<Bytes>>;

/// Counts a request for as long as it runs.
struct Running {
    shared: Arc<Shared>,
    user: UserId,
    weight: usize,
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(n) = self.shared.control().running.get_mut(&self.user) {
            *n = n.saturating_sub(self.weight);
        }
    }
}

impl Shared {
    pub fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub fn control(&self) -> MutexGuard<'_, Control> {
        self.control.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub fn violation(&self, what: impl Into<String>) {
        self.control().violations.push(what.into());
    }
}

/// Accepts connections until it is dropped.
pub(super) async fn serve(shared: Arc<Shared>, listener: TcpListener, uploads: bool) {
    let mut connections = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else { return };
                connections.spawn(connection(shared.clone(), stream, uploads));
            }
            Some(_) = connections.join_next() => {}
        }
    }
}

async fn connection(shared: Arc<Shared>, stream: TcpStream, uploads: bool) {
    let _ = stream.set_nodelay(true);
    let service = service_fn(move |request| {
        let shared = shared.clone();
        async move {
            if uploads {
                upload(shared, request).await
            } else {
                answer(shared, request).await
            }
        }
    });
    let _ = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .await;
}

fn finish(reply: Reply) -> Response {
    let mut out = hyper::Response::builder().status(reply.status);
    for (name, value) in &reply.headers {
        out = out.header(*name, value);
    }
    let body = match reply.body {
        Content::Nothing => Bytes::new(),
        Content::Json(text) => {
            out = out.header(
                "Content-Type",
                "application/json;odata.metadata=minimal;charset=utf-8",
            );
            text.into()
        }
        Content::Raw(mime, data) => {
            out = out.header("Content-Type", mime);
            data
        }
    };
    out.body(Full::new(body)).unwrap_or_default()
}

fn headers(request: &hyper::Request<Incoming>) -> HashMap<String, String> {
    let mut out: HashMap<String, String> = HashMap::new();
    for (name, value) in request.headers() {
        let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
        out.entry(name.as_str().to_owned())
            .and_modify(|v| *v = format!("{v}, {value}"))
            .or_insert(value);
    }
    out
}

async fn answer(
    shared: Arc<Shared>,
    request: hyper::Request<Incoming>,
) -> Result<Response, Broken> {
    let method = request.method().as_str().to_owned();
    let (path, query) = (
        request.uri().path().to_owned(),
        request.uri().query().unwrap_or_default().to_owned(),
    );
    let headers = headers(&request);
    let body = match Limited::new(request.into_body(), MAX_BODY).collect().await {
        Ok(body) => body.to_bytes(),
        Err(_) => {
            return Ok(finish(Reply::error(
                413,
                "RequestBodyTooLarge",
                "Request Entity Too Large",
            )));
        }
    };
    let token = headers
        .get("authorization")
        .and_then(|a| a.strip_prefix("Bearer "))
        .map(str::to_owned);
    let user = token.and_then(|t| shared.world().tokens.get(&t).copied());
    let Some(user) = user else {
        shared
            .control()
            .requests
            .push(format!("{method} {path} without a valid token"));
        return Ok(finish(Reply::error(
            401,
            "InvalidAuthenticationToken",
            "Access token has expired or is not yet valid.",
        )));
    };
    let Some(path) = path
        .strip_prefix("/v1.0")
        .filter(|p| p.starts_with('/'))
        .map(str::to_owned)
    else {
        shared.violation(format!("unknown version in {path}"));
        return Ok(finish(Reply::error(400, "BadRequest", "Invalid version.")));
    };
    let request = Request {
        method,
        path,
        query,
        headers,
        body,
        base: shared.base.clone(),
        upload_base: shared.upload_base.clone(),
    };
    let requests = if request.path == "/$batch" {
        match batch(&request) {
            Ok(requests) => Some(requests),
            Err(why) => {
                shared.violation(format!("$batch: {why}"));
                return Ok(finish(Reply::error(400, "BadRequest", &why)));
            }
        }
    } else {
        None
    };
    // A batch in which nothing depends on anything runs up to four requests at a time.
    let weight = match &requests {
        Some(list) if list.iter().all(|i| i.after.is_none()) => list.len().min(PLACES),
        _ => 1,
    };
    let (running, too_many, latency) = {
        let mut control = shared.control();
        control.requests.push(format!(
            "{} {}{}",
            request.method,
            request.path,
            question(&request.query)
        ));
        let n = control.running.entry(user).or_default();
        *n += weight;
        let n = *n;
        (
            Running {
                shared: shared.clone(),
                user,
                weight,
            },
            n > PLACES,
            control.latency,
        )
    };
    if too_many {
        shared.violation(format!(
            "more than four requests at a time: {} {}",
            request.method, request.path
        ));
        let reply = Reply::error(
            429,
            "ApplicationThrottled",
            "Application is over its MailboxConcurrency limit.",
        );
        return Ok(finish(reply.header("Retry-After", 1)));
    }
    if !latency.is_zero() {
        tokio::time::sleep(latency).await;
    }
    let address = format!("{}{}", request.path, question(&request.query));
    let trouble = shared.trouble(&request.method, &address, false);
    match &trouble {
        Some(Trouble::Refuse { .. }) => return Ok(finish(refusal(trouble))),
        Some(Trouble::BreakBefore) => return Err(Broken),
        Some(Trouble::Hold(until)) => until.notified().await,
        _ => {}
    }
    let reply = match requests {
        Some(list) => run_batch(&shared, user, list),
        None => one(&shared, user, &request),
    };
    drop(running);
    match trouble {
        Some(Trouble::BreakAfter) => Err(Broken),
        Some(Trouble::RefuseAfter { .. }) => Ok(finish(refusal(trouble))),
        _ => Ok(finish(reply)),
    }
}

fn question(query: &str) -> String {
    if query.is_empty() {
        String::new()
    } else {
        format!("?{query}")
    }
}

fn refusal(trouble: Option<Trouble>) -> Reply {
    let (Some(Trouble::Refuse {
        status,
        code,
        retry_after,
    })
    | Some(Trouble::RefuseAfter {
        status,
        code,
        retry_after,
    })) = trouble
    else {
        return Reply::empty(500);
    };
    let reply = Reply::error(status, &code, "Trouble on purpose.");
    match retry_after {
        Some(seconds) => reply.header("Retry-After", seconds),
        None => reply,
    }
}

impl Shared {
    /// The fault that is meant for this request, if there is one.
    fn trouble(&self, method: &str, address: &str, in_batch: bool) -> Option<Trouble> {
        let mut control = self.control();
        let fits = |f: &Fault| f.fits(method, address) && !(in_batch && f.trouble.breaks());
        if let Some(at) = control.faults.iter().position(fits) {
            let fault = &mut control.faults[at];
            if fault.skip > 0 {
                fault.skip -= 1;
                return None;
            }
            fault.times -= 1;
            let trouble = fault.trouble.clone();
            if fault.times == 0 {
                control.faults.remove(at);
            }
            return Some(trouble);
        }
        control.chaos.as_mut().and_then(|c| c.next(in_batch))
    }
}

/// One request, wherever it came from.
fn one(shared: &Shared, user: UserId, request: &Request) -> Reply {
    if !request.prefers("IdType=\"ImmutableId\"") {
        shared.violation(format!(
            "{} {} without the preference for immutable ids",
            request.method, request.path
        ));
        return Reply::error(400, "ErrorInvalidIdMalformed", "Id is malformed.");
    }
    let reply =
        routes::handle(&mut shared.world(), user, request).unwrap_or_else(|refused| *refused);
    // These mean that the request as such was wrong, not that something is missing or full.
    if reply.status == 400
        && let Content::Json(text) = &reply.body
    {
        let allowed = [
            "ErrorInvalidRecipients",
            "ExpandNotSupported",
            "ParseUri",
            "ErrorInvalidProperty\"",
            "permanentDelete",
            "ErrorAttachmentSizeShouldNotBeLessThanMinimumSize",
            "$search: received",
        ];
        if !allowed.iter().any(|a| text.contains(a)) {
            let what = question(&request.query);
            shared.violation(format!("{} {}{what}: {text}", request.method, request.path));
        }
    }
    reply
}

struct BatchItem {
    id: String,
    after: Option<String>,
    request: Request,
}

/// Reads a batch by the rules of `concepts/json-batching.md`.
fn batch(outer: &Request) -> Result<Vec<BatchItem>, String> {
    let body: Value = serde_json::from_slice(&outer.body).map_err(|_| "not JSON")?;
    let list = body["requests"].as_array().ok_or("no requests")?;
    if outer.method != "POST" || list.is_empty() || list.len() > 20 {
        return Err("between 1 and 20 requests".into());
    }
    let mut out: Vec<BatchItem> = Vec::new();
    for item in list {
        let id = item["id"].as_str().ok_or("ids are strings")?.to_owned();
        let method = item["method"].as_str().ok_or("no method")?.to_owned();
        let url = item["url"]
            .as_str()
            .filter(|u| u.starts_with('/'))
            .ok_or("addresses are relative")?;
        let (path, query) = url.split_once('?').unwrap_or((url, ""));
        if out.iter().any(|i| i.id == id) {
            return Err("the same id twice".into());
        }
        let mut headers = HashMap::new();
        for (name, value) in item["headers"].as_object().into_iter().flatten() {
            let value = value.as_str().ok_or("header values are strings")?;
            headers.insert(name.to_ascii_lowercase(), value.to_owned());
        }
        let body = &item["body"];
        if !body.is_null() && !headers.contains_key("content-type") {
            return Err("a body needs a Content-Type".into());
        }
        let after = match item["dependsOn"].as_array().map(Vec::as_slice) {
            None | Some([]) => None,
            Some([one]) => Some(one.as_str().ok_or("dependsOn has strings")?.to_owned()),
            Some(_) => return Err("a request can depend on one other only".into()),
        };
        if after
            .as_ref()
            .is_some_and(|a| !out.iter().any(|i| i.id == *a))
        {
            return Err("a request depends on one that does not come before it".into());
        }
        let request = Request {
            method,
            path: path.to_owned(),
            query: query.to_owned(),
            headers,
            body: if body.is_null() {
                Bytes::new()
            } else {
                body.to_string().into()
            },
            base: outer.base.clone(),
            upload_base: outer.upload_base.clone(),
        };
        out.push(BatchItem { id, after, request });
    }
    // Known issues: none depends on another, each on the one before it, or all on the same one.
    let after: Vec<Option<&String>> = out.iter().map(|i| i.after.as_ref()).collect();
    let none = after.iter().all(Option::is_none);
    let serial = after
        .iter()
        .skip(1)
        .zip(&out)
        .all(|(a, before)| *a == Some(&before.id));
    let same = after.iter().skip(1).all(|a| *a == Some(&out[0].id));
    if after[0].is_none() && (none || serial || same) {
        Ok(out)
    } else {
        Err("not a pattern that is allowed".into())
    }
}

fn run_batch(shared: &Shared, user: UserId, list: Vec<BatchItem>) -> Reply {
    let mut status: HashMap<String, u16> = HashMap::new();
    let mut answers: Vec<Value> = Vec::new();
    for item in list {
        let failed = item
            .after
            .as_ref()
            .is_some_and(|a| !status.get(a).is_some_and(|s| (200..300).contains(s)));
        let mut reply = if failed {
            Reply::error(424, "FailedDependency", "Failed dependency.")
        } else {
            let method = &item.request.method;
            let address = format!("{}{}", item.request.path, question(&item.request.query));
            shared
                .control()
                .requests
                .push(format!("  {method} {address}"));
            match shared.trouble(method, &address, true) {
                Some(t @ Trouble::Refuse { .. }) => refusal(Some(t)),
                t => {
                    let reply = one(shared, user, &item.request);
                    if matches!(t, Some(Trouble::RefuseAfter { .. })) {
                        refusal(t)
                    } else {
                        reply
                    }
                }
            }
        };
        status.insert(item.id.clone(), reply.status);
        let mut headers: Map<String, Value> = reply
            .headers
            .drain(..)
            .map(|(n, v)| (n.to_owned(), Value::String(v)))
            .collect();
        let body = match reply.body {
            Content::Nothing => Value::Null,
            Content::Json(text) => {
                headers.insert("Content-Type".into(), json!("application/json"));
                serde_json::from_str(&text).unwrap_or_default()
            }
            Content::Raw(mime, data) => {
                headers.insert("Content-Type".into(), json!(mime));
                Value::String(BASE64.encode(data))
            }
        };
        answers
            .push(json!({"id": item.id, "status": reply.status, "headers": headers, "body": body}));
    }
    // "The responses can be in a different order."
    answers.reverse();
    Reply::json(200, &json!({"responses": answers}))
}

/// `concepts/outlook-large-attachments.md`
async fn upload(
    shared: Arc<Shared>,
    request: hyper::Request<Incoming>,
) -> Result<Response, Broken> {
    let method = request.method().as_str().to_owned();
    let path = request.uri().path().to_owned();
    let headers = headers(&request);
    let body = Limited::new(request.into_body(), MAX_BODY)
        .collect()
        .await
        .map(http_body_util::Collected::to_bytes);
    shared.control().requests.push(format!("{method} (upload)"));
    if headers.contains_key("authorization") {
        shared.violation("the token was sent to the address of an upload");
        return Ok(finish(Reply::error(
            401,
            "InvalidAuthenticationToken",
            "No token here.",
        )));
    }
    let trouble = shared.trouble(&method, "/upload", false);
    match &trouble {
        Some(Trouble::Refuse { .. }) => return Ok(finish(refusal(trouble))),
        Some(Trouble::BreakBefore) => return Err(Broken),
        Some(Trouble::Hold(until)) => until.notified().await,
        _ => {}
    }
    let reply = match body {
        Ok(body) => put(&shared, &method, &path, &headers, body),
        Err(_) => Err(Box::new(Reply::error(
            413,
            "RequestBodyTooLarge",
            "Too large",
        ))),
    };
    match trouble {
        Some(Trouble::BreakAfter) => Err(Broken),
        _ => Ok(finish(reply.unwrap_or_else(|r| *r))),
    }
}

fn put(
    shared: &Shared,
    method: &str,
    path: &str,
    headers: &HashMap<String, String>,
    data: Bytes,
) -> Result<Reply, super::reply::Refused> {
    let mut world = shared.world();
    let w = &mut *world;
    let key = path.strip_prefix("/upload/").unwrap_or_default();
    let Some(upload) = w.uploads.get_mut(key) else {
        return refuse(404, "itemNotFound", "The upload session does not exist.");
    };
    if method == "DELETE" {
        w.uploads.remove(key);
        return Ok(Reply::empty(204));
    }
    let range = headers
        .get("content-range")
        .and_then(|r| r.strip_prefix("bytes "));
    let range = range.and_then(|r| {
        let (range, total) = r.split_once('/')?;
        let (first, last) = range.split_once('-')?;
        Some((
            first.parse::<u64>().ok()?,
            last.parse::<u64>().ok()?,
            total.parse::<u64>().ok()?,
        ))
    });
    let expected = upload.received.len() as u64;
    match range {
        Some((first, last, total))
            if method == "PUT"
                && first == expected
                && total == upload.size
                && last + 1 == first + data.len() as u64 => {}
        _ => {
            // Once more what is here already: the answer to the first time may have been lost.
            if range.is_none_or(|(_, last, _)| last >= expected) {
                shared.violation(format!(
                    "upload: {method} with range {range:?}, {expected} expected"
                ));
            }
            return refuse(416, "ErrorInvalidRange", "The range is not the next one.");
        }
    }
    upload.received.extend_from_slice(&data);
    let next = upload.received.len() as u64;
    if next < upload.size {
        let body = json!({"expirationDateTime": "2030-01-01T00:00:00Z", "nextExpectedRanges": [format!("{next}-")]});
        return Ok(Reply::json(200, &body));
    }
    let Some(done) = w.uploads.remove(key) else {
        return Ok(Reply::empty(500));
    };
    let mut file = done.file;
    file.data = done.received.into();
    let id = file.id.clone();
    w.change(done.user, &done.message, |m| m.files.push(file));
    Ok(Reply::empty(201).header(
        "Location",
        format!("https://outlook.office.com/api/v2.0/Attachments('{id}')"),
    ))
}
