//! What has to be remembered about messages that are not simply sent, also when the program ends.
//!
//! A message is given up after two days, so somebody has to know when it has failed for the first time.
//! And the user is told once about every message and every reason, not at every start.

use super::early::Plan;
use super::road::{Now, is_refused};
use super::{idle, lock};
use crate::notify;
use crate::session::Session;
use pr_types::api::{OutboxItem, OutboxState};
use pr_types::{DraftId, OutboxId, Timestamp};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub(super) const NOTE: &str = "outbox troubles";
/// So long a message is tried.
const PATIENCE: Timestamp = 2 * 24 * 3600;
/// Nobody waits longer than this between two attempts, unless the computer was asleep or offline.
const PAUSE: Timestamp = 3 * 3600;
/// After such a pause nothing is given up before it has failed for this long. The server may be the last
/// to come back.
const AT_LEAST: Timestamp = 10 * 60;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Entry {
    #[serde(skip_serializing_if = "Option::is_none")]
    failing_since: Option<Timestamp>,
    /// The reasons that the user knows.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    told: BTreeSet<String>,
    /// Somebody has it, although not all of it is sent. Whatever happens to the rest, it has not failed.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    arrived: bool,
    /// The user says that it was sent, and nobody else knows.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    settled: bool,
    /// It is being taken back, only to go out at once instead of later.
    #[serde(skip_serializing_if = "Option::is_none")]
    plan: Option<Box<Plan>>,
    /// When it has failed for the first time after the last pause, and for the last time.
    #[serde(skip)]
    lately: Option<(Timestamp, Timestamp)>,
}

impl Entry {
    /// It has failed again. Returns whether that is enough.
    fn failed(&mut self, now: Timestamp) -> bool {
        let first = *self.failing_since.get_or_insert(now);
        // The clock may have been set back.
        let first = first.min(now);
        self.failing_since = Some(first);
        let begin = match self.lately {
            Some((begin, last)) if (0..=PAUSE).contains(&(now - last)) => begin,
            _ => now,
        };
        self.lately = Some((begin, now));
        now - first >= PATIENCE && now - begin >= AT_LEAST
    }
}

type Entries = BTreeMap<i64, Entry>;

#[derive(Default)]
pub(super) struct Diary(tokio::sync::Mutex<Option<Entries>>);

impl Diary {
    /// Look something up or change it. What is to outlive the program is written.
    async fn with<T>(&self, s: &Session, f: impl FnOnce(&mut Entries) -> T) -> T {
        let mut slot = self.0.lock().await;
        let entries = match &mut *slot {
            Some(entries) => entries,
            none => none.insert(read(s).await),
        };
        let before = entries.clone();
        let out = f(entries);
        // Without what only counts until the end of the program.
        let durable = |all: &Entries| serde_json::to_string(all).unwrap_or_default();
        let text = durable(entries);
        if text != durable(&before)
            && let Err(error) = s.store.set_note(None, NOTE, Some(&text)).await
        {
            // Then somebody is told twice, or a message is tried for longer.
            tracing::warn!(%error, "the diary of the outbox could not be written");
        }
        out
    }

    /// Go on where the program has ended. Returns which messages somebody has to go on with.
    pub async fn begin(&self, s: &Session, items: &[OutboxItem]) -> Vec<OutboxId> {
        self.with(s, |all| {
            let is_there = |id: &i64| items.iter().any(|i| i.id.0 == *id);
            all.retain(|id, e| e.plan.is_some() || e.settled || is_there(id));
            for i in items {
                // Nothing is on its way yet, so some have it already and the others are next. If somebody was
                // refused, others were not, unless they are in doubt.
                let others = !i.rejected.is_empty() && i.state != OutboxState::Uncertain;
                if i.state == OutboxState::Sending || others {
                    all.entry(i.id.0).or_default().arrived = true;
                }
            }
            let planned = all.iter().filter(|(_, e)| e.plan.is_some());
            planned.map(|(id, _)| OutboxId(*id)).collect()
        })
        .await
    }

