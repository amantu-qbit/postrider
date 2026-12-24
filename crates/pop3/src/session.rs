//! One session with the server, from the greeting to QUIT.
//!
//! The mailbox belongs to a session from the sign-in to the end. Other programs are kept out, new
//! mail does not show up, and the numbers of the messages stay the same. What was marked for
//! deletion is deleted by QUIT and by nothing else, so a connection that breaks deletes nothing.

use crate::{
    body::{self, Body},
    capabilities::Capabilities,
    identity::{Fingerprint, HeaderReader},
    reply::{self, Answer, Step},
    trouble::Trouble,
};
use bytes::Bytes;
use pr_net::{Conn, NetContext, Sasl, SaslOptions};
use pr_types::{
    AuthMethod, Credential, CredentialSource, Error, ErrorKind, Result, ServerConfig, TlsMode,
};
use secrecy::ExposeSecret;
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;

/// How long a server may think about a command. Longer than usual, because some read the whole
/// mailbox when a session begins, and write it again when it ends.
const PATIENT: Duration = Duration::from_secs(120);
/// The same for commands that are nothing but work for the server's processor.
pub(crate) const QUICK: Duration = Duration::from_secs(60);
const GOODBYE: Duration = Duration::from_secs(5);

/// Longest command line (RFC 2449, 4). An initial response that does not fit is sent separately.
const MAX_COMMAND: usize = 255;
/// More than enough for a line that nobody has asked for.
const UNASKED: usize = 1024;
/// More than any mechanism takes.
const MAX_CHALLENGES: usize = 10;
/// Enough for the ids of a million messages.
const MAX_LIST: usize = 100_000_000;
const MAX_CAPABILITIES: usize = 64 * 1024;
/// How many commands are sent at once. Few enough that the server can always take them, whatever
/// it still has to say.
const TOGETHER: usize = 50;

pub(crate) struct Session {
    pub conn: Conn,
    pub caps: Capabilities,
    /// A message was read that is not stored on this side yet, and the server deletes what has been
    /// read at the end of the session. So it must not end properly.
    pub unsaved: bool,
    /// The rest of an answer is still on its way, so nothing else can be asked.
    pub is_lost: bool,
    /// TOP was refused, whatever the server says about it.
    pub no_top: bool,
    /// When the server handed over the mailbox.
    pub since: Instant,
    /// Every request for a message is noted here for as long as it is not answered.
    pub trouble: Arc<Trouble>,
}

impl Session {
    /// Connects and signs in. A token that the server does not accept is renewed once.
    pub async fn open(
        net: &NetContext,
        server: &ServerConfig,
        credentials: &dyn CredentialSource,
    ) -> Result<Self> {
        let open = async |credential: &Credential| {
            let conn = net.connect(&server.host, server.port, server.tls).await?;
            Self::start(conn, server, credential).await
        };
        let credential = credentials.credential().await?;
        let (error, old) = match (open(&credential).await, &credential) {
            (Err(e), Credential::Bearer(token)) if e.kind == ErrorKind::Auth => (e, token),
            (outcome, _) => return outcome,
        };
        credentials.invalidate().await;
        match credentials.credential().await? {
            Credential::Bearer(new) if new.expose_secret() == old.expose_secret() => Err(error),
            new => open(&new).await,
        }
    }

    pub async fn start(conn: Conn, server: &ServerConfig, credential: &Credential) -> Result<Self> {
        let mut session = Self {
            conn,
            caps: Capabilities::default(),
            unsaved: false,
            is_lost: false,
            no_top: false,
            since: Instant::now(),
            trouble: Arc::default(),
        };
        session.greeting(server.tls).await?;
        session.ask_capabilities().await?;
        if session.conn.needs_start_tls() {
            session.start_tls(&server.host).await?;
        }
        session.sign_in(server, credential).await?;
        if session.caps.known && !session.caps.pipelining {
            // Some servers tell strangers less than they can do. This is the one thing that is
            // worth asking for again.
            session.ask_capabilities().await?;
        }
        session.since = Instant::now();
        Ok(session)
    }

