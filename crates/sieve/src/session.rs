//! One connection with the server, from the greeting to LOGOUT.

use crate::{
    Script,
    capabilities::Capabilities,
    reply::{self, Line, PATIENT, Reply, Word, push_string},
};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use pr_net::{Conn, NetContext, Sasl, SaslOptions};
use pr_types::{Credential, CredentialSource, Error, ErrorKind, Result, ServerConfig, TlsMode};
use secrecy::ExposeSecret;
use std::time::Duration;

const GOODBYE: Duration = Duration::from_secs(2);
/// How long servers of the first generation are waited for, which do not say again what they can
/// do once the connection is encrypted.
const SILENT: Duration = Duration::from_secs(5);
/// More than any mechanism takes.
const MAX_CHALLENGES: usize = 10;

pub(crate) struct Session {
    conn: Conn,
    pub caps: Capabilities,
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
        let caps = Capabilities::default();
        let mut session = Self { conn, caps };
        session.greeting(server.tls).await?;
        if session.conn.needs_start_tls() {
            session.start_tls(&server.host).await?;
        }
        session.sign_in(server, credential).await?;
        // Some things are said only to those who have signed in.
        session.command(b"CAPABILITY\r\n").await?;
        session.capabilities(PATIENT).await?;
        Ok(session)
    }

    async fn greeting(&mut self, tls: TlsMode) -> Result<()> {
        self.capabilities(PATIENT).await.map_err(|e| match e.kind {
            // Both sides wait for the other one to begin.
            ErrorKind::Timeout if tls == TlsMode::StartTls => Error::timeout(
                "The server for filters said nothing. This port may expect encryption from the start",
            ),
            ErrorKind::Protocol => Error::protocol(
                "Whatever answers on this port, it is not a server for filters (ManageSieve)",
            ),
            _ => e,
        })
    }

    /// Reads the list that follows the greeting, STARTTLS and CAPABILITY.
    async fn capabilities(&mut self, limit: Duration) -> Result<()> {
        let mut caps = Capabilities::default();
        let reply = reply::read(&mut self.conn, limit, |line| {
            caps.add(&line);
            Ok(())
        });
        match reply.await? {
            Reply::Ok(_) => {}
            Reply::No(remark) => {
                let error = Error::network("The server for filters is not ready at the moment");
                return Err(error.with_detail(remark.text()));
            }
        }
        self.caps = caps;
        Ok(())
    }

    async fn start_tls(&mut self, host: &str) -> Result<()> {
        if !self.caps.starttls {
            return Err(Error::tls_required(
                "The server for filters offers no encryption on this port",
            ));
        }
        self.command(b"STARTTLS\r\n").await?;
        if let Reply::No(remark) = self.answer().await? {
            let error = Error::tls_required("The server could not start the encryption");
            return Err(error.with_detail(remark.text()));
        }
        self.conn.start_tls(host).await?;
        // What it said before could have been said by anybody. It says it again without being asked.
        self.caps = Capabilities::default();
        let silence = self.conn.fill_within(1, SILENT).await;
        if silence.is_err_and(|e| e.kind == ErrorKind::Timeout) {
            self.command(b"CAPABILITY\r\n").await?;
        }
        self.capabilities(PATIENT).await
    }

    async fn sign_in(&mut self, server: &ServerConfig, credential: &Credential) -> Result<()> {
        let options = SaslOptions {
            offered: &self.caps.sasl,
            method: server.auth,
            username: &server.username,
            credential,
        };
        let mut sasl = Sasl::new(&options, &self.conn.channel()?)?;
        let command = format!("AUTHENTICATE \"{}\"", sasl.mechanism());
        match sasl.initial()? {
            Some(first) => self.send_secret(&format!("{command} "), &first).await?,
            None => self.command(format!("{command}\r\n").as_bytes()).await?,
        }
        for _ in 0..MAX_CHALLENGES {
            match reply::read_one(&mut self.conn, PATIENT).await? {
                Line::Data(line) => {
                    let [Word::String(challenge)] = &line[..] else {
                        return Err(reply::nonsense());
                    };
                    let answer = sasl.respond(challenge.as_bytes())?;
                    if let Credential::Bearer(_) = credential {
                        self.cancel().await;
                        let why = BASE64.decode(challenge).unwrap_or_default();
                        let why = String::from_utf8_lossy(&why).into_owned();
                        return Err(sasl.rejected().with_detail(why));
                    }
                    self.send_secret("", &answer).await?;
                }
                Line::End(Reply::Ok(remark)) => {
                    let data = remark.data.as_ref().filter(|_| remark.is("SASL"));
                    return sasl.finish(data.map(|d| d.as_bytes()));
                }
                Line::End(Reply::No(remark)) => {
                    let temporary = "The server cannot check the password at the moment";
                    let error = match () {
                        () if remark.is("TRYLATER") => Error::network(temporary),
                        () if remark.is("ENCRYPT-NEEDED") => remark.error(),
                        () => sasl.rejected(),
                    };
                    return Err(error.with_detail(remark.text()));
                }
            }
        }
        Err(Error::protocol("The server does not stop asking"))
    }

    /// Gives up signing in with a token. The only thing that a server asks for then is an answer to
    /// its reasons for refusing the token. The answer that others expect crashes the login process
    /// of Dovecot 2.3, and the connections of other people with it.
    async fn cancel(&mut self) {
        if self.command(b"\"*\"\r\n").await.is_ok() {
            let _ = reply::read(&mut self.conn, GOODBYE, |_| Ok(())).await;
        }
    }

    /// Sends a line that ends with a secret.
    async fn send_secret(&mut self, before: &str, secret: &str) -> Result<()> {
        // It is base64, so there is nothing to escape, but tokens can be too long for quotes.
        let (open, close) = match secret.len() {
            0..=1000 => ("\"".to_owned(), "\"\r\n"),
            long => (format!("{{{long}+}}\r\n"), "\r\n"),
        };
        let parts = [before, &open, secret, close].map(str::as_bytes);
        self.conn.send_secret(&parts).await
    }

    async fn command(&mut self, command: &[u8]) -> Result<()> {
        self.conn.send(command).await
    }

    /// Reads an answer that has no data.
    async fn answer(&mut self) -> Result<Reply> {
        reply::read(&mut self.conn, PATIENT, |_| Err(reply::nonsense())).await
    }

    /// Sends a command with its strings. The words that come with the success are returned.
    async fn run(&mut self, command: &str, strings: &[&str]) -> Result<String> {
        let mut line = command.as_bytes().to_vec();
        for text in strings {
            line.push(b' ');
            push_string(&mut line, text);
        }
        line.extend_from_slice(b"\r\n");
        self.conn.send(&line).await?;
        match self.answer().await? {
            // Everything else that comes with a success is only politeness.
            Reply::Ok(remark) if remark.is("WARNINGS") => Ok(remark.text().to_owned()),
            Reply::Ok(_) => Ok(String::new()),
            Reply::No(remark) => Err(remark.error()),
        }
    }

    pub async fn list(&mut self) -> Result<Vec<Script>> {
        self.command(b"LISTSCRIPTS\r\n").await?;
        let mut scripts = Vec::new();
        let reply = reply::read(&mut self.conn, PATIENT, |line| {
            let Some(Word::String(name)) = line.first() else {
                return Err(reply::nonsense());
            };
            scripts.push(Script {
                name: name.clone(),
                active: line.get(1).is_some_and(|w| w.is_atom("ACTIVE")),
            });
            Ok(())
        });
        match reply.await? {
            Reply::Ok(_) => Ok(scripts),
            Reply::No(remark) => Err(remark.error()),
        }
    }

    pub async fn get(&mut self, name: &str) -> Result<String> {
        let mut line = b"GETSCRIPT ".to_vec();
        push_string(&mut line, name);
        line.extend_from_slice(b"\r\n");
        self.conn.send(&line).await?;
        let mut script = None;
        let reply = reply::read(&mut self.conn, PATIENT, |line| {
            match line.into_iter().next() {
                Some(Word::String(text)) if script.is_none() => script = Some(text),
                _ => return Err(reply::nonsense()),
            }
            Ok(())
        });
        match (reply.await?, script) {
            (Reply::Ok(_), Some(script)) => Ok(script),
            (Reply::Ok(_), None) => Err(reply::nonsense()),
            (Reply::No(remark), _) => Err(remark.error()),
        }
    }

    /// Has a script translated without storing it.
    pub async fn check(&mut self, script: &str) -> Result<String> {
        if !self.caps.can_check {
            return Err(Error::unsupported(
                "The server cannot check filters without storing them",
            ));
        }
        self.run("CHECKSCRIPT", &[script]).await
    }

    /// Stores a script, in place of the one that has this name. Nothing changes if it has errors.
    pub async fn put(&mut self, name: &str, script: &str) -> Result<String> {
        self.run("PUTSCRIPT", &[name, script]).await
    }

    /// Makes this script the one that is applied to new mail. `None` for none.
    pub async fn activate(&mut self, name: Option<&str>) -> Result<()> {
        self.run("SETACTIVE", &[name.unwrap_or_default()]).await?;
        Ok(())
    }

    pub async fn delete(&mut self, name: &str) -> Result<()> {
        self.run("DELETESCRIPT", &[name]).await?;
        Ok(())
    }

    /// Says goodbye. Nothing depends on the answer.
    pub async fn log_out(mut self) {
        let goodbye = async {
            self.conn.send(b"LOGOUT\r\n").await?;
            reply::read(&mut self.conn, GOODBYE, |_| Ok(())).await
        };
        if let Ok(Ok(_)) = tokio::time::timeout(GOODBYE, goodbye).await {
            self.conn.shutdown().await;
        }
    }
}
