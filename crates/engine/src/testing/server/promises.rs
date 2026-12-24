//! What the engine promises to a provider, and whether it keeps it.

use super::{Call, FakeServer, World};
use pr_types::{Error, ErrorKind};

impl FakeServer {
    /// An account begins to use it. If there is one already, it is a server for several devices from now on.
    pub fn gets_client(&self) {
        let mut w = self.world();
        w.options.shared |= w.has_client;
        w.has_client = true;
    }

    /// The first promise that was broken.
    pub fn broken_promise(&self) -> Option<String> {
        self.world().broken_promise.clone()
    }
}

impl World {
    /// From now on a sync uses the names in this list, so the store has to know them first.
    pub(super) fn is_listed(&mut self) {
        self.untold = true;
    }
    /// The engine has told us what it keeps of it.
    pub(super) fn is_told(&mut self) {
        self.untold = false;
    }
    pub(super) fn reads(&mut self, call: Call) {
        if self.untold && !self.options.shared {
            let what = format!("{call:?} before the last list of mailboxes was taken over");
            self.note(what.clone());
            self.broken_promise.get_or_insert(what);
        }
    }

    /// Whether it can announce changes only turns out when somebody wants to listen.
    pub(super) fn listens<T>(&mut self, begun: &Result<T, Error>) {
        match begun {
            Ok(_) => self.is_silent = false,
            Err(e) if e.kind == ErrorKind::Unsupported => self.is_silent = true,
            Err(_) => {}
        }
    }
}
