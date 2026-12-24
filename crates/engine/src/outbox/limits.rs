//! How large a message may be.
//!
//! Servers say it when they are asked, and nobody wants to hear it hours after they have pressed Send. So
//! it is remembered for each account whenever it is seen, and for a large message the server is asked if
//! nobody knows. It can change while the program runs, for weeks as a rule, so nobody is sent away before
//! the server has said it once more.

use super::lock;
use crate::account::Account;
use crate::session::Session;
use pr_types::{AccountId, Error, Result, SubmitCaps};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

const NOTE: &str = "outbox largest message";
/// Every server takes this much, or it is not worth asking.
const SMALL: u64 = 3_000_000;
/// The user looks at a window that does not close. Without an answer the message is sent, and its fate is
/// told later.
const LONGEST_WAIT: Duration = Duration::from_secs(4);

/// What was seen since the program started, and with which settings: with others it can be another server.
#[derive(Default)]
pub(super) struct Limits(Mutex<HashMap<AccountId, Seen>>);

struct Seen {
    by: Weak<Account>,
    /// `None`: the server does not say.
    max: Option<u64>,
}

impl Limits {
    pub fn seen(&self, account: &Arc<Account>) -> Option<Option<u64>> {
        let all = lock(&self.0);
        let seen = all.get(&account.id)?;
        seen.by.ptr_eq(&Arc::downgrade(account)).then_some(seen.max)
    }
}

/// The server has introduced itself.
pub(super) async fn learn(s: &Session, account: &Arc<Account>, caps: &SubmitCaps) {
    let limits = &s.outbox.limits;
    if limits.seen(account) == Some(caps.max_size) {
        return;
    }
    let seen = Seen {
        by: Arc::downgrade(account),
        max: caps.max_size,
    };
    lock(&limits.0).insert(account.id, seen);
    let text = caps.max_size.map(|m| m.to_string());
    let noted = s.store.set_note(Some(account.id), NOTE, text.as_deref());
    if let Err(error) = noted.await {
        tracing::warn!(%error, "the largest size of a message could not be noted");
    }
}

/// `Quota`, with both numbers, if the server does not take a message of this size.
pub(super) async fn check(s: &Arc<Session>, account: AccountId, size: u64) -> Result<()> {
    let its = s.account(account).ok();
    let seen = its.as_ref().and_then(|a| s.outbox.limits.seen(a));
    let known = match seen {
        Some(seen) => seen,
        None => s
            .store
            .note(Some(account), NOTE)
            .await?
            .and_then(|m| m.parse().ok()),
    };
    // Before anybody is sent away because of what was true some time ago, the server is asked again.
    let is_open = seen.is_none() && size > SMALL || known.is_some_and(|m| size > m);
    let known = match its.filter(|_| is_open) {
        Some(a) => ask(s, &a).await.unwrap_or(known),
        None => known,
    };
    match known {
        Some(most) if size > most => Err(Error::quota(format!(
            "The message has {} MB, and the server accepts at most {} MB",
            megabytes(size.div_ceil(100_000)),
            megabytes(most / 100_000)
        ))),
        _ => Ok(()),
    }
}

/// The account has another server for outgoing mail now.
pub(super) async fn forget(s: &Session, account: AccountId) -> Result<()> {
    lock(&s.outbox.limits.0).remove(&account);
    s.store.set_note(Some(account), NOTE, None).await
}

/// `None` if there is no answer in time.
async fn ask(s: &Arc<Session>, account: &Arc<Account>) -> Option<Option<u64>> {
    let answer = tokio::time::timeout(s.pace(LONGEST_WAIT), account.link.submitter.verify());
    let caps = answer.await.ok()?.ok()?;
    learn(s, account, &caps).await;
    Some(caps.max_size)
}

fn megabytes(tenths: u64) -> String {
    match (tenths / 10, tenths % 10) {
        (whole, 0) => whole.to_string(),
        (whole, rest) => format!("{whole}.{rest}"),
    }
}

#[cfg(test)]
mod tests {
    use super::megabytes;

    #[test]
    fn sizes_are_said_so_that_the_first_is_never_the_smaller_one() {
        let say =
            |size: u64, most: u64| (megabytes(size.div_ceil(100_000)), megabytes(most / 100_000));
        assert_eq!(say(26_214_401, 26_214_400), ("26.3".into(), "26.2".into()));
        assert_eq!(say(10_000_001, 10_000_000), ("10.1".into(), "10".into()));
        assert_eq!(say(1, 0), ("0.1".into(), "0".into()));
    }
}
