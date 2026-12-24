//! The connections to the server, and who may use how many of them.

use super::Endpoint;
use super::cookies::Cookies;
use super::moment::Moment;
use super::wire::Wire;
use pr_net::{Conn, NetContext};
use pr_types::{Error, Result};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

/// IIS closes idle connections after two minutes, some load balancers after one.
const MAX_IDLE: Duration = Duration::from_secs(55);

/// What a request is for. Each kind has connections of its own, so that a message somebody wants to
/// read never waits for a mailbox that is being downloaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lane {
    Interactive,
    Background,
    /// Notifications. Such a request takes half an hour.
    Stream,
}

/// Connections that wait for their next request, and permits to open more.
pub(crate) struct Pool {
    net: NetContext,
    idle: Mutex<Vec<Wire>>,
    cookies: Mutex<Cookies>,
    interactive: Arc<Semaphore>,
    background: Arc<Semaphore>,
    stream: Arc<Semaphore>,
    /// How the latest connection was protected.
    security: Mutex<Option<String>>,
}

impl Pool {
    pub fn new(net: NetContext) -> Arc<Self> {
        Arc::new(Self {
            net,
            idle: Mutex::default(),
            cookies: Mutex::default(),
            interactive: Arc::new(Semaphore::new(4)),
            background: Arc::new(Semaphore::new(2)),
            stream: Arc::new(Semaphore::new(1)),
            security: Mutex::default(),
        })
    }

    /// A connection for one request, waiting for its turn within the lane.
    ///
    /// One that is signed in comes first, as opening one costs up to five round trips. `fresh` asks
    /// for a new one, after an old one has let us down.
    pub async fn lease(
        self: &Arc<Self>,
        lane: Lane,
        endpoint: &Endpoint,
        fresh: bool,
    ) -> Result<Lease> {
        let permits = match lane {
            Lane::Interactive => &self.interactive,
            Lane::Background => &self.background,
            Lane::Stream => &self.stream,
        };
        let permit = permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| Error::cancelled("The connection was closed"))?;
        let mut wire = None;
        while !fresh && wire.is_none() {
            let Some(mut idle) = self.take_idle() else {
                break;
            };
            if idle.is_alive().await {
                wire = Some(idle);
            }
        }
        let wire = match wire {
            Some(wire) => wire,
            None => Wire::new(self.connect(endpoint).await?),
        };
        Ok(Lease {
            wire,
            pool: self.clone(),
            _permit: permit,
        })
    }

    async fn connect(&self, endpoint: &Endpoint) -> Result<Conn> {
        let conn = self
            .net
            .connect(&endpoint.host, endpoint.port, endpoint.tls)
            .await?;
        *lock(&self.security) = Some(conn.security());
        Ok(conn)
    }

    fn take_idle(&self) -> Option<Wire> {
        let mut idle = lock(&self.idle);
        idle.retain(|wire| wire.heard.elapsed() < MAX_IDLE);
        let at = idle
            .iter()
            .rposition(|wire| wire.signed_in)
            .or(idle.len().checked_sub(1))?;
        Some(idle.remove(at))
    }

    /// As if the computer had slept for so long just now.
    #[cfg(test)]
    pub fn sleep(&self, time: Duration) {
        for wire in lock(&self.idle).iter_mut() {
            wire.heard = wire.heard.after_sleep(time);
        }
    }

    /// Closes the connections that nobody uses.
    pub fn trim(&self) {
        lock(&self.idle).clear();
    }

    /// Closes the connections that nobody uses and opens no more.
    pub fn close(&self) {
        for permits in [&self.interactive, &self.background, &self.stream] {
            permits.close();
        }
        self.trim();
    }

    /// How the connection is protected, or `None` if there is none.
    pub fn security(&self) -> Option<String> {
        let busy = self.interactive.available_permits() < 4
            || self.background.available_permits() < 2
            || self.stream.available_permits() < 1;
        let connected = busy || !lock(&self.idle).is_empty();
        lock(&self.security).clone().filter(|_| connected)
    }

    pub fn cookie_header(&self) -> Option<String> {
        lock(&self.cookies).header()
    }

    pub fn remember_cookies<'a>(&self, fields: impl Iterator<Item = &'a str>) {
        for field in fields {
            lock(&self.cookies).set(field);
        }
    }
}

/// The right to use a connection. It closes unless it is [given back](Self::give_back).
pub(crate) struct Lease {
    wire: Wire,
    pool: Arc<Pool>,
    _permit: OwnedSemaphorePermit,
}

impl Lease {
    pub fn wire(&self) -> &Wire {
        &self.wire
    }

    pub fn wire_mut(&mut self) -> &mut Wire {
        &mut self.wire
    }

    pub(super) fn conn(&mut self) -> &mut Conn {
        &mut self.wire.conn
    }

    /// Keeps the connection for the next request. Only after a complete response.
    pub fn give_back(self) {
        let Self { mut wire, pool, .. } = self;
        wire.used = true;
        wire.heard = Moment::now();
        lock(&pool.idle).push(wire);
    }
}

/// What is behind these locks is valid at every moment, also if a thread panicked with one held.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
