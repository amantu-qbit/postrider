//! Bringing the store up to date.
//!
//! The first time, the newest messages of the inbox are fetched and nothing is claimed about the
//! rest; `backfill` reads that. From then on `Email/changes` says what has happened to any message
//! of the account, in steps that each lead to a state of their own, so that every step can be
//! committed. The descriptions of the messages come in the same answer.

use crate::dates::now;
use crate::email::Email;
use crate::errors::MethodError;
use crate::fetch::{Detail, Emails, introduce_labels};
use crate::fleeting::{ask_for_recent, recent_claim};
use crate::mailboxes::{MailboxChanges, Mailboxes, ask_for_all, start_over};
use crate::provider::JmapProvider;
use crate::session::Session;
use crate::state::{State, Task};
use crate::wire::{Call, Few, Reply, Request};
use pr_types::{
    Error, MailboxRole, Priority, RemoteChange, RemoteRef, Result, SyncBatch, SyncContext,
    SyncReport, SyncScope, SyncState,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// Messages in the first answer: more than fit on a screen.
const FIRST: usize = 50;
/// Changes per step.
const STEP: usize = 500;
/// The most changes that are held in memory and committed together, for a server that names more
/// than it was asked for.
const TOGETHER: usize = 2 * STEP;
/// After this long the engine gets a chance to do something else.
const TURN: Duration = Duration::from_secs(1);
/// Ids of one kind in one answer that are read. Servers are asked for [`STEP`].
const MAX_IDS: usize = 100_000;
/// Calls in one request from which on they are combined. RFC 8620 suggests that servers take 16.
pub(crate) const COMBINE: usize = 4;

/// The answer to `Email/changes`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EmailChanges {
    pub new_state: String,
    #[serde(default)]
    pub has_more_changes: bool,
    pub created: Few<String, MAX_IDS>,
    pub updated: Few<String, MAX_IDS>,
    pub destroyed: Few<String, MAX_IDS>,
}

/// One step on the way from a state to the current one.
struct Step {
    changes: EmailChanges,
    pieces: Vec<Piece>,
    mailboxes: Option<Result<MailboxChanges, MethodError>>,
    /// All messages that [`ask_for_recent`] asks about, if that matters and the server can tell.
    recent: Option<Vec<String>>,
}

/// What is asked along with the changes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Also {
    Nothing,
    Mailboxes,
    /// The mailboxes, and which of the recent messages there are.
    Recent,
}

impl Step {
    /// One that was read without the descriptions of the messages.
    fn undescribed(changes: EmailChanges) -> Self {
        Self {
            pieces: undescribed(&changes),
            changes,
            mailboxes: None,
            recent: None,
        }
    }
}

/// Messages that have changed. Usually they are described in the answer that names them.
enum Piece {
    /// `detail` is what is known about the updated ones. It was chosen when the question was asked,
    /// and what has come to light since does not add to it.
    Described {
        created: Vec<Email>,
        updated: Vec<Email>,
        detail: Detail,
    },
    Created(Vec<String>),
    Updated(Vec<String>),
}

/// The answer to `Email/query`.
#[derive(Debug, Deserialize)]
pub(crate) struct QueryResult {
    pub ids: Few<String, MAX_IDS>,
    #[serde(default)]
    pub total: Option<u64>,
    /// How many the server gives at most, if that is less than it was asked for.
    #[serde(default)]
    pub limit: Option<u64>,
}

impl QueryResult {
    /// Whether these are all there are, for a question with `calculateTotal`. That there are fewer
    /// than were asked for proves nothing: servers have limits of their own, and not all say so.
    pub fn is_complete(&self) -> bool {
        self.total == Some(self.ids.0.len() as u64)
    }
}

/// The part that every `/get` has in common.
#[derive(Debug, Deserialize)]
struct Current {
    state: String,
}

pub(crate) fn check_cancelled(ctx: &dyn SyncContext) -> Result<()> {
    if ctx.is_cancelled() {
        Err(Error::cancelled("The sync was stopped"))
    } else {
        Ok(())
    }
}

