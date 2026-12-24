//! Everything an account does without anybody waiting for it, one piece at a time.
//!
//! When a piece does not work, the question is what is to blame ([`Worker::blame`]). If the connection
//! was lost, the server is asked whether it is there at all. If it is not, the whole account waits. If
//! it is, only this piece waits, and [`Plan`] says how long.

mod backlog;
mod mailboxes;
mod operations;
mod screen;
mod texts;

use super::answer::Arriving;
use super::backoff::{Backoff, refuses_us};
use super::plan::{Piece, Plan};
use super::{Account, intake};
use crate::session::Session;
use crate::{arrivals, filters};
use backlog::Backlog;
use pr_types::api::SyncPhase;
use pr_types::{Error, ErrorKind, MailboxId, Result};
use std::collections::{BTreeSet, HashMap};
use std::convert::Infallible;
use std::sync::{Arc, PoisonError};
use std::time::Duration;
use tokio::time::Instant;

/// Most work is over before anybody could read that it is going on.
const SHOW_AFTER: Duration = Duration::from_millis(300);
/// Idle connections are given back after this.
const TRIM_AFTER: Duration = Duration::from_secs(60);
/// So long an open connection has to answer while the user waits. It answers at once if it still leads
/// anywhere, and a new one costs little.
const PROOF: Duration = Duration::from_secs(4);
/// A connection that has worked for so long is lost by accident.
const STABLE: Duration = Duration::from_secs(60);
/// A server that lets us in and then ends the connection so many times in a row, whatever we want, is
/// not there for us.
const NOTHING_WORKS: u32 = 3;

pub(super) async fn run(session: Arc<Session>, account: Arc<Account>) {
    let mut w = Worker {
        plan: Plan::new(Instant::now(), session.hurry()),
        session,
        account,
        backoff: Backoff::default(),
        lost: 0,
        refused: false,
        lets_us_in: false,
        names: HashMap::new(),
        sizes: HashMap::new(),
        missing: BTreeSet::new(),
        backlog: Backlog::default(),
        left_there: HashMap::new(),
        put_away: HashMap::new(),
        looked_into: HashMap::new(),
        operation_failed: 0,
        busy_since: None,
        wake: false,
        check: false,
        doubt: false,
        reload: false,
        current: false,
        asked: false,
        trim_at: None,
    };
    loop {
        let (began, before) = (Instant::now(), w.account.received());
        let Err(error) = w.work().await;
        // On a train a connection lives for some seconds, but each of them brings something.
        let is_worth_it = is_loss(&error) && w.account.received() > before;
        if is_worth_it || began.elapsed() >= w.session.pace(STABLE) {
            w.backoff.reset();
        }
        w.rest(error).await;
    }
}

fn is_loss(error: &Error) -> bool {
    matches!(error.kind, ErrorKind::Network | ErrorKind::Timeout)
}

struct Worker {
    session: Arc<Session>,
    account: Arc<Account>,
    plan: Plan,
    /// For the connection. Pieces have their own.
    backoff: Backoff,
    /// Connections lost since the server has answered anything but "I am here".
    lost: u32,
    /// The last error was that the server does not let us in.
    refused: bool,
    /// It has let us in right after it had said so. The next time, one piece of work may be meant.
    lets_us_in: bool,
    /// `remote_id`s of the mailboxes.
    names: HashMap<MailboxId, String>,
    /// How many messages the server has in them, as long as that matters and as far as it has said so.
    sizes: HashMap<String, u32>,
    /// Mailboxes that the last list did not mention.
    missing: BTreeSet<MailboxId>,
    backlog: Backlog,
    /// What the drop box did not want to delete, and when to ask it again.
    left_there: HashMap<pr_types::MessageId, Instant>,
    /// Mailboxes (`remote_id`) that are not kept here, and how many messages we have put there without
    /// getting to know where they are now.
    put_away: HashMap<String, usize>,
    /// Those of them whose newest messages were asked for.
    looked_into: HashMap<String, operations::Look>,
    /// How often in a row the operation has failed that has just failed, or 0 if it was not to blame.
    operation_failed: u32,
    busy_since: Option<Instant>,
    /// Somebody wants to know now whether the connection works.
    wake: bool,
    /// The same, but nobody waits: if we know that it does not, there is no reason to try again.
    check: bool,
    /// Somebody else was refused as if the password were wrong.
    doubt: bool,
    /// Other mailboxes are to be kept up to date than before.
    reload: bool,
    /// The server has been asked since we were idle.
    current: bool,
    /// And since idle connections were given back, so there may be one.
    asked: bool,
    /// When to give them back.
    trim_at: Option<Instant>,
}

