//! What is wrong with a server for good.
//!
//! A [`Fault`](super::Fault) meets one call and is over. Real servers also have a folder with a broken
//! index, or a message that one of their processes dies of, each time and for years. Whoever touches it
//! loses the connection, and everything else works.

use super::{Call, FakeServer, World, broken};
use pr_types::{Error, ErrorKind, RemoteOp, RemoteRef, Result};

/// Ends the call, and mostly the connection, whenever it is touched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Poison {
    /// Reading this mailbox.
    Mailbox(String),
    /// The same, and even asking whether it has changed.
    Status(String),
    /// Reading older mail in this mailbox. What is new can be read.
    Older(String),
    /// Changing the message with this Message-ID.
    Change(String),
    /// Downloading its text.
    Text(String),
}

/// Something that is wrong for good.
#[derive(Debug, Clone)]
pub(super) struct Sore {
    what: Poison,
    error: Error,
}

impl FakeServer {
    /// From now on this fails each time, until [`heal`](FakeServer::heal).
    pub fn poison(&self, what: Poison, kind: ErrorKind) {
        self.poison_with(what, broken(kind));
    }
    /// The same with this error, which may say when to try again.
    pub fn poison_with(&self, what: Poison, error: Error) {
        self.world().sores.push(Sore { what, error });
    }

    /// Whoever signs in from now on is refused, as after a change of the password, until this is called with `None`.
    /// Whoever is in already stays.
    pub fn lock_out(&self, kind: Option<ErrorKind>) {
        self.world().locked_out = kind;
    }
    /// End the connection of those who listen with this error.
    pub fn hang_up(&self, kind: ErrorKind) {
        self.edit(|w| w.hang_up = Some(kind));
    }

    /// How often somebody has signed in, or has tried to. After a connection was lost the next call does so again, and
    /// listening needs a connection of its own.
    pub fn sign_ins(&self) -> usize {
        self.world().sign_ins
    }

    /// Whether somebody is signed in, apart from those who listen.
    pub fn is_connected(&self) -> bool {
        self.world().connected
    }
    /// How often somebody has signed out because they did not need the connection.
    pub fn given_back(&self) -> usize {
        self.world().given_back
    }

    /// The Message-ID of the only message with this subject.
    pub fn message_id(&self, subject: &str) -> String {
        let w = self.world();
        let mut found = w.messages.values().filter_map(|m| {
            let h = m.headers();
            (h.subject == subject).then_some(h.message_id).flatten()
        });
        let id = found
            .next()
            .unwrap_or_else(|| panic!("there is no message {subject:?}"));
        assert!(
            found.next().is_none(),
            "there are several messages {subject:?}"
        );
        id
    }

    /// Whether this operation touches something that ends the connection.
    pub(super) fn is_sore(&self, w: &World, op: &RemoteOp<'_>) -> Result<()> {
        let refs: &[RemoteRef] = match op {
            RemoteOp::SetFlags { refs, .. }
            | RemoteOp::SetLabels { refs, .. }
            | RemoteOp::Move { refs, .. }
            | RemoteOp::Copy { refs, .. }
            | RemoteOp::Delete { refs }
            | RemoteOp::Discard { refs } => refs,
            RemoteOp::DeleteDrafts { drafts, .. } => {
                let is_change = |p: &Poison, id: &str| matches!(p, Poison::Change(c) if c == id);
                return drafts
                    .iter()
                    .try_for_each(|(r, _)| self.touch(w, r, is_change));
            }
            RemoteOp::Append { message_id, .. } => {
                return w.hurt(|p| matches!(p, Poison::Change(c) if c == message_id));
            }
            _ => &[],
        };
        let is_change = |p: &Poison, id: &str| matches!(p, Poison::Change(c) if c == id);
        refs.iter().try_for_each(|r| self.touch(w, r, is_change))
    }

    /// The same for downloading this message.
    pub(super) fn is_unreadable(&self, w: &World, r: &RemoteRef) -> Result<()> {
        self.touch(w, r, |p, id| matches!(p, Poison::Text(t) if t == id))
    }

    fn touch(&self, w: &World, r: &RemoteRef, hurts: impl Fn(&Poison, &str) -> bool) -> Result<()> {
        if w.sores.is_empty() {
            return Ok(());
        }
        let Ok(Some(id)) = self.find(w, r) else {
            return Ok(());
        };
        let Some(id) = w.messages.get(&id).and_then(|m| m.message_id()) else {
            return Ok(());
        };
        w.hurt(|p| hurts(p, &id))
    }
}

impl World {
    /// Whether this call may touch this mailbox.
    pub(super) fn is_sound(&self, call: Call, mailbox: &str) -> Result<()> {
        self.hurt(|p| match p {
            Poison::Mailbox(m) => m == mailbox && matches!(call, Call::Sync | Call::Backfill),
            Poison::Status(m) => {
                m == mailbox && matches!(call, Call::Sync | Call::Backfill | Call::Changed)
            }
            Poison::Older(m) => m == mailbox && call == Call::Backfill,
            Poison::Change(_) | Poison::Text(_) => false,
        })
    }

    fn hurt(&self, is_it: impl Fn(&Poison) -> bool) -> Result<()> {
        self.sores
            .iter()
            .find(|s| is_it(&s.what))
            .map_or(Ok(()), |s| Err(s.error.clone()))
    }

    /// Somebody calls, and signs in if they have to.
    pub(super) fn connects(&mut self, call: Call) -> Result<()> {
        // Listeners keep a connection to themselves.
        let listens = call == Call::Watch;
        if self.connected && !listens {
            return Ok(());
        }
        self.sign_ins += 1;
        if let Some(kind) = self.locked_out {
            return Err(broken(kind));
        }
        self.connected |= !listens;
        Ok(())
    }
    /// The connection is given back.
    pub(super) fn trimmed(&mut self) {
        self.given_back += usize::from(std::mem::take(&mut self.connected));
    }
    /// The call ended with this error.
    pub(super) fn fails(&mut self, call: Call, kind: ErrorKind) {
        if call != Call::Watch
            && matches!(
                kind,
                ErrorKind::Network | ErrorKind::Timeout | ErrorKind::Auth
            )
        {
            self.connected = false;
        }
    }
}
