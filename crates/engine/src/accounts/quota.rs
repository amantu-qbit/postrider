//! How full an account is. The page that shows it may be drawn often, the server is asked rarely.

use crate::account::{Account, Arriving};
use crate::session::Session;
use pr_types::api::AccountRef;
use pr_types::{AccountId, Error, ErrorKind, Quota, Result, Timestamp};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::watch;

/// For this many seconds the last answer is good enough.
const FRESH: Timestamp = 5 * 60;

/// What the servers have said. A few bytes per account, so nothing is ever thrown away.
#[derive(Default)]
pub(crate) struct Quotas(Mutex<HashMap<AccountId, Known>>);

#[derive(Default)]
struct Known {
    /// The last answer, and when it came.
    last: Option<(Option<Quota>, Timestamp)>,
    /// Somebody is asking the server. Whoever wants to know the same meanwhile waits for them.
    asking: Option<watch::Receiver<Option<Answer>>>,
}

type Answer = Result<Option<Quota>>;

enum Found {
    Known(Option<Quota>),
    Soon(watch::Receiver<Option<Answer>>),
}

impl Quotas {
    fn with<T>(&self, id: AccountId, f: impl FnOnce(&mut Known) -> T) -> T {
        f(self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(id)
            .or_default())
    }
}

/// `accounts.quota`
pub(crate) async fn quota(s: &Arc<Session>, req: AccountRef) -> Result<Option<Quota>> {
    let account = s.account(req.account_id)?;
    if !account.caps().quota {
        return Ok(None);
    }
    let now = s.now();
    let found = s.about.quotas.with(account.id, |known| match known.last {
        // Without a connection there is no point in asking, if there is an answer already.
        Some((quota, at)) if !account.is_online() || (0..FRESH).contains(&(now - at)) => {
            Found::Known(quota)
        }
        _ => {
            // One that was interrupted never gets an answer.
            let running = known.asking.clone().filter(|a| a.has_changed().is_ok());
            Found::Soon(running.unwrap_or_else(|| known.asking.insert(ask(s, &account)).clone()))
        }
    });
    match found {
        Found::Known(quota) => Ok(quota),
        Found::Soon(mut answer) => match answer.wait_for(Option::is_some).await.as_deref() {
            Ok(Some(answer)) => answer.clone(),
            _ => Err(Error::locked("Postrider is locked")),
        },
    }
}

/// In a task, because whoever was the first to want to know may lose interest while others still wait.
fn ask(s: &Arc<Session>, account: &Arc<Account>) -> watch::Receiver<Option<Answer>> {
    let (tell, told) = watch::channel(None);
    let (s, account) = (s.clone(), account.clone());
    let tasks = s.clone();
    tasks.tasks.spawn(async move {
        let call = account.link.provider.quota();
        let result = account.answer(&Arriving::default(), call).await;
        account.heard(result.as_ref().err());
        let answer = s.about.quotas.with(account.id, |known| {
            known.asking = None;
            match result {
                Err(e) if e.kind == ErrorKind::Unsupported => Ok(None),
                // The last known value is better than none, however old it is.
                Err(e) if e.is_transient() => return known.last.map(|(quota, _)| quota).ok_or(e),
                other => other,
            }
            .inspect(|quota| known.last = Some((*quota, s.now())))
        });
        tell.send_replace(Some(answer));
    });
    told
}
