//! Signing in with SASL (RFC 4422), independent of the protocol around it.
//!
//! IMAP, SMTP, POP3 and ManageSieve all carry the same messages as base64 text, so that is what
//! goes in and out here:
//!
//! ```no_run
//! # async fn f(conn: &mut pr_net::Conn, credential: &pr_types::Credential) -> pr_types::Result<()> {
//! use pr_net::{Sasl, SaslOptions};
//! use pr_types::AuthMethod;
//!
//! let offered = ["PLAIN", "SCRAM-SHA-256"];
//! let options = SaslOptions { offered: &offered, method: AuthMethod::Auto, username: "user@example.com", credential };
//! let mut sasl = Sasl::new(&options, &conn.channel()?)?;
//! conn.queue(b"a1 AUTHENTICATE ");
//! conn.queue(sasl.mechanism().as_bytes());
//! conn.send(b"\r\n").await?;
//! loop {
//!     let line = conn.read_line(8192).await?;
//!     if let Some(challenge) = line.strip_prefix(b"+") {
//!         let answer = sasl.respond(challenge)?;
//!         conn.send_secret(&[answer.as_bytes(), b"\r\n"]).await?;
//!     } else if line.starts_with(b"a1 OK") {
//!         return sasl.finish(None);
//!     } else {
//!         return Err(sasl.rejected());
//!     }
//! }
//! # }
//! ```

mod scram;

use base64::{
    Engine as _, alphabet,
    engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig},
};
use hmac::{Hmac, KeyInit, Mac};
use pr_types::{AuthMethod, Credential, Error, Result};
use rustls::{ClientConnection, ProtocolVersion};
use scram::{Hash, Scram};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use std::fmt;
use zeroize::Zeroizing;

/// Some servers leave out the padding.
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// The connection as far as signing in is concerned.
///
/// Only [`Conn::channel`](crate::Conn::channel) hands these out, and only when the connection is
/// encrypted or stays within this machine. No password can therefore be sent in the clear.
#[derive(Debug, Clone)]
pub struct Channel {
    host: String,
    port: u16,
    binding: Option<Binding>,
}

impl Channel {
    pub(crate) fn new(host: String, port: u16, binding: Option<Binding>) -> Self {
        Self {
            host,
            port,
            binding,
        }
    }
}

/// The `tls-exporter` channel binding (RFC 9266), a value both ends of one TLS connection derive
/// and nobody in between can.
///
/// TLS 1.2 has no equivalent that rustls offers, so the PLUS mechanisms need TLS 1.3.
#[derive(Clone)]
pub(crate) struct Binding([u8; 32]);

impl Binding {
    pub(crate) fn of(session: &ClientConnection) -> Option<Self> {
        if session.protocol_version() != Some(ProtocolVersion::TLSv1_3) {
            return None;
        }
        session
            .export_keying_material([0; 32], b"EXPORTER-Channel-Binding", None)
            .ok()
            .map(Self)
    }
}

impl fmt::Debug for Binding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Binding")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mechanism {
    ScramSha256Plus,
    ScramSha1Plus,
    ScramSha256,
    ScramSha1,
    Plain,
    Login,
    CramMd5,
    OAuthBearer,
    XOAuth2,
}

impl Mechanism {
    fn name(self) -> &'static str {
        match self {
            Self::ScramSha256Plus => "SCRAM-SHA-256-PLUS",
            Self::ScramSha1Plus => "SCRAM-SHA-1-PLUS",
            Self::ScramSha256 => "SCRAM-SHA-256",
            Self::ScramSha1 => "SCRAM-SHA-1",
            Self::Plain => "PLAIN",
            Self::Login => "LOGIN",
            Self::CramMd5 => "CRAM-MD5",
            Self::OAuthBearer => "OAUTHBEARER",
            Self::XOAuth2 => "XOAUTH2",
        }
    }
}

/// In order of preference.
const PASSWORD: [Mechanism; 7] = [
    Mechanism::ScramSha256Plus,
    Mechanism::ScramSha1Plus,
    Mechanism::ScramSha256,
    Mechanism::ScramSha1,
    Mechanism::Plain,
    Mechanism::Login,
    Mechanism::CramMd5,
];
/// The same for a password that SCRAM may garble. See [`Sasl`].
const PASSWORD_AMBIGUOUS: [Mechanism; 7] = [
    Mechanism::Plain,
    Mechanism::Login,
    Mechanism::ScramSha256Plus,
    Mechanism::ScramSha1Plus,
    Mechanism::ScramSha256,
    Mechanism::ScramSha1,
    Mechanism::CramMd5,
];
const TOKEN: [Mechanism; 2] = [Mechanism::OAuthBearer, Mechanism::XOAuth2];

