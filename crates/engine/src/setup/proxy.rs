//! `settings.try_proxy`
//!
//! What can go wrong is the proxy, its login, the server behind it, or what the proxy thinks of that
//! server. `pr-net` tells these apart, except when nobody answers: then the proxy is asked once more by
//! itself.

use super::{certificates, servers};
use crate::session::{Session, network};
use crate::settings::check_proxy;
use pr_net::NetContext;
use pr_types::api::ProxySettings;
use pr_types::{
    AccountConfig, Error, ErrorKind, Incoming, Outgoing, Result, ServerConfig, TlsMode,
};
use std::time::Duration;
use tokio::time::timeout;

/// For each connection. Whoever waits longer than this for a proxy will not want to work with it.
const LIMIT: Duration = Duration::from_secs(20);

/// Mail servers that will still be there in ten years. Nothing is sent to them but the start of TLS. Two,
/// because some companies block one of them.
const PUBLIC: [(&str, u16); 2] = [("imap.gmail.com", 993), ("outlook.office365.com", 993)];
const GRAPH: (&str, u16) = ("graph.microsoft.com", 443);

pub(super) async fn check(s: &Session, wanted: ProxySettings) -> Result<()> {
    let wanted = check_proxy(s.settings().proxy.as_ref(), wanted)?;
    let proxy = network::proxy(&wanted)?;
    let net = network::through(&s.options, Some(proxy), certificates::exceptions(s).await?)?;
    let own = s
        .store
        .accounts()
        .await?
        .iter()
        .find_map(|a| server(&a.config));
    let targets = match own {
        Some(server) => vec![server],
        None => PUBLIC
            .iter()
            .map(|(host, port)| ((*host).to_owned(), *port, TlsMode::Implicit))
            .collect(),
    };
    let mut last = Error::internal("There is no server to try");
    let connect = async |net: &NetContext, host: &str, port, tls| {
        let late = |_| Err(Error::timeout(format!("{host} did not answer")));
        timeout(s.pace(LIMIT), net.connect(host, port, tls))
            .await
            .unwrap_or_else(late)
    };
    for (host, port, tls) in targets {
        match connect(&net, &host, port, tls).await {
            Ok(conn) => {
                conn.shutdown().await;
                return Ok(());
            }
            Err(e) if e.kind == ErrorKind::Timeout => {
                // Only the way to the proxy itself. That is the one place it may go without a proxy.
                let straight = network::through(&s.options, None, Vec::new())?;
                match connect(&straight, &wanted.host, wanted.port, TlsMode::StartTls).await {
                    Ok(_) => {
                        last =
                            Error::timeout(format!("The proxy answers, but not {host} behind it"))
                    }
                    Err(e) => return Err(e.context("Proxy")),
                }
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// A server of an account that is reached through the proxy. What runs on this computer is not.
fn server(config: &AccountConfig) -> Option<(String, u16, TlsMode)> {
    let of = |s: &ServerConfig| (s.host.clone(), s.port, s.tls);
    let (host, port, tls) = match (&config.incoming, &config.outgoing) {
        (Incoming::Imap { server } | Incoming::Pop3 { server, .. }, outgoing) => match outgoing {
            Outgoing::Smtp { server: other } if servers::is_this_machine(&server.host) => of(other),
            _ => of(server),
        },
        (Incoming::Graph, _) => (GRAPH.0.to_owned(), GRAPH.1, TlsMode::Implicit),
        (Incoming::Jmap { .. } | Incoming::Ews { .. }, _) => {
            let server = servers::incoming(config)?;
            (server.host, server.port, TlsMode::Implicit)
        }
    };
    (!servers::is_this_machine(&host)).then_some((host, port, tls))
}
