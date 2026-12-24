//! Opening TCP connections: names, several addresses, the proxy.

use crate::{
    context::Shared,
    host::{Host, is_loopback},
    proxy,
    tls::Endpoint,
};
use futures_util::{StreamExt, stream::FuturesUnordered};
use pr_types::{Error, Result};
use socket2::{SockRef, TcpKeepalive};
use std::{io, net::SocketAddr, time::Duration};
use tokio::net::TcpStream;

/// How long an address may take before the next one is tried alongside (RFC 8305).
const STAGGER: Duration = Duration::from_millis(250);
/// A name can have any number of addresses. Nobody waits for more than this many.
const MAX_ADDRESSES: usize = 8;

/// Idle connections are probed this often. It finds dead connections within two minutes and keeps
/// the entry in the home router alive, without which the server's push notifications get lost.
pub(crate) const KEEPALIVE_IDLE: Duration = Duration::from_secs(60);
pub(crate) const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
pub(crate) const KEEPALIVE_PROBES: u32 = 4;

/// Connects to the endpoint. With `loopback_only` the connection never leaves this machine, which
/// is decided by the address that is connected to and not by the name.
pub(crate) async fn dial(
    net: &Shared,
    endpoint: &Endpoint,
    loopback_only: bool,
) -> Result<TcpStream> {
    let attempt = async {
        let beyond = !endpoint.host.is_this_machine();
        match net.proxy.as_ref().filter(|_| beyond) {
            // Whether the name leads to this machine after all would take a lookup that goes past
            // the proxy.
            Some(_) if loopback_only => Err(not_loopback(&endpoint.host)),
            Some(via) => {
                let mut stream = open(&via.host, via.port, false)
                    .await
                    .map_err(|e| e.context("Proxy"))?;
                proxy::connect(&mut stream, via, &endpoint.host, endpoint.port).await?;
                Ok(stream)
            }
            None => open(&endpoint.host, endpoint.port, loopback_only).await,
        }
    };
    let stream = tokio::time::timeout(net.connect_timeout, attempt)
        .await
        .map_err(|_| Error::timeout(format!("{} did not answer", endpoint.host)))??;
    prepare(&stream);
    Ok(stream)
}

async fn open(host: &Host, port: u16, loopback_only: bool) -> Result<TcpStream> {
    let mut addresses = resolve(host, port).await?;
    if loopback_only {
        addresses.retain(|a| is_loopback(a.ip()));
        if addresses.is_empty() {
            return Err(not_loopback(host));
        }
    }
    let stream = race(interleave(addresses), STAGGER, TcpStream::connect)
        .await
        .map_err(|e| failed(host, port, e.as_ref()))?;
    // The kernel has the last word on where this connection leads.
    if loopback_only && !stream.peer_addr().is_ok_and(|peer| is_loopback(peer.ip())) {
        return Err(not_loopback(host));
    }
    Ok(stream)
}

fn not_loopback(host: &Host) -> Error {
    Error::tls_required(format!(
        "{host} is another computer, so the connection has to be encrypted"
    ))
}

async fn resolve(host: &Host, port: u16) -> Result<Vec<SocketAddr>> {
    let name = match host {
        Host::Ip(ip) => return Ok(vec![SocketAddr::new(*ip, port)]),
        Host::Name(name) => name,
    };
    let addresses: Vec<_> = match tokio::net::lookup_host((name.as_str(), port)).await {
        Ok(found) => found.collect(),
        Err(_) => Vec::new(),
    };
    if addresses.is_empty() {
        // The system does not say whether the name does not exist or the network is down.
        return Err(Error::network(format!(
            "The address of {host} could not be found"
        )));
    }
    Ok(addresses)
}

/// Alternates between IPv6 and IPv4, starting with whatever the system prefers, so that a broken
/// family costs one stagger and not one per address.
fn interleave(addresses: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let v6_first = addresses.first().is_some_and(SocketAddr::is_ipv6);
    let (first, second): (Vec<_>, Vec<_>) =
        addresses.into_iter().partition(|a| a.is_ipv6() == v6_first);
    let (mut first, mut second) = (first.into_iter(), second.into_iter());
    let mut out = Vec::new();
    while out.len() < MAX_ADDRESSES {
        let before = out.len();
        out.extend(first.next());
        out.extend(second.next());
        if out.len() == before {
            break;
        }
    }
    out.truncate(MAX_ADDRESSES);
    out
}

/// Connects to the first address that answers. The next one is started when an attempt fails or
/// the stagger is over, whatever comes first; the losers are dropped.
async fn race<T, F>(
    addresses: Vec<SocketAddr>,
    stagger: Duration,
    connect: impl Fn(SocketAddr) -> F,
) -> Result<T, Option<io::Error>>
where
    F: Future<Output = io::Result<T>>,
{
    let mut waiting = addresses.into_iter();
    let mut attempts = FuturesUnordered::new();
    let mut error: Option<io::Error> = None;
    attempts.extend(waiting.next().map(&connect));
    loop {
        tokio::select! {
            done = attempts.next() => match done {
                Some(Ok(connection)) => return Ok(connection),
                Some(Err(e)) => {
                    // An answer from the server says more than a missing route.
                    if error.as_ref().is_none_or(|old| informative(&e) > informative(old)) {
                        error = Some(e);
                    }
                    attempts.extend(waiting.next().map(&connect));
                }
                None => return Err(error),
            },
            () = tokio::time::sleep(stagger), if waiting.len() > 0 => {
                attempts.extend(waiting.next().map(&connect));
            }
        }
    }
}