/// Everything that decides how to sign in.
#[derive(Clone, Copy)]
pub struct SaslOptions<'a, S> {
    /// The mechanisms the server lists, in any order and case. They have to come from the
    /// encrypted connection, not from before STARTTLS.
    pub offered: &'a [S],
    /// The account's setting.
    pub method: AuthMethod,
    /// Who is signing in.
    pub username: &'a str,
    /// The password or token.
    pub credential: &'a Credential,
}

impl<S: AsRef<str>> fmt::Debug for SaslOptions<'_, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let offered: Vec<&str> = self.offered.iter().map(AsRef::as_ref).collect();
        f.debug_struct("SaslOptions")
            .field("offered", &offered)
            .field("method", &self.method)
            .finish_non_exhaustive()
    }
}

/// One attempt to sign in.
///
/// With [`AuthMethod::Auto`] the strongest mechanism the server offers is used: SCRAM, which does
/// not tell the server the password and makes it prove that it knows it, then PLAIN, LOGIN and
/// CRAM-MD5. Tokens go through OAUTHBEARER or XOAUTH2.
///
/// There is one exception. Servers disagree about what SCRAM does to characters that have a
/// compatibility equivalent, such as `µ` or `´`: the standard replaces them, Dovecot does not. If
/// the password contains one, PLAIN is preferred, which leaves this to the server.
pub struct Sasl {
    mechanism: Mechanism,
    username: String,
    secret: SecretString,
    channel: Channel,
    step: Step,
}

enum Step {
    /// Nothing has been said yet.
    Start,
    /// LOGIN is waiting for the prompt for the password.
    LoginPassword,
    Scram(Box<Scram>),
    /// The client has said everything.
    Sent,
    /// The server has explained why it refuses the token.
    TokenRefused(TokenError),
    /// SCRAM: the server has proven itself.
    Verified,
}

/// The error message of XOAUTH2 and OAUTHBEARER (RFC 7628).
#[derive(Default, Deserialize)]
#[serde(default)]
struct TokenError {
    status: String,
}

impl Sasl {
    /// Chooses the mechanism. Fails with `Unsupported` if the server offers none that fits, and
    /// with `Auth` if it only takes tokens and the account has a password.
    pub fn new<S: AsRef<str>>(options: &SaslOptions<'_, S>, channel: &Channel) -> Result<Self> {
        use Mechanism as M;
        let SaslOptions {
            offered,
            method,
            username,
            credential,
        } = options;
        let offers = |m: Mechanism| {
            offered
                .iter()
                .any(|o| o.as_ref().eq_ignore_ascii_case(m.name()))
        };
        // These would change the meaning of the messages they are put into.
        if username.is_empty() || username.contains(char::is_control) {
            return Err(Error::invalid(
                "The user name is empty or contains control characters",
            ));
        }
        let (secret, candidates): (_, &[Mechanism]) = match (credential, method) {
            (Credential::Password(password), method) => {
                if password.expose_secret().contains('\0') {
                    return Err(Error::invalid("A password cannot contain a null character"));
                }
                let candidates: &[Mechanism] = match method {
                    AuthMethod::Auto if scram::is_ambiguous(username, password.expose_secret()) => {
                        &PASSWORD_AMBIGUOUS
                    }
                    AuthMethod::Auto => &PASSWORD,
                    AuthMethod::Plain => &[M::Plain],
                    AuthMethod::Login => &[M::Login],
                    AuthMethod::CramMd5 => &[M::CramMd5],
                    AuthMethod::ScramSha1 => &[M::ScramSha1Plus, M::ScramSha1],
                    AuthMethod::ScramSha256 => &[M::ScramSha256Plus, M::ScramSha256],
                    AuthMethod::OAuth2 => {
                        return Err(Error::auth(
                            "This account signs in through the browser, not with a password",
                        ));
                    }
                };
                (password, candidates)
            }
            (Credential::Bearer(token), AuthMethod::Auto | AuthMethod::OAuth2) => {
                if !token.expose_secret().bytes().all(|b| b.is_ascii_graphic()) {
                    return Err(Error::invalid(
                        "The access token contains characters no token has",
                    ));
                }
                (token, &TOKEN)
            }
            (Credential::Bearer(_), _) => {
                return Err(Error::invalid(
                    "The chosen sign-in method needs a password, not a token",
                ));
            }
        };
        let usable = |m: &Mechanism| match m {
            M::ScramSha256Plus | M::ScramSha1Plus => channel.binding.is_some() && offers(*m),
            m => offers(*m),
        };
        let Some(mechanism) = candidates.iter().copied().find(usable) else {
            return Err(match credential {
                Credential::Password(_) if PASSWORD.iter().any(usable) => {
                    Error::unsupported("The server does not offer the chosen way to sign in")
                }
                Credential::Password(_) if TOKEN.iter().any(usable) => Error::auth(
                    "The server accepts no passwords, only signing in through the browser",
                ),
                _ => {
                    Error::unsupported("The server offers no way to sign in that fits this account")
                }
            });
        };
        let step = match mechanism {
            M::ScramSha256Plus | M::ScramSha256 | M::ScramSha1Plus | M::ScramSha1 => {
                let hash = match mechanism {
                    M::ScramSha256Plus | M::ScramSha256 => Hash::Sha256,
                    _ => Hash::Sha1,
                };
                let binding = match (&channel.binding, mechanism) {
                    (Some(b), M::ScramSha256Plus | M::ScramSha1Plus) => {
                        scram::ChannelBinding::Used(b.0)
                    }
                    // Tells the server that binding would have been possible. One that did offer
                    // it then knows that somebody has removed the offer on the way.
                    (Some(_), _) if !offers(M::ScramSha256Plus) && !offers(M::ScramSha1Plus) => {
                        scram::ChannelBinding::NotOffered
                    }
                    _ => scram::ChannelBinding::Unavailable,
                };
                Step::Scram(Box::new(Scram::new(
                    hash,
                    username,
                    binding,
                    scram::nonce()?,
                )))
            }
            _ => Step::Start,
        };
        Ok(Self {
            mechanism,
            username: (*username).to_owned(),
            secret: secret.clone(),
            channel: channel.clone(),
            step,
        })
    }