    /// Is on the disk before whatever the store does next.
    pub async fn plan(&self, s: &Session, id: OutboxId, plan: Plan) {
        let plan = Some(Box::new(plan));
        self.with(s, |all| all.entry(id.0).or_default().plan = plan)
            .await;
    }

    pub async fn planned(&self, s: &Session, id: OutboxId) -> Option<Plan> {
        self.with(s, |all| all.get(&id.0)?.plan.as_deref().cloned())
            .await
    }

    /// The user has taken a message back, and it is this draft now. Nobody goes on with it.
    pub async fn is_taken_back(&self, s: &Session, draft: DraftId) {
        let planned = |e: &Entry| e.plan.as_ref().is_some_and(|p| p.is_about(draft));
        self.with(s, |all| all.retain(|_, e| !planned(e))).await;
    }

    /// Somebody has the message now.
    pub async fn arrived(&self, s: &Session, id: OutboxId) {
        self.with(s, |all| all.entry(id.0).or_default().arrived = true)
            .await;
    }

    pub async fn has_arrived(&self, s: &Session, id: OutboxId) -> bool {
        self.with(s, |all| all.get(&id.0).is_some_and(|e| e.arrived))
            .await
    }

    /// The user has said that a message was sent. From now on it is sent, but there is no copy in Sent yet.
    pub async fn is_settled(&self, s: &Session, id: OutboxId) {
        self.with(s, |all| all.entry(id.0).or_default().settled = true)
            .await;
    }

    /// Messages of which only the user has said this, until [`is_filed`](Self::is_filed).
    pub async fn settled(&self, s: &Session) -> HashSet<OutboxId> {
        self.with(s, |all| {
            let its = all.iter().filter(|(_, e)| e.settled);
            its.map(|(id, _)| OutboxId(*id)).collect()
        })
        .await
    }

    /// There is a copy in Sent.
    pub async fn is_filed(&self, s: &Session, id: OutboxId) {
        self.with(s, |all| {
            if let Some(e) = all.get_mut(&id.0) {
                e.settled = false;
                if *e == Entry::default() {
                    all.remove(&id.0);
                }
            }
        })
        .await;
    }

    /// A message has failed again. Returns whether to give it up.
    pub async fn failed(&self, s: &Session, id: OutboxId, now: Timestamp) -> bool {
        self.with(s, |all| all.entry(id.0).or_default().failed(now))
            .await
    }

    async fn knows(&self, s: &Session, id: OutboxId, reason: &str) -> bool {
        self.with(s, |all| {
            all.get(&id.0).is_some_and(|e| e.told.contains(reason))
        })
        .await
    }

    /// Tell the user, unless they know it already. Then they know it about `others` as well. This is noted
    /// afterwards: if the program ends between the two, they are better told twice than never.
    async fn tell_once(
        &self,
        s: &Session,
        id: OutboxId,
        others: &[OutboxId],
        reason: &str,
        tell: impl FnOnce(),
    ) {
        self.with(s, |all| {
            if !all.entry(id.0).or_default().told.insert(reason.into()) {
                return;
            }
            tell();
            for other in others {
                all.entry(other.0).or_default().told.insert(reason.into());
            }
        })
        .await;
    }

    /// The user has told us to begin anew. Whoever has the message has it still.
    pub async fn forget(&self, s: &Session, id: OutboxId) {
        self.with(s, |all| {
            if let Some(Entry { arrived: true, .. }) = all.remove(&id.0) {
                let new = Entry {
                    arrived: true,
                    ..Entry::default()
                };
                all.insert(id.0, new);
            }
        })
        .await;
    }

    /// The message is out of the outbox.
    pub async fn done(&self, s: &Session, id: OutboxId) {
        self.with(s, |all| drop(all.remove(&id.0))).await;
    }
}

/// Why the user has to do something about a message, if they have to. In short.
fn reason(item: &OutboxItem) -> Option<String> {
    let kind = item.error.as_ref().map(|e| e.kind);
    match item.state {
        OutboxState::Failed | OutboxState::Uncertain => {}
        OutboxState::Waiting if kind.is_some_and(is_refused) => {}
        _ => return None,
    }
    Some(format!("{:?} {kind:?}", item.state))
}