impl Worker {
    /// Returns when the connection does not work, or the store.
    async fn work(&mut self) -> Result<Infallible> {
        self.account.status.phase(SyncPhase::Connecting);
        (self.wake, self.check, self.doubt) = (false, false, false);
        if self.account.was_woken() {
            self.account.trim().await;
        }
        self.connect().await?;
        self.lets_us_in |= std::mem::take(&mut self.refused);
        self.busy_since = Some(Instant::now());
        self.account.status.phase(SyncPhase::Syncing);
        self.load_scopes().await?;
        self.plan.connected(Instant::now());
        // What was new when the program ended the last time, or the connection.
        arrivals::catch_up(&self.session, &self.account).await?;
        loop {
            self.collect();
            let check = std::mem::take(&mut self.wake) | std::mem::take(&mut self.check);
            let doubt = std::mem::take(&mut self.doubt);
            if doubt || self.account.was_woken() {
                // Whatever looks alive may be dead, and what is alive goes on after the password was changed.
                self.account.trim().await;
                self.connect().await?;
                // Then it was about something else.
                self.lets_us_in |= doubt;
            } else if check {
                self.check_connection().await?;
            }
            if std::mem::take(&mut self.reload) {
                self.load_scopes().await?;
            }
            self.show_filling();
            match self.plan.next(Instant::now()) {
                Some(piece) => self.carry_out(piece).await?,
                None => self.idle().await,
            }
        }
    }

    /// Wait for a better moment, or for somebody who wants it now.
    async fn rest(&mut self, error: Error) {
        let was_online = self.account.online.send_replace(false);
        let is_news = was_online || self.account.status().error.is_none();
        self.account.status.failed(&error);
        if is_news {
            // Whoever waits for older mail waits in vain now.
            self.account.coverage_changed(&self.session, Some(&error));
        }
        self.busy_since = None;
        // If the line is lost before the next connection, it is not forgotten.
        self.refused |= refuses_us(error.kind);
        if error.kind == ErrorKind::RateLimited {
            self.plan.ask_less();
        }
        tracing::debug!(account = self.account.id.0, kind = ?error.kind, "offline");
        let until = Instant::now()
            + self
                .session
                .pace(self.backoff.failed(&error, self.account.patience(&error)));
        while !self.wake {
            tokio::select! {
                () = tokio::time::sleep_until(until) => return,
                () = self.account.due.rang() => self.collect(),
            }
        }
        if self.account.was_woken() && error.is_transient() {
            // It may take another moment until the network is there, but not minutes.
            self.backoff.reset();
        }
    }

    async fn idle(&mut self) {
        self.busy_since = None;
        self.backoff.reset();
        if std::mem::take(&mut self.current) {
            self.account.status.synced(self.session.now());
        }
        match self.plan.inbox_error() {
            Some(e) => self.account.status.failed(e),
            None => self.account.status.phase(SyncPhase::Idle),
        }
        let now = Instant::now();
        let next = self.plan.next_at(now);
        // What was opened for more than a question is given back once, whatever is asked until then. After that there
        // is nothing but the connection for the next question.
        let in_a_while = now + self.session.pace(TRIM_AFTER);
        if self.account.was_used() {
            self.trim_at = Some(in_a_while);
        } else if self.asked && !self.plan.needs_connection_soon(now) {
            self.trim_at.get_or_insert(in_a_while);
        }
        let until = async |at: Option<Instant>| match at {
            Some(at) => tokio::time::sleep_until(at).await,
            None => std::future::pending().await,
        };
        tokio::select! {
            () = self.account.due.rang() => {}
            () = until(next) => {}
            () = until(self.trim_at) => {
                (self.trim_at, self.asked) = (None, false);
                self.account.trim().await;
            }
        }
    }

    /// Take note of what others want.
    fn collect(&mut self) {
        let mut w = self.account.due.take();
        self.wake |= w.wake;
        self.check |= w.check;
        self.doubt |= w.doubt;
        self.plan.attend(self.account.is_attended());
        self.plan.add(Instant::now(), &w);
        self.backlog.want(std::mem::take(&mut w.texts));
        self.reload |= w.selection;
    }

