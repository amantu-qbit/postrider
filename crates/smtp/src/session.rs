//! A connection to the server, from the greeting to the end of the sign-in.

use crate::{
    extensions::Extensions,
    refusal::{Stage, refusal},
    reply::{Reply, nonsense},
};
use pr_net::{Conn, NetContext, Sasl, SaslOptions};
use pr_types::{Credential, Error, ErrorKind, Result, ServerConfig, TlsMode};
use std::time::Duration;
use tokio::time::timeout;
use zeroize::Zeroizing;

/// What we call ourselves in EHLO, where a server expects its client's name or address.
///
/// It ends up in the header of the message, for every recipient to see. The computer's name and
/// its address in the local network are nobody's business, and the address on the internet is
/// something the server knows better than we do. This is a correct address literal, and what
/// Thunderbird uses when it does not know anything better.
const OUR_NAME: &str = "[127.0.0.1]";

/// Longest command line without extensions (RFC 5321, 4.5.3.1.4). An initial response that does
/// not fit has to be sent separately (RFC 4954, 4), and tokens never fit.
const MAX_COMMAND: usize = 512;
/// More than any mechanism takes.
const MAX_CHALLENGES: usize = 10;
/// How long to wait for the reason after the connection broke.
pub(crate) const LAST_WORDS: Duration = Duration::from_secs(2);
const GOODBYE: Duration = Duration::from_secs(5);

/// How long to wait for the answer to a command, as RFC 5321, 4.5.3.2 has it.
pub(crate) const PATIENT: Duration = Duration::from_secs(5 * 60);
/// The same while somebody sits in front of a dialog and waits.
pub(crate) const INTERACTIVE: Duration = Duration::from_secs(30);

pub(crate) struct Session {
    pub conn: Conn,
    pub extensions: Extensions,
    /// The server is in the middle of a message and would take a command for a part of it.
    pub in_message: bool,
}

impl Session {
    /// Connects and signs in. Without a credential, the server is one that wants none.
    pub async fn open(
        net: &NetContext,
        server: &ServerConfig,
        credential: Option<&Credential>,
        wait: Duration,
    ) -> Result<Self> {
        let conn = net.connect(&server.host, server.port, server.tls).await?;
        Self::start(conn, server, credential, wait).await
    }

    pub async fn start(
        conn: Conn,
        server: &ServerConfig,
        credential: Option<&Credential>,
        wait: Duration,
    ) -> Result<Self> {
        let mut session = Self {
            conn,
            extensions: Extensions::default(),
            in_message: false,
        };
        session.greeting(server.tls, wait).await?;
        session.hello(wait).await?;
        if session.conn.needs_start_tls() {
            session.start_tls(&server.host, wait).await?;
        }
        if let Some(credential) = credential {
            session.sign_in(server, credential, wait).await?;
        }
        Ok(session)
    }

    async fn greeting(&mut self, tls: TlsMode, wait: Duration) -> Result<()> {
        let greeting = Reply::read(&mut self.conn, wait).await;
        let greeting = greeting.map_err(|e| match e.kind {
            // Both sides wait for the other one to begin.
            ErrorKind::Timeout if tls == TlsMode::StartTls => Error::timeout(
                "The mail server said nothing. This port may expect encryption from the start",
            ),
            ErrorKind::Protocol => Error::protocol(
                "Whatever answers on this port, it is not a server for sending mail",
            ),
            _ => e,
        })?;
        match greeting.is_success() {
            true => Ok(()),
            false => Err(self.refused(Stage::Hello, &greeting)),
        }
    }

    /// Learns what the server can do. The answer from before the encryption does not count
    /// afterwards.
    async fn hello(&mut self, wait: Duration) -> Result<()> {
        let hello = format!("EHLO {OUR_NAME}\r\n");
        let reply = self.command(hello.as_bytes(), wait).await?;
        if reply.is_success() {
            self.extensions = Extensions::parse(&reply);
            return Ok(());
        }
        if reply.code / 100 == 5 {
            // A server that knows no extensions.
            let hello = format!("HELO {OUR_NAME}\r\n");
            if let Ok(old) = self.command(hello.as_bytes(), wait).await
                && old.is_success()
            {
                self.extensions = Extensions::default();
                return Ok(());
            }
        }
        Err(self.refused(Stage::Hello, &reply))
    }

