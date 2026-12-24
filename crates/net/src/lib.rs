//! Everything that opens a socket: TLS dialing, buffered protocol I/O, SASL and HTTP clients.
//!
//! [`NetContext`] holds what all connections share: trusted certificate authorities, the user's
//! certificate exceptions, the proxy and remembered TLS sessions. From it come
//!
//! * [`Conn`] with [`NetContext::connect`], for IMAP, SMTP, POP3 and ManageSieve,
//! * HTTP clients with [`NetContext::http`] and its siblings, see [`http`].
//!
//! [`Sasl`] signs in on a [`Conn`].
//!
//! The rules that hold everywhere:
//!
//! * TLS 1.2 or 1.3 with post-quantum key exchange where the server supports it. Certificates are
//!   checked by the operating system's rules.
//! * An exception accepts one certificate for one host and port and nothing else, and only for the
//!   servers of an account.
//! * Unencrypted connections stay within this machine. STARTTLS either succeeds or fails, and
//!   nothing but the commands leading there is sent before it.
//! * Errors name servers but contain neither credentials nor anything a server sent, except the
//!   facts of a certificate that needs a decision.
//!
//! The same goes for logs, which do not even name servers. But the libraries underneath do: the
//! certificate verifier with level `error`, reqwest and hyper with `debug`, all through the `log`
//! crate. A log that is kept should therefore only take targets that start with `pr_`.

mod conn;
mod context;
mod dial;
mod host;
pub mod http;
mod proxy;
mod sasl;
mod tls;

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod testing;

pub use conn::{BoxIo, Conn, Io};
pub use context::{NetContext, NetOptions};
pub use proxy::Proxy;
pub use sasl::{Channel, Sasl, SaslOptions};
pub use tls::{CertificateException, SeenCertificate, Standing, TlsInfo, roots_from_pem};