    /// Nothing has been said, not even goodbye, while nobody was asking.
    pub async fn is_alive(&mut self) -> bool {
        let silence = self.conn.fill_within(UNASKED, Duration::ZERO).await;
        self.conn.buffer().is_empty() && silence.is_err_and(|e| e.kind == ErrorKind::Timeout)
    }

    /// The server would not begin another session yet.
    pub fn is_too_early_for_another(&self) -> bool {
        let delay = self.caps.login_delay.unwrap_or_default();
        self.since.elapsed() < delay
    }

    async fn greeting(&mut self, tls: TlsMode) -> Result<()> {
        let greeting = reply::read(&mut self.conn, QUICK).await;
        let greeting = greeting.map_err(|e| match e.kind {
            // Both sides wait for the other one to begin.
            ErrorKind::Timeout if tls == TlsMode::StartTls => Error::timeout(
                "The mail server said nothing. This port may expect encryption from the start",
            ),
            ErrorKind::Protocol => {
                Error::protocol("Whatever answers on this port, it is not a POP3 server")
            }
            _ => e,
        })?;
        greeting.map(drop).map_err(|refusal| {
            let error = refusal.command();
            Error::network("The server does not take connections at the moment")
                .with_detail(error.detail.unwrap_or_default())
        })
    }

    async fn ask_capabilities(&mut self) -> Result<()> {
        let mut caps = Capabilities::default();
        if self.command("CAPA").await?.is_ok() {
            caps.known = true;
            body::list(&mut self.conn, MAX_CAPABILITIES, |line| {
                caps.add(line);
                Ok(())
            })
            .await?;
        }
        self.caps = caps;
        Ok(())
    }

    async fn start_tls(&mut self, host: &str) -> Result<()> {
        if self.caps.known && !self.caps.stls {
            return Err(Error::tls_required(
                "The server offers no encryption on this port",
            ));
        }
        if let Err(refusal) = self.command("STLS").await? {
            let error = Error::tls_required("The server could not start the encryption");
            return Err(error.with_detail(refusal.text()));
        }
        self.conn.start_tls(host).await?;
        // What it said before could have been said by anybody.
        self.ask_capabilities().await
    }

    async fn sign_in(&mut self, server: &ServerConfig, credential: &Credential) -> Result<()> {
        if self.caps.utf8 {
            // Otherwise the server rewrites messages that have UTF-8 in the header. Only possible
            // before the sign-in (RFC 6856, 2).
            let _ = self.command("UTF8").await?;
        }
        let options = SaslOptions {
            offered: &self.caps.sasl,
            method: server.auth,
            username: &server.username,
            credential,
        };
        match (Sasl::new(&options, &self.conn.channel()?), credential) {
            (Ok(sasl), _) => self.authenticate(sasl).await,
            (Err(e), Credential::Password(password))
                if e.kind == ErrorKind::Unsupported
                    && matches!(server.auth, AuthMethod::Auto | AuthMethod::Plain) =>
            {
                // The oldest way. APOP, which looks safer, is not: the server has to store the
                // password in the clear, and MD5 gives it away to whoever pretends to be the server.
                self.user_and_pass(&server.username, password.expose_secret())
                    .await
            }
            (Err(e), _) => Err(e),
        }
    }

    async fn user_and_pass(&mut self, user: &str, password: &str) -> Result<()> {
        if [user, password]
            .iter()
            .any(|s| s.contains(['\r', '\n', '\0']))
        {
            return Err(Error::invalid(
                "The user name or password contains characters that cannot be sent",
            ));
        }
        self.conn
            .send_secret(&[b"USER ", user.as_bytes(), b"\r\n"])
            .await?;
        if let Err(refusal) = reply::read(&mut self.conn, PATIENT).await? {
            return Err(refusal.sign_in(self.caps.login_delay));
        }
        self.conn
            .send_secret(&[b"PASS ", password.as_bytes(), b"\r\n"])
            .await?;
        let answer = reply::read(&mut self.conn, PATIENT).await?;
        answer
            .map(drop)
            .map_err(|refusal| refusal.sign_in(self.caps.login_delay))
    }

