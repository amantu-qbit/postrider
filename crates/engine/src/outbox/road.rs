//! The way from an account to the server that takes its mail.
//!
//! Many failures say nothing about the message: there is no connection, or the server does not let us
//! in. Then every other message of the account would fail as well. So such a failure *closes the road*.
//! From then on no message is tried. The server is asked whether it lets us in, at growing distances, and
//! when it does, everything that has waited goes out.
//!
//! A server that lets us in and fails with a message right afterwards is another matter. That message
//! waits for a while of its own, and the others go on. That is so as well if the server says when to come
//! back: it can mean one recipient, whose server turns away everybody it has not seen before. If several
//! fail one after the other, it is the server after all, and nothing is tried for a while.

use crate::account::Account;
use crate::session::Session;
use pr_types::{AccountId, Error, ErrorKind, OutboxId};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

const MINUTE: u64 = 60;
/// Seconds between questions while nobody can be reached.
const NO_CONNECTION: &[u64] = &[1, 2, 4, 8, 16, 32, MINUTE, 2 * MINUTE, 5 * MINUTE];
/// Without the user nothing will improve, but some servers refuse a correct password for a while. Rare
/// enough that none of them locks the account because of us.
const NOT_LET_IN: &[u64] = &[5 * MINUTE, 30 * MINUTE, 120 * MINUTE];
/// It cannot be the right server. Nobody is told a password before that is clear, so asking again costs nothing,
/// and as a rule it is only the network: in a hotel somebody else answers until the user has signed in to it.
const NOT_TRUSTED: &[u64] = &[20, MINUTE, 2 * MINUTE, 5 * MINUTE, 15 * MINUTE];
/// Between attempts with one message, and between attempts at all with a server that fails with every
/// message. Servers that turn away what they have not seen before want to see it again after about five
/// minutes.
const PATIENCE: &[u64] = &[MINUTE, 5 * MINUTE, 15 * MINUTE, 30 * MINUTE, 60 * MINUTE];
/// No server may silence us for longer than this.
const LONGEST_RETRY_AFTER: Duration = Duration::from_secs(60 * MINUTE);
/// How often a message looks whether the road is open, if it has to do that itself.
const RETURN: Duration = Duration::from_secs(MINUTE);

/// So many failures in a row are not about the messages any more.
const MANY: u32 = 3;
/// So often something is tried that nobody understands.
const RIDDLES: u32 = 4;
/// So long after the server has let us in, a lost connection says something about the message.
const JUST_NOW: Duration = Duration::from_secs(MINUTE);
/// So long after the server has done something for us, we believe that it is there, even if the account
/// has lost its connection to the server where mail arrives.
const LATELY: Duration = Duration::from_secs(5 * MINUTE);

/// What a failure is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum About {
    /// Nobody could be asked about the message.
    Connection,
    /// The server has too much to do, or wants to see whether we come back.
    Moment,
    /// Something that nobody can explain. It may be over the next time.
    Riddle,
    /// The message will never be accepted the way it is.
    Message,
}

pub(super) fn about(kind: ErrorKind) -> About {
    use ErrorKind::*;
    match kind {
        // Doubts are dealt with elsewhere. What they say about the road is that the connection was lost.
        Network | Timeout | Auth | Certificate | TlsRequired | Uncertain => About::Connection,
        RateLimited => About::Moment,
        Protocol | Internal | Cancelled | Conflict | StateExpired | Locked => About::Riddle,
        Permission | Quota | NotFound | Unsupported | Invalid | Crypto | Storage => About::Message,
    }
}

/// The server does not let us in, or we do not trust it. That is for the user to repair.
pub(super) fn is_refused(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::Auth | ErrorKind::Certificate | ErrorKind::TlsRequired
    )
}

/// Nobody answers, or somebody whom we do not trust. In another network that can be over.
fn is_up_to_the_network(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::Network | ErrorKind::Timeout | ErrorKind::Certificate | ErrorKind::TlsRequired
    )
}

/// A point in time, and how much faster than usual time passes.
#[derive(Clone, Copy)]
pub(super) struct Now {
    at: Instant,
    hurry: u32,
}

