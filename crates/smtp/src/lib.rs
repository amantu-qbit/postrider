//! Sending mail through an SMTP submission server (RFC 6409).
//!
//! [`SmtpSubmitter`] implements [`MailSubmitter`]. What it promises, in this order:
//!
//! 1. **At most once.** An error other than `Uncertain` means that nobody gets the message.
//!    `Uncertain` means that the connection broke, or that the server became incomprehensible,
//!    after the end of the message had been sent. Nothing is tried again once a server could have
//!    accepted the message.
//! 2. **All or nothing of the message.** It is streamed from its source, and the end is only sent
//!    when the source has turned out to be as long as announced. A server throws away a message
//!    whose end is missing.
//! 3. **No surprises.** What the server cannot do is found out before anything is sent: size,
//!    addresses with special letters, encryption all the way.
//!
//! The message goes out as it is, with two exceptions. Line ends are put right, because servers
//! that disagree about where a line ends can be made to see a second message in the first. Dots at
//! the start of a line are doubled for DATA, and the server takes them away again.
//!
//! | Module | |
//! |---|---|
//! | `session` | greeting, EHLO, STARTTLS, AUTH |
//! | `transaction` | envelope, message, outcome |
//! | `wire` | the message in constant memory |
//! | `order` | addresses in the form for the wire |
//! | `reply`, `extensions`, `refusal` | what the server says and what it means |
//! | `kept` | a connection for the next message |

mod extensions;
mod kept;
mod order;
mod refusal;
mod reply;
mod session;
mod transaction;
mod wire;

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod testing;

use async_trait::async_trait;
use kept::Kept;
use order::Order;
use pr_net::NetContext;
use pr_types::{
    Credential, CredentialSource, Envelope, ErrorKind, MailSubmitter, MessageSource, Result,
    ServerConfig, SubmitCaps, SubmitReceipt,
};
use secrecy::ExposeSecret;
use session::{INTERACTIVE, PATIENT, Session};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use transaction::{Again, Transfer};

/// How long a connection that was kept open may take to answer. If it has died in the meantime,
/// nothing will come, and a new one is quicker than the time RFC 5321 allows.
const KEPT_ANSWER: Duration = Duration::from_secs(10);

/// Sends messages through one server.
///
/// The connection is opened when it is needed and stays open for 15 seconds after a message, so
/// that several in a row need to sign in only once. Submissions may overlap; each has a connection
/// of its own then.
///
/// An empty user name in the configuration means that the server wants no sign-in, as relays in
/// company networks do.
pub struct SmtpSubmitter {
    net: NetContext,
    server: ServerConfig,
    credentials: Arc<dyn CredentialSource>,
    kept: Kept,
    /// A transfer with BDAT failed for no clear reason. DATA is slower and works everywhere.
    avoid_chunks: AtomicBool,
}

impl SmtpSubmitter {
    /// Does not connect yet.
    pub fn new(
        net: NetContext,
        server: ServerConfig,
        credentials: Arc<dyn CredentialSource>,
    ) -> Self {
        Self {
            net,
            server,
            credentials,
            kept: Kept::default(),
            avoid_chunks: AtomicBool::new(false),
        }
    }

    async fn connect(&self, wait: Duration) -> Result<Session> {
        let open = async |credential: Option<&Credential>| {
            Session::open(&self.net, &self.server, credential, wait).await
        };
        if self.server.username.is_empty() {
            return open(None).await;
        }
        let credential = self.credentials.credential().await?;
        let refused = match (open(Some(&credential)).await, &credential) {
            (Err(e), Credential::Bearer(token)) if e.kind == ErrorKind::Auth => (e, token),
            (outcome, _) => return outcome,
        };
        // Tokens expire, and the clocks of the two sides may disagree about when.
        let (error, old) = refused;
        self.credentials.invalidate().await;
        match self.credentials.credential().await? {
            Credential::Bearer(new) if new.expose_secret() == old.expose_secret() => Err(error),
            new => open(Some(&new)).await,
        }
    }
}

#[async_trait]
impl MailSubmitter for SmtpSubmitter {
    /// Signs in, always anew, and says goodbye again if no message follows.
    async fn verify(&self) -> Result<SubmitCaps> {
        let session = self.connect(INTERACTIVE).await?;
        let caps = SubmitCaps {
            max_size: session.extensions.max_size,
            require_tls: session.extensions.require_tls,
        };
        self.kept.put(session);
        Ok(caps)
    }

    /// Sends one message. If the returned future is dropped, nobody can say whether the message was
    /// sent, unless it was dropped before it was first polled.
    async fn submit(
        &self,
        envelope: &Envelope,
        message: &dyn MessageSource,
    ) -> Result<SubmitReceipt> {
        let order = Order::new(envelope)?;
        let session = async {
            match self.kept.take() {
                Some(session) => Ok((session, KEPT_ANSWER)),
                None => Ok((self.connect(PATIENT).await?, PATIENT)),
            }
        };
        let (facts, (mut session, mut wait)) = tokio::try_join!(wire::examine(message), session)?;
        loop {
            let transfer = match self.avoid_chunks.load(Ordering::Relaxed) {
                true => Transfer::Data,
                false => Transfer::Chunks,
            };
            let outcome = session
                .submit(&order, &facts, message, transfer, wait)
                .await;
            let failed = match outcome {
                Ok(receipt) => {
                    if session.is_idle() {
                        self.kept.put(session);
                    }
                    return Ok(receipt);
                }
                Err(failed) => failed,
            };
            let was_kept = wait == KEPT_ANSWER;
            let kind = failed.error.kind;
            match failed.again {
                Again::NewConnection if was_kept => {}
                Again::WithData if transfer == Transfer::Chunks => {
                    self.avoid_chunks.store(true, Ordering::Relaxed);
                }
                again => {
                    let clear = !matches!(
                        kind,
                        ErrorKind::Network
                            | ErrorKind::Timeout
                            | ErrorKind::Protocol
                            | ErrorKind::Uncertain
                    );
                    if clear {
                        tokio::spawn(session.quit());
                    } else if again == Again::No && transfer == Transfer::Chunks {
                        self.avoid_chunks.store(true, Ordering::Relaxed);
                    }
                    return Err(failed.error);
                }
            }
            drop(session);
            (session, wait) = (self.connect(PATIENT).await?, PATIENT);
        }
    }
}
