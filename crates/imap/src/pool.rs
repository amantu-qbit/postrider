//! The connections of an account.
//!
//! There are at most three. One waits for news and belongs to `watch`. One is for work the user
//! waits for, and one for everything else, so that opening a message never waits for the
//! synchronisation of a large folder. The last two are opened when they are needed and kept until
//! [`Pool::trim`].
//!
//! Some servers allow fewer. When one refuses a connection for that reason, the last two are made
//! to share one, on which the user goes first. If even that is too many, there is no push.
//!
//! A connection that has not been used for a while may have died without anybody noticing: the
//! computer slept, or a router forgot about it. So it has to answer within seconds, and if it does
//! not, the work starts over on a new one. The same happens when a login that was not waited for is
//! refused because of the number of connections.

use crate::{
    moment::Moment,
    session::{Connector, Session, is_connection_limit},
};
use pr_types::{Error, ErrorKind, Priority, Result};
use std::{
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use tokio::sync::Notify;

/// After this time without use a connection has to prove that it works.
const DOUBTFUL: Duration = Duration::from_secs(30);
/// After this time it is not worth trying. Servers may log out after 30 minutes (RFC 3501, 5.4).
const TOO_OLD: Duration = Duration::from_secs(25 * 60);
/// How long we make do with fewer connections before trying for more.
const MODEST: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Lane {
    /// The user is waiting.
    Interactive,
    Bulk,
}

impl Lane {
    pub fn of(priority: Priority) -> Self {
        match priority {
            Priority::Interactive => Self::Interactive,
            Priority::Background => Self::Bulk,
        }
    }
}

pub(crate) struct Pool {
    pub connector: Connector,
    state: Mutex<State>,
    /// Something in `state` has changed that others may wait for.
    freed: Notify,
}

#[derive(Default)]
struct State {
    interactive: Slot,
    bulk: Slot,
    /// `watch` has a connection.
    push: bool,
    waiting: Vec<(Lane, u64)>,
    last_ticket: u64,
    /// The server allows less than three connections.
    shared: Option<Instant>,
    /// It allows only one.
    no_push: Option<Instant>,
    closed: bool,
}

#[derive(Default)]
enum Slot {
    #[default]
    Empty,
    /// Since when.
    Idle(Box<Session>, Moment),
    /// In use, or being opened.
    Busy,
}

enum Claim {
    Take(Lane, Box<Session>, Moment),
    Open(Lane),
    Wait,
    Closed,
}

impl State {
    fn slot(&mut self, lane: Lane) -> &mut Slot {
        match lane {
            Lane::Interactive => &mut self.interactive,
            Lane::Bulk => &mut self.bulk,
        }
    }

    fn is_shared(&self) -> bool {
        self.shared.is_some_and(|since| since.elapsed() < MODEST)
    }

    fn is_without_push(&self) -> bool {
        self.no_push.is_some_and(|since| since.elapsed() < MODEST)
    }

    fn take_idle(&mut self, lane: Lane) -> Option<Claim> {
        let slot = self.slot(lane);
        match std::mem::replace(slot, Slot::Busy) {
            Slot::Idle(session, since) => Some(Claim::Take(lane, session, since)),
            other => {
                *slot = other;
                None
            }
        }
    }

    fn claim(&mut self, lane: Lane, ticket: u64) -> Claim {
        if self.closed {
            return Claim::Closed;
        }
        if self.waiting.iter().any(|(l, t)| *l == lane && *t < ticket) {
            return Claim::Wait;
        }
        let shared = self.is_shared();
        let user_waits = self.waiting.iter().any(|(l, _)| *l == Lane::Interactive);
        // The user gets the next connection that is free, whichever that is.
        if lane == Lane::Bulk && user_waits && (shared || matches!(self.interactive, Slot::Busy)) {
            return Claim::Wait;
        }
        if let Some(claim) = self.take_idle(lane) {
            return claim;
        }
        let other = if lane == Lane::Bulk {
            Lane::Interactive
        } else {
            Lane::Bulk
        };
        // The user may borrow the other connection while it has nothing to do.
        if (shared || lane == Lane::Interactive && matches!(self.interactive, Slot::Busy))
            && let Some(claim) = self.take_idle(other)
        {
            return claim;
        }
        let in_the_way =
            shared && matches!(self.slot(other), Slot::Busy) || self.push && self.is_without_push();
        if in_the_way || matches!(self.slot(lane), Slot::Busy) {
            return Claim::Wait;
        }
        *self.slot(lane) = Slot::Busy;
        Claim::Open(lane)
    }
}

impl Pool {
    pub fn new(connector: Connector) -> Self {
        Self {
            connector,
            state: Mutex::default(),
            freed: Notify::new(),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A connection for one piece of work. Waits until it is free.
    pub async fn take(&self, lane: Lane) -> Result<Lease<'_>> {
        let ticket = Ticket::new(self, lane);
        loop {
            let freed = self.freed.notified();
            tokio::pin!(freed);
            freed.as_mut().enable();
            let claim = self.state().claim(lane, ticket.number);
            match claim {
                Claim::Closed => return Err(Error::cancelled("The account is being closed")),
                Claim::Wait => freed.await,
                Claim::Take(place, mut session, since) => {
                    let (idle, slept) = since.elapsed();
                    let place = Place {
                        pool: self,
                        lane: place,
                    };
                    if slept || idle > TOO_OLD {
                        tracing::debug!(slept, "dropping an old connection");
                        drop(place);
                        continue;
                    }
                    session.resume(idle > DOUBTFUL);
                    return Ok(Lease {
                        session: Some(session),
                        reused: true,
                        wanted: lane,
                        place,
                    });
                }
                Claim::Open(place) => {
                    let place = Place {
                        pool: self,
                        lane: place,
                    };
                    match self.connector.open().await {
                        Ok(mut session) => {
                            session.resume(false);
                            return Ok(Lease {
                                session: Some(Box::new(session)),
                                reused: false,
                                wanted: lane,
                                place,
                            });
                        }
                        Err(e) => {
                            drop(place);
                            if !is_connection_limit(&e) || !self.make_do() {
                                return Err(e);
                            }
                        }
                    }
                }
            }
        }
    }

    /// The server refused a connection because there are too many. `true` if we have others that
    /// can do the work.
    fn make_do(&self) -> bool {
        let mut s = self.state();
        let working = !matches!(s.interactive, Slot::Empty) || !matches!(s.bulk, Slot::Empty);
        let now = Some(Instant::now());
        if working && !s.is_shared() {
            tracing::info!("the server allows few connections: sharing one");
            s.shared = now;
        } else if s.push && !s.is_without_push() {
            tracing::info!("the server allows one connection: no push");
            (s.shared, s.no_push) = (now, now);
        } else {
            return working;
        }
        drop(s);
        self.freed.notify_waiters();
        true
    }

    /// The server refused the connection for `watch`. If our others are the reason, there is no
    /// push.
    fn without_push(&self, e: Error) -> Error {
        let mut s = self.state();
        if matches!((&s.interactive, &s.bulk), (Slot::Empty, Slot::Empty)) {
            // Somebody else has them all.
            return e;
        }
        s.no_push = Some(Instant::now());
        too_few()
    }

    /// The connection for `watch`. Not kept when it is given back.
    pub async fn open_push(&self) -> Result<Push<'_>> {
        {
            let mut s = self.state();
            if s.closed {
                return Err(Error::cancelled("The account is being closed"));
            }
            if s.is_without_push() {
                return Err(too_few());
            }
            s.push = true;
        }
        let place = PushPlace(self);
        match self.connector.open().await {
            Ok(session) => Ok(Push { session, place }),
            Err(e) if is_connection_limit(&e) => Err(self.without_push(e)),
            Err(e) => Err(e),
        }
    }

    /// `watch` cannot be had with this server at the moment.
    pub fn is_without_push(&self) -> bool {
        self.state().is_without_push()
    }

    /// Closes the connections nobody uses.
    pub async fn trim(&self) {
        let idle: Vec<_> = {
            let mut s = self.state();
            [Lane::Interactive, Lane::Bulk]
                .into_iter()
                .filter_map(|lane| match std::mem::take(s.slot(lane)) {
                    Slot::Idle(session, _) => Some(session),
                    other => {
                        *s.slot(lane) = other;
                        None
                    }
                })
                .collect()
        };
        let mut idle = idle.into_iter();
        // At most two.
        match (idle.next(), idle.next()) {
            (Some(a), Some(b)) => {
                tokio::join!(a.close(), b.close());
            }
            (Some(a), None) => a.close().await,
            _ => {}
        }
    }

    /// Closes everything. Work that is going on ends by itself.
    pub async fn close(&self) {
        self.state().closed = true;
        self.freed.notify_waiters();
        self.trim().await;
    }

    pub fn is_closed(&self) -> bool {
        self.state().closed
    }

    /// Ends when the push connection has to be given up.
    pub async fn push_has_to_end(&self) {
        loop {
            let changed = self.freed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let s = self.state();
                if s.closed || s.is_without_push() {
                    return;
                }
            }
            changed.await;
        }
    }
}