    /// The name to put into the command.
    pub fn mechanism(&self) -> &'static str {
        self.mechanism.name()
    }

    /// What can be sent right along with the command, which saves a round trip. `None` if the
    /// server speaks first. Leave this out if the protocol or the server does not allow it, and
    /// [`respond`](Self::respond) gives the same answer to the empty challenge that follows.
    pub fn initial(&mut self) -> Result<Option<Zeroizing<String>>> {
        match (&self.step, self.mechanism) {
            (Step::Start, Mechanism::Login | Mechanism::CramMd5) => Ok(None),
            (Step::Start, _) => self.respond(b"").map(Some),
            (Step::Scram(scram), _) if !scram.started() => self.respond(b"").map(Some),
            _ => Ok(None),
        }
    }

    /// Answers a challenge of the server. Both are base64 without line ends; an empty answer is an
    /// empty string.
    ///
    /// An error means that the attempt has to be abandoned, usually by closing the connection.
    pub fn respond(&mut self, challenge: &[u8]) -> Result<Zeroizing<String>> {
        let challenge = Zeroizing::new(decode(challenge));
        let answer = self.answer(&challenge)?;
        Ok(Zeroizing::new(BASE64.encode(&*answer)))
    }

    fn answer(&mut self, challenge: &Decoded) -> Result<Zeroizing<Vec<u8>>> {
        let secret = self.secret.expose_secret();
        let (answer, next) = match (&mut self.step, self.mechanism) {
            (Step::Scram(scram), _) => {
                let answer = scram.respond(challenge.require()?, secret)?;
                if scram.verified() {
                    (answer, Step::Verified)
                } else {
                    return Ok(answer);
                }
            }
            (Step::Start, Mechanism::Plain) => {
                (concat(&["\0", &self.username, "\0", secret]), Step::Sent)
            }
            (Step::Start, Mechanism::Login) => (concat(&[&self.username]), Step::LoginPassword),
            (Step::LoginPassword, Mechanism::Login) => (concat(&[secret]), Step::Sent),
            (Step::Start, Mechanism::CramMd5) => (
                cram_md5(&self.username, secret, challenge.require()?)?,
                Step::Sent,
            ),
            (Step::Start, Mechanism::XOAuth2) => (
                concat(&[
                    "user=",
                    &self.username,
                    "\x01auth=Bearer ",
                    secret,
                    "\x01\x01",
                ]),
                Step::Sent,
            ),
            (Step::Start, Mechanism::OAuthBearer) => {
                let port = self.channel.port.to_string();
                let user = scram::escape(&self.username);
                let message = concat(&[
                    "n,a=",
                    &user,
                    ",\x01host=",
                    &self.channel.host,
                    "\x01port=",
                    &port,
                    "\x01auth=Bearer ",
                    secret,
                    "\x01\x01",
                ]);
                (message, Step::Sent)
            }
            // The server says why it refuses, and wants to hear something before it says so in
            // terms of the protocol.
            (Step::Sent, m @ (Mechanism::XOAuth2 | Mechanism::OAuthBearer)) => {
                let error = serde_json::from_slice(challenge.lenient()).unwrap_or_default();
                let answer = if m == Mechanism::OAuthBearer {
                    concat(&["\x01"])
                } else {
                    concat(&[])
                };
                (answer, Step::TokenRefused(error))
            }
            _ => {
                return Err(Error::protocol(
                    "The server keeps asking although everything has been said",
                ));
            }
        };
        self.step = next;
        Ok(answer)
    }

    /// Must be called when the server reports success, with the data that came along, if any
    /// (base64, as in ManageSieve's `OK (SASL "…")`).
    ///
    /// Fails if SCRAM was used and the server did not prove that it knows the password. It may be
    /// an impostor then, and the connection must not be used.
    pub fn finish(mut self, data: Option<&[u8]>) -> Result<()> {
        if let Some(data) = data
            && matches!(self.step, Step::Scram(_))
        {
            self.respond(data)?;
        }
        match self.step {
            Step::Sent | Step::Verified => Ok(()),
            Step::Scram(_) => Err(scram::impostor()),
            _ => Err(Error::protocol(
                "The server reports success before the sign-in was complete",
            )),
        }
    }

    /// The error for a server that turns the attempt down; add its words with `with_detail`.
    ///
    /// Not for replies that only ask to try again later: `454` in SMTP, `[UNAVAILABLE]` in IMAP,
    /// `[SYS/TEMP]`, `[IN-USE]` and `[LOGIN-DELAY]` in POP3, `(TRYLATER)` in ManageSieve. They say
    /// nothing about the password, and the user must not be asked for it. Make a `Network` error of
    /// them.
    ///
    /// Some servers offer SCRAM although they do not have what it takes for this user. When an
    /// account is set up, a refused SCRAM is worth a second attempt with [`AuthMethod::Plain`]. That
    /// must not happen by itself later on: it would hand the password to an impostor.
    pub fn rejected(&self) -> Error {
        match (&self.step, self.mechanism) {
            (Step::TokenRefused(e), _) if e.status == "insufficient_scope" => {
                Error::auth("The permission given in the browser does not include access to mail")
            }
            (_, Mechanism::XOAuth2 | Mechanism::OAuthBearer) => Error::auth(
                "The server did not accept the sign-in from the browser. It may have expired",
            ),
            _ => Error::auth("The server did not accept the user name or password"),
        }
    }
}

