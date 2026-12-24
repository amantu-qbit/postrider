//! What has been heard and not been passed on yet.
//!
//! News often come in bursts: a hundred messages, or the whole list of mailboxes because of one of
//! them. The first is passed on at once, and what follows is put together. Nothing piles up when
//! nobody listens, because there is only one note for each scope.

use crate::{
    facts::Facts,
    moment::after,
    wire::{names::id_from_wire, response::MailboxStatus},
};
use pr_types::RemoteSignal;
use std::{collections::HashMap, time::Duration};
use tokio::time::Instant;

/// What belongs together arrives together.
const SETTLE: Duration = Duration::from_millis(3);
/// The least time between two signals.
const PAUSE: Duration = Duration::from_millis(100);
/// More mailboxes than this are not kept in mind.
const MOST: usize = 10_000;

/// What `LIST` says about a mailbox without having been asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Listed {
    pub gone: bool,
    pub subscribed: bool,
}

#[derive(Debug)]
pub(super) struct News {
    /// The scope of each mailbox.
    places: HashMap<String, String>,
    /// The latest of each mailbox, to recognise what is no news.
    known: HashMap<String, MailboxStatus>,
    listed: HashMap<String, Listed>,
    /// Scopes that have changed, in the order in which that was heard.
    changed: Vec<String>,
    mailboxes: bool,
    listening: Listening,
    due: Option<Instant>,
    sent: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Listening {
    NotYet,
    ToBeSaid,
    Said,
}

impl News {
    pub fn new(places: HashMap<String, String>) -> Self {
        Self {
            places,
            known: HashMap::new(),
            listed: HashMap::new(),
            changed: Vec::new(),
            mailboxes: false,
            listening: Listening::NotYet,
            due: None,
            sent: None,
        }
    }

    /// Which mailbox is meant by a name. Dovecot forgets to encode the names in what `NOTIFY` makes
    /// it say: they come in UTF-8, and with a plain `&`.
    pub fn place(&self, name: &[u8], utf8: bool, facts: &Facts) -> String {
        let is_known = |id: &str| {
            self.places.contains_key(id) || facts.layout().is_some_and(|l| l.entry(id).is_some())
        };
        let id = id_from_wire(name, utf8);
        if utf8 || is_known(&id) {
            return id;
        }
        Some(id_from_wire(name, true))
            .filter(|encoded| is_known(encoded))
            .unwrap_or(id)
    }

    /// The way things are when listening begins.
    pub fn learn(&mut self, id: String, status: MailboxStatus) {
        if self.known.len() < MOST {
            self.known.insert(id, status);
        }
    }

    /// Said only once.
    pub fn listening(&mut self) {
        if self.listening == Listening::NotYet {
            self.listening = Listening::ToBeSaid;
            self.due = Some(Instant::now());
        }
    }

    pub fn changed(&mut self, scope: &str) {
        if !self.changed.iter().any(|s| s == scope) {
            self.changed.push(scope.to_owned());
        }
        self.wait();
    }

    /// There are other mailboxes than before.
    pub fn mailboxes(&mut self) {
        self.mailboxes = true;
        self.wait();
    }

    /// The server does not know this mailbox any more.
    pub fn is_gone(&mut self, id: &str) {
        if self.known.remove(id).is_some() {
            self.mailboxes();
        }
    }

    pub fn everything(&mut self) {
        self.mailboxes = true;
        let mut all: Vec<String> = self
            .places
            .values()
            .filter(|s| !self.changed.contains(s))
            .cloned()
            .collect();
        all.sort();
        self.changed.append(&mut all);
        self.wait();
    }

    pub fn status(&mut self, id: String, new: MailboxStatus, facts: &Facts) {
        // Dovecot repeats what it has said, and leaves out what has not changed.
        if self.known.get(&id).is_some_and(|old| old.includes(&new)) {
            return;
        }
        match self.places.get(&id).cloned() {
            Some(scope) => self.changed(&scope),
            // The engine knows it and does not care, or it is new.
            None if facts.layout().is_some_and(|l| l.entry(&id).is_some()) => {}
            None => self.mailboxes(),
        }
        match self.known.get_mut(&id) {
            Some(old) => old.update(new),
            None => self.learn(id, new),
        }
    }

    pub fn listed(&mut self, id: String, listed: Listed) {
        if self.listed.len() < MOST {
            self.listed.insert(id, listed);
        } else {
            self.mailboxes = true;
        }
        self.wait();
    }

    /// Something is to be passed on.
    fn wait(&mut self) {
        let now = Instant::now();
        let earliest = self.sent.map_or(now, |t| after(t, PAUSE));
        self.due.get_or_insert(earliest.max(after(now, SETTLE)));
    }

    /// When there is something to be said.
    pub fn due(&self) -> Option<Instant> {
        self.due
    }

    /// What is to be said next, if anything.
    pub fn next(&mut self, facts: &Facts, now: Instant) -> Option<RemoteSignal> {
        if self.listening == Listening::ToBeSaid {
            self.listening = Listening::Said;
            self.rest();
            return Some(RemoteSignal::Listening);
        }
        if !self.listed.is_empty() {
            let layout = facts.layout();
            // With each of its first events Dovecot lists everything it has.
            self.mailboxes |=
                self.listed
                    .drain()
                    .any(|(id, l)| match layout.as_ref().map(|l| l.entry(&id)) {
                        Some(Some(e)) => l.gone || l.subscribed != e.has("subscribed"),
                        Some(None) => !l.gone,
                        None => true,
                    });
        }
        let signal = if std::mem::take(&mut self.mailboxes) {
            Some(RemoteSignal::MailboxesChanged)
        } else if self.changed.is_empty() {
            None
        } else {
            self.sent = Some(now);
            Some(RemoteSignal::Changed {
                scopes: std::mem::take(&mut self.changed),
            })
        };
        self.rest();
        signal
    }

    /// After something was said.
    fn rest(&mut self) {
        self.due = None;
        if self.mailboxes || !self.changed.is_empty() || !self.listed.is_empty() {
            self.due = Some(Instant::now());
        }
    }
}
