//! Asking servers for what is not on this device.
//!
//! The index knows the headers of everything that is kept here, but not the texts of old mail, and nothing
//! about mailboxes that are not kept. So the servers are asked as well, by one task per account and query,
//! or mailbox. What they find is fetched and stored, and the hits are remembered with the question,
//! because the index alone would not find them.
//!
//! A server gets to know what the user typed, and nothing else. No question is ever made from the contents
//! of messages, so what was decrypted here stays here.

mod asking;
#[cfg(test)]
mod tests;
mod what;

pub(crate) use asking::{newest_in, patiently};
pub(crate) use what::What;

use crate::account::Account;
use crate::session::Session;
use asking::Asking;
use pr_types::api::View;
use pr_types::{AccountId, MessageId};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

/// How many hits a server is asked for at first. Whoever has seen them all gets twice as many.
const FIRST: u32 = 100;
/// Nobody looks through more, and this bounds what is kept in memory.
const MOST: u32 = 5000;
/// Questions whose answers are remembered.
const REMEMBERED: usize = 20;
/// Servers that are asked at the same time.
const AT_ONCE: usize = 5;
/// An answer is not asked for again within this time …
const FRESH: Duration = Duration::from_secs(10 * 60);
/// … unless there is something new in the account. Not every new message is a reason to ask again.
const NEWS_AFTER: Duration = Duration::from_secs(30);
/// Nobody tells us what happens in a mailbox that is not kept here. Whoever opens it wants to know.
const REOPENED_AFTER: Duration = Duration::from_secs(60);
/// After a failure. Longer than the interface needs to load the list again because of it, and shorter than
/// it takes the user to click on "Try again". Doubles with every failure.
const RETRY: Duration = Duration::from_secs(3);
const RETRY_LATEST: Duration = Duration::from_secs(60);

/// How far a server's answer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reply {
    /// It is not asked: it cannot search, or there is nothing to ask for.
    None,
    /// It is being asked. `CoverageChanged` ends this.
    Coming,
    /// Everything it has is here.
    Complete,
    /// It has or may have more, and is not being asked for it now.
    Partial,
}

pub(super) struct Board {
    inner: Mutex<Inner>,
    slots: Semaphore,
}

#[derive(Default)]
struct Inner {
    /// The list the user looks at.
    screen: Option<View>,
    /// The latest first.
    questions: VecDeque<Asked>,
    /// Jobs so far.
    number: u64,
}

struct Asked {
    what: What,
    answers: BTreeMap<AccountId, Answer>,
}

/// What one server has said so far.
#[derive(Default)]
struct Answer {
    hits: BTreeSet<MessageId>,
    /// This many were asked for the last time.
    limit: u32,
    /// The server has more than that.
    more: bool,
    /// When it answered last, and which message was the newest one here at that time.
    came: Option<(Instant, MessageId)>,
    /// When it failed last, and how many times in a row.
    failed: Option<(Instant, u32)>,
    job: Option<Job>,
}

/// A task that asks. It ends when this is dropped.
struct Job {
    number: u64,
    stop: CancellationToken,
    /// For a connection.
    waits: bool,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl Default for Board {
    fn default() -> Self {
        Self {
            inner: Mutex::default(),
            slots: Semaphore::new(AT_ONCE),
        }
    }
}

impl Board {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Inner {
    fn answer(&mut self, what: &What, account: AccountId) -> Option<&mut Answer> {
        self.questions
            .iter_mut()
            .find(|q| q.what == *what)?
            .answers
            .get_mut(&account)
    }

    /// The same, and the question becomes the latest one. The oldest are forgotten.
    fn latest(&mut self, what: &What, account: AccountId) -> &mut Answer {
        let old = self
            .questions
            .iter()
            .position(|q| q.what == *what)
            .and_then(|i| self.questions.remove(i));
        let question = old.unwrap_or_else(|| Asked {
            what: what.clone(),
            answers: BTreeMap::new(),
        });
        self.questions.truncate(REMEMBERED - 1);
        self.questions.push_front(question);
        self.questions[0].answers.entry(account).or_default()
    }
}

/// How long to leave a server alone that has failed so many times in a row.
fn pause_after(times: u32) -> Duration {
    RETRY
        .saturating_mul(1 << times.saturating_sub(1).min(10))
        .min(RETRY_LATEST)
}

/// What the user sees of a list.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Moment {
    /// Its beginning, which was not on the screen before.
    pub opened: bool,
    /// Its end.
    pub at_end: bool,
}

impl Answer {
    fn reply(&self) -> Reply {
        match (&self.job, self.failed, self.came) {
            (Some(j), ..) if !j.waits => Reply::Coming,
            (None, None, Some(_)) if !self.more => Reply::Complete,
            _ => Reply::Partial,
        }
    }