impl Now {
    pub fn in_session(s: &Session) -> Self {
        Self {
            at: Instant::now(),
            hurry: s.hurry(),
        }
    }
    #[cfg(test)]
    pub fn at(at: Instant) -> Self {
        Self { at, hurry: 1 }
    }
    fn plus(self, d: Duration) -> Instant {
        self.at + d / self.hurry.max(1)
    }
    /// Whether it was less than `d` ago.
    fn is_within(self, d: Duration, since: Instant) -> bool {
        self.at.saturating_duration_since(since) < d / self.hurry.max(1)
    }
}

/// How long to wait after something has failed for the `n`th time, counted from 0.
fn distance(error: &Error, table: &[u64], n: u32) -> Duration {
    let seconds = table.get(n as usize).or(table.last()).copied();
    // Spread, so that not everybody comes back in the same second after a server has restarted.
    let wait =
        Duration::from_secs(seconds.unwrap_or(5 * MINUTE)).mul_f64(rand::random_range(0.75..1.25));
    let asked_for = error.retry_after.unwrap_or_default();
    wait.max(asked_for.min(LONGEST_RETRY_AFTER))
}

/// What happens to a message that could not be handed over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Next {
    /// It goes out as soon as the road is open.
    WhenOpen,
    /// It is tried again after this.
    After(Duration),
    /// The user has to do something about it.
    Never,
}

#[derive(Default)]
struct Road {
    /// Its account is there. It is not while it is started or replaced, and then nothing can be done.
    there: bool,
    /// A message is on its way, or the server is being asked. Never two of them at a time.
    busy: bool,
    closed: Option<Closed>,
    /// Failures since the server has dealt with a message.
    misses: u32,
    /// How often in a row the server could not be reached.
    times: u32,
    /// When the server has let us in, if no message was tried since.
    let_in: Option<Instant>,
    /// When it has done anything for us.
    worked: Option<Instant>,
    /// Messages that only wait for the road, and what the user sees as the reason.
    resting: BTreeMap<OutboxId, ErrorKind>,
    /// Others that wait for it and come back by themselves.
    returning: BTreeSet<OutboxId>,
    /// What the user was told last about the account, and when.
    complained: Option<(String, Instant)>,
}

struct Closed {
    error: Error,
    /// What it was found out with. Another one has other settings, and the error means nothing any more.
    with: Weak<Account>,
    /// When to ask the server.
    ask_at: Instant,
}

impl Road {
    /// Somebody wants to know whether it is open.
    fn is_wanted(&self) -> bool {
        !self.resting.is_empty() || !self.returning.is_empty()
    }

    /// Nothing is known about it.
    fn begin_anew(&mut self) {
        (self.closed, self.let_in, self.worked) = (None, None, None);
        (self.misses, self.times) = (0, 0);
    }

    fn close(&mut self, account: &Arc<Account>, error: &Error, now: Now) {
        let (table, n) = match error.kind {
            ErrorKind::Certificate | ErrorKind::TlsRequired => (NOT_TRUSTED, self.times),
            kind if is_refused(kind) => (NOT_LET_IN, self.times),
            _ if self.misses >= MANY => (PATIENCE, self.misses - MANY),
            kind if about(kind) == About::Connection => (NO_CONNECTION, self.times),
            _ => (PATIENCE, self.times),
        };
        self.times = self.times.saturating_add(1);
        self.closed = Some(Closed {
            error: error.clone(),
            with: Arc::downgrade(account),
            ask_at: now.plus(distance(error, table, n)),
        });
    }

    /// A message could not be handed over, although the road was open. Returns whether it only waits for
    /// that now.
    fn failed(&mut self, account: &Arc<Account>, error: &Error, now: Now) -> bool {
        self.misses = self.misses.saturating_add(1);
        self.worked = None;
        let let_in = self.let_in.take();
        let was_there = let_in.is_some_and(|at| now.is_within(JUST_NOW, at));
        let connection = about(error.kind) == About::Connection;
        // The server was there a moment ago, so it may be this message that it cannot stand.
        let waits_for_road = connection && (is_refused(error.kind) || !was_there);
        if waits_for_road || self.misses >= MANY {
            self.close(account, error, now);
        }
        waits_for_road
    }