    /// Whether the server is there and lets us in.
    async fn connect(&mut self) -> Result<()> {
        self.asked = true;
        let result = self
            .account
            .answer(&Arriving::default(), self.account.link.provider.verify())
            .await;
        let mut caps = result.inspect_err(|e| self.lets_us_in &= !refuses_us(e.kind))?;
        self.plan.set_caps(Instant::now(), &caps);
        let books = self.session.filters.books().await;
        caps.vacation |= filters::can_reply(&self.session, &self.account).await;
        self.account.set_caps(&self.session, caps).await?;
        drop(books);
        self.account.online.send_replace(true);
        Ok(())
    }

    /// It is probably fine.
    async fn check_connection(&mut self) -> Result<()> {
        self.asked = true;
        let account = self.account.clone();
        let check = async {
            match tokio::time::timeout(self.session.pace(PROOF), account.link.provider.verify())
                .await
            {
                Ok(Ok(_)) => Ok(()),
                // An answer, and a clear one. Servers count how often a password was wrong.
                Ok(Err(e)) if refuses_us(e.kind) => {
                    self.lets_us_in = false;
                    Err(e)
                }
                // That was the old one. Another chance for a new one, with all the time it needs.
                _ => self.reconnect().await,
            }
        };
        tokio::pin!(check);
        tokio::select! {
            result = &mut check => return result,
            () = tokio::time::sleep(SHOW_AFTER) => account.status.phase(SyncPhase::Connecting),
        }
        check.await
    }

    /// What was open has let us down. More of it may be kept for the next request to a web service, and
    /// may be just as dead.
    async fn reconnect(&mut self) -> Result<()> {
        self.session.net().forget_connections();
        self.connect().await
    }

    async fn carry_out(&mut self, piece: Piece) -> Result<()> {
        match piece {
            Piece::Ask => self.asked = true,
            _ => self.account.uses_connection(),
        }
        let phase = match piece {
            Piece::Texts | Piece::Discard | Piece::Backfill(_) => SyncPhase::Backfilling,
            _ => SyncPhase::Syncing,
        };
        let began = Instant::now();
        let busy = self.busy_since.get_or_insert(began).elapsed();
        let account = self.account.clone();
        let before = account.received();
        let work = async {
            match self.piece(piece).await {
                Err(error) => {
                    self.blame(piece, error, began.elapsed(), account.received() > before)
                        .await
                }
                Ok(()) => {
                    tracing::debug!(account = self.account.id.0, ?piece, took = ?began.elapsed(), "done");
                    Ok(())
                }
            }
        };
        tokio::pin!(work);
        tokio::select! {
            result = &mut work => return result,
            () = tokio::time::sleep(SHOW_AFTER.saturating_sub(busy)) => account.status.phase(phase),
        }
        work.await
    }

    async fn piece(&mut self, piece: Piece) -> Result<()> {
        match piece {
            Piece::Operation => self.operation().await,
            Piece::Ask => self.ask().await,
            Piece::Mailboxes => self.mailboxes().await,
            Piece::Newest => self.newest().await,
            Piece::Texts => self.texts().await,
            Piece::Discard => self.discard().await,
            Piece::Sync(i) => {
                let Some(scope) = self.plan.scopes.get(i).map(|s| s.scope.clone()) else {
                    return Ok(());
                };
                let report = intake::sync(&self.session, &self.account, &scope).await?;
                self.works();
                self.current = true;
                self.plan.synced(Instant::now(), i, report.more);
                if scope.rank == 0 && !report.more {
                    arrivals::learn_server(&self.session, &self.account).await?;
                }
                Ok(())
            }
            Piece::Backfill(i) => {
                let Some(scope) = self.plan.scopes.get(i).map(|s| s.scope.clone()) else {
                    return Ok(());
                };
                let report = intake::backfill(&self.session, &self.account, &scope).await?;
                self.works();
                self.plan.backfilled(i, report.added, report.done);
                self.show_filling();
                if report.done {
                    self.account.coverage_changed(&self.session, None);
                }
                Ok(())
            }
        }
    }

    /// Lists say whether the rest of them is on its way. Has to be up to date before they are told to look.
    fn show_filling(&self) {
        let filling = self.plan.filling().map(str::to_owned).collect();
        self.account.status.filling(&filling);
        *self
            .account
            .filling
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(filling);
    }