    async fn start_tls(&mut self, host: &str, wait: Duration) -> Result<()> {
        if !self.extensions.start_tls {
            return Err(Error::tls_required(
                "The server offers no encryption on this port",
            ));
        }
        let reply = self.command(b"STARTTLS\r\n", wait).await?;
        if reply.code != 220 {
            let error = Error::tls_required("The server could not start the encryption");
            return Err(error.with_detail(reply.said()));
        }
        self.conn.start_tls(host).await?;
        self.hello(wait).await
    }

    /// AUTH (RFC 4954).
    async fn sign_in(
        &mut self,
        server: &ServerConfig,
        credential: &Credential,
        wait: Duration,
    ) -> Result<()> {
        if self.extensions.auth.is_empty() {
            return Err(Error::unsupported(
                "The server offers no way to sign in for sending mail",
            ));
        }
        let options = SaslOptions {
            offered: &self.extensions.auth,
            method: server.auth,
            username: &server.username,
            credential,
        };
        let mut sasl = Sasl::new(&options, &self.conn.channel()?)?;
        let command = format!("AUTH {}", sasl.mechanism());
        let mut first = sasl.initial()?;
        // One space and the line end.
        let fits = |answer: &Zeroizing<String>| command.len() + answer.len() + 3 <= MAX_COMMAND;
        match first.take_if(|answer| fits(answer)) {
            Some(answer) => {
                // A single `=` stands for an answer that is empty.
                let answer: &str = if answer.is_empty() { "=" } else { &answer };
                let parts = [command.as_bytes(), b" ", answer.as_bytes(), b"\r\n"];
                self.conn.send_secret(&parts).await?;
            }
            None => {
                self.conn.queue(command.as_bytes());
                self.conn.send(b"\r\n").await?;
            }
        }
        for _ in 0..MAX_CHALLENGES {
            let reply = Reply::read(&mut self.conn, wait).await?;
            match reply.code {
                235 => return sasl.finish(None),
                334 => {
                    let answer = match first.take() {
                        Some(answer) => answer,
                        None => {
                            let challenge = reply.lines.first().map_or("", String::as_str);
                            sasl.respond(challenge.as_bytes())?
                        }
                    };
                    self.conn.send_secret(&[answer.as_bytes(), b"\r\n"]).await?;
                }
                _ => {
                    let error = self.refused(Stage::SignIn, &reply);
                    // It knows more about what has been refused.
                    return Err(match error.kind {
                        ErrorKind::Auth => sasl.rejected().with_detail(reply.said()),
                        _ => error,
                    });
                }
            }
        }
        Err(Error::protocol("The server does not stop asking"))
    }

    /// Sends one command and waits for the answer.
    pub async fn command(&mut self, line: &[u8], wait: Duration) -> Result<Reply> {
        self.conn.queue(line);
        match self.flush(wait).await {
            Ok(()) => Reply::read(&mut self.conn, wait).await,
            Err(e) => self.last_words().await.ok_or(e),
        }
    }

    /// Sends what is queued, within this time.
    pub async fn flush(&mut self, limit: Duration) -> Result<()> {
        let flush = async {
            loop {
                match self.conn.flush().await {
                    // The connection gives up after a minute without progress. A message may
                    // take longer (RFC 5321, 4.5.3.2.5).
                    Err(e) if e.kind == ErrorKind::Timeout => {}
                    outcome => return outcome,
                }
            }
        };
        let too_slow = Error::timeout("The server did not take what was sent in time");
        timeout(limit, flush).await.unwrap_or(Err(too_slow))
    }

    /// What the server said before it closed the connection.
    pub async fn last_words(&mut self) -> Option<Reply> {
        let reply = Reply::read(&mut self.conn, LAST_WORDS).await.ok()?;
        reply.is_refusal().then_some(reply)
    }

    /// The error for a reply that is not the one that was hoped for.
    pub fn refused(&self, stage: Stage, reply: &Reply) -> Error {
        if reply.is_refusal() {
            refusal(stage, reply)
        } else {
            nonsense().with_detail(reply.said())
        }
    }

    /// Nothing is under way in either direction, so another message could follow.
    pub fn is_idle(&self) -> bool {
        !self.in_message && self.conn.buffer().is_empty()
    }

    /// Says goodbye and closes the connection.
    pub async fn quit(mut self) {
        if !self.in_message {
            let _ = self.command(b"QUIT\r\n", GOODBYE).await;
        }
        self.conn.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        order::Order,
        testing::{ALL, Odd, Smtpd, plain, without},
        transaction::Transfer,
        wire::examine,
    };
    use bytes::Bytes;
    use pr_types::Envelope;
    use tokio::time::Instant;