pub(crate) fn newest_first() -> Value {
    json!([{ "property": "receivedAt", "isAscending": false }])
}

/// How much is known about an updated message, and so how much has to be asked.
fn detail_of_updates(state: &State) -> Detail {
    if state.may_surprise() {
        Detail::Full
    } else {
        Detail::Mutable
    }
}

impl JmapProvider {
    pub(crate) async fn sync_account(
        &self,
        scope: &SyncScope,
        ctx: &dyn SyncContext,
    ) -> Result<SyncReport> {
        let Some(stored) = ctx.state() else {
            return self.first_sync(scope, ctx).await;
        };
        let began = Instant::now();
        let session = self.client.session().await?;
        let mut state = State::read(&stored, &session.account)?;
        let before = state.clone();
        let mut unknown = state.adjust(scope, now(), self.told.get().as_deref());
        // Whether something other than the changes of the server has to be written down.
        let mut dirty = state != before;
        dirty |= state.reach(ctx.oldest_wanted());
        let settles = state.settles();
        let fleeting = self.fleeting.all();
        let mut unmentioned = fleeting.clone();

        let mut report = SyncReport::default();
        let is_first = !self.has_synced.load(Ordering::Relaxed);
        let mut asked_at = now();
        let mut step = self
            .next_step(
                &state,
                if is_first {
                    Also::Recent
                } else {
                    Also::Mailboxes
                },
            )
            .await?;
        loop {
            check_cancelled(ctx)?;
            let mut changes: Vec<RemoteChange> = step
                .changes
                .destroyed
                .0
                .iter()
                .map(|id| RemoteChange::Remove(RemoteRef::Id(id.clone())))
                .collect();
            count(&mut report.removed, changes.len());
            for id in step
                .changes
                .created
                .0
                .iter()
                .chain(&step.changes.updated.0)
                .chain(&step.changes.destroyed.0)
            {
                unmentioned.remove(id);
            }
            if let Some(mailboxes) = step.mailboxes.take() {
                let unknown = std::mem::take(&mut unknown);
                dirty |= self
                    .follow_mailboxes(mailboxes, scope, unknown, &mut state, &mut changes)
                    .await?;
            }
            if let Some(recent) = step.recent.take() {
                changes.push(recent_claim(&state, recent));
            }
            let last = step.pieces.len().saturating_sub(1);
            // Only all pieces of a step together lead to the next state. If the store got them one
            // by one and we were interrupted, the server would never mention those again that are
            // destroyed before we come back.
            let is_large = step
                .changes
                .created
                .0
                .len()
                .saturating_add(step.changes.updated.0.len())
                > TOGETHER;
            let mut early = HashSet::new();
            if is_large {
                early.extend(step.changes.created.0.iter().cloned());
                self.fleeting.remember(early.iter().cloned());
            }
            for (n, piece) in std::mem::take(&mut step.pieces).into_iter().enumerate() {
                let mut detail = detail_of_updates(&state);
                let (created, updated) = match piece {
                    Piece::Described {
                        created,
                        updated,
                        detail: then,
                    } => {
                        detail = then;
                        (created, updated)
                    }
                    Piece::Created(ids) => {
                        let emails = self
                            .fetch_emails(&ids, Detail::Full, Priority::Interactive)
                            .await?;
                        // The next time the server mentions them, it will call them updated.
                        state.hidden |= !emails.left_out.is_empty();
                        (emails.found, vec![])
                    }
                    Piece::Updated(ids) => (
                        vec![],
                        self.fetch_emails(&ids, detail, Priority::Interactive)
                            .await?
                            .found,
                    ),
                };
                if created
                    .iter()
                    .chain(&updated)
                    .any(|e| state.is_strange(&e.mailboxes))
                {
                    // A mailbox that is newer than the last look at them.
                    let mailboxes = self.fetch_mailboxes().await?;
                    let read_only = session.read_only;
                    dirty |= introduce(
                        &mailboxes,
                        Vec::new(),
                        &[],
                        scope,
                        &mut state,
                        read_only,
                        &mut changes,
                    );
                }
                take_over(
                    &mut state,
                    &step.changes,
                    created,
                    updated,
                    detail,
                    &mut changes,
                    &mut report,
                );
                if is_large && n < last {
                    ctx.commit(SyncBatch {
                        changes: std::mem::take(&mut changes),
                        state: None,
                    })
                    .await?;
                    check_cancelled(ctx)?;
                }
            }
            let more = step.changes.has_more_changes && step.changes.new_state != state.email;
            if !more && !unmentioned.is_empty() {
                let gone = self
                    .gone(&session, std::mem::take(&mut unmentioned))
                    .await?;
                count(&mut report.removed, gone.len());
                changes.extend(
                    gone.into_iter()
                        .map(|id| RemoteChange::Remove(RemoteRef::Id(id))),
                );
            }
            if settles && !more {
                state.unsettled = false;
                dirty = true;
            }
            if state.email != step.changes.new_state {
                state.email = std::mem::take(&mut step.changes.new_state);
                state.asked_at = asked_at;
                dirty = true;
            }

            let is_news = std::mem::take(&mut dirty) || !changes.is_empty();
            let batch = SyncBatch {
                changes,
                state: Some(state.write()?),
            };
            let commit = async {
                if is_news {
                    ctx.commit(batch).await
                } else {
                    Ok(())
                }
            };
            if !more || began.elapsed() >= TURN {
                commit.await?;
                self.fleeting.settle(&early);
                self.has_synced.store(true, Ordering::Relaxed);
                if !more {
                    self.fleeting.settle(&fleeting);
                }
                report.more = more;
                return Ok(report);
            }
            asked_at = now();
            // The next step is under way while this one is being written.
            let (committed, next) =
                futures_util::join!(commit, self.next_step(&state, Also::Nothing));
            committed?;
            self.fleeting.settle(&early);
            self.has_synced.store(true, Ordering::Relaxed);
            step = next?;
        }
    }

