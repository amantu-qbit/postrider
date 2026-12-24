//! Keeps the filters of an account here and on its server equal.
//!
//! There is one task for each account that has such a server. Mostly it sleeps. It has its own idea of when
//! to try again after an error, and never says that anything is wrong with the account: mail comes and goes
//! without filters on a server, and they go on working here.

mod carry;
mod desk;

use carry::carry_out;
use desk::lock;
pub(super) use desk::{Desk, device, load, open, store};

use super::note::Failure;
use super::office::PATCH_AFTER;
use super::server::FilterServer;
use super::vacation;
use crate::account::Account;
use crate::compute::compute;
use crate::session::Session;
use pr_types::{AccountId, Error, ErrorKind, Result, Timestamp};
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// Changes that follow each other within this time go to the server together, but the first one does not
/// wait longer than that.
const TOGETHER: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(5);
/// How long the end of the program waits for a change that is not on the server yet. The operating system
/// does not wait much longer.
const LAST_CHANCE: Duration = Duration::from_secs(4);
/// How long a user waits at most for the server to hear of something.
pub(super) const PATIENCE: Duration = Duration::from_secs(10);
const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
/// So often two computers can get into each other's way before one of them waits.
const ATTEMPTS: usize = 5;
/// A break after a number of attempts that have changed nothing. There is no reason for that to happen.
const ENOUGH: Duration = Duration::from_secs(10 * 60);

/// When to talk to the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    /// Now, to see what is there.
    Look,
    /// Now, because something has changed here.
    Tell,
    /// Not before this time.
    At(Timestamp),
}

/// What makes another attempt worthwhile, although the last one has failed not long ago.
#[derive(Debug, Default, Clone, Copy)]
struct Fresh {
    /// The account has been started, perhaps with another password.
    account: bool,
    /// The connection has come back.
    network: bool,
}

