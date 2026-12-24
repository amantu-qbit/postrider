//! What an account has to do next. Only decides; the worker carries it out.
//!
//! A piece of work that does not work is the trouble of that piece alone: it rests, longer each time,
//! and everything else goes on. That the connection or the account is not to blame has been checked by
//! the worker, who would otherwise not ask.

mod operations;
mod polling;
mod trouble;

#[cfg(test)]
mod tests;

use super::due::Wanted;
use operations::Operations;
use pr_types::{Error, ErrorKind, ProviderCaps, SyncScope};
use std::collections::BTreeSet;
use std::time::Duration;
use tokio::time::Instant;
use trouble::{Losses, Trouble, patience};

/// The list of mailboxes rarely changes, and many servers do not say when it does.
const LIST_EVERY: Duration = Duration::from_secs(15 * 60);
const DISCARD_EVERY: Duration = Duration::from_secs(60 * 60);
/// Older messages that somebody sees before it is the turn of the other mailboxes: a few pages of
/// conversations.
const FIRST_PAGES: u32 = 500;
/// A portion counts for so many of them, even if it brings less. What has been here before must not keep the
/// others waiting.
const PORTION: u32 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Piece {
    /// Tell the server what the user did.
    Operation,
    /// Ask in which scopes something has changed.
    Ask,
    /// Bring this one up to date.
    Sync(usize),
    /// Compare the list of mailboxes.
    Mailboxes,
    /// Look for the newest messages in the mailbox on the screen.
    Newest,
    /// Download texts for reading without a connection.
    Texts,
    /// Remove what has been long enough on a drop box.
    Discard,
    /// Fetch a portion of older mail in this one.
    Backfill(usize),
}

#[derive(Debug)]
pub(super) struct Scope {
    pub scope: SyncScope,
    /// It has been read before, so the server can be asked what has changed since.
    pub begun: bool,
    /// Nothing older is left to fetch.
    pub complete: bool,
    /// Something has changed.
    due: bool,
    /// Something may have changed.
    ask: bool,
    /// Before others: the user looks at it, or their changes wait for it.
    urgent: bool,
    /// When the server has last said whether there is anything new.
    asked_at: Instant,
    poll_at: Instant,
    /// Its state was thrown away, and it has not worked since.
    restarted: bool,
    /// So much of its older mail has come since the account was started, see [`PORTION`].
    older: u32,
    /// It cannot be brought up to date.
    stuck: Trouble,
    /// Older mail cannot be had. What is new may come all the same.
    older_stuck: Trouble,
}

impl Scope {
    fn feeds(&self, mailbox: &str) -> bool {
        self.scope.mailboxes.iter().any(|m| m == mailbox)
    }
}

#[derive(Debug)]
pub(super) struct Plan {
    /// In the order of their rank.
    pub scopes: Vec<Scope>,
    /// The mailbox the user looks at (`remote_id`), or will as soon as there is something to see.
    screen: Option<String>,
    /// Mailboxes whose newest messages have been fetched ahead of the others.
    ahead: BTreeSet<String>,
    operations: Operations,
    list_at: Instant,
    /// Texts may be missing.
    texts: bool,
    /// For drop boxes.
    discard_at: Option<Instant>,
    /// The server can announce changes, as far as we know.
    push: bool,
    /// And it does so at the moment.
    listening: bool,
    /// Somebody looks at the window, or has until a moment ago.
    attended: bool,
    /// Each time it is asked costs more than a few bytes: a sign-in, or its patience.
    asking_is_dear: bool,

    asking_stuck: Trouble,
    list_stuck: Trouble,
    texts_stuck: Trouble,
    discard_stuck: Trouble,
    losses: Losses,
    hurry: u32,
}