    /// AUTH (RFC 5034).
    async fn authenticate(&mut self, mut sasl: Sasl) -> Result<()> {
        let command = format!("AUTH {}", sasl.mechanism());
        let mut first = sasl.initial()?;
        // One space and the line end.
        match first.take_if(|answer| command.len() + answer.len() + 3 <= MAX_COMMAND) {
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
            match reply::read_step(&mut self.conn, PATIENT).await? {
                Step::Answer(Ok(_)) => return sasl.finish(None),
                Step::Challenge(challenge) => {
                    let answer = match first.take() {
                        Some(answer) => answer,
                        None => sasl.respond(&challenge)?,
                    };
                    self.conn.send_secret(&[answer.as_bytes(), b"\r\n"]).await?;
                }
                Step::Answer(Err(refusal)) => {
                    let error = refusal.sign_in(self.caps.login_delay);
                    // It knows more about what has been refused.
                    return Err(match error.kind {
                        ErrorKind::Auth => sasl.rejected().with_detail(refusal.text()),
                        _ => error,
                    });
                }
            }
        }
        Err(Error::protocol("The server does not stop asking"))
    }

    /// Adds a command to what is sent next.
    pub fn queue(&mut self, command: std::fmt::Arguments<'_>) {
        self.conn.queue(format!("{command}\r\n").as_bytes());
    }

    /// Sends the requests for messages that are queued. That the server has hung up in the meantime
    /// is not an error yet: its last answers can still be read, and after them it is clear which
    /// message it stumbled over.
    pub async fn send_requests(&mut self) -> Result<()> {
        match self.conn.flush().await {
            Err(e) if e.kind == ErrorKind::Network => Ok(()),
            outcome => outcome,
        }
    }

    /// Sends a command and waits for the first line of the answer.
    pub async fn command(&mut self, command: &str) -> Result<Answer> {
        self.queue(format_args!("{command}"));
        self.conn.flush().await?;
        self.answer().await
    }

    pub async fn answer(&mut self) -> Result<Answer> {
        reply::read(&mut self.conn, PATIENT).await
    }

    /// Reads the lines that follow an answer.
    pub async fn list(&mut self, each: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        body::list(&mut self.conn, MAX_LIST, each).await
    }

    /// Asks questions that have an answer of one line each.
    pub async fn answers(&mut self, questions: &[String]) -> Result<Vec<Answer>> {
        let mut answers = Vec::new();
        for group in questions.chunks(self.together()) {
            for question in group {
                self.queue(format_args!("{question}"));
            }
            self.conn.flush().await?;
            for _ in group {
                answers.push(self.answer().await?);
            }
        }
        Ok(answers)
    }

    /// How many commands may be sent before the first is answered.
    pub fn together(&self) -> usize {
        if self.caps.pipelining { TOGETHER } else { 1 }
    }

    /// The server can send a header without the rest of the message.
    pub fn has_top(&self) -> bool {
        !self.no_top && (self.caps.top || !self.caps.known)
    }

    /// Asks for the header of a message, with TOP if possible, which is what it returns. The answer
    /// has to be read with [`header`](Self::header).
    pub fn ask_header(&mut self, number: u32) -> bool {
        let by_top = self.has_top();
        if by_top {
            self.queue(format_args!("TOP {number} 0"));
        } else {
            self.ask_message(number);
        }
        by_top
    }

    /// Asks for a message that is not going to be stored before the session ends.
    pub fn ask_message(&mut self, number: u32) {
        self.unsaved |= self.caps.expires_at_once;
        self.queue(format_args!("RETR {number}"));
    }

