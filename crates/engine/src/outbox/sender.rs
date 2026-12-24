//! Hands out what is due.

use super::answers::{accepted, in_doubt, is_divided, put_back};
use super::road::{About, Next, Now, about};
use super::{diary, early, filing, idle, is_gone, limits, lock, own, quit};
use crate::account::Account;
use crate::session::Session;
use pr_store::{NextSending, Sending};
use pr_types::api::{AppEvent, OutboxState, SyncPhase};
use pr_types::{AccountId, Envelope, Error, ErrorKind, Result, SubmitReceipt, Timestamp};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::oneshot;

/// Before the store is asked again after it has failed.
const TROUBLE: Duration = Duration::from_secs(5);
/// No submission takes longer than this, even of a large message on a slow line.
const LONGEST: Duration = Duration::from_secs(2 * 3600);
/// So long a server has to say whether it lets us in. Nothing else is done for the account meanwhile.
const QUESTION: Duration = Duration::from_secs(5 * 60);
/// So long one goes on after the end of the session, for which somebody waits.
const MOMENT: Duration = Duration::from_secs(5);

/// What came of looking for something to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Something was due. There may be more.
    Again,
    /// Nothing is due before this time, if there is anything at all. `is_all`: that is so for every account,
    /// because none was busy.
    Rest {
        next: Option<Timestamp>,
        is_all: bool,
    },
    /// The store does not answer.
    Trouble,
}

