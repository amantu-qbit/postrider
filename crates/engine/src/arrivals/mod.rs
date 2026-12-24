//! New mail: rules, tabs, what can be learned from it, and telling the user.
//!
//! The store marks what is new when a batch comes in, and keeps the mark until it is told what to do with
//! the message. Both happen in one transaction, so whenever the program ends, each message is dealt with
//! once. That happens in portions ([`step`]): read what is new, let the filters decide, settle it.
//!
//! A sync does this for each batch before the interface hears of it ([`process`]), so that a message
//! appears where the filters want it. It holds the turn of the account, for which others wait, so there
//! is only so much time. What is left goes to a task that needs no turn ([`clerk`]), and so do
//! messages that a filter cannot judge because their text could not be had. They keep their mark
//! while the others go on.
//!
//! The user hears of new mail once, when the sync is over and everything in it is decided
//! ([`telling`]). Whether they do at all is decided in [`notify`](crate::notify).

mod clerk;
pub(crate) mod forward;
mod letter;
mod server;
mod step;
mod telling;
#[cfg(test)]
mod tests;

use crate::account::Account;
use crate::filters;
use crate::notify::Headline;
use crate::session::Session;
use clerk::finish_the_rest;
use pr_mime::AuthServer;
use pr_store::Changes;
use pr_types::api;
use pr_types::{AccountId, ErrorKind, MessageId, Result, SyncScope, Timestamp};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use step::{learn, step};
use telling::tell;
use tokio::sync::{Notify, oneshot};

/// No new step begins after this while others wait for the turn.
const BUDGET: Duration = Duration::from_millis(300);
/// Texts that are fetched while others wait for the turn.
const TEXTS: usize = 50;
/// The same for what is learned from the messages. It goes on without us.
const LESSON_TIME: Duration = Duration::from_millis(200);
/// And how long others wait for whoever finds out whether the filters have been changed elsewhere.
const LOOK_TIME: Duration = Duration::from_millis(500);
/// How long no sync waits for texts after one has done so in vain.
const IN_VAIN: Duration = Duration::from_secs(10 * 60);

/// What this part keeps in memory while the data is open.
#[derive(Default)]
pub(crate) struct Memory {
    desks: Mutex<HashMap<AccountId, Arc<Desk>>>,
    pub forwards: forward::Memory,
    #[cfg(test)]
    pub trouble: tests::Trouble,
}

/// Points at which tests can make something go wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) enum At {
    /// New mail has been read.
    Read,
    /// Others wait while texts are fetched.
    Asked,
    /// The filters have decided.
    Judged,
    /// What is to be forwarded is written down.
    Ordered,
    /// The store has carried everything out.
    Settled,
    /// The complete message is here.
    Fetched,
    /// The outbox has the forwarded message.
    Posted,
}

impl Memory {
    fn desk(&self, account: AccountId) -> Arc<Desk> {
        self.desks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(account)
            .or_default()
            .clone()
    }

    #[cfg(test)]
    async fn at(&self, point: At) -> Result<()> {
        self.trouble.at(point).await
    }
    #[cfg(not(test))]
    #[allow(clippy::unused_async)]
    async fn at(&self, _: At) -> Result<()> {
        Ok(())
    }
}

/// New mail of one account.
#[derive(Default)]
struct Desk {
    /// Held during a step. Never while waiting for a server or for the turn: whoever has the turn may be
    /// waiting for this.
    step: tokio::sync::Mutex<()>,
    state: Mutex<State>,
    /// Wakes the task that works on what is left.
    bell: Notify,
}

#[derive(Default)]
struct State {
    /// Messages that a filter cannot judge without their text, and since when.
    waiting: BTreeMap<MessageId, Timestamp>,
    /// Messages whose text will not come.
    without_text: HashSet<MessageId>,
    /// When a sync waited for texts, and they did not come. A server that allows only one connection
    /// sends them when the sync is over, and not before.
    in_vain: Option<Instant>,
    /// What the user has not been told yet, and when the last of it came.
    news: News,
    last_news: Option<Instant>,
    /// A sync is bringing new mail right now.
    syncing: bool,
    /// Scopes with a sync that has brought new mail and said that there is more to come. Others can
    /// take hours, for example to download an archive, and do not matter here.
    unfinished: HashSet<String>,
    /// There is mail that could be decided about, but nobody has had the time.
    backlog: bool,
    /// Somebody sees to it that the user does not wait forever.
    timer: bool,
    /// A task works on what is left.
    busy: bool,
    /// It has to look again before it ends.
    again: bool,
    lookout: server::Lookout,
}

impl State {
    /// Whether texts may come while a sync waits for them.
    fn may_wait(&self) -> bool {
        self.in_vain.is_none_or(|at| at.elapsed() >= IN_VAIN)
    }

    fn add(&mut self, news: News) {
        if news.count > 0 {
            self.last_news = Some(Instant::now());
            self.news.merge(news);
        }
    }
}

impl Desk {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What a sync has brought that the user may want to hear about.
#[derive(Debug, Default)]
pub(crate) struct News {
    newest: Option<Headline>,
    count: u32,
}

impl News {
    fn add(&mut self, headline: Headline) {
        self.merge(News {
            newest: Some(headline),
            count: 1,
        });
    }