impl fmt::Debug for Sasl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sasl")
            .field("mechanism", &self.mechanism())
            .finish_non_exhaustive()
    }
}

/// A challenge, which some servers send as plain text where nobody is meant to read it.
struct Decoded {
    raw: Vec<u8>,
    decoded: Option<Vec<u8>>,
}

fn decode(text: &[u8]) -> Decoded {
    let text = text.trim_ascii();
    // `=` stands for data that is there but empty.
    let decoded = if text == b"=" {
        Some(Vec::new())
    } else {
        BASE64.decode(text).ok()
    };
    Decoded {
        raw: text.to_vec(),
        decoded,
    }
}

impl Decoded {
    fn require(&self) -> Result<&[u8]> {
        self.decoded
            .as_deref()
            .ok_or_else(|| Error::protocol("The server sent an unreadable challenge"))
    }

    fn lenient(&self) -> &[u8] {
        self.decoded.as_deref().unwrap_or(&self.raw)
    }
}

impl zeroize::Zeroize for Decoded {
    fn zeroize(&mut self) {
        self.raw.zeroize();
        self.decoded.zeroize();
    }
}

/// Joins the parts without leaving copies of them in outgrown buffers.
fn concat(parts: &[&str]) -> Zeroizing<Vec<u8>> {
    let mut out = Zeroizing::new(Vec::with_capacity(parts.iter().map(|p| p.len()).sum()));
    for part in parts {
        out.extend_from_slice(part.as_bytes());
    }
    out
}

/// RFC 2195: the HMAC-MD5 of the challenge with the password as the key.
fn cram_md5(username: &str, password: &str, challenge: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let mut mac = Hmac::<md5::Md5>::new_from_slice(password.as_bytes())
        .map_err(|_| Error::internal("HMAC does not take the password"))?;
    mac.update(challenge);
    let digest: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(concat(&[username, " ", &digest]))
}

#[cfg(test)]
mod tests;