    /// Signs in and sends a message to a server in memory, where time only passes when everybody
    /// waits. Returns the outcome, what the server accepted, and how many seconds it took.
    async fn run(server: Smtpd, transfer: Transfer) -> (Option<ErrorKind>, usize, u64) {
        let start = Instant::now();
        let (near, far) = tokio::io::duplex(64);
        let good = Credential::Password("good".into());
        let message = Bytes::from_static(b"Subject: x\r\n\r\nx\r\n");
        let envelope = Envelope {
            mail_from: "a@example.org".into(),
            rcpt_to: vec!["b@example.org".into(), "c@example.org".into()],
            require_tls: false,
        };
        let send = async {
            let config = plain(25, "me");
            let mut session =
                Session::start(Conn::local(near), &config, Some(&good), PATIENT).await?;
            let order = Order::new(&envelope)?;
            let facts = examine(&message).await?;
            let sent = session
                .submit(&order, &facts, &message, transfer, PATIENT)
                .await;
            sent.map(drop).map_err(|failed| failed.error)
        };
        let outcome: Result<()> = tokio::select! {
            outcome = send => outcome,
            () = async { server.serve(far).await; std::future::pending().await } => unreachable!(),
        };
        let accepted = server.accepted().len();
        (
            outcome.err().map(|e| e.kind),
            accepted,
            start.elapsed().as_secs(),
        )
    }

    #[tokio::test(start_paused = true)]
    async fn patience_as_the_standard_has_it() {
        for (when, transfer, seconds) in [
            ("greeting", Transfer::Data, 300),
            ("EHLO", Transfer::Data, 300),
            ("AUTH", Transfer::Data, 300),
            ("MAIL", Transfer::Data, 300),
            ("RCPT", Transfer::Data, 300),
            ("DATA", Transfer::Data, 120),
        ] {
            let server = Smtpd::new(&ALL).odd(when, Odd::Silence);
            let outcome = run(server, transfer).await;
            assert_eq!(outcome, (Some(ErrorKind::Timeout), 0, seconds), "{when}");
        }
        for transfer in [Transfer::Data, Transfer::Chunks] {
            let server = Smtpd::new(&ALL).odd("end", Odd::Silence);
            let outcome = run(server, transfer).await;
            assert_eq!(outcome, (Some(ErrorKind::Uncertain), 1, 600));
            assert_eq!(run(Smtpd::new(&ALL), transfer).await, (None, 1, 0));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_stops_listening() {
        // It takes nothing after its answer to DATA, so the message fills all buffers.
        let (near, mut far) = tokio::io::duplex(512);
        let start = Instant::now();
        let mut session = Session {
            conn: Conn::local(near),
            extensions: Extensions::default(),
            in_message: false,
        };
        let message = Bytes::from("x\r\n".repeat(10_000));
        let order = Order::new(&Envelope {
            mail_from: "a@example.org".into(),
            rcpt_to: vec!["b@example.org".into()],
            require_tls: false,
        });
        let facts = examine(&message).await.unwrap();
        let answers = async {
            use tokio::io::AsyncWriteExt;
            far.write_all(b"250 ok\r\n250 ok\r\n354 go\r\n")
                .await
                .unwrap();
        };
        let order = order.unwrap();
        let send = session.submit(&order, &facts, &message, Transfer::Data, PATIENT);
        let (sent, ()) = tokio::join!(send, answers);
        assert_eq!(sent.unwrap_err().error.kind, ErrorKind::Timeout);
        // Three minutes for a block (RFC 5321, 4.5.3.2.5) and a moment for the last words.
        assert_eq!(start.elapsed().as_secs(), 182);
    }

    #[tokio::test(start_paused = true)]
    async fn both_waiting_for_the_other_to_begin_is_explained() {
        let (near, _far) = tokio::io::duplex(64);
        let config = ServerConfig {
            tls: TlsMode::StartTls,
            ..plain(465, "me")
        };
        let session = Session::start(Conn::local(near), &config, None, INTERACTIVE).await;
        let e = session.err().unwrap();
        assert_eq!(e.kind, ErrorKind::Timeout);
        assert!(e.message.contains("encryption from the start"));
    }

    #[tokio::test(start_paused = true)]
    async fn endless_challenges_end() {
        let server = Smtpd::new(&without("CHUNKING")).odd("AUTH", Odd::Say("334 \r\n".repeat(50)));
        let (kind, accepted, _) = run(server, Transfer::Data).await;
        assert_eq!((kind, accepted), (Some(ErrorKind::Protocol), 0));
    }
}