    fn merge(&mut self, other: News) {
        self.count = self.count.saturating_add(other.count);
        if other.newest.as_ref().map(|h| h.at) >= self.newest.as_ref().map(|h| h.at) {
            self.newest = other.newest;
        }
    }
}

/// Addresses of the user, in all accounts.
pub(crate) fn own_addresses(accounts: &[api::Account]) -> HashSet<String> {
    let all = accounts
        .iter()
        .flat_map(|a| a.identities.iter().map(|i| &i.email).chain([&a.email]));
    all.map(|email| email.to_lowercase()).collect()
}

/// Deal with the messages the store has marked as new: carry out rules, learn keys and people, and
/// decide which are worth a notification. Called with the turn held, for each batch, before the
/// interface hears of it.
///
/// Trouble with new mail is no reason to stop the sync that brings it. It keeps its mark, and somebody
/// tries again later.
pub(crate) async fn process(
    session: &Arc<Session>,
    account: &Arc<Account>,
    news: &mut News,
) -> Changes {
    let desk = session.arrivals.desk(account.id);
    desk.lock().syncing = true;
    let (start, mut changes, mut lessons) = (Instant::now(), Changes::default(), Vec::new());
    let is_known = filters::is_up_to_date(session, account, LOOK_TIME).await;
    // Whether there is mail left that nothing but time is missing for.
    let backlog = loop {
        if !is_known {
            break true;
        }
        let step = match step(session, account, &desk).await {
            Ok(step) => step,
            Err(e) => {
                tracing::warn!(kind = ?e.kind, "new mail could not be dealt with yet");
                break true;
            }
        };
        changes.merge(step.changes);
        news.merge(step.news);
        lessons.extend(step.lessons);
        let has_time = start.elapsed() < BUDGET;
        let mut more = step.more;
        // A drop box has a single session, and the sync is in it.
        let may_wait = has_time && !account.caps().drop_box && desk.lock().may_wait();
        if may_wait && (1..=TEXTS).contains(&step.texts.len()) {
            let _ = session.arrivals.at(At::Asked).await;
            let failed = account.texts_within_turn(session, &step.texts).await;
            let mut state = desk.lock();
            if failed.iter().any(|(_, e)| e.kind == ErrorKind::Timeout) {
                state.in_vain = Some(Instant::now());
            }
            more |= state.texts_came(&step.texts, failed, true);
        }
        if !more || !has_time {
            break more;
        }
    };
    if !changes.is_empty() {
        account.operations_queued();
    }
    if !lessons.is_empty() {
        let (end, done) = oneshot::channel::<()>();
        let (s, desk, server) = (session.clone(), desk.clone(), account.auth_server());
        session.tasks.spawn(async move {
            learn(&s, &desk, server, lessons).await;
            drop(end);
        });
        let _ = tokio::time::timeout(LESSON_TIME, done).await;
    }
    finish_the_rest(session, &desk, account.id, backlog);
    changes
}

/// A sync is over for now, or has failed. If it `goes_on`, there is more to come, and one notification
/// is enough for all of it.
pub(crate) async fn announce(
    session: &Arc<Session>,
    account: &Arc<Account>,
    scope: &SyncScope,
    news: News,
    goes_on: bool,
) {
    let desk = session.arrivals.desk(account.id);
    {
        let mut state = desk.lock();
        let has_brought_some = std::mem::take(&mut state.syncing);
        if !goes_on {
            state.unfinished.remove(&scope.id);
        } else if has_brought_some {
            state.unfinished.insert(scope.id.clone());
        }
        state.add(news);
    }
    tell(session, &desk, account.id);
}

/// Mail that has come into the inbox in another way than by a sync.
pub(crate) fn tell_of(session: &Arc<Session>, account: AccountId, headlines: Vec<Headline>) {
    if headlines.is_empty() {
        return;
    }
    let desk = session.arrivals.desk(account);
    let mut news = News::default();
    headlines.into_iter().for_each(|h| news.add(h));
    desk.lock().add(news);
    tell(session, &desk, account);
}

/// The same for what was left over when the program ended, or the connection. Without the turn.
///
/// None of this is a reason not to connect, so trouble with it is only noted.
pub(crate) async fn catch_up(session: &Arc<Session>, account: &Arc<Account>) -> Result<()> {
    let desk = session.arrivals.desk(account.id);
    if let Err(e) = forward::resume(session, account.id).await {
        tracing::warn!(kind = ?e.kind, "mail to be forwarded has to wait");
    }
    let mut news = News::default();
    session.tell(process(session, account, &mut news).await);
    {
        let mut state = desk.lock();
        // Nobody will say of a sync that was interrupted that it is over.
        state.unfinished.clear();
        state.syncing = false;
        state.add(news);
    }
    tell(session, &desk, account.id);
    Ok(())
}

/// Whose `Authentication-Results` lines count for an account at this server, if one of the providers
/// runs it.
pub(crate) fn known_server(host: &str) -> Option<AuthServer> {
    server::known(host)
}

/// Whose `Authentication-Results` lines count, as far as that was found out before.
pub(crate) async fn learned_server(
    session: &Session,
    account: AccountId,
) -> Result<Option<AuthServer>> {
    server::recall(session, account).await
}

/// The account moves to another server. That one removes only lines with its own name, so from now on
/// anybody could write one with the name of the old server.
pub(crate) async fn forget_server(session: &Session, account: AccountId) -> Result<()> {
    server::forget(session, account).await
}

/// Find out whose `Authentication-Results` lines count, if that is not known yet. After every
/// completed sync of the inbox.
pub(crate) async fn learn_server(session: &Arc<Session>, account: &Arc<Account>) -> Result<()> {
    if let Err(e) = server::learn(session, account, &session.arrivals.desk(account.id)).await {
        tracing::warn!(kind = ?e.kind, "whose lines about senders count could not be found out");
    }
    Ok(())
}
