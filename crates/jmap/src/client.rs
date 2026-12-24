//! Sends requests: signs them, keeps to the limits of the server, and says for each one that fails
//! whether the server may have carried it out nevertheless.

use crate::errors::Problem;
use crate::hosts::belongs_together;
use crate::lanes::{Lanes, Pass, Traffic};
use crate::session::Session;
use crate::wire::{Reply, Request, not_jmap};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::{Bytes, BytesMut};
use pr_net::NetContext;
use pr_types::{Credential, CredentialSource, Error, ErrorKind, Priority, Result};
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue};
use reqwest::{RequestBuilder, Response, StatusCode};
use secrecy::ExposeSecret;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::time::timeout;
use url::Url;
use zeroize::Zeroizing;

/// Largest answer that is read. Whoever asks for messages asks for fewer at once when one is
/// larger, see [`Failure::smaller_may_work`].
const MAX_ANSWER: usize = 32 * 1024 * 1024;
const MAX_SESSION: usize = 4 * 1024 * 1024;
const MAX_PROBLEM: usize = 64 * 1024;
const MAX_REDIRECTS: usize = 5;
/// After a failure to fetch a changed session object, the old one serves for this long.
const KEEP_OLD_SESSION: Duration = Duration::from_secs(60);
/// For a request until the last byte of its answer. The limit on silence does not end one that
/// arrives a byte at a time.
const WHOLE_ANSWER: Duration = Duration::from_secs(300);
/// The same for a request that must not be sent twice. Giving up means not knowing, so there is no
/// limit on silence before that.
const PATIENCE: Duration = Duration::from_secs(180);
/// For the explanation that comes with an error status.
const EXPLAIN_WITHIN: Duration = Duration::from_secs(10);

pub(crate) struct Client {
    pub net: NetContext,
    entered: Result<Url>,
    username: String,
    credentials: Arc<dyn CredentialSource>,
    open: Mutex<Option<Open>>,
    /// Held while the session object is being fetched, so that it is fetched once.
    opening: tokio::sync::Mutex<()>,
}

/// What is known since the session object was read.
#[derive(Clone)]
struct Open {
    session: Arc<Session>,
    lanes: Arc<Lanes>,
    /// An answer named this state of the session object, which is not the one we have. Look again,
    /// but not before the time given.
    newer: Option<(String, Instant)>,
    /// The latest such state for which we have looked. Should the two never agree, one look is
    /// enough.
    looked: String,
}

/// Whether sending a request twice does the same as sending it once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Repeat {
    Harmless,
    Never,
}

/// A request that brought no answer.
#[derive(Debug)]
pub(crate) struct Failure {
    pub error: Error,
    /// The server may have done what was asked.
    pub maybe_done: bool,
    /// A request for less could succeed.
    pub smaller_may_work: bool,
    /// The HTTP status, if it was one.
    pub status: Option<StatusCode>,
    /// The server refused it because too many others are under way.
    pub too_many_at_once: bool,
}

impl From<Failure> for Error {
    fn from(f: Failure) -> Self {
        f.error
    }
}

impl From<Error> for Failure {
    /// For errors before anything was sent.
    fn from(error: Error) -> Self {
        Self {
            error,
            maybe_done: false,
            smaller_may_work: false,
            status: None,
            too_many_at_once: false,
        }
    }
}

impl Failure {
    /// No answer came, or only a part of one.
    pub fn of_connection(e: reqwest::Error) -> Self {
        let maybe_done = !pr_net::http::was_not_sent(&e);
        Self {
            maybe_done,
            ..pr_net::http::error(e).into()
        }
    }

    /// Not an answer of the server that something else failed.
    pub fn is_broken_connection(&self) -> bool {
        self.error.kind == ErrorKind::Network && self.status.is_none()
    }

    /// The answer has an error status. What the server says about it is more precise than that.
    pub async fn of_response(response: Response) -> Self {
        let status = response.status();
        let by_status = pr_net::http::status_error(status, response.headers());
        let is_json = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.to_ascii_lowercase().contains("json"));
        let read = pr_net::http::read_json::<Problem>(response, MAX_PROBLEM);
        let problem = match is_json {
            true => timeout(EXPLAIN_WITHIN, read)
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default(),
            false => Problem::default(),
        };
        let too_many_at_once = problem.too_many_at_once();
        let error = problem.refine(by_status);
        Self {
            smaller_may_work: matches!(status.as_u16(), 413 | 500)
                || error.kind == ErrorKind::Quota,
            // With 503 nothing was done. The others leave it open: a proxy says so when the server
            // behind it has not answered it.
            maybe_done: status.is_server_error() && status != StatusCode::SERVICE_UNAVAILABLE,
            status: Some(status),
            too_many_at_once,
            error,
        }
    }
}