impl Plan {
    /// Everything waits `hurry` times shorter.
    pub fn new(now: Instant, hurry: u32) -> Self {
        Self {
            scopes: Vec::new(),
            screen: None,
            ahead: BTreeSet::new(),
            operations: Operations::new(),
            list_at: now,
            texts: true,
            discard_at: None,
            push: false,
            listening: false,
            attended: false,
            asking_is_dear: false,
            asking_stuck: Trouble::default(),
            list_stuck: Trouble::default(),
            texts_stuck: Trouble::default(),
            discard_stuck: Trouble::default(),
            losses: Losses::default(),
            hurry: hurry.max(1),
        }
    }

    /// The scopes are these now, each with whether it has a state and whether it is complete. What is
    /// known about old ones stays.
    pub fn set_scopes(&mut self, now: Instant, scopes: Vec<(SyncScope, bool, bool)>) {
        let mut old = std::mem::take(&mut self.scopes);
        let mut new: Vec<Scope> = scopes
            .into_iter()
            .map(
                |(scope, begun, complete)| match old.iter().position(|o| o.scope.id == scope.id) {
                    Some(i) => Scope {
                        scope,
                        begun,
                        complete,
                        ..old.swap_remove(i)
                    },
                    None => Scope {
                        scope,
                        begun,
                        complete,
                        due: false,
                        ask: true,
                        urgent: false,
                        asked_at: now,
                        poll_at: now,
                        restarted: false,
                        older: 0,
                        stuck: Trouble::default(),
                        older_stuck: Trouble::default(),
                    },
                },
            )
            .collect();
        new.sort_by_key(|s| s.scope.rank);
        self.scopes = new;
        (0..self.scopes.len()).for_each(|i| self.ask_in_time(i));
        self.texts = true;
    }

    /// Until the user opens another mailbox, they look at this one.
    pub fn begin_with(&mut self, mailbox: &str) {
        self.screen.get_or_insert_with(|| mailbox.to_owned());
    }

    /// What the server says that it can do.
    pub fn set_caps(&mut self, now: Instant, caps: &ProviderCaps) {
        self.push = caps.push;
        self.discard_at = caps.drop_box.then(|| self.discard_at.unwrap_or(now));
        // A drop box shows what was there when we signed in, and many count how often we do.
        self.asking_is_dear |= caps.drop_box;
    }

    /// Add what others have asked for.
    pub fn add(&mut self, now: Instant, w: &Wanted) {
        if w.operations {
            self.may_send();
        }
        self.texts |= w.window || !w.texts.is_empty();
        if w.mailboxes {
            self.list_at = now;
        }
        if w.wake {
            self.retry_all();
        }
        self.asking_is_dear |= w.limited;
        if w.visit.is_some() {
            self.screen.clone_from(&w.visit);
        }
        for s in &mut self.scopes {
            let on_screen = self.screen.as_ref().is_some_and(|m| s.feeds(m));
            // Many servers do not say in their answer that somebody has set a star, and a look costs hardly more.
            let look = w.look && (s.scope.rank == 0 || on_screen);
            s.due |= look || w.scopes.contains(&s.scope.id);
            s.ask |= w.ask_all || w.ask.contains(&s.scope.id);
            if let Some(mailbox) = &w.visit {
                // The user looks at one mailbox at a time.
                s.urgent = s.feeds(mailbox);
                s.ask |= s.urgent;
            }
        }
        if let Some(listening) = w.listening {
            self.listens(now, listening);
        }
    }

    /// What to do now.
    pub fn next(&self, now: Instant) -> Option<Piece> {
        self.agenda(now)
            .into_iter()
            .find(|(_, at)| *at <= now)
            .map(|(piece, _)| piece)
    }

    /// When there will be something to do again, if nobody asks before.
    pub fn next_at(&self, now: Instant) -> Option<Instant> {
        self.agenda(now).into_iter().map(|(_, at)| at).min()
    }

