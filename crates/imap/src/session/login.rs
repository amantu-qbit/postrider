//! From nothing to a session that can work with mailboxes.
//!
//! Connecting costs round trips that everybody waits for, so none is wasted. What the server can do
//! is asked only once and remembered. The first answer goes along with `AUTHENTICATE`. The commands
//! that switch on extensions are queued and leave with the first real command. And where the server
//! is known to go on reading during a SCRAM exchange, the first real command leaves together with
//! our last message, before the server has confirmed it: nothing it says is used before its
//! signature has been checked.

use super::{Kind, Memory, SHORT, Session, Status, caps::Caps, during_login};
use crate::{
    quirks::Quirks,
    wire::{command::Command, response::Answer, response::Response},
};
use pr_net::{NetContext, Sasl, SaslOptions};
use pr_types::{AuthMethod, Credential, CredentialSource, Error, ErrorKind, Result, ServerConfig};
use secrecy::ExposeSecret;
use std::sync::Arc;

/// Longer first answers are not sent with the command: servers limit the length of a line.
const LONGEST_INLINE: usize = 8000;

pub(crate) struct Connector {
    net: NetContext,
    server: ServerConfig,
    credentials: Arc<dyn CredentialSource>,
    pub memory: Arc<Memory>,
}

struct Failure {
    error: Error,
    again: Option<Again>,
}

/// What to change before trying once more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Again {
    /// The token has expired earlier than announced, or was revoked.
    NewToken,
    /// We relied on what the server could do last time.
    AskServer,
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Self { error, again: None }
    }
}

impl Connector {
    pub fn new(
        net: NetContext,
        server: ServerConfig,
        credentials: Arc<dyn CredentialSource>,
    ) -> Self {
        Self {
            net,
            server,
            credentials,
            memory: Arc::default(),
        }
    }

    /// Connects and signs in. The first command may follow at once.
    pub async fn open(&self) -> Result<Session> {
        let mut tried = None;
        loop {
            let e = match self.attempt().await {
                Ok(session) => return Ok(session),
                Err(e) => e,
            };
            match e.again.filter(|a| tried.replace(*a) != Some(*a)) {
                Some(Again::NewToken) => self.credentials.invalidate().await,
                Some(Again::AskServer) => self.memory.forget(),
                None => return Err(e.error),
            }
            tracing::debug!(reason = ?e.again, "signing in again");
        }
    }

    async fn attempt(&self) -> Result<Session, Failure> {
        // First, because there is no point in connecting without it.
        let credential = self.credentials.credential().await?;
        let conn = self
            .net
            .connect(&self.server.host, self.server.port, self.server.tls)
            .await?;
        let mut s = Session::new(conn, self.memory.clone(), &self.server.username);
        let known = s.greeting(&self.server.host).await?;
        if s.conn.needs_start_tls() {
            if known {
                return Err(Error::tls_required(
                    "The server skips the encryption the account requires",
                )
                .into());
            }
            s.start_tls(&self.server.host).await?;
        }
        if known {
            if s.caps.is_empty() {
                s.ask_capabilities().await?;
            }
        } else {
            self.sign_in(&mut s, &credential).await?;
        }
        s.prepare();
        self.memory.learn(None, &s.caps);
        tracing::debug!(security = %s.conn.security(), "signed in");
        Ok(s)
    }

    async fn sign_in(&self, s: &mut Session, credential: &Credential) -> Result<(), Failure> {
        let mut relied = false;
        if s.caps.is_empty() {
            match self.memory.before_login() {
                Some(caps) => (s.caps, relied) = (caps, true),
                None => s.ask_capabilities().await?,
            }
        }
        let before = s.caps.clone();
        let last_time = self.memory.after_login();
        s.caps_fresh = false;
        // A token may have expired, and what we rely on may be wrong. Both can be put right at
        // once, but only by waiting for the answer.
        let sure = !relied && matches!(credential, Credential::Password(_));
        match self
            .present(s, credential, last_time.as_ref().filter(|_| sure))
            .await
        {
            Ok(()) => {}
            Err(error) => {
                let refused_token =
                    error.kind == ErrorKind::Auth && matches!(credential, Credential::Bearer(_));
                let again = if refused_token {
                    Some(Again::NewToken)
                } else {
                    (relied && matches!(error.kind, ErrorKind::Unsupported | ErrorKind::Protocol))
                        .then_some(Again::AskServer)
                };
                return Err(Failure { error, again });
            }
        }
        if !s.caps_fresh || s.quirks.ask_again {
            match last_time {
                Some(caps) => s.caps = caps,
                None => s.ask_capabilities().await?,
            }
        }
        self.memory.learn(Some(before), &s.caps);
        Ok(())
    }

