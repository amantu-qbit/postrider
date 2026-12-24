//! Settings that somebody typed, or that a help page got wrong.
//!
//! Before the account signs in with them, `pr-discover` tries them as they are, and if that does not work,
//! what is usual at the same server: another port, the other kind of encryption, the user name with or
//! without the domain, the password itself where a server offers SCRAM without having what it needs for it.
//! This is the only place where a refused password is tried again in another way. It costs up to three
//! attempts, never happens later or by itself, and works only with a password that came along with the
//! settings: one from the vault was entered for that server, port and name, and goes nowhere else.

use super::{ATTEMPTS, BUSY};
use crate::account::Keys;
use crate::session::Session;
use crate::setup::certificates;
use crate::setup::servers::{self, Endpoint};
use pr_net::NetContext;
use pr_types::{AccountConfig, Error, Incoming, Outgoing, Result, ServerPart};
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{sleep, timeout};

/// For everything together. Each server has a limit of its own, which is shorter, so this is for those that
/// take their time with every refusal.
const LIMIT: Duration = Duration::from_secs(60);

/// The servers for which the user has just entered something to sign in with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::setup) struct Typed {
    pub incoming: bool,
    /// Not if nobody signs in there.
    pub outgoing: bool,
    pub filters: bool,
}

/// The settings that work, or what is wrong with those that were typed.
pub(super) async fn correct(
    s: &Arc<Session>,
    email: &str,
    mut config: AccountConfig,
    keys: &Keys,
    typed: Typed,
) -> Result<AccountConfig> {
    // Only tokens can be missing here: they may have to be renewed first.
    let at = |e: Error, part| if e.server.is_some() { e } else { e.at(part) };
    let mut incoming = None;
    if typed.incoming {
        let credential = keys.incoming().credential().await;
        incoming = Some(credential.map_err(|e| at(e, ServerPart::Incoming))?);
    }
    let mut outgoing = None;
    if typed.outgoing {
        let credential = keys.outgoing().credential().await;
        outgoing = Some(credential.map_err(|e| at(e, ServerPart::Outgoing))?);
    }
    let Some(first) = incoming.as_ref().or(outgoing.as_ref()) else {
        return Ok(config);
    };
    let entered = pr_discover::Keys {
        incoming: first,
        outgoing: outgoing.as_ref(),
    };
    let part = AccountConfig {
        // Graph has no settings, so there is nothing to try.
        incoming: match typed.incoming {
            true => config.incoming.clone(),
            false => Incoming::Graph,
        },
        outgoing: match typed.outgoing {
            true => config.outgoing.clone(),
            false => Outgoing::SameAsIncoming,
        },
        sieve: config.sieve.clone().filter(|_| typed.filters),
        sign_in: config.sign_in.clone(),
    };
    let net = s.net();
    let work = async {
        let mut attempts = 1;
        loop {
            match s.correct(&net, email, &part, entered).await {
                Err(e) if attempts < ATTEMPTS && is_busy(&part, &e) => {
                    attempts += 1;
                    sleep(s.pace(BUSY)).await;
                }
                other => break other,
            }
        }
    };
    let found = timeout(s.pace(LIMIT), work)
        .await
        .unwrap_or_else(|_| Err(Error::timeout("The server did not answer in time")));
    let found = match found {
        Ok(found) => found,
        Err(e) => return Err(explain(s, &net, &part, e).await),
    };
    if typed.incoming {
        config.incoming = found.incoming;
    }
    if typed.outgoing {
        config.outgoing = found.outgoing;
    }
    if typed.filters {
        config.sieve = found.sieve;
    }
    // In the same form as everything that is stored.
    servers::check(config)
}

/// A drop box lets in one at a time, and somebody else is in there.
fn is_busy(config: &AccountConfig, error: &Error) -> bool {
    let said = error.detail.as_deref().unwrap_or_default();
    matches!(config.incoming, Incoming::Pop3 { .. })
        && error.server == Some(ServerPart::Incoming)
        && said.to_ascii_uppercase().contains("[IN-USE]")
}

/// What an error means for the user, as [`Link`](crate::account::Link) does it for all others.
async fn explain(s: &Session, net: &NetContext, config: &AccountConfig, error: Error) -> Error {
    let server = match error.server {
        Some(ServerPart::Incoming) => servers::incoming(config),
        Some(ServerPart::Outgoing) => servers::outgoing(config),
        Some(ServerPart::Filters) => servers::filters(config),
        None => None,
    };
    // It can be about another port than the one that was typed, but about no other server.
    let at = |e: Endpoint| match &error.certificate {
        Some(problem) => Endpoint {
            port: problem.port,
            ..e
        },
        None => e,
    };
    let server = server.map(at);
    let error = certificates::judge(s, net, server.as_ref(), error).await;
    match (error.server, &config.outgoing) {
        (Some(ServerPart::Incoming), Outgoing::Smtp { .. }) => error.context("Receiving mail"),
        (Some(ServerPart::Outgoing), _) => error.context("Sending mail"),
        (Some(ServerPart::Filters), _) => error.context("Filters"),
        _ => error,
    }
}
