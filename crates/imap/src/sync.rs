//! Keeping a mailbox in the store equal to the one on the server.
//!
//! The mailbox is divided by UID. What is *covered* is in the store completely, and every change to
//! it gets there. `sync` starts with the newest messages, and from then on brings what is new and
//! what has changed. `backfill` extends the covered part downwards.
//!
//! How changes are found depends on the server:
//!
//! * With QRESYNC (RFC 7162) opening the mailbox is enough: the server says what has changed since
//!   a mod-sequence, and what has gone.
//! * With CONDSTORE it says what has changed. That something has gone shows in the number of
//!   messages, and only then a search finds out what.
//! * Without either, flags are compared through digests (see [`digest`]).
//!
//! Every step hands over its changes with the state they lead to. The state never claims more than
//! what the store has, so that an interruption at any point costs only time.

mod batch;
mod digest;
mod fill;
mod flags;
mod run;
mod state;
#[cfg(test)]
mod tests;

pub(crate) use fill::Window;
pub(crate) use state::{Seen, State};

use crate::{
    facts::Facts,
    google,
    moment::after,
    session::{Refused, Session},
};
use pr_types::{BackfillReport, Error, ErrorKind, Result, SyncContext, SyncReport, SyncScope};
use run::Run;
use std::time::Duration;
use tokio::time::Instant;

/// After this time the engine gets a turn, because something more urgent may be waiting.
const SLICE: Duration = Duration::from_millis(900);
/// So often labels are looked up in one call. Nobody renames them that fast.
const MOST_QUESTIONS: u32 = 5;

/// Unix seconds.
pub(crate) fn now() -> i64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

/// Everything needed to work on a scope.
pub(crate) struct Job<'a> {
    pub s: &'a mut Session,
    pub facts: &'a Facts,
    pub ctx: &'a dyn SyncContext,
    pub scope: &'a SyncScope,
    /// The mailbox. Not the same as the scope on Google.
    pub mailbox: &'a str,
    /// It is Google's `All Mail`.
    pub labels: bool,
    /// Somebody else needs the connection more.
    pub hurry: &'a (dyn Fn() -> bool + Sync),
}

/// Why a step ended early.
#[derive(Debug)]
enum Halt {
    Error(Error),
    /// Something was announced and does not work. Without it, the same again.
    Again,
    /// Labels have to be looked up first.
    Unknown(Vec<String>),
}

impl From<Error> for Halt {
    fn from(e: Error) -> Self {
        Self::Error(e)
    }
}

impl From<Refused> for Halt {
    fn from(r: Refused) -> Self {
        Self::Error(r.error)
    }
}

type Step<T> = std::result::Result<T, Halt>;

/// Brings the covered part of a mailbox up to date.
pub(crate) async fn sync(mut job: Job<'_>) -> Result<SyncReport> {
    let mut questions = 0;
    loop {
        let state = job.ctx.state().map(|s| State::decode(&s)).transpose()?;
        let mut run = Run::new(&mut job, after(Instant::now(), SLICE));
        let done = match state {
            Some(state) => run.delta(state).await,
            None => run.first().await,
        };
        match done {
            Ok(()) => return Ok(run.report),
            Err(Halt::Error(e)) => return Err(run.failed(e)),
            Err(Halt::Again) => {}
            Err(Halt::Unknown(labels)) => look_up(&mut job, &labels, &mut questions).await?,
        }
    }
}

/// Extends the covered part by some hundred messages, or as many as fit into a second.
pub(crate) async fn backfill(mut job: Job<'_>) -> Result<BackfillReport> {
    let mut questions = 0;
    loop {
        let state = job.ctx.state().map(|s| State::decode(&s)).transpose()?;
        let mut run = Run::new(&mut job, after(Instant::now(), SLICE));
        let done = match state {
            Some(state) => run.backfill(state).await,
            // Without a beginning there is nothing to extend.
            None => run.first().await.map(|()| false),
        };
        match done {
            Ok(done) => {
                return Ok(BackfillReport {
                    added: run.report.added,
                    done,
                });
            }
            Err(Halt::Error(e)) => return Err(run.failed(e)),
            Err(Halt::Again) => {}
            Err(Halt::Unknown(labels)) => look_up(&mut job, &labels, &mut questions).await?,
        }
    }
}

/// Asks what these labels are, before the same is done again.
async fn look_up(job: &mut Job<'_>, labels: &[String], questions: &mut u32) -> Result<()> {
    if *questions >= MOST_QUESTIONS {
        return Err(Error::protocol("The server has other labels every time"));
    }
    *questions = questions.saturating_add(1);
    job.s.settle().await?;
    google::names::look_up(job.s, job.facts, labels).await
}

/// The server would not open the mailbox. Whether it exists is important to know exactly, because
/// one that does not is removed from the store.
async fn cannot_open(s: &mut Session, mailbox: &str, refused: Refused) -> Error {
    let clear = matches!(
        refused.error.kind,
        ErrorKind::NotFound | ErrorKind::RateLimited
    );
    if clear || !s.is_clean() {
        return refused.error;
    }
    match crate::mailboxes::family(s, mailbox, None).await {
        Ok(found) if !found.iter().any(crate::mailboxes::Entry::is_selectable) => {
            let mut e = Error::not_found("This mailbox does not exist on the server");
            e.detail = refused.error.detail;
            e
        }
        _ => refused.error,
    }
}