    // --- The first time ---

    /// The newest messages of the inbox, and a state from which everything else follows.
    pub(crate) async fn first_sync(
        &self,
        scope: &SyncScope,
        ctx: &dyn SyncContext,
    ) -> Result<SyncReport> {
        let began = Instant::now();
        loop {
            let result = self.try_first_sync(scope, ctx).await;
            if result.is_err() {
                // The id of the inbox comes from here, and perhaps it is not right any more.
                self.mailboxes.set(None);
            }
            if !self.stamina.is_worth_another_try(&result, began) {
                return result;
            }
            check_cancelled(ctx)?;
        }
    }

    async fn try_first_sync(&self, scope: &SyncScope, ctx: &dyn SyncContext) -> Result<SyncReport> {
        let known = self.known_mailboxes().await?;
        let session = self.client.session().await?;
        let fleeting = self.fleeting.all();
        let wanted = scope.mailboxes.clone();
        let off = known.others(&wanted);
        let mut state = State::new(
            session.account.clone(),
            String::new(),
            String::new(),
            wanted,
            off,
        );
        state.asked_at = now();
        state.reach(ctx.oldest_wanted());
        let inbox = known
            .role(MailboxRole::Inbox)
            .map(|m| m.id.clone())
            .filter(|id| scope.mailboxes.contains(id));
        let first = inbox.map_or(Task::All, |inbox| Task::Fill(vec![inbox]));
        let query = json!({
            "filter": state.filter(&first, None, state.floor),
            "sort": newest_first(),
            "limit": self.stamina.part_of(FIRST).min(session.limits.objects_in_get),
        });

        // The state comes first: whatever happens after it was read will be reported.
        let no_ids = json!({ "ids": [], "properties": ["id"] });
        let (current, mailboxes, emails) = if session.limits.calls >= COMBINE {
            let mut request = Request::new(session.clone());
            let current = request.call("Email/get", no_ids);
            let list = ask_for_all(&mut request);
            let found = request.call("Email/query", query);
            let described = Detail::Full.of_result(&mut request, found, "Email/query", "/ids");
            let reply = self.client.send(&request, Priority::Interactive).await?;
            let current: Current = reply.get(current, "Email/get").map_err(Error::from)?;
            let mailboxes = self.mailboxes_in(&reply, list, &session).await?;
            let found: QueryResult = reply.get(found, "Email/query").map_err(Error::from)?;
            let came = Emails::read_or_none(&reply, described);
            (
                current,
                mailboxes,
                self.fetch_rest(came, &found.ids.0, Detail::Full, Priority::Interactive)
                    .await?,
            )
        } else {
            let current: Current = self
                .ask(&session, "Email/get", no_ids)
                .await?
                .map_err(Error::from)?;
            let mailboxes = self.fetch_mailboxes().await?;
            let found: QueryResult = self
                .ask(&session, "Email/query", query)
                .await?
                .map_err(Error::from)?;
            (
                current,
                mailboxes,
                self.fetch_emails(&found.ids.0, Detail::Full, Priority::Interactive)
                    .await?,
            )
        };
        if current.state.is_empty() {
            // Such a server could never tell what has changed.
            return Err(Error::protocol(
                "The mail server does not say what state the mailbox is in",
            ));
        }
        let newer = self
            .newer_than(
                &session,
                &current.state,
                &emails.states,
                Priority::Interactive,
            )
            .await?;
        state.email = current.state;
        state.mailbox.clone_from(&mailboxes.state);
        state.off = mailboxes.others(&scope.mailboxes);
        state.wanted.retain(|m| mailboxes.get(m).is_some());

        check_cancelled(ctx)?;
        let mut report = SyncReport::default();
        let mut changes = introduce_labels(emails.found.iter());
        for email in emails.found.into_iter().filter(|e| !newer.contains(&e.id)) {
            if email.keywords.deleted {
                state.hidden = true;
            } else if state.wants(&email.mailboxes) {
                count(&mut report.added, 1);
                changes.push(RemoteChange::Upsert(Box::new(email.into_message())));
            }
        }
        ctx.commit(SyncBatch {
            changes,
            state: Some(state.write()?),
        })
        .await?;
        // Reading all mail says what is not there any more.
        self.fleeting.settle(&fleeting);
        self.has_synced.store(true, Ordering::Relaxed);
        Ok(report)
    }