/// The task. `end`: the account stops.
pub(crate) async fn keep(s: Arc<Session>, account: Arc<Account>, end: CancellationToken) {
    let Some(server) = account.link.filters.clone() else {
        return;
    };
    let desk = s.filters.desk(account.id);
    let mut online = account.online();
    let mut fresh = Fresh {
        account: true,
        network: false,
    };
    let mut in_a_row = 0;
    if vacation::is_behind(&s, account.id).await.unwrap_or(false) {
        desk.wish();
    }
    loop {
        let next = match next(&s, account.id, &desk, fresh).await {
            Ok(Some(next)) => next,
            // There is nothing that a filter could do there, but there can be a reply.
            Ok(None) => {
                tokio::select! {
                    _ = vacation::catch_up(&s, account.id, server.as_ref()) => {}
                    () = end.cancelled() => {}
                }
                return;
            }
            Err(e) if e.kind == ErrorKind::NotFound => return,
            Err(e) => {
                tracing::warn!(kind = ?e.kind, "the filters cannot be compared with those on the server");
                Next::At(s.now().saturating_add(HOUR))
            }
        };
        let is_online = *online.borrow_and_update();
        let is_over = end.is_cancelled();
        if is_over && next != Next::Tell {
            return;
        }
        let wait = match next {
            Next::At(at) => {
                in_a_row = 0;
                u64::try_from(at.saturating_sub(s.now())).ok()
            }
            _ if !is_online => None,
            _ if in_a_row >= ATTEMPTS => {
                // What we do changes nothing, or something else changes with it each time.
                tracing::error!("the filters on the server cannot be brought into agreement");
                tokio::select! {
                    () = end.cancelled() => return,
                    () = tokio::time::sleep(s.pace(ENOUGH)) => {}
                }
                in_a_row = 0;
                continue;
            }
            _ => {
                in_a_row += 1;
                if next == Next::Tell && !is_over {
                    together(&desk, &end, &s).await;
                }
                let (at_work, asked) = desk.works();
                let work = async {
                    let result = round(&s, &account, server.as_ref()).await;
                    if result.is_ok() {
                        // If this does not work, it has time until the next look.
                        let _ = vacation::catch_up(&s, account.id, server.as_ref()).await;
                    }
                    result
                };
                let result = tokio::select! {
                    result = work => result,
                    () = last_chance(&end, next) => return,
                };
                drop(at_work);
                fresh = Fresh::default();
                conclude(&s, account.id, &desk, result, asked).await;
                continue;
            }
        };
        if is_over {
            return;
        }
        let sleep = async {
            match wait {
                Some(seconds) => {
                    tokio::time::sleep(s.pace(Duration::from_secs(seconds.max(1)))).await
                }
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = end.cancelled() => {}
            () = desk.bell.notified() => {}
            () = s.clock_moved.notified() => {}
            () = sleep => {}
            changed = online.changed() => {
                if changed.is_err() {
                    return;
                }
                fresh.network |= *online.borrow();
            }
        }
    }
}

/// Returns when it is too late for whatever is being done. A change of the user gets some time to reach the
/// server.
async fn last_chance(end: &CancellationToken, what: Next) {
    end.cancelled().await;
    if what == Next::Tell {
        tokio::time::sleep(LAST_CHANCE).await;
        tracing::warn!("a change of the filters has not reached the server");
    }
}

/// Wait for further changes, unless somebody waits for us.
async fn together(desk: &Desk, end: &CancellationToken, s: &Session) {
    let all = async {
        while !desk.is_asked() {
            let more = tokio::time::timeout(s.pace(TOGETHER), desk.bell.notified());
            if more.await.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        () = end.cancelled() => {}
        _ = tokio::time::timeout(s.pace(LONGEST_WAIT), all) => {}
    }
}

/// Whether to talk to the server. `None` if there is nothing to talk about, ever.
async fn next(s: &Session, id: AccountId, desk: &Desk, fresh: Fresh) -> Result<Option<Next>> {
    // Before anything is read: what changes meanwhile has not been seen.
    let wants = *lock(&desk.wants);
    let Some(mut office) = open(s, id).await? else {
        return Ok(None);
    };
    let now = s.now();
    if let Some(failure) = &office.note.failure {
        let is_unreachable = matches!(failure.kind, ErrorKind::Network | ErrorKind::Timeout);
        let at = failure.at.saturating_add(pause(failure, wants.has_news()));
        if at > now && !fresh.account && !(fresh.network && is_unreachable) {
            // This is all that can be said to anybody who has asked.
            desk.answer(wants.looks);
            return Ok(Some(Next::At(at)));
        }
    }
    let due = office.note.looked.saturating_add(DAY);
    // A clock that has gone backwards must not keep us from looking for years.
    let is_due = due <= now || office.note.looked > now.saturating_add(DAY);
    // Something is left out there, and by now it is for us to put that right.
    let lacks = office.note.seen.lacks;
    let patches = lacks.map(|since| since.max(office.note.looked).saturating_add(PATCH_AFTER));
    let looks_again = [wants.look_again, patches]
        .iter()
        .any(|at| at.is_some_and(|at| at <= now));
    let has_failed = office.note.failure.is_some();
    let calm = office.note.seen.ledger.calms_down(now);
    let has_news = compute(move || office.has_news()).await?;
    if has_news {
        return Ok(Some(Next::Tell));
    }
    lock(&desk.wants).told = wants.changes;
    if desk.is_asked() || is_due || looks_again || has_failed {
        return Ok(Some(Next::Look));
    }
    let times = [Some(due), calm, wants.look_again, patches]
        .into_iter()
        .flatten();
    Ok(times.filter(|at| *at > now).min().map(Next::At))
}

/// How long to leave the server alone after an error. `news`: the user has changed something since.
fn pause(failure: &Failure, news: bool) -> i64 {
    let times = failure.times.clamp(1, 6) - 1;
    match failure.kind {
        ErrorKind::Network | ErrorKind::Timeout | ErrorKind::RateLimited | ErrorKind::Conflict => {
            (MINUTE << (2 * times)).min(HOUR)
        }
        // Whoever signs in with a wrong password again and again is locked out in the end.
        ErrorKind::Auth => (HOUR << times).min(DAY),
        // The user has changed something that may help.
        _ if news && failure.times < 4 => MINUTE,
        _ => ((6 * HOUR) << times).min(DAY),
    }
}

/// Bring both sides together, as often as it takes.
async fn round(
    s: &Arc<Session>,
    account: &Arc<Account>,
    server: &dyn FilterServer,
) -> Result<bool> {
    let mut others = false;
    for _ in 0..ATTEMPTS {
        let found = server.filters().await?;
        let write = {
            let _books = s.filters.books().await;
            let Some(office) = open(s, account.id).await? else {
                return Ok(false);
            };
            let decision = compute(move || office.look(found)).await?;
            others |= decision.from_elsewhere;
            carry_out(s, account, decision).await?
        };
        let Some(write) = write else {
            return Ok(others);
        };
        let installed = match server
            .set_rules(&write.rules, write.version.as_deref())
            .await
        {
            // Another computer was faster.
            Err(e) if e.kind == ErrorKind::Conflict => {
                others = true;
                continue;
            }
            installed => installed?,
        };
        let is_refused = write.was_refused(&installed);
        {
            let _books = s.filters.books().await;
            let row = s.store.account(account.id).await?;
            let Some(mut note) = load(s, &row).await? else {
                return Ok(false);
            };
            write.settle(&mut note, &installed);
            store(s, account.id, note).await?;
        }
        if !is_refused {
            return Ok(others);
        }
    }
    Err(Error::conflict(
        "The filters on the server change all the time",
    ))
}

/// Remember how it went. `asked`: the wishes for a look that there were when it began.
async fn conclude(s: &Arc<Session>, id: AccountId, desk: &Desk, result: Result<bool>, asked: u64) {
    let now = s.now();
    // Two computers can write in the same second, and one of them wins without knowing it.
    let has_company = matches!(result, Ok(true));
    lock(&desk.wants).look_again = has_company.then(|| now.saturating_add(MINUTE));
    if let Err(e) = result {
        tracing::info!(kind = ?e.kind, "the filters on the server could not be compared");
        let _books = s.filters.books().await;
        let noted = async {
            if let Some(mut note) = load(s, &s.store.account(id).await?).await? {
                let times = note.failure.as_ref().map_or(0, |f| f.times);
                note.failure = Some(Failure {
                    kind: e.kind,
                    message: e.message,
                    at: now,
                    times: times.saturating_add(1),
                });
                store(s, id, note).await?;
            }
            Ok::<_, Error>(())
        };
        if noted.await.is_err() {
            tracing::warn!("what is known about filters could not be stored");
        }
    }
    desk.answer(asked);
}
