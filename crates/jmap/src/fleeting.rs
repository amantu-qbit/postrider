//! Messages that come and go between two syncs.
//!
//! `Email/changes` does not mention a message that was created and destroyed since the state it is
//! asked about (RFC 8620, 5.2). That is fine as long as the store has not heard of the message in
//! the meantime, but it may have: it was on a page of `backfill`, or we have stored it ourselves,
//! or it was found by a search. Nobody would ever tell the store that it is gone. So
//!
//! * pages leave out what is newer than the state from which the next sync starts. That sync
//!   reports it.
//! * What gets into the store in other ways, or in part of a step of a sync, is remembered until the
//!   next sync, which asks for it if the changes do not mention it.
//! * That is forgotten when the program ends: a draft is stored on the way out and finished on the
//!   phone. So the first sync after the start asks which of the messages received since the last
//!   one are there.

use crate::fetch::Emails;
use crate::provider::JmapProvider;
use crate::session::Session;
use crate::state::{State, Task};
use crate::sync::{EmailChanges, newest_first};
use crate::wire::Request;
use pr_types::{Error, Priority, RemoteChange, Result, Timestamp};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};

/// Changes are followed for this many answers. Each has some thousand.
const MAX_ROUNDS: usize = 20;
/// Ids that are remembered. A search finds a few hundred.
const MAX_REMEMBERED: usize = 10_000;
/// Clocks differ, and so do ideas about time zones.
const TOLERANCE: i64 = 86_400;
/// Recent messages that are listed at once.
const RECENT: usize = 2000;

/// Asks for the messages received since the server was asked for this state.
pub(crate) fn ask_for_recent(state: &State) -> Value {
    let since = recent(state);
    json!({
        "filter": state.filter(&Task::All, None, Some(since)),
        "sort": newest_first(),
        "limit": RECENT,
        "calculateTotal": true,
    })
}

fn recent(state: &State) -> Timestamp {
    state.asked_at.saturating_sub(TOLERANCE)
}

/// What the answer says about the store, if these are all.
pub(crate) fn recent_claim(state: &State, present: Vec<String>) -> RemoteChange {
    RemoteChange::RetainIds {
        from: recent(state),
        until: Timestamp::MAX,
        present,
    }
}

/// Messages that got into the store without a sync.
#[derive(Default)]
pub(crate) struct Fleeting(Mutex<HashSet<String>>);

impl Fleeting {
    pub fn remember(&self, ids: impl IntoIterator<Item = String>) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let room = MAX_REMEMBERED.saturating_sub(all.len());
        all.extend(ids.into_iter().take(room));
    }
    pub fn all(&self) -> HashSet<String> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
    /// From now on, `Email/changes` speaks about these.
    pub fn settle(&self, ids: &HashSet<String>) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|id| !ids.contains(id));
    }
}

impl JmapProvider {
    /// Of messages that were described at the states `read_at`, those that `Email/changes` since
    /// `since` may keep silent about, or will report as new.
    pub(crate) async fn newer_than(
        &self,
        session: &Arc<Session>,
        since: &str,
        read_at: &HashSet<String>,
        priority: Priority,
    ) -> Result<HashSet<String>> {
        let mut newer = HashSet::new();
        let later: Vec<&String> = read_at.iter().filter(|state| *state != since).collect();
        if later.is_empty() {
            // Nothing has happened in between, which is how it almost always is.
            return Ok(newer);
        }
        // Whatever is new and still there, and whatever has gone since it was read.
        let mut open: Vec<(String, bool)> = vec![(since.to_owned(), true)];
        open.extend(later.into_iter().map(|state| (state.clone(), false)));
        for _ in 0..MAX_ROUNDS {
            let mut request = Request::new(session.clone());
            let mut calls = Vec::new();
            let mut left = Vec::new();
            for (state, wants_new) in open {
                if request.has_room() {
                    let call = request.call("Email/changes", json!({ "sinceState": state }));
                    calls.push((call, state, wants_new));
                } else {
                    left.push((state, wants_new));
                }
            }
            open = left;
            let reply = self.client.send(&request, priority).await?;
            for (call, state, wants_new) in calls {
                let changes: EmailChanges =
                    reply.get(call, "Email/changes").map_err(Error::from)?;
                newer.extend(if wants_new {
                    changes.created.0
                } else {
                    changes.destroyed.0
                });
                if changes.has_more_changes && changes.new_state != state {
                    open.push((changes.new_state, wants_new));
                }
            }
            if open.is_empty() {
                return Ok(newer);
            }
        }
        Err(Error::network(
            "Too much is happening in the mailbox to read it now",
        ))
    }

    /// Those of these messages that the server says do not exist.
    pub(crate) async fn gone(
        &self,
        session: &Arc<Session>,
        ids: HashSet<String>,
    ) -> Result<Vec<String>> {
        let ids: Vec<String> = ids.into_iter().collect();
        let mut gone = Vec::new();
        for some in ids.chunks(session.limits.objects_in_get) {
            let mut request = Request::new(session.clone());
            let call = request.call("Email/get", json!({ "ids": some, "properties": ["id"] }));
            let reply = self.client.send(&request, Priority::Interactive).await?;
            let mut emails = Emails::read(&reply, call).map_err(Error::from)?;
            gone.extend(
                some.iter()
                    .filter(|id| emails.not_found.remove(*id))
                    .cloned(),
            );
        }
        Ok(gone)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_remembered() {
        let set = |ids: &[&str]| {
            ids.iter()
                .map(|id| (*id).to_owned())
                .collect::<HashSet<_>>()
        };
        let fleeting = Fleeting::default();
        fleeting.remember(set(&["a", "b"]));
        let before = fleeting.all();
        // Arrives while a sync is under way, which does not see to it.
        fleeting.remember(set(&["b", "c"]));
        fleeting.settle(&before);
        assert_eq!(fleeting.all(), set(&["c"]));
        fleeting.remember((0..20_000).map(|n| n.to_string()));
        assert_eq!(fleeting.all().len(), MAX_REMEMBERED);
    }

    #[test]
    fn what_is_recent() {
        let mut state = State::new(
            "a".into(),
            "e".into(),
            "m".into(),
            vec![],
            vec!["off".into()],
        );
        state.asked_at = 100 * 86_400;
        assert_eq!(
            ask_for_recent(&state)["filter"],
            json!({ "after": "1970-04-10T00:00:00Z", "inMailboxOtherThan": ["off"] })
        );
        let RemoteChange::RetainIds {
            from,
            until,
            present,
        } = recent_claim(&state, vec!["x".into()])
        else {
            panic!()
        };
        assert_eq!(
            (from, until, present),
            (99 * 86_400, i64::MAX, vec!["x".to_owned()])
        );
    }
}
