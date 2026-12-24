//! HTTP clients that follow the same rules as [`Conn`](crate::Conn), and helpers around them.
//!
//! All of them share the TLS configuration and the proxy, speak HTTPS only, except to servers on
//! this machine, keep no cookies and send no referrer. [`NetContext`] has one for
//! each purpose:
//!
//! | | for | redirects | certificate exceptions | silence |
//! |---|---|---|---|---|
//! | `http` | Graph, OAuth, Autodiscover | within one origin | no | `io_timeout` |
//! | `http_transfer` | the same with large uploads | within one origin | no | no limit |
//! | `http_account` | JMAP, EWS | within one origin | yes | `io_timeout` |
//! | `http_account_transfer` | the same with large uploads or event streams | within one origin | yes | no limit |
//! | `probe` | looking for settings, `GET` only | to any server | no | `io_timeout` |
//! | `fetch_public`, `unsubscribe` | addresses found in messages | public internet; none for `POST` | no | a minute in all |
//!
//! A request is never repeated once any of it may have reached the server, so a message handed over
//! this way is not sent twice.

use crate::{
    context::NetContext,
    dial::{KEEPALIVE_IDLE, KEEPALIVE_INTERVAL, KEEPALIVE_PROBES},
    host::{Host, is_global, is_loopback},
    proxy::Proxy,
    tls::{EXPECTED, Endpoint, Expected, Tls, broken, handshake_error},
};
use bytes::{Bytes, BytesMut};
use pr_types::{Error, Result, api::ProxyKind};
use reqwest::{
    Client, Response, StatusCode, Url,
    dns::{Addrs, Name, Resolve, Resolving},
    header::{CONTENT_TYPE, HeaderMap, LOCATION, RETRY_AFTER},
    redirect::{Action, Attempt, Policy},
};
use rustls::ClientConfig;
use secrecy::ExposeSecret;
use serde::de::DeserializeOwned;
use std::{
    cell::Cell,
    error::Error as StdError,
    fmt, io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{Arc, PoisonError, RwLock, RwLockReadGuard},
    task::{Context, Poll},
    time::{Duration, SystemTime},
};
use tokio::{
    io::{AsyncWrite, AsyncWriteExt},
    time::timeout,
};
use tower_layer::Layer;
use tower_service::Service;
use zeroize::Zeroizing;

const MAX_REDIRECTS: usize = 5;
/// A `Retry-After` beyond this says more about the server than about when to try again.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(24 * 60 * 60);
/// Unused connections that are kept for the next request. One is enough for HTTP/2.
const IDLE_PER_HOST: usize = 2;
const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
/// The pictures of one message come at once, and nobody returns to their servers soon.
const PUBLIC_IDLE_TIMEOUT: Duration = Duration::from_secs(10);
/// How a dead HTTP/2 connection is noticed while waiting for an event.
const PING_INTERVAL: Duration = Duration::from_secs(45);
const PING_TIMEOUT: Duration = Duration::from_secs(20);
/// For a request to an address found in a message, from the lookup to the last byte.
const PUBLIC_TIMEOUT: Duration = Duration::from_secs(60);

type BoxError = Box<dyn StdError + Send + Sync>;

impl NetContext {
    /// For services that have a name everybody knows: Graph and OAuth. Certificate exceptions do not
    /// apply.
    ///
    /// Redirects are followed within the same origin only. One that leads elsewhere is returned as
    /// it is, so neither the `Authorization` header nor a request body ever reaches another
    /// server; [`redirect_target`] gives the address. The server may stay silent for `io_timeout`,
    /// counted from the start of the request, so uploads that may take longer belong to
    /// [`http_transfer`](Self::http_transfer).
    pub fn http(&self) -> Client {
        self.0.http.pools().strict.clone()
    }

    /// Like [`http`](Self::http) without a limit on silence, for large uploads. Dead connections are
    /// noticed, but a server that merely hangs is not, so set a limit with
    /// `RequestBuilder::timeout`.
    pub fn http_transfer(&self) -> Client {
        self.0.http.pools().strict_transfer.clone()
    }

    /// For the server of an account, JMAP or EWS: like [`http`](Self::http), and the user's
    /// certificate exceptions apply.
    pub fn http_account(&self) -> Client {
        self.0.http.pools().account.clone()
    }

