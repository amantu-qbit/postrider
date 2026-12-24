//! One request at a time: the sign-in, waiting, repeating.

use super::gate::{Gate, Lane, Place};
use super::path::{Base, Path};
use super::problem::Problem;
use bytes::Bytes;
use pr_net::{NetContext, http};
use pr_types::{Credential, CredentialSource, Error, ErrorKind, Result};
use reqwest::header::{AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, HeaderMap, HeaderValue};
use reqwest::{Method, Response, StatusCode};
use secrecy::{ExposeSecret, SecretString};
use serde::de::DeserializeOwned;
use std::hash::{BuildHasher, RandomState};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};
use tokio::io::AsyncWrite;
use url::Url;

/// `concepts/outlook-immutable-id.md`: has to be sent with every request that takes or returns ids.
pub(crate) const IMMUTABLE: &str = "IdType=\"ImmutableId\"";
/// Attempts for a request that may be repeated, all in all.
const ATTEMPTS: u32 = 3;
const FIRST_DELAY: Duration = Duration::from_millis(400);
/// An upload that is slower than this is given up.
const SLOWEST: u64 = 16 << 10;
/// Requests with more than this take longer than the patience for an answer.
const LARGE: usize = 256 << 10;
/// A question that costs next to nothing and changes nothing. Every mailbox has an inbox.
pub(super) const HARMLESS: &str = "/me/mailFolders/inbox?$select=id";
/// A connection over which something has come in so recently is alive.
const RECENT: Duration = Duration::from_secs(5);

pub(crate) struct Client {
    net: NetContext,
    credentials: Arc<dyn CredentialSource>,
    pub base: Base,
    pub gate: Arc<Gate>,
    /// Fingerprint of the token that was refused last, so that several requests that fail with the
    /// same one renew it only once.
    refused: tokio::sync::Mutex<Option<u64>>,
    hasher: RandomState,
    /// Small and large requests have connections of their own.
    heard: [Heard; 2],
}

/// When the service was heard last over a kind of connections. By the wall clock, because the other
/// one stands still while the computer sleeps.
#[derive(Debug, Default)]
struct Heard(Mutex<Option<SystemTime>>);

impl Heard {
    fn note(&self, now: SystemTime) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(now);
    }
    fn is_recent(&self, now: SystemTime) -> bool {
        let last = *self.0.lock().unwrap_or_else(PoisonError::into_inner);
        // If the clock was set back, it says nothing.
        last.and_then(|t| now.duration_since(t).ok())
            .is_some_and(|d| d < RECENT)
    }
}

/// What a request carries.
#[derive(Debug, Clone)]
pub(crate) enum Body {
    Nothing,
    Json(Bytes),
    /// A message in base64, as `concepts/outlook-send-mime-message.md` wants it.
    Mime(Bytes),
}