    /// The server was asked whether it lets us in.
    fn answered(&mut self, account: &Arc<Account>, answer: Result<(), &Error>, now: Now) {
        match answer {
            Err(e) if matches!(about(e.kind), About::Connection | About::Moment) => {
                self.close(account, e, now);
            }
            // If it has something else to say, it says so about each message.
            _ => {
                self.closed = None;
                (self.let_in, self.worked) = (Some(now.at), Some(now.at));
            }
        }
    }

    fn ask_now(&mut self, now: Now) {
        if let Some(c) = &mut self.closed {
            c.ask_at = c.ask_at.min(now.at);
        }
    }
}

/// Those of all accounts, and what has to be known about messages.
#[derive(Default)]
pub(super) struct Roads {
    all: BTreeMap<AccountId, Road>,
    /// How often one has failed for reasons of its own.
    strikes: HashMap<OutboxId, u32>,
    /// Somebody has refused it, or one of its copies is in doubt. Whoever makes it due sends that again
    /// as well, and that is for the user to decide.
    divided: HashSet<OutboxId>,
}

impl Roads {
    fn of(&mut self, account: AccountId) -> &mut Road {
        self.all.entry(account).or_default()
    }

    pub fn set_busy(&mut self, account: AccountId, busy: bool) {
        self.of(account).busy = busy;
    }
    pub fn busy(&self) -> Vec<AccountId> {
        let busy = self.all.iter().filter(|(_, r)| r.busy);
        busy.map(|(id, _)| *id).collect()
    }

    /// Why nothing goes through at the moment.
    pub fn closed(&self, account: AccountId) -> Option<Error> {
        let closed = self.all.get(&account)?.closed.as_ref()?;
        Some(closed.error.clone())
    }

    /// The account has no connection, so it would be pointless to begin with a message, unless the server
    /// that takes our mail has shown lately that it is there: it can be another one. It is asked at once.
    /// Returns whether the road is closed now.
    pub fn suspect(&mut self, account: &Arc<Account>, error: &Error, now: Now) -> bool {
        let road = self.of(account.id);
        if road.worked.is_some_and(|at| now.is_within(LATELY, at)) {
            return false;
        }
        road.close(account, error, now);
        road.times = 0;
        road.ask_now(now);
        true
    }

    /// The server has dealt with a message, whatever it has said about it.
    pub fn passed(&mut self, account: AccountId, now: Now) {
        let road = self.of(account);
        road.begin_anew();
        road.worked = Some(now.at);
    }

    /// Nobody knows whether the server has a message, because the connection was lost. The next one could
    /// end the same way, so the server is asked first.
    pub fn lost(&mut self, account: &Arc<Account>, now: Now) {
        let error = Error::network("The connection was lost while a message was being sent");
        let road = self.of(account.id);
        road.failed(account, &error, now);
        if road.closed.is_none() {
            road.close(account, &error, now);
        }
    }

    /// A message could not be handed over. What happens to it?
    pub fn failed(
        &mut self,
        account: &Arc<Account>,
        message: OutboxId,
        error: &Error,
        now: Now,
    ) -> Next {
        let about = about(error.kind);
        if about == About::Message {
            self.passed(account.id, now);
            return Next::Never;
        }
        if self.of(account.id).failed(account, error, now) {
            return Next::WhenOpen;
        }
        let strikes = self.strikes.entry(message).or_default();
        *strikes = strikes.saturating_add(1);
        if about == About::Riddle && *strikes >= RIDDLES {
            return Next::Never;
        }
        Next::After(distance(error, PATIENCE, *strikes - 1))
    }

    pub fn answered(&mut self, account: &Arc<Account>, answer: Result<(), &Error>, now: Now) {
        self.of(account.id).answered(account, answer, now);
    }

    /// Whether to tell the user now why the mail of an account waits. Not again for every message.
    pub fn may_complain(&mut self, account: AccountId, reason: &str, now: Now) -> bool {
        let last = self.of(account).complained.replace((reason.into(), now.at));
        last.is_none_or(|(known, at)| known != reason || !now.is_within(JUST_NOW, at))
    }