    /// The server has answered.
    fn works(&mut self) {
        self.lost = 0;
    }

    /// A piece has not worked. Find out what is to blame. Returns an error if it is not the piece, but
    /// the connection, the account or this device, so that nothing else would work either. `took`: until
    /// it was clear. `brought`: something new had come by then.
    async fn blame(
        &mut self,
        piece: Piece,
        error: Error,
        took: Duration,
        brought: bool,
    ) -> Result<()> {
        if self.account.was_woken() {
            // The connection has not survived the sleep. That is nobody's fault.
            return Ok(());
        }
        match error.kind {
            ErrorKind::Storage | ErrorKind::Locked | ErrorKind::Cancelled => return Err(error),
            ErrorKind::Network | ErrorKind::Timeout => {
                if brought {
                    self.works();
                    self.plan.got_further(piece);
                }
                self.lost += 1;
                if self.lost < NOTHING_WORKS {
                    self.reconnect().await?;
                }
                if !brought {
                    self.plan.lost(Instant::now(), took);
                }
            }
            // Asking again at once could be the attempt too many. If the password is right, the server
            // lets us in after the pause, and the next time we know better.
            kind if refuses_us(kind) && !self.lets_us_in => return Err(error),
            kind if refuses_us(kind) => self.connect().await?,
            _ => self.works(),
        }
        if let Piece::Sync(i) | Piece::Backfill(i) = piece {
            if error.kind == ErrorKind::StateExpired && self.plan.restart(i) {
                let Some(scope) = self.plan.scopes.get(i).map(|s| s.scope.id.clone()) else {
                    return Ok(());
                };
                return self
                    .session
                    .store
                    .reset_scope(self.account.id, &scope)
                    .await;
            }
            if error.kind == ErrorKind::NotFound {
                self.plan.list_again(Instant::now());
            }
        }
        if piece == Piece::Texts {
            self.backlog.blame(Instant::now(), self.session.hurry());
        }
        let times = match (piece, std::mem::take(&mut self.operation_failed)) {
            (Piece::Operation, times @ 1..) => times,
            _ => self.plan.failed(Instant::now(), piece, error.clone()),
        };
        self.show_filling();
        tracing::warn!(account = self.account.id.0, ?piece, %error, times, "it does not work");
        if self.lost >= NOTHING_WORKS && is_loss(&error) {
            return Err(error);
        }
        if error.kind == ErrorKind::RateLimited {
            if times == 1 {
                // Usually everything is meant.
                return Err(error);
            }
            self.connect().await?;
        }
        if piece == Piece::Mailboxes && self.plan.scopes.is_empty() {
            // Without a list nothing can be done.
            return Err(error);
        }
        if let (Piece::Sync(_) | Piece::Backfill(_), Some(error)) =
            (piece, self.plan.lasting(piece))
        {
            self.account.coverage_changed(&self.session, Some(&error));
        }
        Ok(())
    }

    /// Ask in which scopes something has changed.
    async fn ask(&mut self) -> Result<()> {
        let asked = self.plan.to_ask(Instant::now());
        let states = self.session.store.scopes(self.account.id).await?;
        let state = |id: &str| {
            states
                .iter()
                .find(|s| s.scope == id)
                .and_then(|s| s.state.clone())
        };
        let scopes: Vec<_> = asked
            .iter()
            .filter_map(|i| self.plan.scopes.get(*i))
            .map(|s| (s.scope.clone(), state(&s.scope.id)))
            .collect();
        let asked_at = self.session.now();
        let changed = self
            .account
            .answer(
                &Arriving::default(),
                self.account.link.provider.changed(&scopes),
            )
            .await?;
        self.works();
        self.current = true;
        self.plan.asked(Instant::now(), &asked, &changed);
        // A mailbox that never changes is never synced. What has disappeared elsewhere is not in there
        // either, and can only be forgotten when that is known of all of them. What should have moved in
        // there has not.
        let same = scopes
            .into_iter()
            .map(|(s, _)| s.id)
            .filter(|id| !changed.contains(id))
            .collect();
        let changes = self
            .session
            .store
            .scopes_unchanged(self.account.id, same, asked_at)
            .await?;
        self.session.tell(changes);
        Ok(())
    }
}
