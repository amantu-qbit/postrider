//! One connection and one request over it.

use super::body::Reader;
use super::head::MAX_HEAD;
use super::moment::Moment;
use super::request::Encoder;
use super::{Body, Endpoint, Head, Request};
use pr_net::Conn;
use pr_types::{Error, Result};
use std::time::Duration;
use zeroize::Zeroizing;

/// After a broken upload the server's reason may still arrive.
const LAST_WORDS: Duration = Duration::from_secs(5);
/// How long a sign of life lasts.
const PROOF: Duration = Duration::from_secs(2);

/// A connection, with what is known about the client on it.
pub(crate) struct Wire {
    pub(super) conn: Conn,
    /// NTLM has succeeded, so requests need no authorization.
    pub signed_in: bool,
    /// Another request has shown that this is so.
    pub stays_signed_in: bool,
    /// Has carried a request to the end of its answer, and may have been closed since.
    pub used: bool,
    /// There was an answer to something, if only that signing in is necessary.
    pub tried: bool,
    /// The last sign of life.
    pub(super) heard: Moment,
}

/// What is left of a connection after an answer that nobody wants to read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rest {
    /// The next request can go over it.
    Open,
    /// The server closes it in good order.
    Closed,
    /// The answer did not arrive completely.
    Broken,
}

/// A request that got no answer.
#[derive(Debug)]
pub(crate) struct Failed {
    pub error: Error,
    /// The whole request had left. The server may have acted on it.
    pub sent: bool,
    /// Not a single byte came back.
    pub silent: bool,
}

impl From<Failed> for Error {
    fn from(failed: Failed) -> Self {
        failed.error
    }
}

impl Wire {
    pub(super) fn new(conn: Conn) -> Self {
        Self {
            conn,
            signed_in: false,
            stays_signed_in: false,
            used: false,
            tried: false,
            heard: Moment::now(),
        }
    }

    /// Whether the connection has shown a moment ago that it works. One that has not may be dead
    /// without anybody noticing, as after a sleep of the computer or in another network.
    pub fn is_proven(&self) -> bool {
        self.heard.elapsed() < PROOF
    }

    /// False if the server has closed the connection, or says something without being asked.
    pub(super) async fn is_alive(&mut self) -> bool {
        self.conn.buffer().is_empty()
            && self
                .conn
                .fill_within(MAX_HEAD, Duration::ZERO)
                .await
                .is_err_and(|e| e.kind == pr_types::ErrorKind::Timeout)
    }

    /// Sends a request and waits for the head of the response.
    ///
    /// The last piece of the body goes out separately. Until then the server has an unfinished
    /// XML document, on which it cannot act.
    pub async fn exchange(
        &mut self,
        endpoint: &Endpoint,
        request: &Request<'_>,
        authorization: Option<&str>,
        cookies: Option<&str>,
    ) -> Result<Head, Failed> {
        let mut sent = false;
        let failure = match self
            .send(endpoint, request, authorization, cookies, &mut sent)
            .await
        {
            Ok(()) => match self.read_head(request.patience).await {
                Ok(head) => {
                    self.tried = true;
                    self.heard = Moment::now();
                    return Ok(head);
                }
                Err(e) => e,
            },
            Err(e) => match self.read_head(LAST_WORDS).await {
                Ok(head) => return Ok(head),
                Err(_) => e,
            },
        };
        Err(Failed {
            error: failure,
            sent,
            silent: self.conn.buffer().is_empty(),
        })
    }

    /// Reads the body that belongs to `head` and forgets it.
    pub async fn skip(&mut self, head: &Head) -> Rest {
        let complete = match Reader::new(head, LAST_WORDS) {
            Ok(mut reader) => reader.skip(&mut self.conn).await,
            Err(_) => false,
        };
        match complete {
            false => Rest::Broken,
            true if head.keeps_open() => Rest::Open,
            true => Rest::Closed,
        }
    }

    async fn send(
        &mut self,
        endpoint: &Endpoint,
        request: &Request<'_>,
        authorization: Option<&str>,
        cookies: Option<&str>,
        sent: &mut bool,
    ) -> Result<()> {
        let head = Zeroizing::new(request.head(endpoint, authorization, cookies)?);
        match &request.body {
            Body::Text(text) => {
                // From here on some of it may arrive, and nobody can say how much.
                *sent = true;
                self.conn.send_secret(&[head.as_bytes(), text]).await
            }
            Body::Message {
                before,
                message,
                after,
            } => {
                let mut message = Encoder::open(*message).await?;
                self.conn.send_secret(&[head.as_bytes()]).await?;
                self.conn.write(before).await?;
                while let Some(piece) = message.next().await? {
                    self.conn.write(piece.as_bytes()).await?;
                }
                self.conn.flush().await?;
                *sent = true;
                self.conn.send(after).await
            }
        }
    }

    /// The first head that is not just a sign of life.
    async fn read_head(&mut self, patience: Duration) -> Result<Head> {
        // One for "continue" and one to spare.
        for _ in 0..3 {
            let (head, length) = loop {
                if let Some(found) = Head::parse(self.conn.buffer())? {
                    break found;
                }
                self.conn.fill_within(MAX_HEAD, patience).await?;
            };
            self.conn.consume(length);
            if !(100..200).contains(&head.status) {
                return Ok(head);
            }
        }
        Err(Error::protocol("The server did not answer with HTTP"))
    }
}