    /// The message waits for nothing but the road. `kind`: the reason the user sees.
    pub fn rests(&mut self, account: AccountId, message: OutboxId, kind: ErrorKind) {
        self.of(account).resting.insert(message, kind);
    }

    /// The same for one that nobody may make due. Returns when it has to come back.
    pub fn returns(&mut self, account: AccountId, message: OutboxId, now: Now) -> Option<Duration> {
        if !self.divided.contains(&message) {
            return None;
        }
        let road = self.of(account);
        road.returning.insert(message);
        let asked = road.closed.as_ref().map(|c| c.ask_at);
        let left = asked.map_or(Duration::ZERO, |at| at.saturating_duration_since(now.at));
        Some(left.min(RETURN))
    }

    pub fn divide(&mut self, message: OutboxId) {
        self.divided.insert(message);
    }

    /// One of its copies is done, or the message begins anew.
    pub fn forget(&mut self, account: AccountId, message: OutboxId) {
        self.strikes.remove(&message);
        self.divided.remove(&message);
        if let Some(road) = self.all.get_mut(&account) {
            road.resting.remove(&message);
            road.returning.remove(&message);
        }
    }

    /// The user wants a message to be tried, so it is, whatever is known about the server.
    pub fn insist(&mut self, account: AccountId) {
        self.of(account).closed = None;
    }

    /// The user has just sent something. Perhaps they know that the network is back.
    pub fn ask_now(&mut self, account: AccountId, now: Now) {
        let road = self.of(account);
        if road
            .closed
            .as_ref()
            .is_some_and(|c| is_up_to_the_network(c.error.kind))
        {
            road.ask_now(now);
        }
    }

    /// The network may be back: ask everybody who could not be reached.
    pub fn network_changed(&mut self, now: Now) {
        for road in self.all.values_mut() {
            if road
                .closed
                .as_ref()
                .is_some_and(|c| is_up_to_the_network(c.error.kind))
            {
                road.ask_now(now);
            }
        }
    }

    /// These are the accounts at the moment. One with new settings begins anew.
    pub fn renew(&mut self, current: &[Arc<Account>]) {
        for (id, road) in &mut self.all {
            let account = current.iter().find(|a| a.id == *id);
            road.there = account.is_some();
            let (Some(closed), Some(account)) = (&road.closed, account) else {
                continue;
            };
            if !closed.with.ptr_eq(&Arc::downgrade(account)) {
                road.begin_anew();
            }
        }
        self.all.retain(|_, r| r.there || r.busy || r.is_wanted());
    }

    /// The user has changed something about the accounts, perhaps accepted a certificate.
    pub fn accounts_changed(&mut self, now: Now) {
        for road in self.all.values_mut() {
            if road
                .closed
                .as_ref()
                .is_some_and(|c| is_refused(c.error.kind))
            {
                road.ask_now(now);
            }
        }
    }

    /// A message that is to be made due now: the road is open again, or it is closed for another reason
    /// than the user knows.
    pub fn wakes(&mut self) -> Option<OutboxId> {
        for road in self.all.values_mut().filter(|r| r.there && !r.busy) {
            let reason = road.closed.as_ref().map(|c| c.error.kind);
            let is_known = |shown: ErrorKind| {
                reason.is_some_and(|r| r == shown || !is_refused(r) && !is_refused(shown))
            };
            let next = road.resting.iter().find(|(_, shown)| !is_known(**shown));
            if let Some(message) = next.map(|(m, _)| *m) {
                road.resting.remove(&message);
                return Some(message);
            }
        }
        None
    }

    /// Accounts whose server is to be asked now, and how long until the next.
    pub fn questions(&self, now: Now) -> (Vec<AccountId>, Option<Duration>) {
        let (mut due, mut soonest) = (Vec::new(), None::<Duration>);
        for (id, road) in &self.all {
            // Otherwise nobody waits for the answer.
            let is_wanted = road.there && !road.busy && road.is_wanted();
            let Some(closed) = road.closed.as_ref().filter(|_| is_wanted) else {
                continue;
            };
            let left = closed.ask_at.saturating_duration_since(now.at);
            if left.is_zero() {
                due.push(*id);
            } else {
                soonest = Some(soonest.map_or(left, |s| s.min(left)));
            }
        }
        (due, soonest)
    }
}
