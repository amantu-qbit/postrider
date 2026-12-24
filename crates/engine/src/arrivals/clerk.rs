//! Works on new mail that is left over: because there was no time while others waited for the turn, because
//! a text could not be had yet, or because something went wrong.

use super::step::{learn, step};
use super::{Desk, telling::tell};
use crate::account::Account;
use crate::filters;
use crate::session::Session;
use pr_types::{AccountId, MessageId, Priority, Result};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

/// Texts that are fetched together.
const TEXTS: usize = 50;
/// How long to wait for whoever finds out whether the filters have been changed elsewhere.
const LOOK_TIME: Duration = Duration::from_secs(15);
/// Before the next attempt to get a text, if the connection is there but the text does not come.
const PAUSE: Duration = Duration::from_secs(60);
const LONGEST_PAUSE: Duration = Duration::from_secs(30 * 60);

/// See to it that a task deals with what is left, if there is any. One for each account is enough.
/// `backlog`: there is mail that could be decided about.
pub(super) fn finish_the_rest(
    session: &Arc<Session>,
    desk: &Arc<Desk>,
    id: AccountId,
    backlog: bool,
) {
    let is_new = {
        let mut state = desk.lock();
        state.backlog |= backlog;
        if !state.backlog && state.waiting.is_empty() {
            return;
        }
        state.again = state.busy;
        !std::mem::replace(&mut state.busy, true)
    };
    if is_new {
        let (s, clerk) = (
            session.clone(),
            Clerk {
                desk: desk.clone(),
                on_duty: true,
            },
        );
        session.tasks.spawn(async move { clerk.work(&s, id).await });
    } else {
        desk.bell.notify_one();
    }
}

/// Works on what is left of an account's new mail.
struct Clerk {
    desk: Arc<Desk>,
    on_duty: bool,
}

impl Drop for Clerk {
    fn drop(&mut self) {
        if self.on_duty {
            self.desk.lock().busy = false;
        }
    }
}

impl Clerk {
    async fn work(mut self, session: &Arc<Session>, id: AccountId) {
        let desk = self.desk.clone();
        let mut pause = PAUSE;
        loop {
            // Whatever has come until now is dealt with in this round.
            desk.lock().again = false;
            let Ok(account) = session.account(id) else {
                // It was removed or is being replaced. A new one begins with what is left.
                if self.leave() {
                    return;
                }
                continue;
            };
            let result = round(session, &account, &desk).await;
            let mut online = account.online();
            drop(account);
            if let Err(e) = &result {
                tracing::warn!(kind = ?e.kind, "new mail could not be dealt with yet");
            }
            let is_done = {
                let mut state = desk.lock();
                if result.is_ok() {
                    state.backlog = state.again;
                }
                result.is_ok() && state.waiting.is_empty()
            };
            tell(session, &desk, id);
            if is_done {
                if self.leave() {
                    return;
                }
                pause = PAUSE;
                continue;
            }
            let is_online = *online.borrow_and_update();
            let connected = async {
                // An error means that the account is a new one.
                if is_online {
                    std::future::pending::<()>().await;
                }
                let _ = online.wait_for(|on| *on).await;
            };
            tokio::select! {
                () = desk.bell.notified() => {}
                () = connected => {}
                () = tokio::time::sleep(session.pace(pause)) => pause = (pause * 2).min(LONGEST_PAUSE),
            }
        }
    }

    /// `false` if something has come in the meantime. Otherwise the next to come starts another one.
    fn leave(&mut self) -> bool {
        let mut state = self.desk.lock();
        if state.again {
            return false;
        }
        (state.busy, self.on_duty) = (false, false);
        true
    }
}

/// Everything that can be done at the moment. Each text is asked for once.
async fn round(session: &Arc<Session>, account: &Arc<Account>, desk: &Desk) -> Result<()> {
    let mut asked: HashSet<MessageId> = HashSet::new();
    // If this takes longer, what is known has to do.
    filters::is_up_to_date(session, account, LOOK_TIME).await;
    loop {
        let step = step(session, account, desk).await?;
        if !step.changes.is_empty() {
            session.tell(step.changes);
            account.operations_queued();
        }
        desk.lock().add(step.news);
        learn(session, desk, account.auth_server(), step.lessons).await;
        if step.more {
            // First whatever needs nothing.
            continue;
        }
        let next: Vec<MessageId> = desk
            .lock()
            .waiting
            .keys()
            .filter(|id| !asked.contains(id))
            .take(TEXTS)
            .copied()
            .collect();
        if next.is_empty() {
            return Ok(());
        }
        let failed = account.texts(session, &next, Priority::Background).await;
        desk.lock().texts_came(&next, failed, false);
        asked.extend(next);
    }
}