    /// Like [`http_account`](Self::http_account) without a limit on silence, for large uploads and
    /// event streams. Limit the former with `RequestBuilder::timeout`, and the latter with a timeout
    /// around reading each event.
    pub fn http_account_transfer(&self) -> Client {
        self.0.http.pools().account_transfer.clone()
    }

    /// Looks for the settings of an account: a `GET` that follows redirects to any other encrypted
    /// server. `Response::url` tells who answered in the end, whatever the status. Certificate
    /// exceptions do not apply.
    ///
    /// It carries neither credentials nor a body, so nothing is passed on to a server that the first
    /// one chose. For a `POST` that names the user, as Autodiscover wants it, take
    /// [`http`](Self::http) and decide about each [`redirect_target`].
    pub async fn probe(&self, url: &str) -> Result<Response> {
        let mut url = parse(url)?;
        let client = self.http();
        for _ in 0..=MAX_REDIRECTS {
            // Redirects within one origin have been followed when this returns.
            let request = client.get(without_login(url)?);
            let response = request.send().await.map_err(error)?;
            match location(&response) {
                None => return Ok(response),
                Some(next) if next.scheme() == "https" => url = next,
                Some(_) => {
                    return Err(Error::tls_required(
                        "The server redirects to an unencrypted address",
                    ));
                }
            }
        }
        Err(redirects_too_often())
    }

    /// Fetches something at an address that somebody else chose: a picture in a message, or a key
    /// (WKD). At most `limit` bytes, and a minute in all.
    ///
    /// Connects to public addresses only. The check is made on the address that is about to be
    /// connected to, for the first request and after each redirect, so neither a redirect nor a
    /// name that suddenly points elsewhere leads into the local network. Fails with `Invalid`
    /// then. Addresses with `http:` are tried with `https:`, as browsers do for pictures. Nothing
    /// in the request tells who is asking: no cookies, no referrer, no resumed TLS session, a
    /// generic browser name, and user names in the address are left out.
    ///
    /// With a proxy, names are looked up by the proxy. What can be refused here then are numeric
    /// addresses, single words and names below domains such as `.local` and `.internal`, but not a
    /// name in a public domain that the proxy finds in its local network.
    pub async fn fetch_public(&self, url: &str, limit: usize) -> Result<Bytes> {
        let mut url = public_url(parse(url)?)?;
        let client = self.0.http.pools().public.clone();
        let fetch = async {
            for _ in 0..=MAX_REDIRECTS {
                let response = client.get(url).send().await.map_err(error)?;
                match location(&response) {
                    Some(next) => url = public_url(next)?,
                    None => return read_body(check(response)?, limit).await,
                }
            }
            Err(redirects_too_often())
        };
        timeout(self.0.http.public_timeout, fetch)
            .await
            .unwrap_or_else(|_| Err(took_too_long()))
    }

    /// Unsubscribes from a mailing list with one click (RFC 8058). The address has to use `https:`.
    /// Otherwise as [`fetch_public`](Self::fetch_public), except that a redirect is an error, as
    /// the standard demands.
    pub async fn unsubscribe(&self, url: &str) -> Result<()> {
        let url = parse(url)?;
        if url.scheme() == "http" {
            return Err(Error::tls_required(
                "The address for unsubscribing is not encrypted",
            ));
        }
        let client = self.0.http.pools().public.clone();
        let request = client
            .post(public_url(url)?)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body("List-Unsubscribe=One-Click");
        let response = timeout(self.0.http.public_timeout, request.send())
            .await
            .map_err(|_| took_too_long())?;
        check(response.map_err(error)?).map(drop)
    }
}

fn parse(url: &str) -> Result<Url> {
    Url::parse(url).map_err(|_| Error::invalid("This is not a valid address"))
}

fn public_url(mut url: Url) -> Result<Url> {
    let bad = || Error::invalid("This is not the address of a web server");
    if url.scheme() == "http" {
        url.set_scheme("https").map_err(|()| bad())?;
    }
    if url.scheme() == "https" {
        without_login(url)
    } else {
        Err(bad())
    }
}