    /// Reads the header and drops whatever follows.
    pub async fn header(&mut self) -> Result<Bytes> {
        let mut body = Body::new();
        let mut header = HeaderReader::default();
        let mut piece = Vec::new();
        while !body.has_ended() {
            piece.clear();
            body.read(&mut self.conn, &mut piece).await?;
            header.push(&piece);
        }
        Ok(header.finish())
    }

    /// The fingerprints of these messages, without those that cannot be read.
    pub async fn fingerprints(&mut self, numbers: &[u32]) -> Result<Vec<(u32, Fingerprint)>> {
        let mut found = Vec::new();
        let numbers = numbers.iter().filter(|n| !self.trouble.is_left_out(**n));
        let numbers: Vec<u32> = numbers.copied().collect();
        for group in numbers.chunks(self.together()) {
            let by_top = self.has_top();
            for number in group {
                self.ask_header(*number);
            }
            self.send_requests().await?;
            let mut again = Vec::new();
            for number in group {
                match self.fingerprint(*number).await? {
                    Some(fingerprint) => found.push((*number, fingerprint)),
                    None if by_top => again.push(*number),
                    None => {}
                }
            }
            // Is it the command, or is something wrong with the message?
            for number in again {
                self.ask_message(number);
                self.send_requests().await?;
                if let Some(fingerprint) = self.fingerprint(number).await? {
                    self.no_top = true;
                    found.push((number, fingerprint));
                }
            }
        }
        Ok(found)
    }

    /// Reads the answer to a request for a header. `None` if it was refused.
    async fn fingerprint(&mut self, number: u32) -> Result<Option<Fingerprint>> {
        self.trouble.wait_for(number);
        let fingerprint = match self.answer().await? {
            Ok(_) => Some(Fingerprint::of(&self.header().await?)),
            Err(_) => None,
        };
        self.trouble.is_over(number);
        Ok(fingerprint)
    }

    /// Reads a message into memory. `expected` is its size according to the server's list, and
    /// `limit` the most that is taken. If it is longer, the server's list was wrong; what has been
    /// read is returned, `false`, and the session is lost.
    pub async fn message(&mut self, expected: u32, limit: usize) -> Result<(Vec<u8>, bool)> {
        let mut body = Body::new();
        let expected = usize::try_from(expected).unwrap_or(limit).min(limit);
        // Memory grows with what arrives, not with what the server announces.
        let mut out = Vec::with_capacity(expected.min(64 * 1024));
        while !body.has_ended() {
            if out.len() == out.capacity() && out.len() < expected {
                out.reserve_exact((expected - out.len()).min(out.len().max(1024)));
            }
            body.read(&mut self.conn, &mut out).await?;
            if out.len() > limit {
                self.is_lost = true;
                return Ok((out, false));
            }
        }
        out.shrink_to_fit();
        Ok((out, true))
    }

    /// Ends the session. When this succeeds, everything that was marked is deleted.
    pub async fn commit(mut self) -> Result<()> {
        if self.unsaved {
            // Whatever has been looked at would be deleted, too.
            return Err(Error::unsupported(
                "The server deletes messages as soon as they have been read, so single ones cannot be chosen",
            ));
        }
        if !self.is_alive().await {
            // Whatever it says to that would look like the answer to QUIT.
            return Err(Error::network("The server has ended the session"));
        }
        let answer = self.command("QUIT").await?;
        self.conn.shutdown().await;
        answer.map(drop).map_err(|refusal| {
            Error::network("The server could not delete all messages").with_detail(refusal.text())
        })
    }

    /// Says goodbye to a server that has nothing left to do.
    pub async fn quit(mut self) {
        if self.unsaved || self.is_lost {
            return;
        }
        self.conn.queue(b"QUIT\r\n");
        let goodbye = async {
            self.conn.flush().await?;
            reply::read(&mut self.conn, GOODBYE).await
        };
        if let Ok(Ok(_)) = tokio::time::timeout(GOODBYE, goodbye).await {
            self.conn.shutdown().await;
        }
    }
}
