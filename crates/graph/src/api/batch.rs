//! Up to twenty requests in one.
//!
//! `concepts/throttling-limits.md`: the requests in a batch count one by one against the four that
//! may run at a time, unless they depend on each other. The known issues of JSON batching allow three
//! patterns. One of them is that all requests depend on the same one; they then run one after the
//! other, and unlike in a chain only that one request can keep the others from being carried out. So
//! every batch here has this form. It takes one place at the [`gate`](super::gate), and two of them
//! run side by side.
//!
//! When the first request fails, the others answer 424 and go into the next batch, which then begins
//! with a request that cannot fail for reasons of its own.

use super::client::{Body, Call, Client, Failure, HARMLESS, preferences};
use super::gate::Lane;
use super::path::Path;
use super::problem::Problem;
use pr_types::{Error, Result};
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use serde_json::value::RawValue;
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

/// The most the service accepts.
const MAX_ITEMS: usize = 20;
const AT_A_TIME: usize = 2;
/// Attempts for one request.
const ATTEMPTS: u8 = 3;
/// The id of the request that the others depend on, where it is none of them.
const ANCHOR: &str = "anchor";

/// One request of a batch.
#[derive(Debug, Clone)]
pub(crate) struct Item {
    pub method: Method,
    pub path: Path,
    pub prefer: Option<String>,
    pub if_match: Option<String>,
    pub body: Option<Box<RawValue>>,
    /// Doing it twice does no harm.
    pub repeatable: bool,
}

impl Item {
    pub fn get(path: Path) -> Self {
        Self {
            method: Method::GET,
            path,
            prefer: None,
            if_match: None,
            body: None,
            repeatable: true,
        }
    }

    /// A change. Those we make lead to the same state when they are made twice, unless said
    /// otherwise.
    pub fn change<T: Serialize>(method: Method, path: Path, body: Option<&T>) -> Result<Self> {
        let body = body.map(serde_json::value::to_raw_value).transpose()?;
        Ok(Self {
            method,
            body,
            ..Self::get(path)
        })
    }

    pub fn prefer(mut self, what: impl Into<String>) -> Self {
        self.prefer = Some(what.into());
        self
    }
    pub fn if_match(mut self, version: Option<String>) -> Self {
        self.if_match = version;
        self
    }
    pub fn once(mut self) -> Self {
        self.repeatable = false;
        self
    }
}

/// A successful answer to one request.
#[derive(Debug, Clone, Default)]
pub(crate) struct Answer {
    body: Option<Box<RawValue>>,
}

impl Answer {
    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        let body = self.body.as_ref().map_or("null", |b| b.get());
        serde_json::from_str(body)
            .map_err(|_| Error::protocol("Microsoft sent an answer we do not understand"))
    }
}

/// Why a request of a batch was not carried out, or may not have been.
#[derive(Debug, Clone)]
pub(crate) enum Refusal {
    Problem(Problem),
    /// There was no answer to it.
    Error(Error),
}

impl Refusal {
    pub fn problem(&self) -> Option<&Problem> {
        match self {
            Self::Problem(p) => Some(p),
            Self::Error(_) => None,
        }
    }
}

impl From<Error> for Refusal {
    fn from(e: Error) -> Self {
        Self::Error(e)
    }
}

impl From<Refusal> for Error {
    fn from(r: Refusal) -> Self {
        match r {
            Refusal::Problem(p) => p.into(),
            Refusal::Error(e) => e,
        }
    }
}

impl From<Refusal> for Failure {
    fn from(r: Refusal) -> Self {
        match r {
            Refusal::Problem(p) => Self::Refused(p),
            Refusal::Error(e) => Self::Lost(e),
        }
    }
}

impl From<Failure> for Refusal {
    fn from(f: Failure) -> Self {
        match f {
            Failure::Refused(p) => Self::Problem(p),
            Failure::NotSent(e) | Failure::Lost(e) => Self::Error(e),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a> {
    id: String,
    method: &'a str,
    url: &'a str,
    headers: BTreeMap<&'static str, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<&'a RawValue>,
    #[serde(skip_serializing_if = "Option::is_none")]
    depends_on: Option<[String; 1]>,
}

#[derive(Serialize)]
struct Requests<'a> {
    requests: Vec<Request<'a>>,
}

#[derive(Deserialize)]
struct Responses {
    #[serde(default)]
    responses: Vec<Response>,
}

#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    id: Value,
    #[serde(default)]
    status: u16,
    #[serde(default)]
    headers: Value,
    #[serde(default)]
    body: Option<Box<RawValue>>,
}

impl Response {
    fn name(&self) -> Option<String> {
        // Documented as a string.
        self.id
            .as_str()
            .map(str::to_owned)
            .or_else(|| self.id.as_u64().map(|n| n.to_string()))
    }

    fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    fn problem(&self) -> Problem {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::BAD_GATEWAY);
        let body: Value = self
            .body
            .as_ref()
            .and_then(|b| serde_json::from_str(b.get()).ok())
            .unwrap_or_default();
        let mut problem = Problem::from_value(status, body.get("error").unwrap_or(&Value::Null));
        let wait = self
            .headers
            .as_object()
            .into_iter()
            .flatten()
            .find(|(n, _)| n.eq_ignore_ascii_case("Retry-After"));
        problem.retry_after = wait
            .and_then(|(_, v)| {
                v.as_str()
                    .and_then(|s| s.trim().parse().ok())
                    .or_else(|| v.as_u64())
            })
            .map(|s: u64| Duration::from_secs(s.min(24 * 3600)));
        problem
    }
}

/// What the batches that run side by side have in common.
struct Work<'a> {
    items: &'a [Item],
    size: usize,
    limit: usize,
    lane: Lane,
    state: Mutex<State>,
}

struct State {
    waiting: VecDeque<usize>,
    attempts: Vec<u8>,
    results: Vec<Option<Result<Answer, Refusal>>>,
    /// The first request of a batch has failed. Others are likely to fail for the same reason.
    anchored: bool,
}

impl Work<'_> {
    fn state<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.state.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The next requests to send together, and whether they need an anchor.
    fn take(&self) -> (Vec<usize>, bool) {
        self.state(|s| {
            let n = self
                .size
                .min(if s.anchored { MAX_ITEMS - 1 } else { MAX_ITEMS })
                .min(s.waiting.len());
            (s.waiting.drain(..n).collect(), s.anchored)
        })
    }

    fn done(&self, i: usize, result: Result<Answer, Refusal>) {
        self.state(|s| {
            if let Some(slot) = s.results.get_mut(i) {
                *slot = Some(result);
            }
        });
    }

    /// Put a request back unless it has been tried too often.
    fn again(&self, i: usize, refusal: Refusal) {
        let give_up = self.state(|s| {
            let Some(attempts) = s.attempts.get_mut(i) else {
                return true;
            };
            *attempts += 1;
            let give_up = *attempts >= ATTEMPTS;
            if !give_up {
                s.waiting.push_back(i);
            }
            give_up
        });
        if give_up {
            self.done(i, Err(refusal));
        }
    }
}

impl Client {
    /// Runs all of them and returns their results in the same order. At most `size` go together, and
    /// the answer to those has at most `limit` bytes.
    pub async fn batch(
        &self,
        lane: Lane,
        items: &[Item],
        size: usize,
        limit: usize,
    ) -> Vec<Result<Answer, Refusal>> {
        let work = Work {
            items,
            size: size.clamp(1, MAX_ITEMS),
            limit,
            lane,
            state: Mutex::new(State {
                waiting: (0..items.len()).collect(),
                attempts: vec![0; items.len()],
                results: vec![None; items.len()],
                anchored: false,
            }),
        };
        futures_util::future::join_all((0..AT_A_TIME).map(|_| self.work_off(&work))).await;
        let state = work
            .state
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        let unanswered = || {
            Err(Refusal::Error(Error::protocol(
                "Microsoft left a request unanswered",
            )))
        };
        state
            .results
            .into_iter()
            .map(|r| r.unwrap_or_else(unanswered))
            .collect()
    }

    async fn work_off(&self, work: &Work<'_>) {
        loop {
            let (some, anchored) = work.take();
            match some.as_slice() {
                [] => return,
                [i] => self.alone(work, *i).await,
                _ => self.together(work, &some, anchored).await,
            }
        }
    }

    async fn alone(&self, work: &Work<'_>, i: usize) {
        let Some(item) = work.items.get(i) else {
            return;
        };
        let result = async {
            let body = match &item.body {
                Some(b) => Body::Json(b.get().to_owned().into()),
                None => Body::Nothing,
            };
            let call = Call {
                prefer: item.prefer.clone(),
                if_match: item.if_match.clone(),
                body,
                repeatable: item.repeatable,
                ..Call::new(item.method.clone(), item.path.clone(), work.lane)
            };
            let bytes = self
                .call(&call)
                .await?
                .bytes(work.limit)
                .await
                .map_err(Failure::Lost)?;
            let body = if bytes.is_empty() {
                None
            } else {
                serde_json::from_slice(&bytes).ok()
            };
            Ok::<_, Failure>(Answer { body })
        };
        work.done(i, result.await.map_err(Refusal::from));
    }