/// reqwest would make an `Authorization` header out of `user:password@`.
fn without_login(mut url: Url) -> Result<Url> {
    let bad = |()| Error::invalid("This is not the address of a web server");
    url.set_username("").map_err(bad)?;
    url.set_password(None).map_err(bad)?;
    Ok(url)
}

fn took_too_long() -> Error {
    Error::timeout("The server took too long")
}

fn redirects_too_often() -> Error {
    Error::protocol("The server redirects too many times")
}

/// The clients of a context.
pub(crate) struct Clients {
    make: Box<dyn Fn() -> Result<Pools> + Send + Sync>,
    pools: RwLock<Pools>,
    public_timeout: Duration,
}

impl fmt::Debug for Clients {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Clients").finish_non_exhaustive()
    }
}

/// One client for each purpose, with its open connections.
struct Pools {
    strict: Client,
    strict_transfer: Client,
    account: Client,
    account_transfer: Client,
    public: Client,
}

impl Clients {
    pub(crate) fn new(
        tls: &Tls,
        proxy: Option<&Proxy>,
        connect: Duration,
        silence: Duration,
    ) -> Result<Self> {
        Self::with(
            tls,
            proxy,
            connect,
            silence,
            system_lookup(),
            Rules::default(),
        )
    }

    pub(crate) fn with(
        tls: &Tls,
        proxy: Option<&Proxy>,
        connect: Duration,
        silence: Duration,
        lookup: Lookup,
        rules: Rules,
    ) -> Result<Self> {
        let (http, public) = (tls.http.clone(), tls.public.clone());
        let proxy = proxy.cloned();
        let make = move || {
            Pools::new(
                &http,
                &public,
                proxy.as_ref(),
                connect,
                silence,
                &lookup,
                &rules,
            )
        };
        Ok(Self {
            pools: RwLock::new(make()?),
            make: Box::new(make),
            public_timeout: PUBLIC_TIMEOUT,
        })
    }

    fn pools(&self) -> RwLockReadGuard<'_, Pools> {
        self.pools.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// See [`NetContext::forget_connections`]. A request holds on to the client that it was made
    /// with.
    pub(crate) fn renew(&self) {
        match (self.make)() {
            Ok(new) => *self.pools.write().unwrap_or_else(PoisonError::into_inner) = new,
            Err(error) => tracing::warn!(%error, "the old connections stay in use"),
        }
    }
}

impl Pools {
    fn new(
        http: &ClientConfig,
        public: &ClientConfig,
        proxy: Option<&Proxy>,
        connect: Duration,
        silence: Duration,
        lookup: &Lookup,
        rules: &Rules,
    ) -> Result<Self> {
        let client =
            |reach: Reach, redirects: Policy, silence: Option<Duration>| -> Result<Client> {
                let proxy = proxy.map(proxy_url).transpose()?;
                let destination = move |url: &Url| {
                    let to = Endpoint::of(url).map(|endpoint| Destination {
                        encrypted: url.scheme() == "https",
                        proxied: proxy.is_some() && !endpoint.host.is_this_machine(),
                        endpoint,
                    });
                    // What is not a server is refused in any case.
                    let via = proxy
                        .clone()
                        .filter(|_| to.as_ref().is_ok_and(|to| to.proxied));
                    DESTINATION.set(Some(to));
                    via
                };
                let tls = match reach {
                    Reach::Public => public.clone(),
                    _ => http.clone(),
                };
                let mut builder = Client::builder()
                    .tls_backend_preconfigured(tls)
                    .proxy(reqwest::Proxy::custom(destination))
                    .connector_layer(Guard {
                        reach,
                        rules: rules.clone(),
                    })
                    .dns_resolver(Arc::new(Resolver {
                        lookup: lookup.clone(),
                        rules: rules.clone(),
                    }))
                    .redirect(redirects)
                    .referer(false)
                    .user_agent(match reach {
                        Reach::Public => "Mozilla/5.0",
                        _ => concat!("Postrider/", env!("CARGO_PKG_VERSION")),
                    })
                    .connect_timeout(connect)
                    .tcp_keepalive(KEEPALIVE_IDLE)
                    .tcp_keepalive_interval(KEEPALIVE_INTERVAL)
                    .tcp_keepalive_retries(KEEPALIVE_PROBES)
                    .pool_max_idle_per_host(IDLE_PER_HOST)
                    .pool_idle_timeout(match reach {
                        Reach::Public => PUBLIC_IDLE_TIMEOUT,
                        _ => IDLE_TIMEOUT,
                    })
                    .http2_keep_alive_interval(PING_INTERVAL)
                    .http2_keep_alive_timeout(PING_TIMEOUT);
                if let Some(silence) = silence {
                    builder = builder.read_timeout(silence);
                }
                builder
                    .build()
                    .map_err(|_| Error::internal("The HTTP client could not be set up"))
            };
        let within_origin = || Policy::custom(same_origin);
        Ok(Self {
            strict: client(Reach::Strict, within_origin(), Some(silence))?,
            strict_transfer: client(Reach::Strict, within_origin(), None)?,
            account: client(Reach::Account, within_origin(), Some(silence))?,
            account_transfer: client(Reach::Account, within_origin(), None)?,
            public: client(Reach::Public, Policy::none(), Some(silence))?,
        })
    }
}