pub(crate) fn too_few() -> Error {
    Error::unsupported("The server allows too few connections for push")
}

/// A place in the queue.
struct Ticket<'p> {
    pool: &'p Pool,
    number: u64,
}

impl<'p> Ticket<'p> {
    fn new(pool: &'p Pool, lane: Lane) -> Self {
        let mut s = pool.state();
        let number = s.last_ticket.wrapping_add(1);
        s.last_ticket = number;
        s.waiting.push((lane, number));
        Self { pool, number }
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        self.pool.state().waiting.retain(|(_, n)| *n != self.number);
        // The next one may have waited only for its turn.
        self.pool.freed.notify_waiters();
    }
}

/// Keeps a slot busy. It is empty afterwards.
struct Place<'p> {
    pool: &'p Pool,
    lane: Lane,
}

impl Drop for Place<'_> {
    fn drop(&mut self) {
        {
            let mut s = self.pool.state();
            let slot = s.slot(self.lane);
            if matches!(slot, Slot::Busy) {
                *slot = Slot::Empty;
            }
        }
        self.pool.freed.notify_waiters();
    }
}

struct PushPlace<'p>(&'p Pool);

impl Drop for PushPlace<'_> {
    fn drop(&mut self) {
        self.0.state().push = false;
        self.0.freed.notify_waiters();
    }
}

