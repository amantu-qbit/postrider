//! Changes to messages.
//!
//! Every change is a patch that names one mailbox or keyword at a time, so it does not undo what
//! somebody else changes meanwhile, and it can be repeated without harm.

use crate::email::MUTABLE;
use crate::errors::{MethodError, SetError};
use crate::fetch::{Detail, Emails, ids_of};
use crate::keywords;
use crate::provider::JmapProvider;
use crate::session::Session;
use crate::set::{PAUSES, SetResult};
use crate::sync::{COMBINE, QueryResult};
use crate::wire::{Request, object};
use pr_types::{
    Error, ErrorKind, Flags, MailboxRole, OpOutcome, Priority, RemoteRef, Result, Timestamp,
};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;

/// Messages changed with one call.
const STEP: usize = 500;
/// Room for everything in a request that is not about a single message.
const OVERHEAD: usize = 4096;
/// How often emptying a mailbox gives way to somebody who changes mail at the same time.
const MAX_CONFLICTS: usize = 20;
/// How often drafts are looked at before they are deleted, if other things change meanwhile.
const LOOKS: usize = 4;
/// How often to look again after a list in which there was nothing but messages that do not exist.
const MAX_LOOKS: usize = 5;

/// What to change about each of some messages.
#[derive(Debug, Clone, Default)]
pub(crate) struct Patch {
    add: Vec<Place>,
    remove: Vec<Place>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    Mailbox(String),
    Keyword(String),
}

impl Place {
    fn of(remote_id: &str) -> Self {
        match keywords::of_label(remote_id) {
            Some(keyword) => Self::Keyword(keyword),
            None => Self::Mailbox(remote_id.to_owned()),
        }
    }

    /// Where it is within a message, as a JSON pointer without the first slash (RFC 8620, 5.3).
    fn pointer(&self) -> String {
        let (property, key) = match self {
            Self::Mailbox(id) => ("mailboxIds", id),
            Self::Keyword(keyword) => ("keywords", keyword),
        };
        format!("{property}/{}", key.replace('~', "~0").replace('/', "~1"))
    }
}

impl Patch {
    pub fn flags(add: Flags, remove: Flags) -> Self {
        Self {
            add: keywords::to_set(add).map(Place::Keyword).collect(),
            remove: keywords::to_clear(remove).map(Place::Keyword).collect(),
        }
    }

    /// By `remote_id`, keyword labels included.
    pub fn places(add: &[String], remove: &[String]) -> Self {
        let places = |ids: &[String]| ids.iter().map(|id| Place::of(id)).collect();
        Self {
            add: places(add),
            remove: places(remove),
        }
    }

    fn is_empty(&self) -> bool {
        self.add.is_empty() && self.remove.is_empty()
    }

    fn to_json(&self) -> Value {
        // What is added last wins, for a place that is in both.
        let remove = self.remove.iter().map(|p| (p.pointer(), Value::Null));
        object(remove.chain(self.add.iter().map(|p| (p.pointer(), Value::Bool(true)))))
    }

    fn mailboxes(places: &[Place]) -> impl Iterator<Item = &String> {
        places.iter().filter_map(|p| match p {
            Place::Mailbox(id) => Some(id),
            Place::Keyword(_) => None,
        })
    }
}

/// What to do with each of some messages.
enum Change<'a> {
    Update(&'a Patch),
    Destroy,
}

impl Change<'_> {
    fn arguments(&self, ids: &[String]) -> Value {
        match self {
            Self::Update(patch) => {
                let patch = patch.to_json();
                json!({ "update": object(ids.iter().map(|id| (id.as_str(), patch.clone()))) })
            }
            Self::Destroy => json!({ "destroy": ids }),
        }
    }

    /// Bytes per message in a request, without its id.
    fn size(&self) -> usize {
        match self {
            Self::Update(patch) => patch.to_json().to_string().len().saturating_add(8),
            Self::Destroy => 4,
        }
    }
}

/// What became of each message.
#[derive(Default)]
struct Tally {
    done: usize,
    missing: Vec<String>,
    /// The mailboxes it would be in were not accepted.
    homeless: Vec<(String, SetError)>,
    /// Refused for a reason that may pass, see [`SetError::may_pass`].
    contested: Vec<(String, SetError)>,
    failed: Vec<(String, Error)>,
    /// A request failed as a whole.
    hopeless: bool,
}