fn proxy_url(proxy: &Proxy) -> Result<Url> {
    let bad = || Error::invalid("The address of the proxy is not valid");
    let host = match &proxy.host {
        Host::Ip(IpAddr::V6(ip)) => format!("[{ip}]"),
        host => host.to_string(),
    };
    let scheme = match proxy.kind {
        ProxyKind::Http => "http",
        // With the final h the proxy looks up the names.
        ProxyKind::Socks5 => "socks5h",
    };
    let mut url = Url::parse(&format!("{scheme}://{host}:{}", proxy.port)).map_err(|_| bad())?;
    if let Some((username, password)) = &proxy.login {
        // `Url` escapes everything but the percent sign, which it takes for an escape already.
        let password = Zeroizing::new(password.expose_secret().replace('%', "%25"));
        url.set_username(&username.replace('%', "%25"))
            .map_err(|()| bad())?;
        url.set_password(Some(&password)).map_err(|()| bad())?;
    }
    Ok(url)
}

// --- Redirects ---

fn same_origin(attempt: Attempt<'_>) -> Action {
    if attempt
        .previous()
        .first()
        .is_none_or(|first| first.origin() != attempt.url().origin())
    {
        attempt.stop()
    } else if attempt.previous().len() > MAX_REDIRECTS {
        attempt.error(Failure(redirects_too_often()))
    } else {
        attempt.follow()
    }
}

fn location(response: &Response) -> Option<Url> {
    match response.status().as_u16() {
        301 | 302 | 303 | 307 | 308 => {}
        _ => return None,
    }
    let location = response.headers().get(LOCATION)?.to_str().ok()?;
    response.url().join(location).ok()
}

/// Where a redirect that was not followed leads, if that is an encrypted address. Ask the user
/// before sending credentials there.
pub fn redirect_target(response: &Response) -> Option<Url> {
    location(response).filter(|url| url.scheme() == "https")
}

// --- Who may be connected to ---

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reach {
    /// The server of an account: the user's exceptions apply. Unencrypted only on this machine.
    Account,
    /// Any other server, without exceptions. Unencrypted only on this machine.
    Strict,
    /// Encrypted, without exceptions, and on the public internet.
    Public,
}

/// Which of the addresses found for a name may be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Allowed {
    Any,
    Loopback,
    Global,
}

/// Where a new connection is meant to lead.
#[derive(Debug, Clone)]
struct Destination {
    endpoint: Endpoint,
    encrypted: bool,
    /// The proxy makes the connection, so the only name looked up here is its own.
    proxied: bool,
}

impl Endpoint {
    fn of(url: &Url) -> Result<Self> {
        let bad = || Error::invalid("The address names no server");
        Ok(Self {
            host: Host::parse(url.host_str().ok_or_else(bad)?)?,
            port: url.port_or_known_default().ok_or_else(bad)?,
        })
    }
}

thread_local! {
    /// reqwest does not tell a connector layer the destination, but it asks the proxy callback for
    /// each new connection, on the same thread and before it does anything else.
    static DESTINATION: Cell<Option<Result<Destination>>> = const { Cell::new(None) };
}