    /// Everything there is to do, the most important first, and the moment from which on it can be done.
    fn agenda(&self, now: Instant) -> Vec<(Piece, Instant)> {
        let list = (
            Piece::Mailboxes,
            self.list_stuck.after(self.list_at.max(now)),
        );
        let mut all = Vec::with_capacity(8);
        if let Some(at) = self.operations.next_at(now, &self.losses) {
            all.push((Piece::Operation, at));
        }
        if self.scopes.is_empty() {
            // Before the mailboxes are known, nothing else can be done.
            all.push(list);
            return all;
        }

        let mut ask_at: Option<Instant> = None;
        let (mut first, mut others) = (Vec::new(), Vec::new());
        for (i, s) in self.scopes.iter().enumerate() {
            let sure = s.due || !s.begun;
            let at = s.stuck.after(if sure || s.ask {
                now
            } else {
                s.poll_at.max(now)
            });
            // Asking costs less than looking into each of them, if it works.
            let asked_at = self.asking_stuck.after(at);
            if !sure && (asked_at == at || self.asking_stuck.lasting().is_none()) {
                ask_at = Some(ask_at.map_or(asked_at, |a| a.min(asked_at)));
                continue;
            }
            if s.urgent || s.scope.rank == 0 {
                first.push((s.urgent, Piece::Sync(i), at));
            } else {
                others.push((Piece::Sync(i), self.if_affordable(&s.stuck, at)));
            }
        }
        all.extend(ask_at.map(|at| (Piece::Ask, at)));
        // The one the user waits for, then by rank.
        first.sort_by_key(|(urgent, ..)| !urgent);
        all.extend(first.into_iter().map(|(_, piece, at)| (piece, at)));
        all.push(list);
        if self.behind().is_some() {
            all.push((Piece::Newest, now));
        }

        let is_on_screen = |s: &Scope| self.is_on_screen(&s.scope);
        let mut older: Vec<_> = self
            .scopes
            .iter()
            .enumerate()
            .filter(|(_, s)| s.begun && !s.complete)
            .collect();
        older.sort_by_key(|(_, s)| !is_on_screen(s));
        let backfill = |(i, s): &(usize, &Scope)| {
            // As long as new mail does not come, older mail hardly will.
            let at = s.older_stuck.after(s.stuck.after(now));
            (Piece::Backfill(*i), self.if_affordable(&s.older_stuck, at))
        };
        // Whoever has just added an account looks at its inbox, and the first few messages do not even fill the
        // screen.
        let is_first = |(_, s): &&(usize, &Scope)| {
            s.older < FIRST_PAGES && (s.scope.rank == 0 || is_on_screen(s))
        };
        all.extend(older.iter().filter(is_first).map(backfill));
        all.append(&mut others);
        if self.texts {
            // One text that ends the connection may be followed by a thousand like it.
            all.push((Piece::Texts, self.losses.after(self.texts_stuck.after(now))));
        }
        if let Some(at) = self.discard_at {
            all.push((Piece::Discard, self.discard_stuck.after(at.max(now))));
        }
        all.extend(older.iter().map(backfill));
        all
    }

    /// The mailbox on the screen, if even its newest messages may come last.
    pub fn behind(&self) -> Option<&str> {
        let mailbox = self
            .screen
            .as_deref()
            .filter(|m| !self.ahead.contains(*m))?;
        let has_begun = self.scopes.iter().any(|s| s.begun && s.feeds(mailbox));
        (has_begun && self.shares(mailbox)).then_some(mailbox)
    }
    /// Whether older mail in this mailbox (`remote_id`) comes together with that of others. It is read by date
    /// then, whatever it is in.
    pub fn shares(&self, mailbox: &str) -> bool {
        self.scopes
            .iter()
            .any(|s| !s.complete && s.scope.mailboxes.len() > 1 && s.feeds(mailbox))
    }

    /// What has failed before and is not urgent waits until another lost connection can be afforded.
    fn if_affordable(&self, trouble: &Trouble, at: Instant) -> Instant {
        if trouble.is_there() {
            self.losses.after(at)
        } else {
            at
        }
    }

