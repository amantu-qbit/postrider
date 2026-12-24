//! Proton Mail Bridge on this computer: whether it runs, and at which ports.
//!
//! Proton encrypts mail in a way of its own. Bridge is the program that translates, and mail programs talk to
//! it as if it was a server. Nothing but the user can tell its password, but the rest can be found out. Its
//! settings are encrypted, so nothing is read there: it is asked over the network of this computer, which is
//! what any mail program does. Nothing here signs in.
//!
//! *How it is recognised.* In IMAP it says its name first of all. When it is set to SSL nobody hears that before
//! its certificate is accepted, but that one names Proton. In SMTP it does not introduce itself, so there it is
//! whoever has the same certificate.
//!
//! *Its ports* are 1143 and 1025. If another program has one of them when Bridge starts for the first time, it
//! takes the next one that is free (`FindFreePortFrom` in its source code).

use futures_util::future::join_all;
use pr_net::{Conn, NetContext};
use pr_types::api::{BridgePort, BridgeSearch, LocalProgram};
use pr_types::{CertificateProblem, Error, Result, TlsMode};
use std::time::Duration;
use tokio::time::timeout;

/// Bridge listens here and nowhere else.
const HOST: &str = "127.0.0.1";
const IMAP: u16 = 1143;
const SMTP: u16 = 1025;
/// How many ports are tried, beginning with the usual one.
const NEXT: u16 = 5;
/// A program on this computer that has not said anything by now waits for us to begin, with TLS.
const FIRST_WORD: Duration = Duration::from_millis(1200);
/// For everything that happens at one port with one kind of encryption.
const VISIT: Duration = Duration::from_secs(4);
const LINE: usize = 4 * 1024;
const MAX_LINES: usize = 40;

/// What was found, and what is wrong with the certificate.
#[derive(Debug)]
pub struct FoundBridge {
    /// Without the certificate: whether an exception can be made is not decided here.
    pub search: BridgeSearch,
    /// The error that Bridge's certificate leads to. It belongs to the port for IMAP.
    pub untrusted: Option<Error>,
}

/// Looks for Bridge at these ports, or at the usual ones.
pub async fn find_bridge(
    net: &NetContext,
    imap_port: Option<u16>,
    smtp_port: Option<u16>,
) -> FoundBridge {
    let imap = join_all(ports(imap_port, IMAP).map(|port| visit(net, port, Speaks::Imap)));
    let smtp = join_all(ports(smtp_port, SMTP).map(|port| visit(net, port, Speaks::Smtp)));
    let (imap, smtp) = tokio::join!(imap, smtp);
    let mut other = None;
    for (port, answer) in imap {
        match answer {
            Answer::Nobody => {}
            Answer::Other(name) => {
                other = other.or_else(|| {
                    let name = name.map(str::to_owned);
                    Some(LocalProgram { port, name })
                });
            }
            Answer::Bridge(bridge) => {
                let sending = smtp.into_iter().find_map(|(port, answer)| match answer {
                    Answer::Bridge(b) if b.sha256 == bridge.sha256 => {
                        Some(BridgePort { port, tls: b.tls })
                    }
                    _ => None,
                });
                return FoundBridge {
                    search: BridgeSearch {
                        imap: Some(BridgePort {
                            port,
                            tls: bridge.tls,
                        }),
                        smtp: sending,
                        certificate: None,
                        other: None,
                    },
                    untrusted: bridge.untrusted,
                };
            }
        }
    }
    FoundBridge {
        search: BridgeSearch {
            imap: None,
            smtp: None,
            certificate: None,
            other,
        },
        untrusted: None,
    }
}

fn ports(typed: Option<u16>, usual: u16) -> impl Iterator<Item = u16> {
    match typed {
        Some(port) => port..=port,
        None => usual..=usual + (NEXT - 1),
    }
}