tokio::task_local! {
    static ALLOWED: Allowed;
}

/// Tests have no public servers, so they declare one of their own to be public.
#[derive(Debug, Clone, Default)]
pub(crate) struct Rules {
    #[cfg(test)]
    counts_as_global: Vec<IpAddr>,
}

impl Rules {
    fn is_global(&self, ip: IpAddr) -> bool {
        #[cfg(test)]
        if self.counts_as_global.contains(&ip) {
            return true;
        }
        is_global(ip)
    }

    fn admit(&self, reach: Reach, to: &Destination) -> Result<Allowed> {
        let host = &to.endpoint.host;
        if !to.encrypted {
            let elsewhere = matches!(host, Host::Ip(ip) if !is_loopback(*ip));
            if reach == Reach::Public || to.proxied || elsewhere {
                return Err(unencrypted(host));
            }
            return Ok(Allowed::Loopback);
        }
        if reach == Reach::Public {
            let private = match host {
                Host::Ip(ip) => !self.is_global(*ip),
                Host::Name(_) => host.is_local_name(),
            };
            if private {
                return Err(not_public(host));
            }
        }
        Ok(match reach {
            Reach::Public if !to.proxied => Allowed::Global,
            _ => Allowed::Any,
        })
    }
}

fn unencrypted(host: &Host) -> Error {
    Error::tls_required(format!("The connection to {host} would not be encrypted"))
}

fn not_public(host: &Host) -> Error {
    Error::invalid(format!("{host} is not on the public internet"))
}

/// Wraps reqwest's connector: refuses connections that are not allowed, tells the certificate
/// verifier which port a connection is for, and turns errors into ours while the server is known.
#[derive(Debug, Clone)]
struct Guard {
    reach: Reach,
    rules: Rules,
}

impl<S> Layer<S> for Guard {
    type Service = Guarded<S>;

    fn layer(&self, inner: S) -> Self::Service {
        Guarded {
            inner,
            guard: self.clone(),
        }
    }
}

#[derive(Debug, Clone)]
struct Guarded<S> {
    inner: S,
    guard: Guard,
}

impl<S, R> Service<R> for Guarded<S>
where
    S: Service<R>,
    S::Error: Into<BoxError>,
    S::Response: 'static,
    S::Future: Send + 'static,
{
    type Response = S::Response;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<S::Response, BoxError>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), BoxError>> {
        self.inner.poll_ready(cx).map_err(Into::into)
    }

    fn call(&mut self, request: R) -> Self::Future {
        DESTINATION.set(None);
        let connecting = self.inner.call(request);
        let admitted = DESTINATION
            .take()
            .unwrap_or_else(|| Err(Error::internal("The destination of a request is unknown")))
            .and_then(|to| Ok((self.guard.rules.admit(self.guard.reach, &to)?, to)));
        match admitted {
            // `connecting` is dropped without having been polled, so nothing has happened yet.
            Err(e) => Box::pin(async move { Err(Failure(e).into()) }),
            Ok((allowed, to)) => {
                let account = self.guard.reach == Reach::Account;
                let expected = Expected {
                    endpoint: to.endpoint.clone(),
                    account,
                };
                let connecting = async move {
                    connecting
                        .await
                        .map_err(|e| Failure(connect_error(&*e.into(), &to)).into())
                };
                Box::pin(EXPECTED.scope(expected, ALLOWED.scope(allowed, connecting)))
            }
        }
    }
}

pub(crate) type Lookup =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Vec<SocketAddr>> + Send>> + Send + Sync>;

fn system_lookup() -> Lookup {
    Arc::new(|name| {
        Box::pin(async move {
            // The port is filled in by the connector.
            tokio::net::lookup_host((name, 0))
                .await
                .map(Iterator::collect)
                .unwrap_or_default()
        })
    })
}

/// Looks up names and drops the addresses the connection may not go to. Address literals do not
/// come through here; [`Rules::admit`] has seen them.
struct Resolver {
    lookup: Lookup,
    rules: Rules,
}

