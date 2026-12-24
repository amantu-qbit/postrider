//! When the user hears of new mail: once for a sync, however many batches it consists of.

use super::{Desk, State};
use crate::notify;
use crate::session::Session;
use pr_types::AccountId;
use std::sync::Arc;
use std::time::Duration;

/// If nothing worth telling has come for so long, the user is told what there is, although a sync goes on.
/// The clock of tests is so fast that a step can take a minute on it.
pub(super) const STALLED: Duration = Duration::from_secs(if cfg!(test) { 600 } else { 60 });

impl State {
    /// Whether there is nothing more to come for now.
    fn is_complete(&self) -> bool {
        !self.syncing && self.unfinished.is_empty() && !self.backlog
    }
}

/// Say what there is to say, unless there is more to come.
pub(super) fn tell(session: &Arc<Session>, desk: &Arc<Desk>, id: AccountId) {
    let has_to_wait = {
        let mut state = desk.lock();
        if state.is_complete() || state.news.count == 0 {
            false
        } else if std::mem::replace(&mut state.timer, true) {
            return;
        } else {
            true
        }
    };
    if has_to_wait {
        let (s, desk) = (session.clone(), desk.clone());
        session
            .tasks
            .spawn(async move { tell_anyway(&s, &desk, id).await });
    } else {
        tell_now(session, desk, id);
    }
}

fn tell_now(session: &Session, desk: &Desk, id: AccountId) {
    let news = std::mem::take(&mut desk.lock().news);
    if let Some(newest) = news.newest {
        notify::new_mail(session, id, &newest, news.count.saturating_sub(1));
    }
}

/// The rest of a sync can take long, and it may never come, for example because the connection is gone.
async fn tell_anyway(session: &Session, desk: &Desk, id: AccountId) {
    loop {
        let rest = {
            let mut state = desk.lock();
            let elapsed = state.last_news.map_or(Duration::MAX, |last| last.elapsed());
            let rest = session.pace(STALLED).saturating_sub(elapsed);
            if state.news.count == 0 || rest.is_zero() {
                state.timer = false;
                break;
            }
            rest
        };
        tokio::time::sleep(rest).await;
    }
    tell_now(session, desk, id);
}