    // --- Later ---

    /// Asks what has happened since `state`, and about the messages concerned.
    async fn next_step(&self, state: &State, also: Also) -> Result<Step> {
        let session = self.client.session().await?;
        let since = |limited: bool| {
            let mut arguments = json!({ "sinceState": state.email });
            if limited && let Value::Object(members) = &mut arguments {
                members.insert(
                    "maxChanges".into(),
                    STEP.min(session.limits.objects_in_get).into(),
                );
            }
            arguments
        };
        let expired = || {
            Error::state_expired(
                "The mail server no longer knows what has changed since the last time",
            )
        };
        let mut request = Request::new(session.clone());
        let changes = request.call("Email/changes", since(true));
        let combined = session.limits.calls >= COMBINE;
        let details = combined.then(|| {
            (
                Detail::Full.of_result(&mut request, changes, "Email/changes", "/created"),
                detail_of_updates(state).of_result(
                    &mut request,
                    changes,
                    "Email/changes",
                    "/updated",
                ),
            )
        });
        let since_mailbox = json!({ "sinceState": state.mailbox });
        let with_mailboxes = also != Also::Nothing;
        let mailboxes = (combined && with_mailboxes)
            .then(|| request.call("Mailbox/changes", since_mailbox.clone()));
        let recent = (combined && also == Also::Recent && request.has_room())
            .then(|| request.call("Email/query", ask_for_recent(state)));

        // What has changed, and as far as it is there already, how.
        let mut first_recent = None;
        let mut step = match self.client.send(&request, Priority::Interactive).await {
            Ok(reply) => {
                let step = match reply.get::<EmailChanges>(changes, "Email/changes") {
                    Ok(changes) => {
                        let pieces = self
                            .pieces(
                                &session,
                                &reply,
                                &changes,
                                details,
                                detail_of_updates(state),
                            )
                            .await?;
                        Step {
                            changes,
                            pieces,
                            mailboxes: None,
                            recent: None,
                        }
                    }
                    Err(e) if e.is("cannotCalculateChanges") => {
                        // Some servers cannot divide the changes and give up if there are too many.
                        // All at once may still work.
                        match self
                            .ask::<EmailChanges>(&session, "Email/changes", since(false))
                            .await?
                        {
                            Ok(changes) => Step::undescribed(changes),
                            Err(e) if e.state_expired() => return Err(expired()),
                            Err(e) => return Err(e.into()),
                        }
                    }
                    Err(e) if e.state_expired() => return Err(expired()),
                    Err(e) => return Err(e.into()),
                };
                first_recent = recent.and_then(|call| reply.get(call, "Email/query").ok());
                Step {
                    mailboxes: mailboxes.map(|call| reply.get(call, "Mailbox/changes")),
                    ..step
                }
            }
            // A message on which the server fails takes the whole answer with it.
            Err(f) if f.smaller_may_work && combined => {
                match self
                    .ask::<EmailChanges>(&session, "Email/changes", since(true))
                    .await?
                {
                    Ok(changes) => Step::undescribed(changes),
                    Err(e) if e.state_expired() => return Err(expired()),
                    Err(e) => return Err(e.into()),
                }
            }
            Err(f) => return Err(f.error),
        };
        if with_mailboxes && step.mailboxes.is_none() {
            step.mailboxes = Some(self.ask(&session, "Mailbox/changes", since_mailbox).await?);
        }
        if also == Also::Recent && step.changes.new_state != state.email {
            let query = ask_for_recent(state);
            let first = match first_recent {
                Some(found) => Ok(found),
                None => self.ask(&session, "Email/query", query.clone()).await?,
            };
            step.recent = self.whole_list(&session, &query, first, None).await?;
        }
        Ok(step)
    }