/// The limit on what is under way at once counts all devices of the user together, so it can be
/// reached although we keep to it. That passes quickly.
pub(crate) struct Waits(Duration);

impl Default for Waits {
    fn default() -> Self {
        Self(Duration::from_millis(50))
    }
}

impl Waits {
    /// Waits, longer each time. Returns whether it is worth trying again.
    pub async fn again(&mut self) -> bool {
        if self.0 > Duration::from_secs(2) {
            return false;
        }
        tokio::time::sleep(self.0).await;
        self.0 = self.0.saturating_mul(2);
        true
    }
}

impl Client {
    pub fn new(
        net: NetContext,
        session_url: &str,
        username: String,
        credentials: Arc<dyn CredentialSource>,
    ) -> Self {
        let entered = Url::parse(session_url.trim())
            .ok()
            .filter(|url| matches!(url.scheme(), "https" | "http") && url.host().is_some())
            .map(|mut url| {
                // The sign-in comes from the credential source alone.
                let _ = url.set_username("");
                let _ = url.set_password(None);
                url
            })
            .ok_or_else(|| Error::invalid("The address of the JMAP server is not valid"));
        Self {
            net,
            entered,
            username,
            credentials,
            open: Mutex::new(None),
            opening: tokio::sync::Mutex::new(()),
        }
    }