impl Tally {
    fn nothing_changed(&self) -> bool {
        self.done == 0
    }

    fn outcome(self) -> OpOutcome {
        OpOutcome {
            missing: self.missing.into_iter().map(RemoteRef::Id).collect(),
            failed: self
                .failed
                .into_iter()
                .map(|(id, e)| (RemoteRef::Id(id), e))
                .collect(),
            ..OpOutcome::default()
        }
    }
}

impl JmapProvider {
    pub(crate) async fn update_messages(
        &self,
        refs: &[RemoteRef],
        patch: Patch,
    ) -> Result<OpOutcome> {
        if patch.is_empty() {
            return Ok(OpOutcome::default());
        }
        let ids = ids_of(refs);
        let session = self.client.session().await?;
        let mut tally = self
            .change_each(&session, &ids, &Change::Update(&patch))
            .await?;
        if !tally.homeless.is_empty() {
            self.find_homes(&session, &patch, &mut tally).await?;
        }
        Ok(tally.outcome())
    }

    pub(crate) async fn delete_messages(&self, refs: &[RemoteRef]) -> Result<OpOutcome> {
        let session = self.client.session().await?;
        Ok(self
            .change_each(&session, &ids_of(refs), &Change::Destroy)
            .await?
            .outcome())
    }

    /// Deletes those that are still in this mailbox, and still marked as drafts if `drafts`. The others are in `failed`
    /// with `Conflict`: a message cannot change under its id, but a draft that somebody has sent or filed keeps it.
    pub(crate) async fn delete_unchanged(
        &self,
        refs: &[RemoteRef],
        mailbox: &str,
        drafts: bool,
    ) -> Result<OpOutcome> {
        let limits = &self.client.session().await?.limits;
        let step = limits.objects_in_get.min(limits.objects_in_set).min(STEP);
        let mut out = OpOutcome::default();
        let (mut any, mut problem) = (false, None);
        for ids in ids_of(refs).chunks(step.max(1)) {
            let mut open = ids.to_vec();
            if problem.is_none() {
                problem = self
                    .try_to_delete(&mut open, mailbox, drafts, &mut out)
                    .await
                    .err();
                any |= open.len() < ids.len();
            }
            if let Some(e) = &problem {
                let left = open.into_iter().map(|id| (RemoteRef::Id(id), e.clone()));
                out.failed.extend(left);
            }
        }
        match problem {
            Some(e) if !any => Err(e),
            _ => Ok(out),
        }
    }

    /// Takes those out of `open` of which it is known what became of them.
    ///
    /// Whether they are still what they were is known only for a moment. So the server is told to do nothing if anything
    /// has changed since we looked, and then we look again.
    async fn try_to_delete(
        &self,
        open: &mut Vec<String>,
        mailbox: &str,
        drafts: bool,
        out: &mut OpOutcome,
    ) -> Result<()> {
        let session = self.client.session().await?;
        for _ in 0..LOOKS {
            if open.is_empty() {
                return Ok(());
            }
            let now = self
                .fetch_emails(open, Detail::Mutable, Priority::Interactive)
                .await?;
            open.retain(|id| {
                let r = || RemoteRef::Id(id.clone());
                if now.not_found.contains(id) {
                    out.missing.push(r());
                    return false;
                }
                let Some(email) = now.found.iter().find(|e| e.id == *id) else {
                    let e = "The mail server does not say what a message is";
                    out.failed.push((r(), Error::protocol(e)));
                    return false;
                };
                let is_here = email.mailboxes.iter().any(|m| m == mailbox);
                let stays = !is_here || drafts && !email.keywords.flags.contains(Flags::DRAFT);
                if stays {
                    let e = "The draft was changed at the same time";
                    out.failed.push((r(), Error::conflict(e)));
                }
                !stays
            });
            if open.is_empty() {
                return Ok(());
            }
            let mut states = now.states.into_iter().filter(|s| !s.is_empty());
            let (state, None) = (states.next(), states.next()) else {
                // Something has changed while we looked.
                continue;
            };
            let mut deletion = json!({ "destroy": open });
            if let (Some(state), Value::Object(members)) = (state, &mut deletion) {
                members.insert("ifInState".into(), state.into());
            }
            match self
                .ask::<SetResult>(&session, "Email/set", deletion)
                .await?
            {
                Err(e) if e.is("stateMismatch") => {}
                Err(e) => return Err(explained(e)),
                Ok(result) => {
                    let mut tally = Tally::default();
                    sort_out(result, open, &Change::Destroy, &mut tally);
                    let contested = std::mem::take(&mut tally.contested);
                    *open = contested.into_iter().map(|(id, _)| id).collect();
                    let done = tally.outcome();
                    out.missing.extend(done.missing);
                    out.failed.extend(done.failed);
                }
            }
        }
        if open.is_empty() {
            return Ok(());
        }
        // They are still what was meant, only something else happens all the time. The store asks again.
        Err(Error::network(
            "Too much is happening in the mailbox to delete the draft now",
        ))
    }