    /// The descriptions that came along with the changes, and what is left to ask for.
    async fn pieces(
        &self,
        session: &Arc<Session>,
        reply: &Reply,
        changes: &EmailChanges,
        calls: Option<(Call, Call)>,
        detail: Detail,
    ) -> Result<Vec<Piece>> {
        let Some((created, updated)) = calls else {
            return Ok(undescribed(changes));
        };
        let read = |call: Call, ids: &[String]| {
            if ids.is_empty() {
                Ok(Emails::default())
            } else {
                Emails::read(reply, call)
            }
        };
        let mut pieces = Vec::new();
        let mut left = |ids: Vec<String>, piece: fn(Vec<String>) -> Piece| {
            pieces.extend(ids.chunks(STEP).map(|ids| piece(ids.to_vec())));
        };
        let mut described = (Vec::new(), Vec::new());
        match read(created, &changes.created.0) {
            Ok(mut emails) => {
                left(emails.missing(&changes.created.0), Piece::Created);
                self.complete(session, &mut emails.found, Priority::Interactive)
                    .await?;
                described.0 = emails.found;
            }
            Err(_) => left(changes.created.0.clone(), Piece::Created),
        }
        match read(updated, &changes.updated.0) {
            Ok(mut emails) => {
                left(emails.missing(&changes.updated.0), Piece::Updated);
                if detail == Detail::Full {
                    self.complete(session, &mut emails.found, Priority::Interactive)
                        .await?;
                }
                described.1 = emails.found;
            }
            Err(_) => left(changes.updated.0.clone(), Piece::Updated),
        }
        let (created, updated) = described;
        if !created.is_empty() || !updated.is_empty() {
            pieces.push(Piece::Described {
                created,
                updated,
                detail,
            });
        }
        Ok(pieces)
    }

