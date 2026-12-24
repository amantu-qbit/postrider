//! What runs where. The layout is the same as in `testbed/up`.

/// The mail stores a test user can live on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Server {
    /// Dovecot with every extension it has. Users are `…@full.test`.
    Full,
    /// Dovecot that only admits to bare IMAP4rev1, with folders below `INBOX.`.
    /// Users are `…@minimal.test`.
    Minimal,
    /// Stalwart, with IMAP4rev2 and JMAP. Users are `…@stalwart.test`.
    Stalwart,
}

impl Server {
    /// For tests that have to work with every server.
    pub const ALL: [Self; 3] = [Self::Full, Self::Minimal, Self::Stalwart];

    /// The part of every user name after the `@`.
    pub fn domain(self) -> &'static str {
        match self {
            Self::Full => "full.test",
            Self::Minimal => "minimal.test",
            Self::Stalwart => "stalwart.test",
        }
    }
    /// The directory below `testbed/run`.
    pub(crate) fn directory(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Minimal => "minimal",
            Self::Stalwart => "stalwart",
        }
    }
}

/// Ports of a mail store. Those called `…_plain` accept passwords in clear text and are meant for
/// tests that look at the conversation or cut it at a certain word, see [`crate::lag`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ports {
    /// IMAP with STARTTLS. Refuses passwords (`LOGINDISABLED`) until TLS is active.
    pub imap: u16,
    /// IMAP with TLS from the first byte.
    pub imaps: u16,
    /// IMAP that takes passwords in clear text.
    pub imap_plain: u16,
    /// IMAP that does not offer STARTTLS, but would accept a password. Not on Stalwart.
    pub imap_no_starttls: Option<u16>,
    /// POP3 with STLS. Refuses passwords until TLS is active.
    pub pop3: u16,
    /// POP3 with TLS from the first byte.
    pub pop3s: u16,
    /// POP3 that takes passwords in clear text.
    pub pop3_plain: u16,
    /// ManageSieve with STARTTLS. Refuses passwords until TLS is active. Not on the minimal server.
    pub sieve: Option<u16>,
    /// ManageSieve that takes passwords in clear text.
    pub sieve_plain: Option<u16>,
    /// Delivery without sign-in. [`Testbed::deliver`](crate::Testbed::deliver) is easier to use.
    pub lmtp: u16,
}

/// Ports of a submission server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submission {
    /// STARTTLS and a password are required.
    pub submission: u16,
    /// TLS from the first byte; a password is required.
    pub submissions: u16,
    /// No TLS, and it does not offer any.
    pub plain: u16,
    /// The `SIZE` it announces and enforces.
    pub size_limit: u64,
}

/// The JMAP interface of [`Server::Stalwart`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Jmap {
    /// Where a client starts. The addresses in the session object point to the port below.
    pub session_url: String,
    /// The port of `session_url`.
    pub https: u16,
    /// The same service, except that the session object names the host and port that the client
    /// used. Put [`crate::lag`] in front of this one: behind the other port, a client would follow
    /// the addresses in the session object past the proxy.
    pub https_any_port: u16,
    /// Without TLS. The addresses in the session object point to the `https` port.
    pub http: u16,
}

/// IMAP ports with TLS from the first byte and something wrong with the certificate. Behind them is
/// [`Server::Full`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadTls {
    /// For `localhost`, but issued by itself.
    pub self_signed: u16,
    /// Issued by the test CA, expired in 2020.
    pub expired: u16,
    /// Issued by the test CA for `mail.elsewhere.test`.
    pub wrong_host: u16,
}

/// The authorization server. Its metadata is at `/.well-known/oauth-authorization-server`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuth {
    /// Without TLS.
    pub http: u16,
    /// With the certificate of the test CA.
    pub https: u16,
}