    /// Fails only if nothing was changed.
    async fn change_each(
        &self,
        session: &Arc<Session>,
        ids: &[String],
        change: &Change<'_>,
    ) -> Result<Tally> {
        let mut tally = Tally::default();
        self.try_to_change(session, ids, change, &mut tally).await;
        for pause in PAUSES {
            if tally.contested.is_empty() {
                break;
            }
            let ids: Vec<String> = std::mem::take(&mut tally.contested)
                .into_iter()
                .map(|(id, _)| id)
                .collect();
            tokio::time::sleep(pause).await;
            self.try_to_change(session, &ids, change, &mut tally).await;
        }
        let contested = std::mem::take(&mut tally.contested);
        tally
            .failed
            .extend(contested.into_iter().map(|(id, e)| (id, e.into())));
        if tally.nothing_changed()
            && tally.missing.is_empty()
            && tally.homeless.is_empty()
            && let Some((_, first)) = tally.failed.first()
            && tally.failed.iter().all(|(_, e)| e.kind == first.kind)
            && (first.is_transient() || tally.hopeless)
        {
            return Err(first.clone());
        }
        Ok(tally)
    }

    /// Changes each message once, and notes what became of it.
    async fn try_to_change(
        &self,
        session: &Arc<Session>,
        ids: &[String],
        change: &Change<'_>,
        tally: &mut Tally,
    ) {
        let step = session.limits.objects_in_set.min(STEP);
        let room = session.limits.request_size.saturating_sub(OVERHEAD);
        let size = change.size();
        let size = |ids: &[String]| {
            ids.iter()
                .map(|id| id.len().saturating_add(size))
                .fold(0, usize::saturating_add)
        };
        // Half of what may fit, because this is an estimate.
        let mut left: Vec<&[String]> = ids.chunks(step).rev().collect();
        while !left.is_empty() {
            let mut request = Request::new(session.clone());
            let mut calls = Vec::new();
            let mut used = 0_usize;
            while let Some(ids) = left.pop_if(|_| request.has_room()) {
                if ids.len() > 1 && size(ids) > room / 2 {
                    let (first, second) = ids.split_at(ids.len().div_ceil(2));
                    left.extend([second, first]);
                    continue;
                }
                used = used.saturating_add(size(ids));
                if used > room / 2 && !calls.is_empty() {
                    left.push(ids);
                    break;
                }
                calls.push((request.call("Email/set", change.arguments(ids)), ids));
            }
            let reply = match self.client.send(&request, Priority::Interactive).await {
                Ok(reply) => reply,
                Err(f) => {
                    let rest = calls
                        .iter()
                        .map(|(_, ids)| *ids)
                        .chain(left.iter().rev().copied())
                        .flatten();
                    tally
                        .failed
                        .extend(rest.map(|id| (id.clone(), f.error.clone())));
                    tally.hopeless = true;
                    return;
                }
            };
            for (call, ids) in calls.into_iter().rev() {
                match reply.get::<SetResult>(call, "Email/set") {
                    Ok(result) => sort_out(result, ids, change, tally),
                    Err(e) if e.is("requestTooLarge") && ids.len() > 1 => {
                        let (first, second) = ids.split_at(ids.len().div_ceil(2));
                        left.extend([second, first]);
                    }
                    Err(e) => tally
                        .failed
                        .extend(ids.iter().map(|id| (id.clone(), explained(e.clone())))),
                }
            }
        }
    }

