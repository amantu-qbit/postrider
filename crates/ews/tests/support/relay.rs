//! Stands between a client and a server and loses connections at chosen moments. It sees only bytes,
//! so it works with TLS as well and knows nothing of what our own code thinks a request is.

use super::User;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// The connection breaks after so many more bytes to the server.
    CutRequest(u64),
    /// After so many more bytes to the server the connection breaks as soon as the server says
    /// anything. The server gets the whole request.
    LoseAnswer(u64),
    /// The connection breaks after so many more bytes from the server.
    CutAnswer(u64),
}

#[derive(Default)]
struct State {
    up: AtomicU64,
    down: AtomicU64,
    /// Happens once.
    fault: Mutex<Option<Fault>>,
    /// How many have happened.
    hits: AtomicU64,
    /// How many connections there have been, and up to which of them nothing passes any more.
    opened: AtomicU64,
    silent: AtomicU64,
}

pub struct Relay {
    pub url: String,
    state: Arc<State>,
}

impl Relay {
    /// A way to the server of this user.
    pub async fn new(user: &User) -> Self {
        let (scheme, rest) = user.url.split_once("://").unwrap();
        let (authority, path) = rest.split_once('/').unwrap();
        let (host, port) = authority.rsplit_once(':').unwrap();
        let target = format!("127.0.0.1:{port}");
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "{scheme}://{host}:{}/{path}",
            listener.local_addr().unwrap().port()
        );
        let state = Arc::new(State::default());
        let shared = state.clone();
        tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                let (target, state) = (target.clone(), shared.clone());
                let number = state.opened.fetch_add(1, Ordering::SeqCst) + 1;
                tokio::spawn(async move {
                    let server = TcpStream::connect(target).await.unwrap();
                    carry(client, server, &state, number).await;
                });
            }
        });
        Self { url, state }
    }

    /// Something goes wrong, once.
    pub fn arm(&self, fault: Fault) {
        *self.state.fault.lock().unwrap() = Some(fault);
    }

    /// Whether the fault has happened. It will not any more.
    pub fn disarm(&self) -> bool {
        self.state.fault.lock().unwrap().take();
        self.state.hits.swap(0, Ordering::SeqCst) > 0
    }

    /// Nothing passes over the connections of now any more, and neither side is told. That is how
    /// they look after the computer has slept or changed the network.
    pub fn go_silent(&self) {
        let opened = self.state.opened.load(Ordering::SeqCst);
        self.state.silent.store(opened, Ordering::SeqCst);
    }

    /// Bytes that went to the server and came back since the last call.
    pub fn traffic(&self) -> (u64, u64) {
        let take = |n: &AtomicU64| n.swap(0, Ordering::SeqCst);
        (take(&self.state.up), take(&self.state.down))
    }
}

/// Returns, and drops both connections, when one side closes or a fault happens.
async fn carry(mut client: TcpStream, mut server: TcpStream, state: &State, number: u64) {
    client.set_nodelay(true).unwrap();
    server.set_nodelay(true).unwrap();
    let (mut from_client, mut from_server) = (vec![0; 16 * 1024], vec![0; 16 * 1024]);
    let is_silent = || number <= state.silent.load(Ordering::SeqCst);
    loop {
        tokio::select! {
            n = client.read(&mut from_client) => {
                let Ok(n @ 1..) = n else { return };
                if is_silent() {
                    continue;
                }
                state.up.fetch_add(n as u64, Ordering::SeqCst);
                let (pass, cut) = state.count(n, true);
                if server.write_all(&from_client[..pass]).await.is_err() || cut {
                    // What was sent before arrives.
                    let _ = server.shutdown().await;
                    return;
                }
            }
            n = server.read(&mut from_server) => {
                let Ok(n @ 1..) = n else { return };
                if is_silent() {
                    continue;
                }
                state.down.fetch_add(n as u64, Ordering::SeqCst);
                let (pass, cut) = state.count(n, false);
                if client.write_all(&from_server[..pass]).await.is_err() || cut {
                    let _ = client.shutdown().await;
                    return;
                }
            }
        }
    }
}

impl State {
    /// How many of `n` bytes pass, and whether the connection breaks after them.
    fn count(&self, n: usize, up: bool) -> (usize, bool) {
        let mut fault = self.fault.lock().unwrap();
        let (pass, cut, next) = match *fault {
            Some(Fault::CutRequest(left)) if up => {
                let pass = left.min(n as u64);
                (pass as usize, pass == left, Fault::CutRequest(left - pass))
            }
            Some(Fault::CutAnswer(left)) if !up => {
                let pass = left.min(n as u64);
                (pass as usize, pass == left, Fault::CutAnswer(left - pass))
            }
            Some(Fault::LoseAnswer(left)) if up => {
                (n, false, Fault::LoseAnswer(left.saturating_sub(n as u64)))
            }
            Some(Fault::LoseAnswer(0)) => (0, true, Fault::LoseAnswer(0)),
            _ => return (n, false),
        };
        *fault = (!cut).then_some(next);
        if cut {
            self.hits.fetch_add(1, Ordering::SeqCst);
        }
        (pass, cut)
    }
}