    /// The host the user entered, for questions about its encryption.
    pub fn host(&self) -> Option<&str> {
        self.entered.as_ref().ok()?.host_str()
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    pub fn current(&self) -> Option<Arc<Session>> {
        self.opened().map(|open| open.session)
    }

    fn opened(&self) -> Option<Open> {
        self.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    // --- The session object ---

    pub async fn session(&self) -> Result<Arc<Session>> {
        Ok(self.open().await?.session)
    }

    async fn open(&self) -> Result<Open> {
        let usable = |open: &Open| {
            open.newer
                .as_ref()
                .is_none_or(|(_, not_before)| Instant::now() < *not_before)
        };
        if let Some(open) = self.opened().filter(usable) {
            return Ok(open);
        }
        let _one = self.opening.lock().await;
        // Somebody else may have done it meanwhile.
        match self.opened() {
            Some(open) if usable(&open) => Ok(open),
            Some(old) => match self
                .look(old.newer.as_ref().map(|(state, _)| state.clone()))
                .await
            {
                Ok(open) => Ok(open),
                Err(e) if e.kind == ErrorKind::Auth => Err(e),
                Err(e) => {
                    tracing::debug!(error = %e, "the session object has changed and could not be fetched");
                    if let Some(open) =
                        &mut *self.open.lock().unwrap_or_else(PoisonError::into_inner)
                        && let Some((_, not_before)) = &mut open.newer
                    {
                        *not_before = Instant::now() + KEEP_OLD_SESSION;
                    }
                    Ok(old)
                }
            },
            None => self.look(None).await,
        }
    }

    /// Fetches the session object, whatever is known already. This is also how a sign-in is checked.
    pub async fn refresh(&self) -> Result<Arc<Session>> {
        let _one = self.opening.lock().await;
        Ok(self.look(None).await?.session)
    }

    async fn look(&self, because: Option<String>) -> Result<Open> {
        let session = Arc::new(self.fetch_session().await?);
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let allowed = (
            session.limits.concurrent_requests,
            session.limits.concurrent_uploads,
        );
        let lanes = match &*open {
            // Whoever waits in a lane goes on waiting in the right one.
            Some(old) if old.lanes.suit(allowed.0, allowed.1) => old.lanes.clone(),
            _ => Arc::new(Lanes::new(allowed.0, allowed.1)),
        };
        let looked =
            because.unwrap_or_else(|| open.as_ref().map(|o| o.looked.clone()).unwrap_or_default());
        let new = Open {
            session,
            lanes,
            newer: None,
            looked,
        };
        *open = Some(new.clone());
        Ok(new)
    }

    async fn fetch_session(&self) -> Result<Session> {
        let entered = self.entered.clone()?;
        let mut url = entered.clone();
        for _ in 0..=MAX_REDIRECTS {
            let get = |url: Url| {
                self.net
                    .http_account()
                    .get(url)
                    .header(ACCEPT, "application/json")
                    .timeout(WHOLE_ANSWER)
            };
            let response =
                self.signed(|| get(url.clone()))
                    .await
                    .map_err(|f| match f.error.kind {
                        // Not `NotFound`, which is about mail.
                        ErrorKind::NotFound => {
                            Error::unsupported("There is no JMAP server at this address")
                        }
                        _ => f.error,
                    })?;
            if response.status().is_success() {
                let base = response.url().clone();
                let body = pr_net::http::read_body(response, MAX_SESSION).await?;
                return Session::read(&body, &base, &entered);
            }
            // Redirects within one origin have been followed already.
            let next = pr_net::http::redirect_target(&response).ok_or_else(|| {
                Error::protocol("The JMAP server redirects to an address that cannot be used")
            })?;
            if !belongs_together(&entered, &next) {
                tracing::warn!(
                    "the JMAP server redirects to a server that does not belong to the account"
                );
                return Err(Error::permission(
                    "The mail server wants the sign-in to be sent to another server, which was refused",
                )
                .with_detail(next.host_str().unwrap_or_default()));
            }
            url = next;
        }
        Err(Error::protocol("The JMAP server redirects too many times"))
    }

    /// Every answer names the state of the session object (RFC 8620, 3.4).
    fn noticed(&self, state: &str) {
        if state.is_empty() {
            return;
        }
        if let Some(open) = &mut *self.open.lock().unwrap_or_else(PoisonError::into_inner)
            && open.session.state != state
            && open.looked != state
            && open.newer.as_ref().is_none_or(|(known, _)| known != state)
        {
            open.newer = Some((state.to_owned(), Instant::now()));
        }
    }

    // --- Requests ---

    /// Sends a request that changes nothing, or nothing more the second time.
    pub async fn send(&self, request: &Request, priority: Priority) -> Result<Reply, Failure> {
        self.request(request, priority, Repeat::Harmless).await
    }

    pub async fn request(
        &self,
        request: &Request,
        priority: Priority,
        repeat: Repeat,
    ) -> Result<Reply, Failure> {
        let limits = &request.session.limits;
        let body = request.body()?;
        if body.len() > limits.request_size {
            let error = Error::quota("The request is larger than the mail server accepts");
            return Err(Failure {
                smaller_may_work: true,
                ..error.into()
            });
        }
        let open = self.open().await?;
        let _pass = open.lanes.enter(Traffic::Request(priority)).await?;
        let begun = tokio::time::Instant::now();
        let mut outcome = self.post(request, body.clone(), repeat).await;
        // A connection that was kept open for the next request is often closed by the server in the
        // moment that request arrives.
        if let Err(f) = &outcome
            && f.is_broken_connection()
            && (repeat == Repeat::Harmless || !f.maybe_done)
        {
            outcome = self.post(request, body, repeat).await;
        }
        match &mut outcome {
            Ok(reply) => self.noticed(&reply.session_state),
            // A slow connection gets there in smaller steps.
            Err(f) => f.smaller_may_work |= begun.elapsed() >= WHOLE_ANSWER,
        }
        outcome
    }

    async fn post(&self, request: &Request, body: Bytes, repeat: Repeat) -> Result<Reply, Failure> {
        let (http, within) = match repeat {
            Repeat::Harmless => (self.net.http_account(), WHOLE_ANSWER),
            // The client that has just done the upload. Its connection has proved to be alive, which
            // is the best protection against not knowing whether a message was sent.
            Repeat::Never => (self.net.http_account_transfer(), PATIENCE),
        };
        let build = || {
            http.post(request.session.api.clone())
                .header(CONTENT_TYPE, "application/json")
                .header(ACCEPT, "application/json")
                .timeout(within)
                .body(body.clone())
        };
        let moved = |said: String| {
            // The session object knows where to.
            self.forget();
            Error::protocol("The mail server no longer answers at the address it gave")
                .with_detail(said)
        };
        match self.signed(build).await {
            Ok(response) if response.status().is_success() => {
                let body = read_answer(response).await?;
                Reply::read(body).map_err(|e| Failure {
                    maybe_done: true,
                    smaller_may_work: true,
                    ..not_jmap(e).into()
                })
            }
            Ok(redirection) => Err(moved(redirection.status().to_string()).into()),
            Err(f) if f.error.kind == ErrorKind::NotFound => Err(Failure {
                error: moved(f.error.message),
                ..f
            }),
            Err(f) => Err(f),
        }
    }

    fn forget(&self) {
        *self.open.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    /// Sends a request with the credential, and once more with another one if it was refused and
    /// there is another. Returns answers with a good status and redirections.
    async fn signed(&self, build: impl Fn() -> RequestBuilder) -> Result<Response, Failure> {
        let mut credential = self.authorization().await?;
        let mut renewed = false;
        let mut waits = Waits::default();
        loop {
            let sent = build()
                .header(AUTHORIZATION, credential.clone())
                .send()
                .await;
            let response = sent.map_err(Failure::of_connection)?;
            if response.status().is_success() || response.status().is_redirection() {
                return Ok(response);
            }
            let refused = Failure::of_response(response).await;
            if refused.status == Some(StatusCode::UNAUTHORIZED) && !renewed {
                renewed = true;
                match self.renew(&credential).await? {
                    Some(another) => credential = another,
                    None => return Err(refused),
                }
            } else if !(refused.too_many_at_once && waits.again().await) {
                return Err(refused);
            }
        }
    }

    /// Another credential after this one was refused, if there is one.
    pub async fn renew(&self, refused: &HeaderValue) -> Result<Option<HeaderValue>> {
        let current = self.authorization().await?;
        // If it is another one by now, somebody else was refused before us and has seen to it.
        // Invalidating once more would throw away the good one.
        if current != *refused {
            return Ok(Some(current));
        }
        self.credentials.invalidate().await;
        let renewed = self.authorization().await?;
        Ok((renewed != *refused).then_some(renewed))
    }

    /// The value of the `Authorization` header.
    pub async fn authorization(&self) -> Result<HeaderValue> {
        let credential = self.credentials.credential().await?;
        // Reserved at once, because a growing string leaves copies behind.
        let value = match &credential {
            Credential::Password(password) => {
                let password = password.expose_secret();
                let mut login = Zeroizing::new(String::with_capacity(
                    self.username
                        .len()
                        .saturating_add(password.len())
                        .saturating_add(1),
                ));
                login.push_str(&self.username);
                login.push(':');
                login.push_str(password);
                let encoded = Zeroizing::new(BASE64.encode(login.as_bytes()));
                joined("Basic ", &encoded)
            }
            Credential::Bearer(token) => joined("Bearer ", token.expose_secret()),
        };
        let mut value = HeaderValue::from_str(&value)
            .map_err(|_| Error::auth("The access token contains characters that cannot be sent"))?;
        value.set_sensitive(true);
        Ok(value)
    }

    // --- Blobs and events ---

    /// Starts a download. The pass belongs to it until its end.
    pub async fn download(&self, blob: &str, priority: Priority) -> Result<(Response, Pass)> {
        let open = self.open().await?;
        let url = open.session.download(blob)?;
        let pass = open.lanes.enter(Traffic::Download(priority)).await?;
        let get = || self.net.http_account().get(url.clone());
        let response = match self.signed(get).await {
            // See `request` about connections that were kept open.
            Err(f) if f.is_broken_connection() => self.signed(get).await,
            other => other,
        }?;
        Ok((pr_net::http::check(response)?, pass))
    }

    /// Whoever uploads something needs this until the end.
    pub async fn upload_pass(&self) -> Result<Pass> {
        self.open().await?.lanes.enter(Traffic::Upload).await
    }

    /// Sends a request that `build` makes, with the credential.
    pub async fn authorized(
        &self,
        build: impl Fn() -> RequestBuilder,
    ) -> Result<Response, Failure> {
        self.signed(build).await
    }
}

fn joined(scheme: &str, secret: &str) -> Zeroizing<String> {
    let mut value = Zeroizing::new(String::with_capacity(
        scheme.len().saturating_add(secret.len()),
    ));
    value.push_str(scheme);
    value.push_str(secret);
    value
}

async fn read_answer(mut response: Response) -> Result<Bytes, Failure> {
    let too_large = || Failure {
        maybe_done: true,
        smaller_may_work: true,
        ..Error::protocol("The answer of the mail server is too large").into()
    };
    if response
        .content_length()
        .is_some_and(|n| n > MAX_ANSWER as u64)
    {
        return Err(too_large());
    }
    let mut body = BytesMut::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if chunk.len() > MAX_ANSWER.saturating_sub(body.len()) => {
                return Err(too_large());
            }
            Ok(Some(chunk)) => body.extend_from_slice(&chunk),
            Ok(None) => return Ok(body.freeze()),
            Err(e) => {
                return Err(Failure {
                    maybe_done: true,
                    ..Failure::of_connection(e)
                });
            }
        }
    }
}