    /// For messages whose mailboxes were not accepted: the one to add does not exist any more, or
    /// none would be left. A message has to be in at least one (RFC 8621, 4), so the latter go to
    /// the archive, which is what taking the last label away means everywhere else.
    async fn find_homes(
        &self,
        session: &Arc<Session>,
        patch: &Patch,
        tally: &mut Tally,
    ) -> Result<()> {
        let homeless = std::mem::take(&mut tally.homeless);
        let ids: Vec<String> = homeless.iter().map(|(id, _)| id.clone()).collect();
        let mailboxes = match self.fetch_mailboxes().await {
            Ok(mailboxes) => mailboxes,
            Err(e) if tally.nothing_changed() => return Err(e),
            Err(e) => {
                tally
                    .failed
                    .extend(ids.into_iter().map(|id| (id, e.clone())));
                return Ok(());
            }
        };
        if Patch::mailboxes(&patch.add).any(|id| mailboxes.get(id).is_none()) {
            let gone = Error::not_found("The folder does not exist on the mail server any more");
            if tally.nothing_changed() {
                return Err(gone);
            }
            tally
                .failed
                .extend(ids.into_iter().map(|id| (id, gone.clone())));
            return Ok(());
        }
        let removed: HashSet<&String> = Patch::mailboxes(&patch.remove).collect();
        let adds_none = Patch::mailboxes(&patch.add).next().is_none();
        let archive = mailboxes
            .role(MailboxRole::Archive)
            .map(|m| m.id.clone())
            .filter(|id| adds_none && !removed.contains(id));
        let current = self
            .fetch_emails(&ids, Detail::Mutable, Priority::Interactive)
            .await
            .unwrap_or_default();
        let last: HashSet<&String> = current
            .found
            .iter()
            .filter(|e| !e.mailboxes.is_empty() && e.mailboxes.iter().all(|m| removed.contains(m)))
            .map(|e| &e.id)
            .collect();
        let (last, other): (Vec<_>, Vec<_>) =
            homeless.into_iter().partition(|(id, _)| last.contains(id));
        tally
            .failed
            .extend(other.into_iter().map(|(id, e)| (id, e.into())));
        let Some(archive) = archive else {
            let nowhere = Error::invalid("A message has to stay in at least one folder");
            tally
                .failed
                .extend(last.into_iter().map(|(id, _)| (id, nowhere.clone())));
            return Ok(());
        };
        let ids: Vec<String> = last.into_iter().map(|(id, _)| id).collect();
        let mut patch = patch.clone();
        patch.add.push(Place::Mailbox(archive));
        let result = self
            .change_each(session, &ids, &Change::Update(&patch))
            .await;
        match result {
            Ok(more) => {
                tally.done = tally.done.saturating_add(more.done);
                tally.missing.extend(more.missing);
                tally.failed.extend(more.failed);
                tally
                    .failed
                    .extend(more.homeless.into_iter().map(|(id, e)| (id, e.into())));
                Ok(())
            }
            Err(e) if tally.nothing_changed() => Err(e),
            Err(e) => {
                tally
                    .failed
                    .extend(ids.into_iter().map(|id| (id, e.clone())));
                Ok(())
            }
        }
    }