/// Tell the user, if there is something for them to do that they do not know yet.
pub(super) async fn tell(s: &Session, item: &OutboxItem) {
    tell_refused(s, item).await;
    if let Some(reason) = reason(item) {
        tell_because(s, item, reason).await;
    }
}

/// Tell the user that some of the recipients were refused. At once, whatever becomes of its other copies: if
/// one of them ends in doubt, that is all the interface shows, and whoever settles it settles this as well.
pub(super) async fn tell_refused(s: &Session, item: &OutboxItem) {
    if !item.rejected.is_empty() {
        let item = OutboxItem {
            state: OutboxState::Sent,
            error: None,
            ..item.clone()
        };
        tell_because(s, &item, "refused".into()).await;
    }
}

/// Tell the user, unless they know this reason already.
pub(super) async fn tell_because(s: &Session, item: &OutboxItem, reason: String) {
    let diary = &s.outbox.diary;
    if item.state != OutboxState::Waiting {
        let tell = || notify::send_failed(s, item);
        return diary.tell_once(s, item.id, &[], &reason, tell).await;
    }
    if diary.knows(s, item.id, &reason).await {
        return;
    }
    // One wrong password stops all messages of an account, and that is one thing to say. So it is about
    // everything that waits at this moment, and about what is written right after it.
    let (account, now) = (item.account_id, s.now());
    let mut others = s.store.outbox().await.unwrap_or_default();
    others.retain(|o| o.account_id == account && idle::is_held_up(o, now));
    let others: Vec<OutboxId> = others.iter().map(|o| o.id).collect();
    let tell = || {
        if lock(&s.outbox.roads).may_complain(account, &reason, Now::in_session(s)) {
            notify::send_failed(s, item);
        }
    };
    diary.tell_once(s, item.id, &others, &reason, tell).await;
}

async fn read(s: &Session) -> Entries {
    match s.store.note(None, NOTE).await {
        Ok(text) => {
            let read = |t: String| serde_json::from_str(&t).unwrap_or_default();
            text.map(read).unwrap_or_default()
        }
        Err(error) => {
            tracing::warn!(%error, "the diary of the outbox could not be read");
            Entries::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Timestamp = 3600;

    #[test]
    fn a_message_is_given_up_after_two_days_of_trying() {
        let mut e = Entry::default();
        let given_up = (0..100).find(|h| e.failed(1_000_000 + h * HOUR));
        assert_eq!(given_up, Some(48));
    }

    #[test]
    fn a_weekend_with_the_computer_off_is_no_attempt() {
        let mut e = Entry::default();
        assert!(!e.failed(0));
        let monday = 3 * 24 * HOUR;
        // The network comes back a little later than the computer.
        for seconds in [0, 1, 3, 7, 15, 31, 63, 300] {
            assert!(!e.failed(monday + seconds), "{seconds}");
        }
        assert!(e.failed(monday + 11 * 60));
    }

    #[test]
    fn a_clock_that_was_set_back_does_not_make_it_last_forever() {
        let mut e = Entry::default();
        let year = 365 * 24 * HOUR;
        assert!(!e.failed(10 * year));
        let given_up = (0..100).find(|h| e.failed(year + h * HOUR));
        assert_eq!(given_up, Some(48));
        // And one that was set forward ends it early, but not at once.
        let mut e = Entry::default();
        assert!(!e.failed(year));
        assert!(!e.failed(10 * year));
        assert!(e.failed(10 * year + HOUR));
    }

    #[test]
    fn what_is_written_is_read_and_nothing_else() {
        let mut e = Entry::default();
        e.failed(5);
        e.told.insert("Failed Quota".into());
        let text = serde_json::to_string(&e).unwrap();
        assert_eq!(text, r#"{"failing_since":5,"told":["Failed Quota"]}"#);
        e.arrived = true;
        let text = serde_json::to_string(&e).unwrap();
        assert!(text.ends_with(r#","arrived":true}"#), "{text}");
        let read: Entry = serde_json::from_str(&text).unwrap();
        assert_eq!(read, Entry { lately: None, ..e });
        assert_eq!(
            serde_json::from_str::<Entry>("{}").unwrap(),
            Entry::default()
        );
    }
}
