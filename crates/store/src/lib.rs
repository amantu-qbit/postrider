//! Encrypted local store: messages, threads, search, queue

mod accounts;
mod actions;
mod calendars;
mod checkup;
mod content;
mod db;
mod drafts;
mod fault;
mod files;
mod import;
mod keys;
mod lists;
mod local;
mod mailboxes;
mod message;
mod names;
mod outbox;
mod overlay;
mod people;
mod query;
mod queue;
mod roles;
mod rows;
mod rules;
mod schema;
mod seal;
mod sealed;
mod search;
mod settings;
mod summary;
mod sync;
mod templates;
mod text;
mod threads;
mod upkeep;
mod words;
mod work;

#[cfg(test)]
mod model;
#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;

pub use accounts::{AccountSettings, NewAccount, SMTP_PASSWORD};
pub use actions::{Acted, Arrival, Settled, Woken};
pub use calendars::{
    EventNews, EventTime, NewSource, Pending, ServerEvent, ShownEvent, StoredCalendar, StoredEvent,
    StoredSource, WantedEvent,
};
pub use checkup::{Checked, Checkup};
pub use content::{BodyText, Content};
pub use db::{Store, StoreKeys};
pub use drafts::{DraftUpload, NewAttachment};
pub use fault::is_damage;
pub use files::{FileReader, FileWriter, NewFile, StoredFile};
pub use keys::{KeyName, Origin, StoredKey};
pub use lists::{StoredThread, ViewCoverage};
pub use mailboxes::{EmptyLimits, MailboxSettings, Reconciled, StoredMailbox};
pub use message::IncomingMessage;
pub use outbox::{NextSending, Outgoing, OutgoingCopy, Sending, Sent, Unfiled};
pub use people::Sender;
pub use query::{Expr, Phrase, Query, QueryError, Term};
pub use queue::{Answer, NextOperation, Operation, OperationKind, Refused};
pub use rows::StoredMessage;
pub use sealed::says_nothing;
pub use search::Matches;
pub use settings::AcceptedCertificate;
pub use sync::{Applied, Batch, Change, Found, Look, Pass, ScopeStatus};
pub use upkeep::StoreStats;
pub use work::{AsOf, Changes};

use pr_types::Timestamp;
use std::sync::atomic::{AtomicI64, Ordering};

/// What time it is. In tests of this crate it stands still, so that they repeat exactly.
#[derive(Debug, Default)]
pub(crate) struct Clock {
    ahead: AtomicI64,
}

impl Clock {
    /// Seconds since the epoch. A clock before 1970 counts as 1970.
    pub fn now(&self) -> Timestamp {
        let real = || {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
        };
        let start = if cfg!(test) { 1_800_000_000 } else { real() };
        start.saturating_add(self.ahead.load(Ordering::Relaxed))
    }
}

impl Store {
    pub(crate) fn now(&self) -> Timestamp {
        self.inner.clock.now()
    }

    /// Let the store believe that this many seconds more have passed. For tests of programs that have
    /// a movable clock of their own.
    pub fn advance_clock(&self, seconds: i64) {
        self.inner.clock.ahead.fetch_add(seconds, Ordering::Relaxed);
    }
}

/// Rows per transaction where work is done in portions. Very few in tests, so that they meet the
/// seams.
pub(crate) const fn portion(n: usize) -> usize {
    if cfg!(test) { 3 } else { n }
}