    /// Deletes what is in a mailbox and was received up to a time, inclusive. Mail that is in
    /// another one as well only leaves this one.
    ///
    /// Whether it is, is known only for a moment: somebody may be taking a message out of the trash
    /// just now. So the server is told to do nothing if anything has changed since we looked, and
    /// then we look again.
    pub(crate) async fn empty_mailbox(
        &self,
        mailbox: &str,
        received_until: Timestamp,
    ) -> Result<OpOutcome> {
        let session = self.client.session().await?;
        let step = STEP
            .min(session.limits.objects_in_get)
            .min(session.limits.objects_in_set);
        let mut tally = Tally::default();
        let mut conflicts = 0_usize;
        let mut due: Option<(Vec<String>, Vec<String>, String)> = None;
        // Messages the server says are gone. If it lists them again, this would never end.
        let mut gone: HashSet<String> = HashSet::new();
        let mut looks_left = MAX_LOOKS;
        let mut pauses = PAUSES.into_iter();
        loop {
            let mut request = Request::new(session.clone());
            let deletion = due.take().map(|(only_here, elsewhere, state)| {
                let leave = Patch::places(&[], &[mailbox.to_owned()]).to_json();
                let call = request.call(
                    "Email/set",
                    json!({
                        "ifInState": state,
                        "destroy": only_here,
                        "update": object(elsewhere.iter().map(|id| (id.as_str(), leave.clone()))),
                    }),
                );
                (call, only_here, elsewhere)
            });
            // Those that the server will not delete stay at the beginning of the list.
            let refused = tally.failed.len();
            let query = json!({
                "filter": {
                    "inMailbox": mailbox,
                    "before": crate::dates::format(received_until.saturating_add(1)),
                },
                "sort": crate::sync::newest_first(),
                "position": refused,
                "limit": step,
            });
            let combined = session.limits.calls >= COMBINE;
            let look = combined.then(|| {
                let found = request.call("Email/query", query.clone());
                let described =
                    Detail::Mutable.of_result(&mut request, found, "Email/query", "/ids");
                (found, described)
            });
            let reply = if request.is_empty() {
                None
            } else {
                Some(self.client.send(&request, Priority::Interactive).await?)
            };
            if let (Some((call, only_here, elsewhere)), Some(reply)) = (deletion, &reply) {
                match reply.get::<SetResult>(call, "Email/set") {
                    Ok(mut result) => {
                        let left = std::mem::take(&mut result.not_updated);
                        result.not_destroyed.extend(left);
                        result.not_destroyed.retain(|_, e| !e.is("notFound"));
                        gone = only_here.into_iter().chain(elsewhere).collect();
                        gone.retain(|id| !result.not_destroyed.contains_key(id));
                        if !gone.is_empty() {
                            tally.done = tally.done.saturating_add(gone.len());
                            pauses = PAUSES.into_iter();
                        }
                        if result.may_pass()
                            && let Some(pause) = pauses.next()
                        {
                            // They may not even be in here any more, so look again.
                            tokio::time::sleep(pause).await;
                            continue;
                        }
                        tally.failed.extend(
                            result
                                .not_destroyed
                                .into_iter()
                                .map(|(id, e)| (id, e.into())),
                        );
                    }
                    Err(e) if e.is("stateMismatch") => {
                        gone.clear();
                        conflicts = conflicts.saturating_add(1);
                        if conflicts > MAX_CONFLICTS {
                            return Err(Error::network(
                                "Too much is happening in the mailbox to empty the folder now",
                            ));
                        }
                    }
                    Err(e) => return Err(explained(e)),
                }
                if tally.failed.len() > refused {
                    // The list was read with too small an offset.
                    continue;
                }
            }
            let emails = match (look, &reply) {
                (Some((found, described)), Some(reply)) => {
                    reply
                        .get::<QueryResult>(found, "Email/query")
                        .map_err(no_such_folder)?;
                    Emails::read(reply, described).map_err(Error::from)?
                }
                _ => {
                    let found: QueryResult = self
                        .ask(&session, "Email/query", query)
                        .await?
                        .map_err(no_such_folder)?;
                    let mut request = Request::new(session.clone());
                    let call = request.call(
                        "Email/get",
                        json!({ "ids": found.ids.0, "properties": MUTABLE }),
                    );
                    let reply = self.client.send(&request, Priority::Interactive).await?;
                    Emails::read(&reply, call).map_err(Error::from)?
                }
            };
            if emails.found.is_empty() {
                // Between the two questions, messages can get another id: when a new one joins two
                // conversations (RFC 8621, 3). Then they are still in here.
                if emails.not_found.is_empty() || looks_left == 0 {
                    return Ok(tally.outcome());
                }
                looks_left = looks_left.saturating_sub(1);
                continue;
            }
            let (only_here, elsewhere): (Vec<_>, Vec<_>) = emails
                .found
                .into_iter()
                // Whatever the server says: a message that is not in here is none of our business.
                .filter(|e| e.mailboxes.iter().any(|m| m == mailbox))
                .partition(|e| e.mailboxes.len() == 1);
            let ids = |emails: Vec<crate::email::Email>| {
                emails.into_iter().map(|e| e.id).collect::<Vec<_>>()
            };
            let nothing_new = only_here
                .iter()
                .chain(&elsewhere)
                .all(|e| gone.contains(&e.id));
            if nothing_new {
                return Err(Error::protocol(
                    "The mail server lists messages that are not in the folder any more",
                ));
            }
            let state = emails.states.into_iter().next().unwrap_or_default();
            due = Some((ids(only_here), ids(elsewhere), state));
        }
    }
}

