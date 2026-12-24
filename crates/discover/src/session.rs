//! A short visit to a mail server: does it speak the protocol, is it encrypted, how does one sign in?
//!
//! The real work with a server is done by the crates for the protocols. This is only as much of each
//! as it takes to tell whether settings are right. Servers here may be anything that answers on a
//! port, so everything they send is limited.

use crate::bridge;
use pr_net::{Conn, NetContext, Sasl, SaslOptions};
use pr_types::{AuthMethod, Credential, Error, Result, TlsMode};
use secrecy::ExposeSecret;

const LINE: usize = 8 * 1024;
/// No server says more than this in one answer to the few questions here.
const MAX_LINES: usize = 200;
/// A sign-in takes at most three.
const MAX_CHALLENGES: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Service {
    Imap,
    Pop3,
    Smtp,
    /// ManageSieve.
    Sieve,
}

impl Service {
    fn name(self) -> &'static str {
        match self {
            Self::Imap => "IMAP",
            Self::Pop3 => "POP3",
            Self::Smtp => "SMTP",
            Self::Sieve => "ManageSieve",
        }
    }
}

/// What a server offers for signing in, learned on the encrypted connection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Offer {
    /// For SASL, in upper case.
    mechanisms: Vec<String>,
    /// It takes a password in commands of its own: LOGIN in IMAP, USER and PASS in POP3.
    command: bool,
}

impl Offer {
    pub(crate) fn password(&self) -> bool {
        self.command
            || self
                .mechanisms
                .iter()
                .any(|m| !is_for_token(m) && is_for_password(m))
    }

    pub(crate) fn token(&self) -> bool {
        self.mechanisms.iter().any(|m| is_for_token(m))
    }

    /// It has SCRAM, and also something that hands over the password itself.
    pub(crate) fn scram_and_plain(&self) -> bool {
        let has = |name: &str| self.mechanisms.iter().any(|m| m == name);
        self.mechanisms.iter().any(|m| m.starts_with("SCRAM-")) && has("PLAIN")
    }

    fn add(&mut self, names: &str) {
        let names = names
            .split_ascii_whitespace()
            .filter(|n| n.len() <= 40)
            .take(40);
        self.mechanisms.extend(names.map(str::to_ascii_uppercase));
    }
}

fn is_for_token(mechanism: &str) -> bool {
    matches!(mechanism, "OAUTHBEARER" | "XOAUTH2")
}

fn is_for_password(mechanism: &str) -> bool {
    matches!(
        mechanism,
        "PLAIN" | "LOGIN" | "CRAM-MD5" | "SCRAM-SHA-1" | "SCRAM-SHA-256"
    ) || matches!(mechanism, "SCRAM-SHA-1-PLUS" | "SCRAM-SHA-256-PLUS")
}

/// A connection that is encrypted and speaks the protocol, before signing in.
#[derive(Debug)]
pub(crate) struct Session {
    conn: Conn,
    service: Service,
    pub offer: Offer,
    /// It is Proton Mail Bridge.
    pub is_bridge: bool,
}

impl Session {
    pub(crate) async fn open(
        net: &NetContext,
        service: Service,
        host: &str,
        port: u16,
        tls: TlsMode,
    ) -> Result<Self> {
        Self::greet(net.connect(host, port, tls).await?, service, host).await
    }

    async fn greet(conn: Conn, service: Service, host: &str) -> Result<Self> {
        let mut session = Self {
            conn,
            service,
            offer: Offer::default(),
            is_bridge: false,
        };
        match service {
            Service::Imap => session.greet_imap(host).await?,
            Service::Pop3 => session.greet_pop3(host).await?,
            Service::Smtp => session.greet_smtp(host).await?,
            Service::Sieve => session.greet_sieve(host).await?,
        }
        Ok(session)
    }

    pub(crate) fn service(&self) -> Service {
        self.service
    }