impl Resolve for Resolver {
    fn resolve(&self, name: Name) -> Resolving {
        let allowed = ALLOWED.try_with(|a| *a);
        let rules = self.rules.clone();
        let found = (self.lookup)(name.as_str().to_owned());
        Box::pin(async move {
            let host = Host::parse(name.as_str())?;
            let mut addresses = found.await;
            if addresses.is_empty() {
                let error = Error::network(format!("The address of {host} could not be found"));
                return Err(Failure(error).into());
            }
            let allowed = allowed
                .map_err(|_| Failure(Error::internal("A lookup outside of a connection")))?;
            addresses.retain(|a| match allowed {
                Allowed::Any => true,
                Allowed::Loopback => is_loopback(a.ip()),
                Allowed::Global => rules.is_global(a.ip()),
            });
            if addresses.is_empty() {
                let error = if allowed == Allowed::Loopback {
                    unencrypted(&host)
                } else {
                    not_public(&host)
                };
                return Err(Failure(error).into());
            }
            Ok(Box::new(addresses.into_iter()) as Addrs)
        })
    }
}

// --- Errors ---

/// Carries one of our errors through reqwest to [`error`].
#[derive(Debug)]
struct Failure(Error);

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl StdError for Failure {}

/// An error and everything it wraps. For an `io::Error`, `source` skips the error inside it and
/// goes on with that one's source, so it needs to be opened by hand.
fn causes<'a>(
    e: &'a (dyn StdError + 'static),
) -> impl Iterator<Item = &'a (dyn StdError + 'static)> {
    std::iter::successors(Some(e), |e: &&'a (dyn StdError + 'static)| {
        let e: &'a (dyn StdError + 'static) = *e;
        match e.downcast_ref::<io::Error>().and_then(io::Error::get_ref) {
            Some(inner) => Some(inner),
            None => e.source(),
        }
    })
}

fn find<'a, T: StdError + 'static>(e: &'a (dyn StdError + 'static)) -> Option<&'a T> {
    causes(e).find_map(|cause| cause.downcast_ref())
}