    /// Asks a single question. The outer result is about the request, the inner one about the
    /// question.
    pub(crate) async fn ask<T: DeserializeOwned>(
        &self,
        session: &Arc<Session>,
        method: &'static str,
        arguments: Value,
    ) -> Result<Result<T, MethodError>> {
        let mut request = Request::new(session.clone());
        let call = request.call(method, arguments);
        let reply = self.client.send(&request, Priority::Interactive).await?;
        Ok(reply.get(call, method))
    }

    /// Takes over what has happened to the mailboxes, and introduces new ones. Returns whether the
    /// state has changed.
    async fn follow_mailboxes(
        &self,
        changes: Result<MailboxChanges, MethodError>,
        scope: &SyncScope,
        unknown: Vec<String>,
        state: &mut State,
        out: &mut Vec<RemoteChange>,
    ) -> Result<bool> {
        let created = match changes {
            Ok(changes) if !changes.is_of_interest() && unknown.is_empty() => {
                let is_new = state.mailbox != changes.new_state;
                state.mailbox = changes.new_state;
                return Ok(is_new);
            }
            Ok(changes) => changes.created.0,
            Err(e) if start_over(&e) => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        let mailboxes = self.fetch_mailboxes().await?;
        let read_only = self.client.session().await?.read_only;
        introduce(&mailboxes, unknown, &created, scope, state, read_only, out);
        Ok(true)
    }

    /// Whether anything has happened since a state, without asking what.
    pub(crate) async fn has_changed(
        &self,
        scope: &SyncScope,
        state: Option<&SyncState>,
    ) -> Result<bool> {
        let session = self.client.session().await?;
        let Some(before) = state.and_then(|s| State::read(s, &session.account).ok()) else {
            return Ok(true);
        };
        let mut state = before.clone();
        if !state
            .adjust(scope, now(), self.told.get().as_deref())
            .is_empty()
            || state != before
        {
            return Ok(true);
        }
        let (email, mailbox) = self.current_states().await?;
        Ok(email != state.email || mailbox.is_some_and(|s| s != state.mailbox))
    }

    /// The states of messages and mailboxes. The second is `None` if the server does not tell, and
    /// then the first has to do.
    pub(crate) async fn current_states(&self) -> Result<(String, Option<String>)> {
        let mut request = Request::new(self.client.session().await?);
        let nothing = json!({ "ids": [], "properties": ["id"] });
        let email = request.call("Email/get", nothing.clone());
        let mailbox = request
            .has_room()
            .then(|| request.call("Mailbox/get", nothing));
        let reply = self.client.send(&request, Priority::Interactive).await?;
        let current: Current = reply.get(email, "Email/get").map_err(Error::from)?;
        let mailbox = mailbox.and_then(|call| reply.get::<Current>(call, "Mailbox/get").ok());
        Ok((current.state, mailbox.map(|c| c.state)))
    }
}

/// Everything about these changes is left to ask.
fn undescribed(changes: &EmailChanges) -> Vec<Piece> {
    let created = changes
        .created
        .0
        .chunks(STEP)
        .map(|ids| Piece::Created(ids.to_vec()));
    let updated = changes
        .updated
        .0
        .chunks(STEP)
        .map(|ids| Piece::Updated(ids.to_vec()));
    created.chain(updated).collect()
}

/// Compares the mailboxes that exist with those we know. `unknown` are those of which the engine
/// has told us, `created` those that came into being after the last sync. Returns whether the state
/// has changed.
fn introduce(
    mailboxes: &Mailboxes,
    unknown: Vec<String>,
    created: &[String],
    scope: &SyncScope,
    state: &mut State,
    read_only: bool,
    out: &mut Vec<RemoteChange>,
) -> bool {
    let before = (
        state.mailbox.clone(),
        state.wanted.len(),
        state.off.len(),
        state.passes.len(),
    );
    state.mailbox.clone_from(&mailboxes.state);
    let exists = |id: &String| mailboxes.get(id).is_some();
    state.wanted.retain(exists);
    state.off.retain(exists);
    state.announced.retain(|(id, _)| exists(id));

    // Whatever is in a new mailbox has got there since the last sync and is reported. An old one
    // has to be read.
    let (new, old): (Vec<String>, Vec<String>) = unknown
        .into_iter()
        .filter(exists)
        .partition(|id| created.contains(id));
    state.wanted.extend(new);
    if !old.is_empty() {
        state.fill(old);
    }
    let known: HashSet<&str> = state
        .wanted
        .iter()
        .chain(&state.off)
        .map(String::as_str)
        .collect();
    let strange: Vec<_> = mailboxes
        .all
        .iter()
        .filter(|m| !known.contains(m.id.as_str()))
        .collect();
    let named: HashSet<&str> = scope.mailboxes.iter().map(String::as_str).collect();
    let unheard_of: Vec<_> = strange
        .iter()
        .copied()
        .filter(|m| !named.contains(m.id.as_str()))
        .collect();
    state
        .announced
        .extend(unheard_of.iter().map(|m| (m.id.clone(), now())));
    state
        .wanted
        .extend(strange.into_iter().map(|m| m.id.clone()));
    out.extend(
        mailboxes
            .describe(unheard_of, read_only)
            .into_iter()
            .map(|m| RemoteChange::Mailbox(Box::new(m))),
    );
    before
        != (
            state.mailbox.clone(),
            state.wanted.len(),
            state.off.len(),
            state.passes.len(),
        )
}

pub(crate) fn count(counter: &mut u32, n: usize) {
    *counter = counter.saturating_add(u32::try_from(n).unwrap_or(u32::MAX));
}

/// Turns messages that were created or updated into changes. `detail` is what is known about the
/// updated ones.
fn take_over(
    state: &mut State,
    changes: &EmailChanges,
    created: Vec<Email>,
    updated: Vec<Email>,
    detail: Detail,
    out: &mut Vec<RemoteChange>,
    report: &mut SyncReport,
) {
    let gone: HashSet<&String> = changes.destroyed.0.iter().collect();
    let floor = state.floor;
    let is_old = |e: &Email| floor.is_some_and(|floor| e.received_at.is_some_and(|t| t < floor));
    let mut additions = Vec::new();
    let mut updates = Vec::new();
    let is_new =
        std::iter::repeat_n(true, created.len()).chain(std::iter::repeat_n(false, updated.len()));
    for (email, is_new) in created.into_iter().chain(updated).zip(is_new) {
        if gone.contains(&email.id) {
            continue;
        }
        if email.keywords.deleted {
            state.hidden = true;
            count(&mut report.removed, usize::from(!is_new));
            out.push(RemoteChange::Remove(RemoteRef::Id(email.id)));
            continue;
        }
        let is_kept = state.wants(&email.mailboxes) && !is_old(&email);
        count(&mut report.added, usize::from(is_new && is_kept));
        count(&mut report.updated, usize::from(!is_new));
        if is_kept && (is_new || detail == Detail::Full) {
            additions.push(email);
        } else {
            // Also for mail that is not kept here. The store ignores what it does not know, but it
            // can know it: from a search, or because the message was in another mailbox before.
            updates.push(email);
        }
    }
    out.extend(introduce_labels(additions.iter().chain(&updates)));
    out.extend(
        additions
            .into_iter()
            .map(|e| RemoteChange::Upsert(Box::new(e.into_message()))),
    );
    out.extend(updates.into_iter().map(|e| RemoteChange::Update {
        mailboxes: Some(e.places()),
        flags: Some(e.keywords.remote_flags()),
        r#ref: RemoteRef::Id(e.id),
    }));
}
