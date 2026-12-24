//! What is remembered about the server from one connection to the next.
//!
//! With it a new connection knows what the server can do before the server has said so, which saves
//! two round trips.

use super::Caps;
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

#[derive(Debug, Default)]
pub(crate) struct Memory(Mutex<Remembered>);

#[derive(Debug, Default)]
struct Remembered {
    /// What was announced on the protected connection before signing in.
    before: Option<Caps>,
    /// And afterwards.
    after: Option<Caps>,
    /// Announced, but refused when used.
    refused: BTreeSet<&'static str>,
    open: usize,
    security: Option<String>,
}

impl Memory {
    fn lock(&self) -> MutexGuard<'_, Remembered> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Without the extensions that did not work.
    pub fn usable(&self, mut caps: Caps) -> Caps {
        for name in &self.lock().refused {
            caps.remove(name);
        }
        caps
    }

    pub fn give_up(&self, extension: &'static str) {
        let mut m = self.lock();
        m.refused.insert(extension);
        if let Some(caps) = &mut m.after {
            caps.remove(extension);
        }
    }

    pub fn before_login(&self) -> Option<Caps> {
        self.lock().before.clone()
    }

    pub fn after_login(&self) -> Option<Caps> {
        self.lock().after.clone()
    }

    pub fn learn(&self, before: Option<Caps>, after: &Caps) {
        let mut m = self.lock();
        m.before = before.or(m.before.take());
        m.after = Some(after.clone());
    }

    /// The server may have changed.
    pub fn forget(&self) {
        let mut m = self.lock();
        (m.before, m.after) = (None, None);
    }

    /// Counts a connection for as long as the result lives.
    pub(super) fn count(self: &Arc<Self>, security: String) -> Counted {
        let mut m = self.lock();
        m.open = m.open.saturating_add(1);
        m.security = Some(security);
        Counted(self.clone())
    }

    /// After STARTTLS.
    pub(super) fn secured(&self, security: String) {
        self.lock().security = Some(security);
    }

    /// How the latest connection is protected, if there is one.
    pub fn security(&self) -> Option<String> {
        let m = self.lock();
        m.security.clone().filter(|_| m.open > 0)
    }
}

#[derive(Debug)]
pub(super) struct Counted(Arc<Memory>);

impl Drop for Counted {
    fn drop(&mut self) {
        let mut m = self.0.lock();
        m.open = m.open.saturating_sub(1);
    }
}