/// Whether this is how Bridge greets: `* OK [CAPABILITY …] Proton Mail Bridge 3.21.2 - gluon session ID 7`.
pub(crate) fn is_greeting(line: &str) -> bool {
    line.starts_with("* OK ")
        && (line.contains("Proton Mail Bridge") || line.contains("gluon session ID"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Speaks {
    Imap,
    Smtp,
}

#[derive(Debug)]
enum Answer {
    Nobody,
    /// With its name if it is one we know.
    Other(Option<&'static str>),
    /// For SMTP: it may be.
    Bridge(Seen),
}

#[derive(Debug)]
struct Seen {
    tls: TlsMode,
    sha256: String,
    untrusted: Option<Error>,
}

/// What came of one connection.
enum Visit {
    Over(Answer),
    /// It says nothing, so it may expect TLS from the start.
    Silent,
}

async fn visit(net: &NetContext, port: u16, speaks: Speaks) -> (u16, Answer) {
    let limit = |visit| async { timeout(VISIT, visit).await.ok() };
    let answer = match limit(plainly(net, port, speaks)).await {
        Some(Ok(Visit::Over(answer))) => answer,
        Some(Ok(Visit::Silent)) => timeout(VISIT, encrypted(net, port, speaks))
            .await
            .unwrap_or(Answer::Other(None)),
        Some(Err(_)) | None => Answer::Other(None),
    };
    (port, answer)
}

/// Encrypted after the greeting, which is how Bridge is set up at first.
async fn plainly(net: &NetContext, port: u16, speaks: Speaks) -> Result<Visit> {
    let Ok(mut conn) = net.connect(HOST, port, TlsMode::StartTls).await else {
        return Ok(Visit::Over(Answer::Nobody));
    };
    let greeting = match timeout(FIRST_WORD, line(&mut conn)).await {
        Ok(greeting) => greeting?,
        Err(_) => return Ok(Visit::Silent),
    };
    match speaks {
        Speaks::Imap => {
            if !is_greeting(&greeting) {
                return Ok(Visit::Over(Answer::Other(name_in(&greeting))));
            }
            conn.send(b"a STARTTLS\r\n").await?;
            answer(&mut conn, |l| l.starts_with("a "), "a OK").await?;
        }
        Speaks::Smtp => {
            if !greeting.starts_with("220") {
                return Ok(Visit::Over(Answer::Other(None)));
            }
            if greeting.starts_with("220-") {
                answer(&mut conn, |l| l.starts_with("220 "), "220").await?;
            }
            // The name of this computer is nobody's business.
            conn.send(b"EHLO [127.0.0.1]\r\n").await?;
            answer(&mut conn, |l| !l.starts_with("250-"), "250").await?;
            conn.send(b"STARTTLS\r\n").await?;
            answer(&mut conn, |l| !l.starts_with("220-"), "220").await?;
        }
    }
    let result = conn.start_tls(HOST).await;
    let answer = seen(net, port, TlsMode::StartTls, result.err())?;
    conn.shutdown().await;
    Ok(Visit::Over(Answer::Bridge(answer)))
}

/// Encrypted from the start.
async fn encrypted(net: &NetContext, port: u16, speaks: Speaks) -> Answer {
    let other = Answer::Other(None);
    match net.connect(HOST, port, TlsMode::Implicit).await {
        Ok(mut conn) => {
            let greeting = timeout(FIRST_WORD, line(&mut conn)).await;
            conn.shutdown().await;
            let is_it = match greeting {
                Ok(Ok(greeting)) => match speaks {
                    Speaks::Imap => is_greeting(&greeting),
                    Speaks::Smtp => greeting.starts_with("220"),
                },
                _ => false,
            };
            match seen(net, port, TlsMode::Implicit, None) {
                Ok(seen) if is_it => Answer::Bridge(seen),
                _ => other,
            }
        }
        Err(error) => {
            let is_it = match (&error.certificate, speaks) {
                (Some(c), Speaks::Imap) => is_made_by_bridge(c),
                (Some(_), Speaks::Smtp) => true,
                (None, _) => false,
            };
            match seen(net, port, TlsMode::Implicit, Some(error)) {
                Ok(seen) if is_it => Answer::Bridge(seen),
                _ => other,
            }
        }
    }
}

/// The certificate of a server that was reached, or the error if there is none.
fn seen(net: &NetContext, port: u16, tls: TlsMode, error: Option<Error>) -> Result<Seen> {
    let sha256 = match &error {
        None => net.certificate_of(HOST, port).map(|c| c.sha256),
        Some(e) => e.certificate.as_ref().map(|c| c.sha256.clone()),
    };
    match (sha256, error) {
        (Some(sha256), untrusted) => Ok(Seen {
            tls,
            sha256,
            untrusted,
        }),
        (None, Some(error)) => Err(error),
        (None, None) => Err(Error::internal("There was no certificate")),
    }
}

/// Bridge signs its certificate itself and writes `Proton AG` into it.
fn is_made_by_bridge(c: &CertificateProblem) -> bool {
    c.subject == c.issuer && c.subject.contains("Proton AG")
}

/// Other programs that are used in the same way and introduce themselves.
fn name_in(greeting: &str) -> Option<&'static str> {
    greeting.contains("DavMail").then_some("DavMail")
}

async fn line(conn: &mut Conn) -> Result<String> {
    let line = conn.read_line_within(LINE, VISIT).await?;
    Ok(String::from_utf8_lossy(&line).into_owned())
}

/// Reads up to the line that ends the answer, which has to begin with `good`.
async fn answer(conn: &mut Conn, is_last: impl Fn(&str) -> bool, good: &str) -> Result<()> {
    for _ in 0..MAX_LINES {
        let line = line(conn).await?;
        if is_last(&line) {
            return if line.starts_with(good) {
                Ok(())
            } else {
                Err(Error::protocol("Something else than Bridge answers"))
            };
        }
    }
    Err(Error::protocol("Something else than Bridge answers"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_where_bridge_goes_when_its_port_is_taken() {
        assert_eq!(
            ports(None, IMAP).collect::<Vec<_>>(),
            [1143, 1144, 1145, 1146, 1147]
        );
        assert_eq!(ports(Some(65535), IMAP).collect::<Vec<_>>(), [65535]);
    }

    #[test]
    fn knows_its_greeting() {
        let caps = "[CAPABILITY AUTH=PLAIN ID IDLE IMAP4rev1 MOVE STARTTLS UIDPLUS UNSELECT]";
        assert!(is_greeting(&format!(
            "* OK {caps} Proton Mail Bridge 3.21.2 - gluon session ID 1"
        )));
        assert!(!is_greeting(&format!("* OK {caps} Dovecot ready.")));
        assert!(!is_greeting(
            "* BYE Proton Mail Bridge 3.21.2 - gluon session ID 1"
        ));
    }

    #[test]
    fn knows_the_certificate_it_makes() {
        let made = |subject: &str, issuer: &str| {
            is_made_by_bridge(&CertificateProblem {
                host: HOST.into(),
                port: IMAP,
                sha256: String::new(),
                subject: subject.into(),
                issuer: issuer.into(),
                not_after: 0,
                reason: String::new(),
                can_trust: false,
            })
        };
        let own = "CN=127.0.0.1, OU=Proton Mail, O=Proton AG, C=CH";
        assert!(made(own, own));
        assert!(!made(own, "CN=Somebody"));
        assert!(!made("CN=localhost", "CN=localhost"));
    }
}