pub(super) async fn run(s: &Arc<Session>) {
    let mut events = s.bus.overhear();
    let mut online = BTreeMap::new();
    begin(s).await;
    // When the time comes of the next message that nobody will hand out.
    let mut idle = Some(Timestamp::MIN);
    loop {
        let ticket = s.outbox.rest.ticket();
        // Whoever moves the clock from here on is heard, also while we look at the store.
        let moved = s.clock_moved.notified();
        tokio::pin!(moved);
        moved.as_mut().enable();

        let (next, is_all) = round(s).await;
        // Afterwards, because a message that has waited is told as due when its account has changed, and that
        // must not be the last word.
        if idle.is_some_and(|at| at <= s.now()) {
            idle = idle::look(s).await;
        }
        let next = sooner(next, idle.map(|at| until(s, at)));
        if is_all {
            s.outbox.rest.reached(ticket);
        }

        let next = async {
            match next {
                Some(wait) => tokio::time::sleep(wait).await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(next);
        loop {
            tokio::select! {
                () = s.outbox.bell.notified() => break,
                () = &mut next => break,
                () = &mut moved => {
                    // The computer may have been asleep, and wake up in another network.
                    lock(&s.outbox.roads).network_changed(Now::in_session(s));
                    idle = Some(Timestamp::MIN);
                    break;
                }
                Some(event) = events.next() => {
                    if matches!(event, AppEvent::AccountsChanged) {
                        idle = Some(Timestamp::MIN);
                    }
                    if matters(s, &event, &mut online) {
                        // Copies for Sent have waited for this as well.
                        s.outbox.filing.notify_one();
                        break;
                    }
                }
            }
        }
    }
}

/// Whether this can be the end of waiting for somebody. `online`: which accounts have a connection.
fn matters(s: &Session, event: &AppEvent, online: &mut BTreeMap<AccountId, bool>) -> bool {
    match event {
        AppEvent::Sync { status } => {
            let is_online = match status.state {
                SyncPhase::Connecting | SyncPhase::Offline | SyncPhase::Error => false,
                SyncPhase::Syncing | SyncPhase::Backfilling | SyncPhase::Idle => true,
            };
            let before = online.insert(status.account_id, is_online);
            let is_back = is_online && before != Some(true);
            if is_back {
                // Where one gets through, others may as well.
                lock(&s.outbox.roads).network_changed(Now::in_session(s));
            }
            is_back || before.is_none()
        }
        AppEvent::AccountsChanged => {
            lock(&s.outbox.roads).accounts_changed(Now::in_session(s));
            true
        }
        _ => false,
    }
}

/// Go on where the program has ended.
async fn begin(s: &Arc<Session>) {
    let items = match s.store.outbox().await {
        Ok(items) => items,
        Err(error) => {
            tracing::warn!(%error, "the outbox could not be read");
            return;
        }
    };
    for id in s.outbox.diary.begin(s, &items).await {
        early::resume(s, id);
    }
    for item in &items {
        if is_divided(item) {
            lock(&s.outbox.roads).divide(item.id);
        }
        if item.state == OutboxState::Uncertain {
            lock(&s.outbox.doubts).insert(item.id, None);
        }
        let kind = item.error.as_ref().map(|e| e.kind);
        match (item.state, kind) {
            // Whatever has kept it then may be over.
            (OutboxState::Waiting, Some(kind))
                if about(kind) == About::Connection && !is_divided(item) =>
            {
                lock(&s.outbox.roads).rests(item.account_id, item.id, kind);
            }
            (OutboxState::Uncertain, _) => filing::look_for(s, item),
            _ => diary::tell(s, item).await,
        }
    }
}

/// Do everything that can be done now. Returns how long there is nothing to do, if that is known, and whether
/// all accounts were looked at.
async fn round(s: &Arc<Session>) -> (Option<Duration>, bool) {
    loop {
        lock(&s.outbox.roads).renew(&s.accounts());
        let woken = lock(&s.outbox.roads).wakes();
        if let Some(message) = woken {
            match s.store.send_now(message, s.now()).await {
                Ok(sent) => s.tell(sent.changes),
                Err(e) if is_gone(&e) => {}
                Err(error) => tracing::warn!(%error, "a message still waits"),
            }
        }
        let (due, soonest) = lock(&s.outbox.roads).questions(Now::in_session(s));
        for account in due {
            ask(s, account);
        }
        let (wait, is_all) = match step(s).await {
            Step::Again => continue,
            _ if woken.is_some() => continue,
            Step::Rest { next, is_all } => (next.map(|at| until(s, at)), is_all),
            Step::Trouble => (Some(s.pace(TROUBLE)), false),
        };
        return (sooner(wait, soonest), is_all);
    }
}

fn sooner(a: Option<Duration>, b: Option<Duration>) -> Option<Duration> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// `Session::now` counts whole seconds, and nobody should wait for the rest of the current one.
fn until(s: &Session, at: Timestamp) -> Duration {
    let left = u64::try_from(at.saturating_sub(s.now())).unwrap_or(0);
    let begun = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_millis());
    Duration::from_secs(left).saturating_sub(Duration::from_millis(begun.into()))
        + Duration::from_millis(1)
}

/// While it exists, nothing else is done for the account.
struct Busy {
    session: Arc<Session>,
    account: AccountId,
}

impl Busy {
    fn new(s: &Arc<Session>, account: AccountId) -> Self {
        lock(&s.outbox.roads).set_busy(account, true);
        Self {
            session: s.clone(),
            account,
        }
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        lock(&self.session.outbox.roads).set_busy(self.account, false);
        self.session.outbox.bell.notify_one();
    }
}

/// Ask the server of an account whether it lets us in.
fn ask(s: &Arc<Session>, id: AccountId) {
    let Ok(account) = s.account(id) else { return };
    let busy = Busy::new(s, id);
    s.tasks.spawn(async move {
        let s = &busy.session;
        let answer = tokio::time::timeout(s.pace(QUESTION), account.link.submitter.verify());
        let late = |_| Err(Error::new(ErrorKind::Timeout, "The server does not answer"));
        let answer = answer.await.unwrap_or_else(late);
        if let Ok(caps) = &answer {
            limits::learn(s, &account, caps).await;
        }
        hear(&account, answer.as_ref().err());
        let answer = answer.as_ref().map(drop);
        lock(&s.outbox.roads).answered(&account, answer, Now::in_session(s));
    });
}

/// The account may not know yet that it has a connection, or none any more.
fn hear(account: &Account, error: Option<&Error>) {
    if error.is_none_or(|e| about(e.kind) == About::Connection) {
        account.heard(error);
    }
}

// ── One message ──

/// Take the next message that is due and see to it that something becomes of it, whatever becomes of us.
async fn step(s: &Arc<Session>) -> Step {
    let (tell, told) = oneshot::channel();
    s.tasks.finish(hand_out(s.clone(), tell));
    told.await.unwrap_or(Step::Trouble)
}

async fn hand_out(s: Arc<Session>, tell: oneshot::Sender<Step>) {
    let desk = s.outbox.desk.lock().await;
    if s.tasks.stopping() {
        return;
    }
    let busy = lock(&s.outbox.roads).busy();
    let is_all = busy.is_empty();
    let sending = match s.store.next_sending(s.now(), busy).await {
        Ok(NextSending::Now(sending)) => *sending,
        other => {
            let rest = |next| Step::Rest { next, is_all };
            let _ = tell.send(match other {
                Ok(NextSending::At(at)) => rest(Some(at)),
                Ok(_) => rest(None),
                Err(error) => {
                    tracing::warn!(%error, "it is not known what is to be sent");
                    Step::Trouble
                }
            });
            return;
        }
    };
    let id = sending.account_id;
    match way(&s, &sending) {
        // Nobody else has seen it, so it is as if it had never been handed out.
        Err((why, next)) => {
            put_back(&s, sending, why, next, Some(desk)).await;
            let _ = tell.send(Step::Again);
        }
        Ok(account) => {
            let busy = Busy::new(&s, id);
            drop(desk);
            s.tell(sending.changes.clone());
            let _ = tell.send(Step::Again);
            submit(&s, &account, sending).await;
            drop(busy);
        }
    }
}

/// The account a message goes out with, or why it cannot go out at this moment.
fn way(s: &Session, sending: &Sending) -> Result<Arc<Account>, (Error, Next)> {
    if s.tasks.stopping() {
        let why = Error::cancelled("Postrider ended before this message was sent");
        return Err((why, Next::After(Duration::ZERO)));
    }
    let account = s
        .account(sending.account_id)
        // It is being replaced.
        .map_err(|e| (e, Next::After(Duration::from_secs(1))))?;
    let now = Now::in_session(s);
    let mut roads = lock(&s.outbox.roads);
    if let Some(why) = roads.closed(account.id) {
        if sending.attempts == 0 {
            roads.ask_now(account.id, now);
        }
        return Err((why, Next::WhenOpen));
    }
    if !account.is_online()
        && let Some(e) = account.status().error.filter(|e| e.kind.is_transient())
    {
        let why = Error::new(e.kind, e.message);
        if roads.suspect(&account, &why, now) {
            return Err((why, Next::WhenOpen));
        }
    }
    Ok(account)
}

async fn submit(s: &Arc<Session>, account: &Arc<Account>, sending: Sending) {
    let own = own::version(s, &sending).await;
    let (to, what) = (account.clone(), sending.clone());
    let work = async move { deliver(&to, &what).await };
    // In a task of its own, because nobody knows what the server has if it panics.
    let mut submission = tokio::spawn(tokio::time::timeout(LONGEST, work));
    let answer = tokio::select! {
        answer = &mut submission => answer,
        () = is_over(s) => {
            // The store is closed, so nobody could write down the answer, and nothing should go on while the
            // data is locked. The next session finds the message in doubt.
            submission.abort();
            return;
        }
    };
    let answer = match answer {
        Ok(Ok(answer)) => answer,
        Ok(Err(_)) => Err(Error::uncertain(
            "The server did not confirm the message in time. It may have been sent.",
        )),
        Err(_) => Err(Error::uncertain(
            "Because of a mistake in Postrider nobody knows whether the message was sent",
        )),
    };
    match answer {
        Ok(receipt) => {
            hear(account, None);
            accepted(s, account, &sending, receipt, own).await;
        }
        Err(e) if e.kind == ErrorKind::Uncertain => {
            hear(account, Some(&e));
            in_doubt(s, account, &sending, e).await;
        }
        Err(e) => {
            hear(account, Some(&e));
            let now = Now::in_session(s);
            let next = lock(&s.outbox.roads).failed(account, sending.outbox_id, &e, now);
            put_back(s, sending, e, next, None).await;
        }
    }
}

/// Hand it over.
///
/// A letter that nothing should ever answer names no return address. JMAP leaves it to the server whether it
/// takes that, and some do not, nor do some that speak SMTP. There it goes out with the address of the account:
/// nobody has got it after a refusal, and whoever waits for a receipt should have one.
async fn deliver(to: &Account, what: &Sending) -> Result<SubmitReceipt> {
    let submitter = &to.link.submitter;
    let answer = submitter.submit(&what.envelope, &what.message).await;
    if what.envelope.mail_from.is_empty()
        && let Err(e) = &answer
        && matches!(e.kind, ErrorKind::Invalid | ErrorKind::Permission)
    {
        let envelope = Envelope {
            mail_from: to.email.clone(),
            ..what.envelope.clone()
        };
        return submitter.submit(&envelope, &what.message).await;
    }
    answer
}

/// Returns when the session has ended and nobody waits for us any more.
async fn is_over(s: &Session) {
    let (mut held, ended) = oneshot::channel::<()>();
    // The end drops it.
    s.tasks.spawn(async move { held.closed().await });
    let _ = ended.await;
    tokio::time::sleep(MOMENT).await;
}

/// Before the program ends.
pub(super) fn hurry(s: &Session) -> quit::Ticket {
    let ticket = s.outbox.rest.ask();
    s.outbox.bell.notify_one();
    ticket
}