fn connect_error(e: &(dyn StdError + 'static), to: &Destination) -> Error {
    let host = &to.endpoint.host;
    if let Some(Failure(error)) = find(e) {
        return error.clone();
    }
    if let Some(tls) = find(e) {
        return handshake_error(tls, &to.endpoint);
    }
    if to.proxied {
        return proxy_error(e, host);
    }
    // The innermost one is the most precise.
    match causes(e)
        .filter_map(|cause| cause.downcast_ref::<io::Error>())
        .last()
        .map(io::Error::kind)
    {
        Some(io::ErrorKind::ConnectionRefused) => {
            Error::network(format!("{host} refused the connection"))
        }
        Some(io::ErrorKind::TimedOut) => Error::timeout(format!("{host} did not answer")),
        Some(io::ErrorKind::UnexpectedEof) => Error::network(format!(
            "{host} closed the connection while encryption was being set up"
        )),
        _ => Error::network(format!("Could not connect to {host}")),
    }
}

/// Why there is no connection through the proxy. The library only has words for it, no kinds, and says
/// in front of them which part of it speaks ("SOCKS error: …"). The texts are those for line protocols,
/// see `proxy.rs`.
fn proxy_error(e: &(dyn StdError + 'static), host: &Host) -> Error {
    let reason = causes(e).last().map(ToString::to_string);
    let reason = reason.unwrap_or_default();
    let error = match reason.rsplit(": ").next().unwrap_or_default() {
        "proxy authorization required"
        | "credentials not accepted"
        | "server does not support user/pass authentication" => {
            Error::network("The proxy did not accept the user name or password")
        }
        _ => Error::network(format!("{host} could not be reached through the proxy")),
    };
    error.with_detail(reason)
}

/// Translates an error of reqwest. The result names the server but never the address, which may
/// contain tokens.
pub fn error(e: reqwest::Error) -> Error {
    if let Some(Failure(error)) = find(&e) {
        return error.clone();
    }
    let host = e.url().and_then(Url::host_str).unwrap_or("The server");
    if e.is_timeout() {
        Error::timeout(format!("{host} did not answer in time"))
    } else if e.is_builder() {
        Error::invalid("The address or the content of the request is not valid")
    } else if e.is_connect() {
        Error::network(format!("Could not connect to {host}"))
    } else if let Some(tls) = find(&e) {
        broken(tls, host)
    } else {
        // Damaged compression is the server's mistake. Everything else is a broken connection.
        let damaged = (e.is_body() || e.is_decode())
            && causes(&e)
                .filter_map(|cause| cause.downcast_ref::<io::Error>())
                .any(|io| {
                    matches!(
                        io.kind(),
                        io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput
                    )
                });
        if damaged {
            Error::protocol(format!("{host} sent a damaged response"))
        } else {
            Error::network(format!("The connection to {host} broke"))
        }
    }
}

/// True if the request cannot have reached the server, so that sending it again cannot do
/// anything twice. For everything else that fails after a message was handed over, the outcome is
/// [`Uncertain`](pr_types::ErrorKind::Uncertain).
pub fn was_not_sent(e: &reqwest::Error) -> bool {
    e.is_connect() || e.is_builder()
}

/// Passes on a response with a success status and turns any other into an error.
pub fn check(response: Response) -> Result<Response> {
    if response.status().is_success() {
        Ok(response)
    } else {
        Err(status_error(response.status(), response.headers()))
    }
}

/// The error for a status that is not a success. Protocols that explain themselves in the body can
/// refine it.
pub fn status_error(status: StatusCode, headers: &HeaderMap) -> Error {
    let wait = retry_after(headers);
    let said = format!("The server answered {status}");
    let error = match status.as_u16() {
        401 => Error::auth("The server did not accept the sign-in"),
        402 | 403 | 451 => Error::permission(said),
        404 | 410 => Error::not_found(said),
        408 => Error::timeout(said),
        409 | 412 => Error::conflict(said),
        413 | 507 => Error::quota(said),
        429 => Error::rate_limited("The server asks to slow down"),
        503 if wait.is_some() => Error::rate_limited("The server is busy"),
        405 | 406 | 415 | 501 | 505 => Error::unsupported(said),
        // A passing condition of the server or something in front of it.
        500..=599 => Error::network(said),
        300..=399 => Error::protocol("The server redirects to another server"),
        _ => Error::protocol(said),
    };
    match wait {
        Some(wait) if error.is_transient() => error.with_retry_after(wait),
        _ => error,
    }
}

/// The `Retry-After` header, in seconds or as a date, limited to one day.
pub fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    let wait = if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        // Only digits, so what does not fit is a very large number.
        Duration::from_secs(value.parse().unwrap_or(u64::MAX))
    } else {
        // A date in the past means now.
        httpdate::parse_http_date(value)
            .ok()?
            .duration_since(SystemTime::now())
            .unwrap_or_default()
    };
    Some(wait.min(MAX_RETRY_AFTER))
}

/// Collects a body of at most `limit` bytes, counted after decompression.
pub async fn read_body(mut response: Response, limit: usize) -> Result<Bytes> {
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(too_large(limit as u64));
    }
    let mut body = BytesMut::new();
    while let Some(chunk) = response.chunk().await.map_err(error)? {
        if chunk.len() > limit.saturating_sub(body.len()) {
            return Err(too_large(limit as u64));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body.freeze())
}

/// Reads a body of at most `limit` bytes as JSON. An error gives the position, never the content.
pub async fn read_json<T: DeserializeOwned>(response: Response, limit: usize) -> Result<T> {
    Ok(serde_json::from_slice(&read_body(response, limit).await?)?)
}

/// Streams a body of at most `limit` bytes to `out`, without flushing it, and returns its length.
/// After an error a part of it may be there.
pub async fn copy_body(
    mut response: Response,
    out: &mut (dyn AsyncWrite + Send + Unpin),
    limit: u64,
) -> Result<u64> {
    let mut left = limit;
    while let Some(chunk) = response.chunk().await.map_err(error)? {
        let Some(rest) = left.checked_sub(chunk.len() as u64) else {
            return Err(too_large(limit));
        };
        left = rest;
        out.write_all(&chunk)
            .await
            .map_err(|e| Error::storage(format!("The data could not be saved: {}", e.kind())))?;
    }
    Ok(limit.saturating_sub(left))
}

fn too_large(limit: u64) -> Error {
    Error::protocol(format!(
        "The server sent more than the {limit} bytes expected"
    ))
}

#[cfg(test)]
mod tests;