    /// Proves who we are in the best way there is.
    async fn present(
        &self,
        s: &mut Session,
        credential: &Credential,
        last_time: Option<&Caps>,
    ) -> Result<()> {
        let offered = s.caps.auth();
        let mut method = self.server.auth;
        let scram = offered.iter().any(|m| m.starts_with("SCRAM"));
        if method == AuthMethod::Auto && !scram && self.server.username.contains('\\') {
            // `domain\user\mailbox` is how Exchange opens shared mailboxes, and it understands that
            // only here. The same as ImapFlow does.
            method = AuthMethod::Login;
        }
        let options = SaslOptions {
            offered: &offered,
            method,
            username: &self.server.username,
            credential,
        };
        let sasl = Sasl::new(&options, &s.conn.channel()?);
        match (sasl, credential) {
            (Ok(sasl), _) => s.authenticate(sasl, last_time).await,
            (Err(e), Credential::Password(password))
                if e.kind == ErrorKind::Unsupported
                    && matches!(
                        method,
                        AuthMethod::Auto | AuthMethod::Login | AuthMethod::Plain
                    )
                    && !s.caps.has("LOGINDISABLED") =>
            {
                s.login(&self.server.username, password.expose_secret())
                    .await
            }
            (Err(e), _) => Err(e),
        }
    }
}

/// The error for a login the server turned down.
pub(super) fn rejection(sasl: Option<&Sasl>, answer: &Answer<'_>) -> Error {
    let refused = during_login(answer);
    match sasl.map(Sasl::rejected) {
        // It knows whether a password or a token was wrong.
        Some(e) if refused.is_plain_no() => e.with_detail(String::from_utf8_lossy(answer.text)),
        _ => refused.error,
    }
}

impl Session {
    /// Reads the greeting. `true` if the server knows us already.
    async fn greeting(&mut self, host: &str) -> Result<bool> {
        let no_imap = || Error::protocol("What answers at this address is not an IMAP server");
        let Response::Status(answer) = self.next(SHORT).await?.1 else {
            return Err(no_imap());
        };
        let quirks = Quirks::of(host, answer.text);
        let known = match answer.status {
            Status::Ok => false,
            Status::PreAuth => true,
            Status::Bye => return Err(during_login(&answer).error),
            Status::No | Status::Bad => return Err(no_imap()),
        };
        self.quirks = quirks;
        Ok(known)
    }

    async fn start_tls(&mut self, host: &str) -> Result<()> {
        let missing =
            || Error::tls_required("The server does not offer the encryption the account requires");
        if !self.caps.is_empty() && !self.caps.has("STARTTLS") {
            return Err(missing());
        }
        if let Err(refused) = self.ask(Command::new("STARTTLS"), SHORT).await? {
            return Err(match refused.error.detail {
                Some(said) => missing().with_detail(said),
                None => missing(),
            });
        }
        self.conn.start_tls(host).await?;
        // Anybody could have written what was said until now.
        self.caps = Caps::default();
        self.farewell = None;
        self.memory.secured(self.conn.security());
        Ok(())
    }

    async fn ask_capabilities(&mut self) -> Result<()> {
        self.ask(Command::new("CAPABILITY"), SHORT)
            .await?
            .map_err(|r| r.error)?;
        if self.caps.is_empty() {
            return Err(Error::protocol("The server does not say what it can do"));
        }
        Ok(())
    }