impl Body {
    pub fn json<T: serde::Serialize>(value: &T) -> Result<Self> {
        Ok(Self::Json(serde_json::to_vec(value)?.into()))
    }
    fn len(&self) -> usize {
        match self {
            Self::Nothing => 0,
            Self::Json(b) | Self::Mime(b) => b.len(),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Call {
    pub method: Method,
    pub path: Path,
    /// Preferences besides the one for immutable ids.
    pub prefer: Option<String>,
    /// Only if the object still has this version.
    pub if_match: Option<String>,
    pub body: Body,
    pub lane: Lane,
    /// Doing it twice does no harm, so it is repeated when its fate is not known.
    pub repeatable: bool,
    /// Its fate has to be known, as far as that is possible.
    pub critical: bool,
}

impl Call {
    pub fn new(method: Method, path: Path, lane: Lane) -> Self {
        let repeatable = method == Method::GET;
        Self {
            method,
            path,
            prefer: None,
            if_match: None,
            body: Body::Nothing,
            lane,
            repeatable,
            critical: false,
        }
    }
    pub fn get(path: Path, lane: Lane) -> Self {
        Self::new(Method::GET, path, lane)
    }
    pub fn post(path: Path, body: Body, lane: Lane) -> Self {
        Self {
            body,
            ..Self::new(Method::POST, path, lane)
        }
    }
    pub fn prefer(mut self, what: impl Into<String>) -> Self {
        self.prefer = Some(what.into());
        self
    }
    /// The caller has a better idea than asking for the same again.
    pub fn once(mut self) -> Self {
        self.repeatable = false;
        self
    }
    pub fn repeatable(mut self) -> Self {
        self.repeatable = true;
        self
    }
    /// It sends a message. Before that, the connection is tried with a request that does no harm.
    pub fn critical(mut self) -> Self {
        self.critical = true;
        self
    }
    fn is_large(&self) -> bool {
        self.body.len() > LARGE
    }
}

/// Why there is no answer, or only a refusal.
#[derive(Debug)]
pub(crate) enum Failure {
    /// The service has answered.
    Refused(Problem),
    /// The request never left this computer.
    NotSent(Error),
    /// The connection failed when the request was on its way. It may have been carried out.
    Lost(Error),
}

impl Failure {
    pub fn problem(&self) -> Option<&Problem> {
        match self {
            Self::Refused(p) => Some(p),
            _ => None,
        }
    }
    pub fn error(self) -> Error {
        match self {
            Self::Refused(p) => p.into(),
            Self::NotSent(e) | Self::Lost(e) => e,
        }
    }
}

impl From<Failure> for Error {
    fn from(f: Failure) -> Self {
        f.error()
    }
}

/// A successful answer that has not been read yet. Keeps its place in the queue until it is.
pub(crate) struct Reply {
    response: Response,
    _place: Place,
}

impl Reply {
    pub fn status(&self) -> StatusCode {
        self.response.status()
    }
    pub async fn bytes(self, limit: usize) -> Result<Bytes> {
        http::read_body(self.response, limit).await
    }
    pub async fn json<T: DeserializeOwned>(self, limit: usize) -> Result<T> {
        http::read_json(self.response, limit).await
    }
    pub async fn copy(self, out: &mut (dyn AsyncWrite + Send + Unpin), limit: u64) -> Result<u64> {
        http::copy_body(self.response, out, limit).await
    }
    pub async fn chunk(&mut self) -> Result<Option<Bytes>> {
        self.response.chunk().await.map_err(http::error)
    }
}

impl Client {
    pub fn new(net: NetContext, credentials: Arc<dyn CredentialSource>, base: Base) -> Self {
        Self {
            net,
            credentials,
            base,
            gate: Arc::default(),
            refused: tokio::sync::Mutex::new(None),
            hasher: RandomState::new(),
            heard: Default::default(),
        }
    }

    pub fn with_base(self, base: Base) -> Self {
        Self { base, ..self }
    }

    pub fn security(&self) -> Option<String> {
        self.net.http_security(self.base.host())
    }

    fn heard(&self, large: bool) -> &Heard {
        let [small, transfer] = &self.heard;
        if large { transfer } else { small }
    }

    /// Runs a request until it succeeds, is refused for good, or its fate is not known.
    pub async fn call(&self, call: &Call) -> Result<Reply, Failure> {
        let url = self.base.join(&call.path).map_err(Failure::NotSent)?;
        let large = call.is_large();
        let mut renewed = false;
        let mut attempt = 1;
        loop {
            let place = self.gate.enter(call.lane).await.map_err(Failure::NotSent)?;
            let token = self.token().await.map_err(Failure::NotSent)?;
            // Here and not earlier, because any of the above may have taken a while.
            if call.critical && !self.heard(large).is_recent(SystemTime::now()) {
                self.knock(&token, large).await?;
            }
            let answer = self
                .request(call, url.clone(), &token, large)?
                .send()
                .await
                .inspect(|_| self.heard(large).note(SystemTime::now()));
            let failure = match answer {
                Ok(response) if response.status().is_success() => {
                    self.gate.accepted();
                    return Ok(Reply {
                        response,
                        _place: place,
                    });
                }
                Ok(response) => Failure::Refused(Problem::read(response).await),
                Err(e) if http::was_not_sent(&e) => Failure::NotSent(http::error(e)),
                Err(e) => Failure::Lost(http::error(e)),
            };
            drop(place);
            match &failure {
                Failure::Refused(p) if p.is_auth() && !renewed => {
                    renewed = true;
                    self.renew(&token).await;
                    continue;
                }
                Failure::Refused(p) if p.is_throttled() => {
                    // It was not carried out, so it is repeated whatever it is. The gate knows when.
                    self.gate.refused(p.retry_after);
                    if attempt == ATTEMPTS {
                        return Err(failure);
                    }
                }
                f if attempt < ATTEMPTS && may_repeat(call, f) => {
                    tokio::time::sleep(delay(attempt)).await
                }
                _ => return Err(failure),
            }
            attempt += 1;
        }
    }

    /// Fails if there is no living connection. A computer that has slept, or is in another network
    /// now, is not told that its connections are gone, and whatever goes into one of them is lost
    /// without a word.
    async fn knock(&self, token: &SecretString, large: bool) -> Result<(), Failure> {
        let call = Call::get(Path::new(HARMLESS), Lane::Interactive);
        let url = self.base.join(&call.path).map_err(Failure::NotSent)?;
        let mut attempt = 1;
        loop {
            let request = self.request(&call, url.clone(), token, large)?;
            let e = match request.send().await.map_err(http::error) {
                // Whatever it says. If there is something wrong, the request itself will hear it.
                Ok(response) => match http::read_body(response, LARGE).await {
                    Ok(_) => {
                        self.heard(large).note(SystemTime::now());
                        return Ok(());
                    }
                    Err(e) => e,
                },
                Err(e) => e,
            };
            // Several connections can be dead, and each of them is found out only by using it.
            if attempt == ATTEMPTS || e.kind != ErrorKind::Network {
                return Err(Failure::NotSent(e));
            }
            tokio::time::sleep(delay(attempt)).await;
            attempt += 1;
        }
    }

    /// The same for an answer in JSON.
    pub async fn json<T: DeserializeOwned>(&self, call: &Call, limit: usize) -> Result<T, Failure> {
        self.call(call)
            .await?
            .json(limit)
            .await
            .map_err(Failure::Lost)
    }

    /// Sends a piece of an attachment to a pre-authenticated address. The token stays here:
    /// `concepts/outlook-large-attachments.md` forbids to send it along.
    pub async fn upload(
        &self,
        method: Method,
        url: &Url,
        range: Option<String>,
        data: Bytes,
    ) -> Result<Reply, Failure> {
        let place = self
            .gate
            .enter(Lane::Interactive)
            .await
            .map_err(Failure::NotSent)?;
        let patience = patience(data.len());
        let mut request = self
            .net
            .http_transfer()
            .request(method, url.clone())
            .timeout(patience)
            .header(CONTENT_LENGTH, data.len());
        if let Some(range) = range {
            request = request
                .header("Content-Range", range)
                .header(CONTENT_TYPE, "application/octet-stream")
                .body(data);
        }
        match request.send().await {
            Ok(response) if response.status().is_success() => Ok(Reply {
                response,
                _place: place,
            }),
            Ok(response) => Err(Failure::Refused(Problem::read(response).await)),
            Err(e) if http::was_not_sent(&e) => Err(Failure::NotSent(http::error(e))),
            Err(e) => Err(Failure::Lost(http::error(e))),
        }
    }

    fn request(
        &self,
        call: &Call,
        url: Url,
        token: &SecretString,
        large: bool,
    ) -> Result<reqwest::RequestBuilder, Failure> {
        let mut headers = HeaderMap::new();
        let mut set = |name: reqwest::header::HeaderName, value: &str, secret: bool| {
            let mut value = HeaderValue::from_str(value).map_err(|_| {
                Failure::NotSent(Error::invalid("A request has a header that cannot be sent"))
            })?;
            value.set_sensitive(secret);
            headers.append(name, value);
            Ok::<_, Failure>(())
        };
        set(
            AUTHORIZATION,
            &format!("Bearer {}", token.expose_secret()),
            true,
        )?;
        set(
            reqwest::header::HeaderName::from_static("prefer"),
            &preferences(call.prefer.as_deref()),
            false,
        )?;
        if let Some(version) = &call.if_match {
            set(reqwest::header::IF_MATCH, version, false)?;
        }
        let client = if large {
            self.net.http_transfer()
        } else {
            self.net.http()
        };
        let mut request = client.request(call.method.clone(), url).headers(headers);
        if large {
            request = request.timeout(patience(call.body.len()));
        }
        Ok(match &call.body {
            // `api-reference/v1.0/api/message-send.md` wants to see that there is nothing.
            Body::Nothing if call.method == Method::POST => request.header(CONTENT_LENGTH, 0),
            Body::Nothing => request,
            Body::Json(b) => request
                .header(CONTENT_TYPE, "application/json")
                .body(b.clone()),
            Body::Mime(b) => request.header(CONTENT_TYPE, "text/plain").body(b.clone()),
        })
    }

    async fn token(&self) -> Result<SecretString> {
        match self.credentials.credential().await? {
            Credential::Bearer(token) => Ok(token),
            Credential::Password(_) => Err(Error::auth(
                "Microsoft wants a sign-in through the browser, not a password",
            )),
        }
    }

    pub(super) async fn renew_current(&self) {
        if let Ok(token) = self.token().await {
            self.renew(&token).await;
        }
    }

    async fn renew(&self, token: &SecretString) {
        let fingerprint = self.hasher.hash_one(token.expose_secret());
        let mut refused = self.refused.lock().await;
        if *refused != Some(fingerprint) {
            self.credentials.invalidate().await;
            *refused = Some(fingerprint);
        }
    }
}

pub(crate) fn preferences(more: Option<&str>) -> String {
    match more {
        Some(more) => format!("{IMMUTABLE}, {more}"),
        None => IMMUTABLE.to_owned(),
    }
}

fn may_repeat(call: &Call, failure: &Failure) -> bool {
    match failure {
        Failure::Refused(p) => call.repeatable && p.is_transient(),
        Failure::NotSent(e) => e.kind == ErrorKind::Network,
        // Whoever waited a minute in vain does not want to wait for another one.
        Failure::Lost(e) => call.repeatable && e.kind == ErrorKind::Network,
    }
}

/// Time for a request with a body of this size and its answer.
fn patience(size: usize) -> Duration {
    Duration::from_secs(60 + size as u64 / SLOWEST)
}

fn delay(attempt: u32) -> Duration {
    FIRST_DELAY.saturating_mul(4u32.saturating_pow(attempt.saturating_sub(1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_is_alive_for_seconds_only() {
        let heard = Heard::default();
        let now = SystemTime::now();
        assert!(!heard.is_recent(now), "never used, or by somebody else");
        heard.note(now);
        assert!(heard.is_recent(now) && heard.is_recent(now + RECENT / 2));
        assert!(!heard.is_recent(now + RECENT));
        // It has slept for a night, or its clock was wrong.
        assert!(!heard.is_recent(now + Duration::from_secs(8 * 3600)));
        assert!(!heard.is_recent(now - Duration::from_secs(1)));
    }
}