/// Assigns to each message what the server says about it.
fn sort_out(mut result: SetResult, ids: &[String], change: &Change<'_>, tally: &mut Tally) {
    let destroyed: HashSet<String> = std::mem::take(&mut result.destroyed).into_iter().collect();
    for id in ids {
        let (done, refused) = match change {
            Change::Update(_) => (
                result.updated.contains_key(id),
                result.not_updated.remove(id),
            ),
            Change::Destroy => (destroyed.contains(id), result.not_destroyed.remove(id)),
        };
        match refused {
            Some(e) if e.is("notFound") => tally.missing.push(id.clone()),
            Some(e) if e.concerns("mailboxIds") => tally.homeless.push((id.clone(), e)),
            Some(e) if e.may_pass() => tally.contested.push((id.clone(), e)),
            Some(e) => tally.failed.push((id.clone(), e.into())),
            None if done => tally.done = tally.done.saturating_add(1),
            None => {
                let e = Error::protocol("The mail server did not say what became of a message");
                tally.failed.push((id.clone(), e));
            }
        }
    }
}

/// An error about a whole call.
fn explained(e: MethodError) -> Error {
    if e.is("serverPartialFail") {
        // Some of it was done. Doing it again does the rest.
        return Error::network("The mail server was interrupted while it made a change");
    }
    e.into()
}

/// Servers have different names for a query about a mailbox that does not exist.
fn no_such_folder(e: MethodError) -> Error {
    let error = Error::from(e);
    match error.kind {
        ErrorKind::Invalid | ErrorKind::Unsupported | ErrorKind::NotFound => {
            Error::not_found("The folder does not exist on the mail server any more")
        }
        _ => error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches() {
        let p = Patch::flags(Flags::SEEN | Flags::JUNK, Flags::NOT_JUNK | Flags::DELETED);
        assert_eq!(
            p.to_json(),
            json!({ "keywords/$seen": true, "keywords/$junk": true, "keywords/$notjunk": null,
                    "keywords/nonjunk": null, "keywords/notjunk": null })
        );
        let p = Patch::places(
            &["P1".into(), "kw:a/b~c".into()],
            &["P2".into(), "P1".into()],
        );
        assert_eq!(
            p.to_json(),
            json!({ "mailboxIds/P1": true, "mailboxIds/P2": null, "keywords/a~1b~0c": true })
        );
        assert!(Patch::flags(Flags::DELETED, Flags::empty()).is_empty());
    }

    #[test]
    fn every_message_gets_an_answer() {
        let result: SetResult = serde_json::from_str(
            r#"{"updated":{"a":null},"notUpdated":{"b":{"type":"notFound"},"c":{"type":"invalidProperties","properties":["mailboxIds"]},
                "d":{"type":"tooManyKeywords"},"f":{"type":"forbidden"}}}"#,
        )
        .unwrap();
        let mut tally = Tally::default();
        let ids = ["a", "b", "c", "d", "e", "f"].map(str::to_owned);
        sort_out(result, &ids, &Change::Update(&Patch::default()), &mut tally);
        assert_eq!(
            (tally.done, tally.missing.as_slice()),
            (1, &["b".to_owned()][..])
        );
        assert_eq!(
            (tally.homeless[0].0.as_str(), tally.contested[0].0.as_str()),
            ("c", "f")
        );
        let kinds: Vec<_> = tally
            .failed
            .iter()
            .map(|(id, e)| (id.as_str(), e.kind))
            .collect();
        assert_eq!(kinds, [("d", ErrorKind::Quota), ("e", ErrorKind::Protocol)]);
    }
}