fn informative(e: &io::Error) -> u8 {
    match e.kind() {
        io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionReset => 2,
        io::ErrorKind::TimedOut => 1,
        _ => 0,
    }
}

fn failed(host: &Host, port: u16, e: Option<&io::Error>) -> Error {
    match e.map(io::Error::kind) {
        Some(io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionReset) => {
            Error::network(format!("{host} refused the connection on port {port}"))
        }
        Some(io::ErrorKind::TimedOut) => {
            Error::timeout(format!("{host} did not answer on port {port}"))
        }
        Some(
            io::ErrorKind::NetworkUnreachable
            | io::ErrorKind::HostUnreachable
            | io::ErrorKind::NetworkDown
            | io::ErrorKind::AddrNotAvailable,
        ) => Error::network(format!("There is no network connection to {host}")),
        _ => Error::network(format!("Could not connect to {host} on port {port}")),
    }
}

/// Both options are improvements, not requirements, so failures are ignored.
fn prepare(stream: &TcpStream) {
    let _ = stream.set_nodelay(true);
    let keepalive = TcpKeepalive::new()
        .with_time(KEEPALIVE_IDLE)
        .with_interval(KEEPALIVE_INTERVAL)
        .with_retries(KEEPALIVE_PROBES);
    let _ = SockRef::from(stream).set_tcp_keepalive(&keepalive);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::RefCell,
        io::ErrorKind::{ConnectionRefused, NetworkUnreachable},
    };
    use tokio::time::{Instant, sleep};

    fn addresses(list: &str) -> Vec<SocketAddr> {
        list.split_whitespace()
            .map(|ip| SocketAddr::new(ip.parse().unwrap(), 993))
            .collect()
    }

    fn order(list: &str) -> String {
        interleave(addresses(list))
            .iter()
            .map(|a| a.ip().to_string())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn families_alternate_from_the_preferred_one() {
        assert_eq!(
            order("2001::1 2001::2 2001::3 1.1.1.1 2.2.2.2"),
            "2001::1 1.1.1.1 2001::2 2.2.2.2 2001::3"
        );
        assert_eq!(order("1.1.1.1 2001::1"), "1.1.1.1 2001::1");
        assert_eq!(order("1.1.1.1 2.2.2.2"), "1.1.1.1 2.2.2.2");
        assert_eq!(order(""), "");
        let many = (1..=100)
            .map(|i| format!("10.0.0.{i}"))
            .collect::<Vec<_>>()
            .join(" ")
            + " 2001::1";
        let chosen = interleave(addresses(&many));
        assert_eq!(chosen.len(), MAX_ADDRESSES);
        assert!(
            chosen.iter().any(SocketAddr::is_ipv6),
            "the other family always gets a chance"
        );
    }

    /// What each address does: `Ok(ms)` connects after that time, `Err((ms, kind))` fails.
    type Behaviour = Result<u64, (u64, io::ErrorKind)>;

    async fn simulate(
        behaviour: &[Behaviour],
    ) -> (Result<u16, Option<io::ErrorKind>>, u128, Vec<(u16, u128)>) {
        let start = Instant::now();
        let started = RefCell::new(Vec::new());
        let list = (0..behaviour.len())
            .map(|i| SocketAddr::from(([127, 0, 0, 1], i as u16)))
            .collect();
        let result = race(list, STAGGER, |a| {
            started
                .borrow_mut()
                .push((a.port(), start.elapsed().as_millis()));
            let what = behaviour[usize::from(a.port())];
            async move {
                match what {
                    Ok(ms) => {
                        sleep(Duration::from_millis(ms)).await;
                        Ok(a.port())
                    }
                    Err((ms, kind)) => {
                        sleep(Duration::from_millis(ms)).await;
                        Err(kind.into())
                    }
                }
            }
        })
        .await;
        (
            result.map_err(|e| e.map(|e| e.kind())),
            start.elapsed().as_millis(),
            started.into_inner(),
        )
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_address_costs_one_stagger() {
        let (winner, took, started) = simulate(&[Ok(60_000), Ok(20)]).await;
        assert_eq!((winner, took), (Ok(1), 270));
        assert_eq!(started, [(0, 0), (1, 250)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_fast_first_address_is_the_only_one_tried() {
        let (winner, took, started) = simulate(&[Ok(200), Ok(1)]).await;
        assert_eq!((winner, took), (Ok(0), 200));
        assert_eq!(started, [(0, 0)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_slow_first_address_can_still_win() {
        let (winner, took, _) = simulate(&[Ok(300), Ok(400)]).await;
        assert_eq!((winner, took), (Ok(0), 300));
    }

    #[tokio::test(start_paused = true)]
    async fn a_failure_starts_the_next_address_at_once() {
        let refused = Err((5, ConnectionRefused));
        let (winner, took, started) = simulate(&[refused, refused, Ok(5)]).await;
        assert_eq!((winner, took), (Ok(2), 15));
        assert_eq!(started, [(0, 0), (1, 5), (2, 10)]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_most_telling_error_is_reported() {
        let no_route = Err((0, NetworkUnreachable));
        let refused = Err((30, ConnectionRefused));
        for case in [[no_route, refused], [refused, no_route]] {
            assert_eq!(simulate(&case).await.0, Err(Some(ConnectionRefused)));
        }
        assert_eq!(simulate(&[]).await.0, Err(None));
    }
}