pub(crate) struct Push<'p> {
    pub session: Session,
    // Dropped after the session, so that the connection is closed before others are told.
    place: PushPlace<'p>,
}

impl Push<'_> {
    /// What it means that listening has failed.
    pub fn failed(self, e: Error) -> Error {
        if self.session.is_signed_in() || !is_connection_limit(&e) {
            return e;
        }
        let pool = self.place.0;
        drop(self);
        pool.without_push(e)
    }
}

/// A connection on loan. It goes back when nothing is outstanding on it, and is closed otherwise.
pub(crate) struct Lease<'p> {
    session: Option<Box<Session>>,
    /// It is not new.
    reused: bool,
    /// Which lane was asked for.
    wanted: Lane,
    place: Place<'p>,
}

impl<'p> Lease<'p> {
    #[expect(clippy::expect_used, reason = "only drop takes it away")]
    pub fn session(&mut self) -> &mut Session {
        self.session.as_mut().expect("a session")
    }

    /// Whether work that has failed can start over, because the server never got to it: the
    /// connection had died before, or it was one too many.
    pub fn never_worked(self, e: &Error) -> bool {
        let Some(session) = &self.session else {
            return false;
        };
        let dead = self.reused
            && !session.has_been_heard()
            && matches!(e.kind, ErrorKind::Network | ErrorKind::Timeout);
        let unwanted = !session.is_signed_in() && is_connection_limit(e);
        let pool = self.place.pool;
        drop(self);
        dead || unwanted && pool.make_do()
    }

    /// Tells whether the user waits for this connection, as long as it is on loan.
    pub fn wanted(&self) -> impl Fn() -> bool + Send + Sync + use<'p> {
        let (pool, bulk) = (self.place.pool, self.wanted == Lane::Bulk);
        move || {
            let s = pool.state();
            bulk && s.is_shared() && s.waiting.iter().any(|(l, _)| *l == Lane::Interactive)
        }
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let Some(session) = self.session.take().filter(|s| s.is_clean()) else {
            return;
        };
        let mut s = self.place.pool.state();
        if !s.closed {
            *s.slot(self.place.lane) = Slot::Idle(session, Moment::now());
        }
    }
}

/// Does something on a connection, and once more on another one if the first was of no use.
macro_rules! on_connection {
    ($pool:expr, $lane:expr, |$lease:ident| $work:expr) => {
        loop {
            let mut taken = $pool.take($lane).await?;
            let $lease = &mut taken;
            let result = $work;
            match &result {
                Err(e) if taken.never_worked(e) => {
                    tracing::debug!("this connection was of no use, trying another one")
                }
                _ => break result,
            }
        }
    };
}
pub(crate) use on_connection;

#[cfg(test)]
mod tests;
