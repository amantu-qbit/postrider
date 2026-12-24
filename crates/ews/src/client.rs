//! Sends requests: finds a connection, signs in on it, and deals with everything that can go wrong
//! before there is an answer in XML.

use crate::auth::{Account, Attempt, Challenge, Key, Negotiate, Offers, Password, Scheme};
use crate::auth::{Fresh, Identity, binding_token};
use crate::http::{Body, Endpoint, Failed, Head, Lane, Lease, Pool, Request, Response, Rest};
use pr_net::NetContext;
use pr_types::{CredentialSource, Error, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

const MAX_REDIRECTS: u8 = 3;
/// New connections for one request, because the server closed the old one between two steps.
const MAX_RECONNECTS: u8 = 3;
/// Times NTLM signs in for one request: once, and once more if a connection that was signed in no
/// longer is.
const MAX_HANDSHAKES: u8 = 2;
/// How long a connection that was idle may take to answer something small, before another one is
/// used.
const SIGN_OF_LIFE: Duration = Duration::from_secs(10);

/// The way to one Exchange server under one account.
pub(crate) struct Client {
    pool: Arc<Pool>,
    account: Account,
    /// Follows redirects within the server. An address that makes no sense is reported by the first
    /// request.
    endpoint: Mutex<Result<Endpoint>>,
    /// See [`forgets`](Self::forgets).
    forgets: AtomicBool,
    /// See [`end_point_hash`](Self::end_point_hash).
    #[cfg(any(test, feature = "mock"))]
    pub(crate) known_end_point: Mutex<Option<Vec<u8>>>,
}

/// What happened to a request on one connection.
enum Step {
    Answer(Head),
    /// Nothing was done, and this connection is of no use any more. Go on with another one. If no
    /// other is better, this is what is wrong.
    Reconnect(Error),
}

#[derive(Default)]
struct Tries {
    redirects: u8,
    reconnects: u8,
    handshakes: u8,
    token_renewed: bool,
    connection_renewed: bool,
    /// The ping was answered, so name and password are right.
    pinged: bool,
}

impl Client {
    pub fn new(
        net: NetContext,
        address: &str,
        username: String,
        source: Arc<dyn CredentialSource>,
    ) -> Self {
        Self {
            pool: Pool::new(net),
            account: Account::new(username, source),
            endpoint: Mutex::new(Endpoint::parse(address)),
            forgets: AtomicBool::new(false),
            #[cfg(any(test, feature = "mock"))]
            known_end_point: Mutex::default(),
        }
    }

    /// As the user entered it.
    pub fn username(&self) -> &str {
        self.account.username()
    }

    /// The way of signing in that works, for the diagnostics page.
    pub fn sign_in(&self) -> Option<&'static str> {
        self.account.scheme().map(|scheme| match scheme {
            Scheme::Ntlm => "NTLM",
            Scheme::Basic => "Basic",
        })
    }

    pub fn pool(&self) -> &Pool {
        &self.pool
    }

    /// Sends a request and returns the response, whose body is XML.
    ///
    /// `ping` is a small request that changes nothing. It goes ahead of a message on a connection
    /// that is not known to be signed in and alive: megabytes are not to be sent in vain, and what
    /// becomes of a message on a dead connection nobody can tell.
    pub async fn send(
        &self,
        lane: Lane,
        request: &Request<'_>,
        ping: &Request<'static>,
    ) -> Result<Response, Failed> {
        let mut tries = Tries::default();
        loop {
            let endpoint = self.endpoint().map_err(not_sent)?;
            let fresh = tries.connection_renewed || tries.reconnects > 0;
            let mut lease = self
                .pool
                .lease(lane, &endpoint, fresh)
                .await
                .map_err(not_sent)?;
            let used = lease.wire().used;

            let mut outcome = Ok(None);
            if matches!(request.body, Body::Message { .. }) && !self.is_ready(&lease, &tries) {
                outcome = self.check(&mut lease, &endpoint, ping, &mut tries).await;
            }
            let outcome = match outcome {
                Ok(None) => {
                    self.signed(&mut lease, &endpoint, request, &mut tries)
                        .await
                }
                Ok(Some(step)) => Ok(step),
                Err(failed) => Err(Failed {
                    sent: false,
                    ..failed
                }),
            };
            let head = match outcome {
                Ok(Step::Answer(head)) => head,
                Ok(Step::Reconnect(error)) => {
                    tries.reconnects += 1;
                    if tries.reconnects > MAX_RECONNECTS {
                        return Err(not_sent(error));
                    }
                    continue;
                }
                // An idle connection may be closed at any moment, also between looking and sending.
                Err(failed)
                    if used
                        && failed.silent
                        && !tries.connection_renewed
                        && (request.repeatable || !failed.sent) =>
                {
                    tries.connection_renewed = true;
                    continue;
                }
                Err(failed) => return Err(failed),
            };
            if let 301 | 302 | 303 | 307 | 308 = head.status {
                tries.redirects += 1;
                self.follow(&endpoint, &head, tries.redirects)
                    .map_err(refused)?;
                continue;
            }
            let is_xml = head
                .get("content-type")
                .is_some_and(|kind| kind.contains("xml"));
            // Exchange explains errors in XML, with status 500.
            if is_xml && (head.status == 200 || head.status >= 400) {
                return Response::new(head, lease, request.patience).map_err(refused);
            }
            // A server that has lost track of where a request begins, because of the one before it,
            // finds nothing that it could act on.
            if head.status == 400 && used && !tries.connection_renewed {
                tries.connection_renewed = true;
                continue;
            }
            let is_large = matches!(request.body, Body::Message { .. });
            return Err(match head.status {
                // This is how the web server says that a request is too long. The address is right,
                // or signing in would have failed already.
                404 if is_large => refused(Error::quota(
                    "The message is larger than the server accepts",
                )),
                // Something on the way did not hear from Exchange what became of the request.
                500 | 502 | 504 => Failed {
                    error: status_error(&head),
                    sent: true,
                    silent: false,
                },
                _ => refused(status_error(&head)),
            });
        }
    }

    /// Whether a message can go over this connection without a ping.
    fn is_ready(&self, lease: &Lease, tries: &Tries) -> bool {
        let wire = lease.wire();
        let is_signed_in = match self.account.scheme() {
            Some(Scheme::Ntlm) => wire.signed_in,
            // That is one matter for all connections.
            _ => wire.used || tries.pinged,
        };
        // Where every request has to sign in, the first step of that does what a ping would do.
        self.forgets() || (is_signed_in && wire.is_proven())
    }

    /// The server wants every request to sign in with NTLM, not just every connection. That is a
    /// setting of IIS.
    fn forgets(&self) -> bool {
        self.forgets.load(Ordering::Relaxed)
    }

    /// Sends the ping. Returns the outcome if the message cannot follow on this connection.
    async fn check(
        &self,
        lease: &mut Lease,
        endpoint: &Endpoint,
        ping: &Request<'static>,
        tries: &mut Tries,
    ) -> Result<Option<Step>, Failed> {
        let mut ping = ping.clone();
        if lease.wire().used {
            ping.patience = SIGN_OF_LIFE;
        }
        let head = match self.signed(lease, endpoint, &ping, tries).await? {
            Step::Answer(head) if head.status == 200 => head,
            other => return Ok(Some(other)),
        };
        tries.pinged = true;
        Ok(match lease.wire_mut().skip(&head).await {
            Rest::Open => None,
            rest => Some(Step::Reconnect(ended(rest))),
        })
    }

    /// Sends one request over this connection and signs in as far as necessary.
    async fn signed(
        &self,
        lease: &mut Lease,
        endpoint: &Endpoint,
        request: &Request<'_>,
        tries: &mut Tries,
    ) -> Result<Step, Failed> {
        match self.account.key().await.map_err(not_sent)? {
            Key::Token(field) => {
                let head = self
                    .exchange(lease, endpoint, request, Some(&field))
                    .await?;
                if head.status != 401 {
                    return Ok(Step::Answer(head));
                }
                // It may have expired a moment ago. The source gets another one.
                self.account.discard_token().await;
                let error = Error::auth("The server did not accept the sign-in");
                if tries.token_renewed {
                    return Err(refused(error));
                }
                tries.token_renewed = true;
                Ok(Step::Reconnect(error))
            }
            Key::Password(password) => {
                if lease.wire().signed_in && !self.forgets() {
                    let head = self.exchange(lease, endpoint, request, None).await?;
                    if head.status != 401 {
                        lease.wire_mut().stays_signed_in = true;
                        return Ok(Step::Answer(head));
                    }
                    if !lease.wire().stays_signed_in {
                        self.forgets.store(true, Ordering::Relaxed);
                    }
                    lease.wire_mut().signed_in = false;
                    let rest = lease.wire_mut().skip(&head).await;
                    if rest != Rest::Open {
                        return Ok(Step::Reconnect(ended(rest)));
                    }
                }
                let attempt = self.account.attempt(&password).await.map_err(not_sent)?;
                // Every request over Basic is one of its own, and a refusal ends the matter.
                if self.account.scheme() == Some(Scheme::Basic) {
                    let head = self
                        .basic(lease, endpoint, request, &password, attempt)
                        .await?;
                    return Ok(Step::Answer(head));
                }
                if tries.handshakes >= MAX_HANDSHAKES {
                    return Err(not_sent(Error::protocol(
                        "The server asks to sign in again and again",
                    )));
                }
                let step = self
                    .ntlm(lease, endpoint, request, &password, attempt)
                    .await?;
                tries.handshakes += u8::from(matches!(step, Step::Answer(_)));
                Ok(step)
            }
        }
    }

    async fn basic(
        &self,
        lease: &mut Lease,
        endpoint: &Endpoint,
        request: &Request<'_>,
        password: &Password,
        attempt: Attempt<'_>,
    ) -> Result<Head, Failed> {
        let field = self.account.basic(password);
        let head = self
            .exchange(lease, endpoint, request, Some(&field))
            .await?;
        if head.status == 401 {
            return Err(refused(attempt.refused().await));
        }
        attempt.succeeded();
        Ok(head)
    }

    /// NTLM, or whatever the server offers when it is asked for NTLM.
    async fn ntlm(
        &self,
        lease: &mut Lease,
        endpoint: &Endpoint,
        request: &Request<'_>,
        password: &Password,
        attempt: Attempt<'_>,
    ) -> Result<Step, Failed> {
        let is_new = !lease.wire().tried;
        // The first message holds nothing secret, so it doubles as the question what is offered.
        let negotiate = Negotiate::new();
        let field = negotiate.field();
        let mut question = request.empty();
        if lease.wire().used {
            question.patience = SIGN_OF_LIFE;
        }
        let head = self
            .exchange(lease, endpoint, &question, Some(&field))
            .await
            .map_err(|failed| Failed {
                sent: false,
                ..failed
            })?;
        match head.status {
            401 => {}
            200 | 400 | 411 | 415 | 500 => {
                return Err(refused(Error::protocol(
                    "The server does not ask to sign in",
                )));
            }
            // Not found, not allowed, elsewhere: the real request would hear the same.
            _ => return Ok(Step::Answer(head)),
        }
        let offers = Offers::parse(head.all("www-authenticate"));
        let rest = lease.wire_mut().skip(&head).await;
        match offers.ntlm {
            Some(Some(message)) if rest == Rest::Open => {
                let challenge = Challenge::parse(&message).map_err(refused)?;
                let identity = Identity {
                    username: self.account.username(),
                    password: password.expose(),
                    host: &endpoint.host,
                    binding: self.end_point_hash(lease).as_deref().map(binding_token),
                };
                let field = negotiate.answer(&challenge, &identity, &Fresh::new());
                let head = self
                    .exchange(lease, endpoint, request, Some(&field))
                    .await?;
                if head.status == 401 {
                    return Err(refused(attempt.refused().await));
                }
                attempt.succeeded();
                self.account.remember_scheme(Scheme::Ntlm);
                lease.wire_mut().signed_in = true;
                Ok(Step::Answer(head))
            }
            // An accident on the way says nothing about NTLM.
            Some(_) if rest == Rest::Broken => Ok(Step::Reconnect(ended(rest))),
            _ if offers.basic => {
                self.account.remember_scheme(Scheme::Basic);
                if rest != Rest::Open {
                    return Ok(Step::Reconnect(ended(rest)));
                }
                self.basic(lease, endpoint, request, password, attempt)
                    .await
                    .map(Step::Answer)
            }
            // Some servers end every connection after a number of requests, wherever they are.
            Some(_) if !is_new => Ok(Step::Reconnect(ended(rest))),
            Some(_) => Err(refused(Error::unsupported(
                "Signing in with NTLM fails because something on the way closes the connection",
            ))),
            None if offers.negotiate => Err(refused(Error::unsupported(
                "The server accepts only Kerberos (Negotiate), which is not supported",
            ))),
            None if offers.bearer => Err(refused(Error::auth(
                "The server accepts only sign-ins through a web page, not a password",
            ))),
            None => Err(refused(Error::unsupported(
                "The server offers no supported way to sign in",
            ))),
        }
    }

    /// The hash of the server's certificate for the channel binding, if it is known for certain.
    ///
    /// The hash function depends on how the certificate was signed. The network layer tells the
    /// SHA-256 of the certificate but not its signature algorithm, so there is nothing to give yet.
    fn end_point_hash(&self, _lease: &Lease) -> Option<Vec<u8>> {
        #[cfg(any(test, feature = "mock"))]
        return self
            .known_end_point
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        #[cfg(not(any(test, feature = "mock")))]
        None
    }

    async fn exchange(
        &self,
        lease: &mut Lease,
        endpoint: &Endpoint,
        request: &Request<'_>,
        authorization: Option<&str>,
    ) -> Result<Head, Failed> {
        let cookies = self.pool.cookie_header();
        let wire = lease.wire_mut();
        let head = wire
            .exchange(endpoint, request, authorization, cookies.as_deref())
            .await?;
        self.pool.remember_cookies(head.all("set-cookie"));
        Ok(head)
    }

    fn endpoint(&self) -> Result<Endpoint> {
        self.endpoint
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn follow(&self, endpoint: &Endpoint, head: &Head, redirects: u8) -> Result<()> {
        let next = head
            .get("location")
            .and_then(|location| endpoint.redirected(location));
        let next = next.filter(|_| redirects <= MAX_REDIRECTS).ok_or_else(|| {
            Error::protocol("The server redirects to an address that is not its own")
        })?;
        *self.endpoint.lock().unwrap_or_else(PoisonError::into_inner) = Ok(next);
        Ok(())
    }
}

/// The error for a response that is not XML.
fn status_error(head: &Head) -> Error {
    let wait = head.retry_after();
    let error = match head.status {
        401 => Error::auth("The server did not accept the sign-in"),
        403 => Error::permission("This account may not use Exchange Web Services"),
        404 | 405 | 410 => Error::unsupported("There are no Exchange Web Services at this address"),
        408 => Error::timeout("The server gave up waiting"),
        413 => Error::quota("The message is larger than the server accepts"),
        429 => Error::rate_limited("The server asks to slow down"),
        503 if wait.is_some() => Error::rate_limited("The server is busy"),
        500..=599 => Error::network(format!("The server is not available ({})", head.status)),
        200..=399 => Error::unsupported("The answer did not come from Exchange Web Services"),
        status => Error::protocol(format!("The server refused the request ({status})")),
    };
    match wait {
        Some(wait) if error.is_transient() => error.with_retry_after(wait),
        _ => error,
    }
}

/// Why another connection is necessary.
fn ended(rest: Rest) -> Error {
    match rest {
        Rest::Broken => Error::network("The connection breaks off while signing in"),
        _ => Error::protocol("The server closes the connection while signing in"),
    }
}

/// An error from before the request left.
fn not_sent(error: Error) -> Failed {
    Failed {
        error,
        sent: false,
        silent: false,
    }
}

/// The server's answer was a refusal, so it did nothing.
fn refused(error: Error) -> Failed {
    not_sent(error)
}

#[cfg(test)]
mod tests {
    use crate::EwsProvider;
    use crate::mock::{EwsServer, PASSWORD, Protection};
    use pr_net::{NetContext, NetOptions};
    use pr_types::{Credential, ErrorKind, MailProvider, StaticCredential};
    use std::sync::Arc;
    use std::time::Duration;

    /// Whether the client gets in if it takes this for the hash of the certificate.
    async fn sign_in(protection: Protection, known: Option<&[u8]>) -> Result<(), ErrorKind> {
        let server = EwsServer::start().await;
        server.user("anna@example.org");
        server.quirks(|q| q.protection = protection);
        let password = StaticCredential(Credential::Password(PASSWORD.into()));
        let provider = EwsProvider::new(
            NetContext::new(NetOptions::default()).unwrap(),
            server.url(),
            "anna".into(),
            Arc::new(password),
        );
        *provider.soap.client.known_end_point.lock().unwrap() = known.map(<[u8]>::to_vec);
        let outcome = MailProvider::verify(&provider).await;
        assert_eq!(server.violations(), [""; 0]);
        outcome.map(|_| ()).map_err(|e| e.kind)
    }

    #[tokio::test]
    async fn connections_do_not_survive_the_sleep_of_the_computer() {
        let server = EwsServer::start().await;
        server.user("anna@example.org");
        let provider = EwsProvider::new(
            NetContext::new(NetOptions::default()).unwrap(),
            server.url(),
            "anna".into(),
            Arc::new(StaticCredential(Credential::Password(PASSWORD.into()))),
        );
        for (minutes, connections) in [(0, 1), (0, 0), (480, 1), (0, 0)] {
            let pool = provider.soap.client.pool();
            pool.sleep(Duration::from_secs(minutes * 60));
            MailProvider::verify(&provider).await.unwrap();
            assert_eq!(server.connections(), connections, "{minutes}");
        }
    }

    #[tokio::test]
    async fn ntlm_names_the_certificate_that_it_sees() {
        let (right, wrong) = ([7; 48], [8; 48]);
        let refused = Err(ErrorKind::Auth);
        let allowed = || Protection::Allowed(right.to_vec());
        let required = || Protection::Required(right.to_vec());
        assert_eq!(sign_in(Protection::Off, None).await, Ok(()));
        assert_eq!(sign_in(Protection::Off, Some(&right)).await, Ok(()));
        assert_eq!(sign_in(allowed(), None).await, Ok(()));
        assert_eq!(sign_in(allowed(), Some(&right)).await, Ok(()));
        assert_eq!(sign_in(required(), Some(&right)).await, Ok(()));
        // Somebody stands between us and the server.
        assert_eq!(sign_in(allowed(), Some(&wrong)).await, refused);
        assert_eq!(sign_in(required(), Some(&wrong)).await, refused);
        // Until the network layer tells the hash, such a server cannot be used.
        assert_eq!(sign_in(required(), None).await, refused);
    }
}