    /// Says goodbye. The answer is of no interest, so this does not wait for it.
    pub(crate) async fn leave(mut self) {
        let goodbye: &[u8] = match self.service {
            Service::Imap => b"z LOGOUT\r\n",
            Service::Sieve => b"LOGOUT\r\n",
            Service::Pop3 | Service::Smtp => b"QUIT\r\n",
        };
        if self.conn.send(goodbye).await.is_ok() {
            self.conn.shutdown().await;
        }
    }

    // What every protocol needs.

    async fn line(&mut self) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.conn.read_line(LINE).await?).into_owned())
    }

    fn strange(&self) -> Error {
        let (host, port) = (self.conn.host(), self.conn.port());
        Error::protocol(format!(
            "{host} does not speak {} on port {port}",
            self.service.name()
        ))
    }

    fn turned_away(&self, said: &str) -> Error {
        Error::network(format!("{} turned the connection away", self.conn.host())).with_detail(said)
    }

    fn no_encryption(&self, said: &str) -> Error {
        let (host, port) = (self.conn.host(), self.conn.port());
        Error::tls_required(format!("{host} offers no encryption on port {port}")).with_detail(said)
    }

    fn busy(&self, said: &str) -> Error {
        Error::network(format!(
            "{} cannot sign anybody in at the moment",
            self.conn.host()
        ))
        .with_detail(said)
    }

    // IMAP

    async fn greet_imap(&mut self, host: &str) -> Result<()> {
        let greeting = self.line().await?;
        self.is_bridge = bridge::is_greeting(&greeting);
        let said = greeting.strip_prefix("* ").ok_or_else(|| self.strange())?;
        let (word, rest) = said.split_once(' ').unwrap_or((said, ""));
        match word.to_ascii_uppercase().as_str() {
            "OK" => {}
            "BYE" => return Err(self.turned_away(rest)),
            // Before STARTTLS this is a known trick to keep a program from encrypting. After it, or
            // on a connection encrypted from the start, whose mailbox would this be?
            "PREAUTH" => {
                return Err(Error::protocol(format!(
                    "{host} signs everybody in without asking"
                )));
            }
            _ => return Err(self.strange()),
        }
        if self.conn.needs_start_tls() {
            self.conn.send(b"a STARTTLS\r\n").await?;
            let (ok, said, _) = self.imap_answer("a").await?;
            if !ok {
                return Err(self.no_encryption(&said));
            }
            self.conn.start_tls(host).await?;
        } else if let Some(list) = rest
            .strip_prefix("[CAPABILITY ")
            .and_then(|r| r.split_once(']'))
        {
            return self.imap_capabilities(list.0);
        }
        self.conn.send(b"b CAPABILITY\r\n").await?;
        let (ok, _, lines) = self.imap_answer("b").await?;
        let list = lines
            .iter()
            .find_map(|l| strip_word(l.strip_prefix("* ")?, "CAPABILITY"));
        match list {
            Some(list) if ok => self.imap_capabilities(list),
            _ => Err(self.strange()),
        }
    }

    fn imap_capabilities(&mut self, list: &str) -> Result<()> {
        let list = list.to_ascii_uppercase();
        if !list
            .split_ascii_whitespace()
            .any(|c| c == "IMAP4REV1" || c == "IMAP4REV2")
        {
            return Err(self.strange());
        }
        self.offer.command = !list.split_ascii_whitespace().any(|c| c == "LOGINDISABLED");
        for capability in list.split_ascii_whitespace() {
            if let Some(mechanism) = capability.strip_prefix("AUTH=") {
                self.offer.add(mechanism);
            }
        }
        Ok(())
    }

    /// The lines up to the one with the tag: whether it says OK, what it says, and the ones before.
    async fn imap_answer(&mut self, tag: &str) -> Result<(bool, String, Vec<String>)> {
        let mut lines = Vec::new();
        for _ in 0..MAX_LINES {
            let line = self.line().await?;
            let Some(rest) = line.strip_prefix(tag).and_then(|r| r.strip_prefix(' ')) else {
                lines.push(line);
                continue;
            };
            let (word, said) = rest.split_once(' ').unwrap_or((rest, ""));
            return Ok((word.eq_ignore_ascii_case("OK"), said.to_owned(), lines));
        }
        Err(self.strange())
    }

    // POP3

    async fn greet_pop3(&mut self, host: &str) -> Result<()> {
        let greeting = self.line().await?;
        if let Some(said) = greeting.strip_prefix("-ERR") {
            return Err(self.turned_away(said.trim()));
        }
        if !greeting.starts_with("+OK") {
            return Err(self.strange());
        }
        if self.conn.needs_start_tls() {
            self.conn.send(b"STLS\r\n").await?;
            let said = self.line().await?;
            if !said.starts_with("+OK") {
                return Err(self.no_encryption(said.trim_start_matches("-ERR").trim()));
            }
            self.conn.start_tls(host).await?;
        }
        self.conn.send(b"CAPA\r\n").await?;
        let mut listed = false;
        if self.line().await?.starts_with("+OK") {
            let mut left = MAX_LINES;
            loop {
                let line = self.line().await?;
                if line == "." {
                    break;
                }
                left = left.checked_sub(1).ok_or_else(|| self.strange())?;
                if let Some(names) = strip_word(&line, "SASL") {
                    self.offer.add(names);
                    listed = true;
                } else if line.trim().eq_ignore_ascii_case("USER") {
                    self.offer.command = true;
                }
            }
        }
        // Old servers know only this, and some newer ones forget to say so.
        self.offer.command |= !listed;
        Ok(())
    }

    // SMTP

    async fn greet_smtp(&mut self, host: &str) -> Result<()> {
        let (code, lines) = self.smtp_answer().await?;
        match code {
            220 => {}
            400..=599 => return Err(self.turned_away(&lines.join(" "))),
            _ => return Err(self.strange()),
        }
        let mut lines = self.hello().await?;
        if self.conn.needs_start_tls() {
            self.conn.send(b"STARTTLS\r\n").await?;
            let (code, said) = self.smtp_answer().await?;
            if code != 220 {
                return Err(self.no_encryption(&said.join(" ")));
            }
            self.conn.start_tls(host).await?;
            lines = self.hello().await?;
        }
        for line in &lines {
            // The equals sign is from before there was a standard.
            match line.split_once([' ', '=']) {
                Some((word, names)) if word.eq_ignore_ascii_case("AUTH") => self.offer.add(names),
                _ => {}
            }
        }
        if self.offer.mechanisms.is_empty() {
            let port = self.conn.port();
            return Err(Error::unsupported(format!(
                "{host} has nobody sign in to send mail on port {port}"
            )));
        }
        Ok(())
    }

    /// What the server can do, one line each.
    async fn hello(&mut self) -> Result<Vec<String>> {
        // The name of this computer is nobody's business.
        self.conn.send(b"EHLO [127.0.0.1]\r\n").await?;
        let (code, mut lines) = self.smtp_answer().await?;
        if code != 250 {
            return Err(self.strange());
        }
        lines.drain(..1.min(lines.len()));
        Ok(lines)
    }

    async fn smtp_answer(&mut self) -> Result<(u16, Vec<String>)> {
        let mut lines = Vec::new();
        for _ in 0..MAX_LINES {
            let line = self.line().await?;
            let code = line
                .get(..3)
                .filter(|c| c.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|c| c.parse().ok());
            let (Some(code), rest) = (code, line.get(3..).unwrap_or_default()) else {
                return Err(self.strange());
            };
            lines.push(rest.get(1..).unwrap_or_default().to_owned());
            match rest.bytes().next() {
                Some(b'-') => {}
                Some(b' ') | None => return Ok((code, lines)),
                Some(_) => return Err(self.strange()),
            }
        }
        Err(self.strange())
    }

    // ManageSieve

    async fn greet_sieve(&mut self, host: &str) -> Result<()> {
        self.sieve_capabilities().await?;
        if self.conn.needs_start_tls() {
            self.conn.send(b"STARTTLS\r\n").await?;
            let said = self.line().await?;
            if strip_word(&said, "OK").is_none() {
                return Err(self.no_encryption(&said));
            }
            self.conn.start_tls(host).await?;
            self.offer = Offer::default();
            // Comes without asking.
            self.sieve_capabilities().await?;
        }
        Ok(())
    }

    async fn sieve_capabilities(&mut self) -> Result<()> {
        for _ in 0..MAX_LINES {
            let line = self.line().await?;
            if let Some(said) = strip_word(&line, "BYE").or_else(|| strip_word(&line, "NO")) {
                return Err(self.turned_away(said));
            }
            if strip_word(&line, "OK").is_some() {
                return Ok(());
            }
            let mut quoted = line.split('"');
            let (Some(""), Some(name)) = (quoted.next(), quoted.next()) else {
                return Err(self.strange());
            };
            if name.eq_ignore_ascii_case("SASL") {
                self.offer.add(quoted.nth(1).unwrap_or_default());
            }
        }
        Err(self.strange())
    }

    // Signing in

    /// Signs in to see whether the server accepts it. `Auth` means that it does not; that it cannot
    /// say at the moment is a `Network` error. Not for ManageSieve, which has the same password as
    /// IMAP.
    pub(crate) async fn sign_in(
        &mut self,
        username: &str,
        credential: &Credential,
        method: AuthMethod,
    ) -> Result<()> {
        let options = SaslOptions {
            offered: &self.offer.mechanisms,
            method,
            username,
            credential,
        };
        let sasl = match (Sasl::new(&options, &self.conn.channel()?), credential) {
            (Ok(sasl), _) => sasl,
            // Both hand over the password as it is, so this is no weaker than what was asked for.
            (Err(_), Credential::Password(password))
                if self.offer.command
                    && matches!(
                        method,
                        AuthMethod::Auto | AuthMethod::Plain | AuthMethod::Login
                    ) =>
            {
                return self.command(username, password.expose_secret()).await;
            }
            (Err(e), _) => return Err(e),
        };
        match self.service {
            Service::Imap => self.sasl_imap(sasl).await,
            Service::Pop3 => self.sasl_pop3(sasl).await,
            Service::Smtp => self.sasl_smtp(sasl).await,
            Service::Sieve => Err(Error::internal("Nobody signs in to ManageSieve here")),
        }
    }

    async fn sasl_imap(&mut self, mut sasl: Sasl) -> Result<()> {
        self.conn.queue(b"c AUTHENTICATE ");
        self.conn.queue(sasl.mechanism().as_bytes());
        self.conn.send(b"\r\n").await?;
        for _ in 0..MAX_LINES {
            let line = self.line().await?;
            if let Some(challenge) = line.strip_prefix('+') {
                self.answer(&mut sasl, challenge).await?;
            } else if let Some(said) = line.strip_prefix("c ") {
                return match strip_word(said, "OK") {
                    Some(_) => sasl.finish(None),
                    None => Err(self.refused_imap(said, || sasl.rejected())),
                };
            }
        }
        Err(self.strange())
    }

    async fn sasl_pop3(&mut self, mut sasl: Sasl) -> Result<()> {
        self.conn.queue(b"AUTH ");
        self.conn.queue(sasl.mechanism().as_bytes());
        self.conn.send(b"\r\n").await?;
        for _ in 0..MAX_CHALLENGES {
            let line = self.line().await?;
            if line.starts_with("+OK") {
                return sasl.finish(None);
            }
            match line.strip_prefix('+') {
                Some(challenge) => self.answer(&mut sasl, challenge).await?,
                None => return Err(self.refused_pop3(&line, || sasl.rejected())),
            }
        }
        Err(self.strange())
    }

    async fn sasl_smtp(&mut self, mut sasl: Sasl) -> Result<()> {
        self.conn.queue(b"AUTH ");
        self.conn.queue(sasl.mechanism().as_bytes());
        self.conn.send(b"\r\n").await?;
        for _ in 0..MAX_CHALLENGES {
            let (code, lines) = self.smtp_answer().await?;
            let said = lines.join(" ");
            match code {
                235 => return sasl.finish(None),
                334 => self.answer(&mut sasl, &said).await?,
                400..=499 => return Err(self.busy(&said)),
                _ => return Err(sasl.rejected().with_detail(said)),
            }
        }
        Err(self.strange())
    }

    async fn answer(&mut self, sasl: &mut Sasl, challenge: &str) -> Result<()> {
        let answer = sasl.respond(challenge.trim().as_bytes())?;
        self.conn.send_secret(&[answer.as_bytes(), b"\r\n"]).await
    }

    /// The commands from before SASL.
    async fn command(&mut self, username: &str, password: &str) -> Result<()> {
        if [username, password]
            .iter()
            .any(|s| s.contains(['\r', '\n', '\0']))
        {
            return Err(Error::invalid(
                "The user name or password contains characters that cannot be sent",
            ));
        }
        let refused = || Error::auth("The server did not accept the user name or password");
        if self.service == Service::Pop3 {
            for (word, value) in [("USER ", username), ("PASS ", password)] {
                self.conn
                    .send_secret(&[word.as_bytes(), value.as_bytes(), b"\r\n"])
                    .await?;
                let line = self.line().await?;
                if !line.starts_with("+OK") {
                    return Err(self.refused_pop3(&line, refused));
                }
            }
            return Ok(());
        }
        // Announced with their length, any characters may be in there.
        self.conn
            .send(format!("c LOGIN {{{}}}\r\n", username.len()).as_bytes())
            .await?;
        let length = format!(" {{{}}}\r\n", password.len());
        for parts in [[username, &length], [password, "\r\n"]] {
            loop {
                let line = self.line().await?;
                if line.starts_with('+') {
                    break;
                }
                if let Some(said) = line.strip_prefix("c ") {
                    return Err(self.refused_imap(said, refused));
                }
            }
            self.conn.send_secret(&parts.map(str::as_bytes)).await?;
        }
        let (ok, said, _) = self.imap_answer("c").await?;
        if ok {
            Ok(())
        } else {
            Err(self.refused_imap(&said, refused))
        }
    }

    fn refused_imap(&self, said: &str, rejected: impl FnOnce() -> Error) -> Error {
        let words = strip_word(said, "NO").unwrap_or(said);
        if ["[UNAVAILABLE]", "[INUSE]", "[SERVERBUG]"]
            .iter()
            .any(|code| words.to_ascii_uppercase().starts_with(code))
        {
            return self.busy(words);
        }
        rejected().with_detail(words)
    }

    fn refused_pop3(&self, said: &str, rejected: impl FnOnce() -> Error) -> Error {
        let words = strip_word(said, "-ERR").unwrap_or(said);
        if ["[SYS/TEMP]", "[IN-USE]", "[LOGIN-DELAY]"]
            .iter()
            .any(|code| words.to_ascii_uppercase().starts_with(code))
        {
            return self.busy(words);
        }
        rejected().with_detail(words)
    }
}

/// What follows a word at the start of a line, in any case. `None` if the line starts otherwise.
fn strip_word<'a>(line: &'a str, word: &str) -> Option<&'a str> {
    let start = line.get(..word.len())?;
    let rest = line.get(word.len()..)?;
    (start.eq_ignore_ascii_case(word) && (rest.is_empty() || rest.starts_with([' ', '\t'])))
        .then(|| rest.trim())
}

#[cfg(test)]
mod tests;