    /// How many hits to ask for, if it is time to ask. `news`: something has changed in the account.
    fn due(&self, s: &Session, online: bool, now: Moment, news: bool) -> Option<u32> {
        let limit = self.limit.max(FIRST);
        let passed = |since: Instant, d: Duration| since.elapsed() >= s.pace(d);
        match (&self.job, self.failed) {
            // One that waits because it has failed may as well be tried again now.
            (job, Some((at, times))) if job.as_ref().is_none_or(|j| j.waits) => {
                return (online && passed(at, pause_after(times))).then_some(limit);
            }
            (Some(_), _) => return None,
            _ => {}
        }
        let Some((at, _)) = self.came else {
            return Some(limit);
        };
        if now.at_end && self.more && self.limit < MOST {
            return Some(limit.saturating_mul(2).min(MOST));
        }
        let outdated = passed(at, FRESH)
            || news && passed(at, NEWS_AFTER)
            || now.opened && passed(at, REOPENED_AFTER);
        outdated.then_some(limit)
    }
}

/// The user looks at this list. Whatever waits because of another one is given up, and a new query ends
/// the ones before it.
pub(crate) fn look(s: &Session, view: &View) {
    let mut b = s.search.servers.lock();
    if b.screen.as_ref() == Some(view) {
        return;
    }
    b.screen = Some(view.clone());
    let query = match view {
        View::Search { query, .. } => Some(What::query(query)),
        _ => None,
    };
    for q in b
        .questions
        .iter_mut()
        .filter(|q| Some(&q.what) != query.as_ref())
    {
        let superseded = query.is_some() && matches!(q.what, What::Query(_));
        q.answers.retain(|_, a| {
            if a.job.as_ref().is_some_and(|j| j.waits || superseded) {
                a.job = None;
            }
            // As if it had never been asked.
            a.job.is_some() || a.came.is_some() || a.failed.is_some()
        });
    }
}

/// Ask the server of this account, unless its answer is still good or on its way.
pub(crate) async fn ask(s: &Arc<Session>, a: &Arc<Account>, what: &What, now: Moment) -> Reply {
    if !a.caps().server_search || !matches!(what.question(s, a).await, Ok(Some(_))) {
        return Reply::None;
    }
    let before = s
        .search
        .servers
        .lock()
        .answer(what, a.id)
        .and_then(|a| a.came);
    let news = match before {
        // Older mail on its way would look like news all the time.
        Some((at, newest)) if at.elapsed() >= s.pace(NEWS_AFTER) && !a.is_filling(&[]) => s
            .store
            .messages_after(Some(a.id), None, newest, 1)
            .await
            .is_ok_and(|m| !m.is_empty()),
        _ => false,
    };
    let opened = now.opened && matches!(what, What::Mailbox(_));
    let online = a.is_online();
    let (reply, job) = {
        let mut b = s.search.servers.lock();
        b.number += 1;
        let number = b.number;
        let answer = b.latest(what, a.id);
        let job = answer
            .due(s, online, Moment { opened, ..now }, news)
            .map(|limit| {
                let is_recent = answer
                    .came
                    .is_some_and(|(at, _)| at.elapsed() < s.pace(REOPENED_AFTER));
                let seen = if is_recent { answer.limit } else { 0 };
                let stop = CancellationToken::new();
                (answer.limit, answer.job) = (
                    limit,
                    Some(Job {
                        number,
                        stop: stop.clone(),
                        waits: !online,
                    }),
                );
                (
                    stop,
                    Asking {
                        s: s.clone(),
                        account: a.id,
                        what: what.clone(),
                        limit,
                        seen,
                        number,
                    },
                )
            });
        (answer.reply(), job)
    };
    if let Some((stop, asking)) = job {
        s.tasks.spawn(async move {
            stop.run_until_cancelled(asking.run()).await;
        });
    }
    reply
}

/// What servers have found so far, in one account or in all of them.
pub(crate) fn hits(s: &Session, what: &What, account: Option<AccountId>) -> Vec<MessageId> {
    let b = s.search.servers.lock();
    let Some(q) = b.questions.iter().find(|q| q.what == *what) else {
        return Vec::new();
    };
    q.answers
        .iter()
        .filter(|(id, _)| account.is_none_or(|a| a == **id))
        .flat_map(|(_, a)| a.hits.iter().copied())
        .collect()
}