    /// `AUTHENTICATE`. With `last_time`, the capabilities after an earlier login, it may return
    /// before the server has agreed.
    async fn authenticate(&mut self, mut sasl: Sasl, last_time: Option<&Caps>) -> Result<()> {
        let is_scram = sasl.mechanism().starts_with("SCRAM");
        let mut first = sasl.initial()?;
        let inline = self.caps.has_or_rev2("SASL-IR")
            && first.as_ref().is_some_and(|f| f.len() <= LONGEST_INLINE);
        let reads_ahead = self.quirks.reads_ahead && inline;
        let last_time = last_time.filter(|_| reads_ahead);
        let tag = format!(
            "{}{} AUTHENTICATE {}",
            crate::wire::response::TAG,
            self.next_tag,
            sasl.mechanism()
        );
        let tag_number = self.push(Kind::Command, Vec::new());
        match first.take_if(|_| inline) {
            // An empty answer has to be told apart from none.
            Some(f) if f.is_empty() => self.conn.send(format!("{tag} =\r\n").as_bytes()).await?,
            Some(f) => {
                self.conn
                    .send_secret(&[tag.as_bytes(), b" ", f.as_bytes(), b"\r\n"])
                    .await?
            }
            None => self.conn.send(format!("{tag}\r\n").as_bytes()).await?,
        }
        if let Some(caps) = last_time.filter(|_| !is_scram) {
            return self.finish_later(sasl, caps);
        }
        let mut answers = 0_u32;
        loop {
            let answer = match self.next(SHORT).await?.1 {
                Response::Continue(challenge) => match first.take() {
                    Some(first) => first,
                    None => sasl.respond(challenge)?,
                },
                Response::Done(tag, answer) if tag == tag_number => {
                    if answer.status != Status::Ok {
                        return Err(rejection(Some(&sasl), &answer));
                    }
                    return sasl.finish(None);
                }
                _ => continue,
            };
            answers = answers.saturating_add(1);
            let in_advance = reads_ahead && is_scram;
            if in_advance && answers == 2 && answer.is_empty() {
                // It is there already.
                continue;
            }
            self.conn.send_secret(&[answer.as_bytes(), b"\r\n"]).await?;
            if in_advance && answers == 1 {
                // The server answers with its signature, and wants an empty line in return.
                self.conn.queue(b"\r\n");
                if let Some(caps) = last_time {
                    return self.finish_later(sasl, caps);
                }
            }
        }
    }

    /// Goes on as if the login had worked. [`Session::next`] checks it before anything else is
    /// passed on. If it was refused, that is the error of the first command, and
    /// [`is_signed_in`](Session::is_signed_in) tells the difference.
    fn finish_later(&mut self, sasl: Sasl, last_time: &Caps) -> Result<()> {
        let pending = self
            .pending
            .front_mut()
            .ok_or_else(|| Error::internal("No login is pending"))?;
        pending.kind = Kind::Login(Box::new(sasl));
        self.unconfirmed = true;
        self.caps = last_time.clone();
        self.caps_fresh = true;
        Ok(())
    }

    /// `LOGIN`, for servers that offer nothing else.
    async fn login(&mut self, username: &str, password: &str) -> Result<()> {
        let mut command = Command::new("LOGIN ")
            .string(username.as_bytes())
            .text(" ")
            .secret(password.as_bytes());
        let segments = zeroize::Zeroizing::new(self.segments(&command));
        command.wipe();
        let tag = self.push(Kind::Command, Vec::new());
        // The server asks for each segment but the first, and in the end it says how it went.
        for segment in segments.iter() {
            self.conn.send_secret(&[segment.as_slice()]).await?;
            loop {
                match self.next(SHORT).await?.1 {
                    Response::Continue(_) => break,
                    Response::Done(t, answer) if t == tag => {
                        return if answer.status == Status::Ok {
                            Ok(())
                        } else {
                            Err(rejection(None, &answer))
                        };
                    }
                    _ => {}
                }
            }
        }
        Err(Error::protocol(
            "The server asked for more than there is to say",
        ))
    }

    /// Queues what every session needs. It leaves with the first command.
    fn prepare(&mut self) {
        if self.quirks.introduce {
            self.aside(
                Kind::Aside,
                concat!(
                    "ID (\"name\" \"Postrider\" \"version\" \"",
                    env!("CARGO_PKG_VERSION"),
                    "\")"
                ),
            );
        }
        if self.qresync() {
            // One implies the other (RFC 7162, 3.2.3), but not all servers know.
            let both = self.caps.has("CONDSTORE");
            self.aside(
                Kind::Enable,
                if both {
                    "ENABLE CONDSTORE QRESYNC"
                } else {
                    "ENABLE QRESYNC"
                },
            );
        }
        self.utf8 = self.caps.is_rev2_only();
        if self.caps.has("UTF8=ONLY") {
            // Such a server refuses to work with us otherwise (RFC 9755, 6). Where there is a
            // choice this stays off: it only changes how names are written, and there are servers
            // that then forget to say which literals contain UTF-8.
            self.aside(Kind::Aside, "ENABLE UTF8=ACCEPT");
            self.utf8 = true;
        }
    }
}

impl std::fmt::Debug for Connector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Connector")
    }
}