    fn after(&self, now: Instant, d: Duration) -> Instant {
        now + d / self.hurry
    }

    // ── What has not worked ──

    /// This piece has not worked, and nothing else is to blame. It rests. Returns how often that has
    /// happened in a row.
    pub fn failed(&mut self, now: Instant, piece: Piece, error: Error) -> u32 {
        let hurry = self.hurry;
        let scope = |i: usize| self.scopes.get(i).map(|s| s.scope.rank);
        let inbox = matches!(piece, Piece::Sync(i) if scope(i) == Some(0));
        let patience = patience(piece, inbox, &error);
        let Some(trouble) = self.trouble(piece) else {
            return 1;
        };
        trouble.add(now, error, patience, hurry);
        let (times, hopeless) = (trouble.times(), trouble.hopeless_at(hurry));
        if let (Piece::Sync(_) | Piece::Backfill(_), Some(at)) = (piece, hopeless) {
            // Something may wait for it.
            self.may_send_at(at);
        }
        times
    }

    fn trouble(&mut self, piece: Piece) -> Option<&mut Trouble> {
        Some(match piece {
            // See `operations_failed` for a single one.
            Piece::Operation => &mut self.operations.stuck,
            Piece::Ask => &mut self.asking_stuck,
            Piece::Sync(i) => &mut self.scopes.get_mut(i)?.stuck,
            Piece::Mailboxes => &mut self.list_stuck,
            // One attempt is enough. They come with the others.
            Piece::Newest => return None,
            Piece::Texts => &mut self.texts_stuck,
            Piece::Discard => &mut self.discard_stuck,
            Piece::Backfill(i) => &mut self.scopes.get_mut(i)?.older_stuck,
        })
    }

    /// Another connection was lost. It `took` this long to notice it.
    pub fn lost(&mut self, now: Instant, took: Duration) {
        self.losses.add(now, took, self.hurry);
    }

    /// The connection was lost, but not before this piece of work had brought something new. It goes on from there, so
    /// this is not the same failure again.
    pub fn got_further(&mut self, piece: Piece) {
        if let Some(trouble) = self.trouble(piece) {
            trouble.over();
        }
    }

    /// The reason for a pause may be gone. What fails again rests longer than before all the same.
    fn retry_all(&mut self) {
        let scopes = self
            .scopes
            .iter_mut()
            .flat_map(|s| [&mut s.stuck, &mut s.older_stuck]);
        let others = [
            &mut self.asking_stuck,
            &mut self.list_stuck,
            &mut self.texts_stuck,
            &mut self.discard_stuck,
        ];
        scopes.chain(others).for_each(Trouble::retry);
        self.operations.retry();
        self.losses.forget();
    }

    /// Why this piece does not work, if it was not a coincidence.
    pub fn lasting(&mut self, piece: Piece) -> Option<Error> {
        self.trouble(piece)?.lasting().cloned()
    }

    /// Why the inbox is not up to date.
    pub fn inbox_error(&self) -> Option<&Error> {
        self.scopes
            .iter()
            .find(|s| s.scope.rank == 0)?
            .stuck
            .lasting()
    }

    /// Mailboxes (`remote_id`) that the server has not let us read for minutes, although it is there. `older`: only
    /// what is older in them.
    pub fn unreadable(&self, now: Instant, older: bool) -> impl Iterator<Item = &str> {
        let is_hopeless = move |s: &&Scope| {
            let trouble = if older { &s.older_stuck } else { &s.stuck };
            trouble.hopeless_at(self.hurry).is_some_and(|at| at <= now)
        };
        self.scopes
            .iter()
            .filter(is_hopeless)
            .flat_map(|s| s.scope.mailboxes.iter().map(String::as_str))
    }

    /// The last sync of a scope has found out that it does not exist.
    pub fn is_gone(&self, i: usize) -> bool {
        let gone = |t: &Trouble| t.error().is_some_and(|e| e.kind == ErrorKind::NotFound);
        self.scopes
            .get(i)
            .is_some_and(|s| gone(&s.stuck) || gone(&s.older_stuck))
    }