    async fn together(&self, work: &Work<'_>, some: &[usize], anchored: bool) {
        let mut answers = match self.send(work, some, anchored).await {
            Ok(answers) => answers,
            Err(failure) => {
                // Nobody knows how far it came.
                let refusal = Refusal::from(failure);
                some.iter()
                    .for_each(|i| work.done(*i, Err(refusal.clone())));
                return;
            }
        };
        let unanswered = || Refusal::Error(Error::protocol("Microsoft left a request unanswered"));
        let mut renewed = false;
        let mut judge = |answer: &Response| {
            let problem = answer.problem();
            if problem.is_throttled() {
                self.gate.refused(problem.retry_after);
            }
            // It can expire after the batch as a whole has been let in.
            renewed |= problem.is_auth();
            problem
        };
        // Why the others were not carried out, if they were not.
        let mut first = None;
        if anchored {
            first = match answers.remove(ANCHOR) {
                Some(answer) if answer.is_success() => None,
                Some(answer) => Some(Refusal::Problem(judge(&answer))),
                None => Some(unanswered()),
            };
        }
        for (n, i) in some.iter().enumerate() {
            let Some(item) = work.items.get(*i) else {
                continue;
            };
            let Some(answer) = answers.remove(&i.to_string()) else {
                if item.repeatable {
                    work.again(*i, unanswered())
                } else {
                    work.done(*i, Err(unanswered()))
                }
                continue;
            };
            if answer.is_success() {
                work.done(*i, Ok(Answer { body: answer.body }));
                continue;
            }
            if answer.status == 424 {
                match &first {
                    // Not its fault, so this does not count, as long as the first ones change.
                    Some(_) if !anchored => work.state(|s| s.waiting.push_back(*i)),
                    Some(refusal) => work.again(*i, refusal.clone()),
                    None => work.again(*i, Refusal::Problem(answer.problem())),
                }
                continue;
            }
            let problem = judge(&answer);
            let refusal = Refusal::Problem(problem.clone());
            if n == 0 && !anchored {
                first = Some(refusal.clone());
                work.state(|s| s.anchored = true);
            }
            if problem.is_throttled()
                || problem.is_auth()
                || item.repeatable && problem.is_transient()
            {
                work.again(*i, refusal);
            } else {
                work.done(*i, Err(refusal));
            }
        }
        if renewed {
            self.renew_current().await;
        }
    }

    /// The answers by the ids of the requests.
    async fn send(
        &self,
        work: &Work<'_>,
        some: &[usize],
        anchored: bool,
    ) -> Result<BTreeMap<String, Response>, Failure> {
        let mut requests = Vec::with_capacity(some.len() + 1);
        let mut first: Option<String> = None;
        if anchored {
            requests.push(Request {
                id: ANCHOR.to_owned(),
                method: "GET",
                url: HARMLESS,
                headers: BTreeMap::from([("Prefer", preferences(None))]),
                body: None,
                depends_on: None,
            });
            first = Some(ANCHOR.to_owned());
        }
        for i in some {
            let Some(item) = work.items.get(*i) else {
                continue;
            };
            let mut headers = BTreeMap::from([("Prefer", preferences(item.prefer.as_deref()))]);
            if item.body.is_some() {
                headers.insert("Content-Type", "application/json".to_owned());
            }
            if let Some(version) = &item.if_match {
                headers.insert("If-Match", version.clone());
            }
            let id = i.to_string();
            requests.push(Request {
                id: id.clone(),
                method: item.method.as_str(),
                url: item.path.as_str(),
                headers,
                body: item.body.as_deref(),
                depends_on: first.clone().map(|first| [first]),
            });
            first.get_or_insert(id);
        }
        let body = Body::json(&Requests { requests }).map_err(Failure::NotSent)?;
        let call = Call::post(Path::new("/$batch"), body, work.lane);
        let repeatable = some
            .iter()
            .filter_map(|i| work.items.get(*i))
            .all(|i| i.repeatable);
        let call = if repeatable { call.repeatable() } else { call };
        let answer: Responses = self.json(&call, work.limit).await?;
        Ok(answer
            .responses
            .into_iter()
            .filter_map(|r| Some((r.name()?, r)))
            .collect())
    }
}