    // ── What has worked ──

    /// A sync has worked. `more`: it is not finished.
    pub fn synced(&mut self, now: Instant, i: usize, more: bool) {
        let Some(at) = self.scopes.get(i).map(|s| self.next_poll(now, &s.scope)) else {
            return;
        };
        if let Some(s) = self.scopes.get_mut(i) {
            (s.begun, s.due, s.ask, s.restarted) = (true, more, false, false);
            s.stuck.over();
            if !more {
                (s.urgent, s.asked_at, s.poll_at) = (false, now, at);
            }
        }
        self.texts |= !more;
        self.may_send();
    }

    /// A portion of older mail has come. `added`: messages that were not here before.
    pub fn backfilled(&mut self, i: usize, added: u32, done: bool) {
        if let Some(s) = self.scopes.get_mut(i) {
            (s.complete, s.restarted) = (done, false);
            s.older = s.older.saturating_add(added.max(PORTION));
            s.older_stuck.over();
        }
        self.texts = true;
        self.may_send();
    }

    /// The newest messages in this mailbox are here, or have to come with the others after all.
    pub fn is_ahead(&mut self, mailbox: String) {
        self.ahead.insert(mailbox);
    }

    /// Its state is of no use to the server. Returns whether it makes sense to start over: not twice
    /// in a row.
    pub fn restart(&mut self, i: usize) -> bool {
        let Some(s) = self.scopes.get_mut(i).filter(|s| !s.restarted) else {
            return false;
        };
        (s.begun, s.complete, s.restarted) = (false, false, true);
        true
    }

    /// Something is new in this mailbox (`remote_id`).
    pub fn changed(&mut self, mailbox: &str) {
        for s in &mut self.scopes {
            s.due |= s.feeds(mailbox);
        }
    }

    pub fn listed(&mut self, now: Instant) {
        self.list_stuck.over();
        self.list_at = self.after(now, LIST_EVERY);
    }
    pub fn list_again(&mut self, now: Instant) {
        self.list_at = now;
    }
    pub fn list_soon(&mut self, now: Instant, d: Duration) {
        self.list_at = self.after(now, d);
    }
    /// Whether a sync tells what happens in this mailbox (`remote_id`).
    pub fn covers(&self, mailbox: &str) -> bool {
        self.scopes.iter().any(|s| s.feeds(mailbox))
    }
    /// Scopes whose older mail will be fetched as soon as there is nothing better to do. A single loss of the
    /// connection does not change that.
    pub fn filling(&self) -> impl Iterator<Item = &str> {
        let goes_on = |s: &&Scope| {
            !s.complete && s.stuck.lasting().is_none() && s.older_stuck.lasting().is_none()
        };
        self.scopes
            .iter()
            .filter(goes_on)
            .map(|s| s.scope.id.as_str())
    }
    /// The scope that feeds this mailbox and no other.
    pub fn scope_of(&self, mailbox: &str) -> Option<usize> {
        self.scopes
            .iter()
            .position(|s| matches!(s.scope.mailboxes.as_slice(), [m] if m == mailbox))
    }
    /// Some have arrived.
    pub fn texts_came(&mut self) {
        self.texts_stuck.over();
    }
    /// No text is missing.
    pub fn have_texts(&mut self) {
        self.texts = false;
    }
    pub fn discarded(&mut self, now: Instant) {
        self.discard_stuck.over();
        self.discard_at = self.discard_at.map(|_| self.after(now, DISCARD_EVERY));
    }
    /// After connecting: anything may have happened.
    pub fn connected(&mut self, now: Instant) {
        self.list_at = now;
        self.ask_all();
    }
    pub fn ask_all(&mut self) {
        self.may_send();
        self.scopes.iter_mut().for_each(|s| s.ask = true);
    }
}
