//! Changes to messages that exist.
//!
//! Every change is a request of its own, twenty of which go together. All of them name the state
//! that is wanted, so that they can be repeated when the answer was lost. Moving is the exception,
//! which is why it is looked first where the message is.

use crate::GraphProvider;
use crate::api::{Answer, Call, Item, Lane, Path, Refusal, concerns_account, quote};
use crate::labels;
use crate::message::id_of;
use crate::model::{Message, Page};
use pr_types::{
    Error, ErrorKind, Flags, MailboxKind, MailboxRole, OpOutcome, RemoteOp, RemoteRef, Result,
    Timestamp,
};
use reqwest::Method;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::PoisonError;
use std::sync::atomic::{AtomicBool, Ordering};

const LIMIT: usize = 16 << 20;
const BATCH: usize = 20;
/// So often a change is tried when somebody else changes the same message at the same time.
const ROUNDS: usize = 4;
/// Messages to delete at a time when a folder is emptied.
const SWEEP: usize = 200;
/// Drafts to remember that may be deleted halfway.
const MAX_LEAVING: usize = 1000;
const CANNOT: &str = "ErrorCannotDeleteObject";
/// What Outlook shows for a message that was answered or forwarded.
const ICON: &str = "Integer 0x1080";

/// What the service has refused. It is not asked for that again while the account is connected.
#[derive(Debug, Default)]
pub(crate) struct Refused {
    /// Noting that a message was answered.
    verb: AtomicBool,
    /// Forgetting that the sender wants a receipt.
    receipts: AtomicBool,
    /// Changes that depend on the version of a message.
    versions: AtomicBool,
    /// Deletion without a detour.
    purge: AtomicBool,
    /// Messages from other programs that are no drafts.
    pub(crate) imports: AtomicBool,
}

pub(crate) fn is(flag: &AtomicBool) -> bool {
    flag.load(Ordering::Relaxed)
}
pub(crate) fn remember(flag: &AtomicBool) {
    flag.store(true, Ordering::Relaxed);
}

fn message(id: &str) -> Path {
    Path::new("/me/messages").id(id)
}

/// Messages of one operation, with their addresses.
struct Work {
    /// Those that are still to be dealt with.
    open: Vec<(RemoteRef, String)>,
    total: usize,
    outcome: OpOutcome,
}

impl Work {
    fn new(refs: Vec<RemoteRef>) -> Self {
        let mut work = Self {
            open: Vec::new(),
            total: refs.len(),
            outcome: OpOutcome::default(),
        };
        for r in refs {
            match id_of(&r).map(str::to_owned) {
                Ok(id) => work.open.push((r, id)),
                Err(e) => work.outcome.failed.push((r, e)),
            }
        }
        work
    }

    fn items(&self, make: impl Fn(&str) -> Result<Item>) -> Result<Vec<Item>> {
        self.open.iter().map(|(_, id)| make(id)).collect()
    }

    /// Goes through the answers to one request for each open message. `keep` says for a refusal
    /// whether to go on with that message.
    fn settle(
        &mut self,
        answers: Vec<Result<Answer, Refusal>>,
        mut done: impl FnMut(&RemoteRef, &str, Answer, &mut OpOutcome) -> Result<()>,
        mut keep: impl FnMut(&Refusal) -> bool,
    ) {
        for ((r, id), answer) in std::mem::take(&mut self.open).into_iter().zip(answers) {
            match answer {
                Ok(answer) => {
                    if let Err(e) = done(&r, &id, answer, &mut self.outcome) {
                        self.outcome.failed.push((r, e));
                    }
                }
                Err(refusal) if keep(&refusal) => self.open.push((r, id)),
                Err(Refusal::Problem(p)) if p.is_gone() => self.outcome.missing.push(r),
                Err(refusal) => self.outcome.failed.push((r, refusal.into())),
            }
        }
    }

    /// If nothing worked for a reason that has nothing to do with the messages, the operation has
    /// failed as a whole.
    fn finish(self) -> Result<OpOutcome> {
        match self.outcome.failed.first() {
            Some((_, e)) if self.outcome.failed.len() == self.total && concerns_account(e) => {
                Err(e.clone())
            }
            _ => Ok(self.outcome),
        }
    }
}

impl GraphProvider {
    pub(crate) async fn carry_out(&self, op: RemoteOp<'_>, retry: bool) -> Result<OpOutcome> {
        match op {
            RemoteOp::SetFlags { refs, add, remove } => self.set_flags(refs, add, remove).await,
            RemoteOp::SetLabels { refs, add, remove } => self.set_labels(refs, &add, &remove).await,
            RemoteOp::Move { refs, from, to } => self.move_messages(refs, &from, &to).await,
            RemoteOp::Copy { refs, to } => self.copy_messages(refs, &to, retry).await,
            RemoteOp::Delete { refs } => self.delete_messages(refs).await,
            RemoteOp::DeleteDrafts { mailbox, drafts } => {
                self.delete_unchanged(&mailbox, drafts, true).await
            }
            RemoteOp::Discard { .. } => Err(Error::unsupported(
                "Messages stay on this server until they are deleted",
            )),
            RemoteOp::Append {
                mailbox,
                message,
                flags,
                received_at,
                message_id,
                replace,
            } => {
                let new = crate::append::New {
                    mailbox: &mailbox,
                    flags,
                    received_at,
                    message_id: &message_id,
                };
                self.append(new, message, replace, retry).await
            }
            RemoteOp::CreateMailbox {
                name,
                kind: MailboxKind::Label,
                ..
            } => self.labels.create(&self.api, &name).await,
            RemoteOp::CreateMailbox { name, parent, .. } => {
                self.folders
                    .create(&self.api, &name, parent.as_deref())
                    .await
            }
            RemoteOp::RenameMailbox { mailbox, .. } if labels::name(&mailbox).is_some() => Err(
                Error::unsupported("Outlook cannot rename a category. Create a new label instead"),
            ),
            RemoteOp::RenameMailbox {
                mailbox,
                name,
                parent,
            } => {
                let parent = parent.as_ref().map(Option::as_deref);
                self.folders
                    .rename(&self.api, &mailbox, &name, parent)
                    .await
            }
            RemoteOp::DeleteMailbox { mailbox } => match labels::name(&mailbox) {
                Some(name) => self.labels.delete(&self.api, name).await,
                None => self.folders.delete(&self.api, &mailbox).await,
            },
            RemoteOp::EmptyMailbox {
                mailbox,
                received_until,
                ..
            } => self.empty(&mailbox, received_until).await,
        }
    }

    /// What was changed is not what the store was told last.
    fn touch<'a>(&self, ids: impl IntoIterator<Item = &'a str>) {
        self.with_seen(|seen| seen.forget(ids));
    }

    async fn run(&self, items: &[Item]) -> Vec<Result<Answer, Refusal>> {
        self.api.batch(Lane::Background, items, BATCH, LIMIT).await
    }

    async fn set_flags(
        &self,
        refs: Vec<RemoteRef>,
        add: Flags,
        remove: Flags,
    ) -> Result<OpOutcome> {
        let mut work = Work::new(refs);
        self.touch(work.open.iter().map(|(_, id)| id.as_str()));
        let of = |flag: Flags| match (add.contains(flag), remove.contains(flag)) {
            (true, _) => Some(true),
            (false, true) => Some(false),
            _ => None,
        };
        let verb = if add.contains(Flags::ANSWERED) {
            Some(("102", "261"))
        } else if add.contains(Flags::FORWARDED) {
            Some(("104", "262"))
        } else {
            None
        };
        // Received mail can only have this written to it if the service is more generous than its
        // documents (`message-update.md`). Our own store knows it anyway.
        if let Some((verb, icon)) = verb.filter(|_| !is(&self.refused.verb)) {
            let id = crate::message::LAST_VERB;
            let body = json!({ "singleValueExtendedProperties": [
                { "id": id, "value": verb }, { "id": ICON, "value": icon },
            ]});
            let items = work.items(|id| Item::change(Method::PATCH, message(id), Some(&body)))?;
            for ((r, id), answer) in std::mem::take(&mut work.open)
                .into_iter()
                .zip(self.run(&items).await)
            {
                match answer {
                    Ok(_) => {}
                    Err(Refusal::Problem(p)) if p.is_gone() => {
                        work.outcome.missing.push(r);
                        continue;
                    }
                    Err(refusal) => {
                        let e = Error::from(refusal);
                        if concerns_account(&e) {
                            work.outcome.failed.push((r, e));
                            continue;
                        }
                        remember(&self.refused.verb);
                    }
                }
                work.open.push((r, id));
            }
        }
        let mut body = Map::new();
        if let Some(read) = of(Flags::SEEN) {
            body.insert("isRead".into(), read.into());
        }
        if let Some(flagged) = of(Flags::FLAGGED) {
            let status = if flagged { "flagged" } else { "notFlagged" };
            body.insert("flag".into(), json!({ "flagStatus": status }));
        }
        if body.is_empty() || work.open.is_empty() {
            return work.finish();
        }
        // Exchange may answer a request for a receipt on its own when a message becomes read. That
        // is for the user to decide.
        let quiet = body.get("isRead") == Some(&Value::Bool(true)) && !is(&self.refused.receipts);
        if quiet {
            let mut body = body.clone();
            body.insert("isReadReceiptRequested".into(), false.into());
            let items = work.items(|id| Item::change(Method::PATCH, message(id), Some(&body)))?;
            let refused = |refusal: &Refusal| {
                let no = refusal
                    .problem()
                    .is_some_and(|p| !p.is_gone() && (p.is_not_understood() || p.status == 403));
                if no {
                    remember(&self.refused.receipts);
                }
                no
            };
            work.settle(self.run(&items).await, |_, _, _, _| Ok(()), refused);
        }
        if !work.open.is_empty() {
            let items = work.items(|id| Item::change(Method::PATCH, message(id), Some(&body)))?;
            work.settle(self.run(&items).await, |_, _, _, _| Ok(()), |_| false);
        }
        work.finish()
    }

    /// The categories of a message are one property, so they are read, changed and written back,
    /// on the condition that nobody else did the same in between.
    async fn set_labels(
        &self,
        refs: Vec<RemoteRef>,
        add: &[String],
        remove: &[String],
    ) -> Result<OpOutcome> {
        let names = |ids: &[String]| -> Result<Vec<String>> {
            let name = |id: &String| labels::name(id).map(str::to_owned);
            let not = || Error::invalid("This is not a label of this mailbox");
            ids.iter().map(|id| name(id).ok_or_else(not)).collect()
        };
        let (add, remove) = (names(add)?, names(remove)?);
        let mut work = Work::new(refs);
        self.touch(work.open.iter().map(|(_, id)| id.as_str()));
        let mut last: Vec<(String, Option<String>)> = Vec::new();
        for _ in 0..ROUNDS {
            if work.open.is_empty() {
                break;
            }
            let items = work.items(|id| {
                Ok(Item::get(
                    message(id).query("$select", "id,categories,changeKey"),
                ))
            })?;
            let mut changes: Vec<(RemoteRef, String, Option<String>, Vec<String>)> = Vec::new();
            work.settle(
                self.run(&items).await,
                |r, id, answer, _| {
                    let m: Message = answer.json()?;
                    let before = m
                        .categories
                        .ok_or_else(|| Error::protocol("Microsoft did not name the categories"))?;
                    let after = changed(&before, &add, &remove);
                    if after != before {
                        changes.push((r.clone(), id.to_owned(), m.etag, after));
                    }
                    Ok(())
                },
                |_| false,
            );
            // Refused because of the version that it still has: the service compares something else.
            if changes.iter().any(|(_, id, etag, _)| {
                etag.is_some() && last.contains(&(id.clone(), etag.clone()))
            }) {
                remember(&self.refused.versions);
            }
            let versions = !is(&self.refused.versions);
            let mut items = Vec::with_capacity(changes.len());
            for (_, id, etag, categories) in &changes {
                let item = Item::change(
                    Method::PATCH,
                    message(id),
                    Some(&json!({ "categories": categories })),
                )?;
                items.push(item.if_match(etag.clone().filter(|_| versions)));
            }
            last = changes
                .iter()
                .map(|(_, id, etag, _)| (id.clone(), etag.clone()))
                .collect();
            work.open = changes.into_iter().map(|(r, id, _, _)| (r, id)).collect();
            let conflict = |refusal: &Refusal| {
                refusal.problem().is_some_and(|p| {
                    p.status == 412 || p.is("ErrorIrresolvableConflict") || p.is("ErrorStaleObject")
                })
            };
            work.settle(self.run(&items).await, |_, _, _, _| Ok(()), conflict);
        }
        for (r, _) in std::mem::take(&mut work.open) {
            work.outcome
                .failed
                .push((r, Error::conflict("It was changed at the same time")));
        }
        work.finish()
    }

    /// Takes out what is not in `from`. Those that are in `to` already are done.
    async fn move_messages(&self, refs: Vec<RemoteRef>, from: &str, to: &str) -> Result<OpOutcome> {
        let mut work = Work::new(refs);
        self.touch(work.open.iter().map(|(_, id)| id.as_str()));
        let items =
            work.items(|id| Ok(Item::get(message(id).query("$select", "id,parentFolderId"))))?;
        let mut here = Vec::new();
        work.settle(
            self.run(&items).await,
            |r, id, answer, outcome| {
                match answer.json::<Message>()?.parent_folder_id {
                    Some(parent) if parent == to => {}
                    Some(parent) if parent != from => outcome.missing.push(r.clone()),
                    _ => here.push((r.clone(), id.to_owned())),
                }
                Ok(())
            },
            |_| false,
        );
        work.open = here;
        let body = json!({ "destinationId": to });
        let items = work.items(|id| {
            Ok(Item::change(Method::POST, message(id).then("/move"), Some(&body))?.once())
        })?;
        work.settle(
            self.run(&items).await,
            |r, id, answer, outcome| {
                // `concepts/outlook-immutable-id.md`: the id stays, unless the target is in another
                // mailbox, such as an online archive.
                let new = answer.json::<Message>().map(|m| m.id).unwrap_or_default();
                if !new.is_empty() && new != id {
                    outcome.moved.push((r.clone(), Some(RemoteRef::Id(new))));
                }
                Ok(())
            },
            |_| false,
        );
        work.finish()
    }

    async fn copy_messages(
        &self,
        refs: Vec<RemoteRef>,
        to: &str,
        retry: bool,
    ) -> Result<OpOutcome> {
        let mut work = Work::new(refs);
        if retry {
            // Copies cannot be told from each other but by the Message-ID of the original.
            let items = work.items(|id| {
                Ok(Item::get(
                    message(id).query("$select", "id,internetMessageId"),
                ))
            })?;
            let mut open = Vec::new();
            work.settle(
                self.run(&items).await,
                |r, id, answer, _| {
                    let name = answer.json::<Message>()?.internet_message_id;
                    open.push((r.clone(), id.to_owned(), name.filter(|n| !n.is_empty())));
                    Ok(())
                },
                |_| false,
            );
            let place = Path::new("/me/mailFolders")
                .id(to)
                .then("/messages")
                .query("$select", "id")
                .query("$top", "1");
            let search = |name: &Option<String>| {
                let name = quote(name.as_deref().unwrap_or("-"));
                Item::get(
                    place
                        .clone()
                        .query("$filter", &format!("internetMessageId eq {name}")),
                )
            };
            let searches: Vec<Item> = open.iter().map(|(_, _, name)| search(name)).collect();
            for ((r, id, _), found) in open.into_iter().zip(self.run(&searches).await) {
                match found.and_then(|a| a.json::<Page<Message>>().map_err(Refusal::from)) {
                    Ok(page) if !page.value.items.is_empty() => {}
                    Ok(_) => work.open.push((r, id)),
                    Err(e) => work.outcome.failed.push((r, e.into())),
                }
            }
        }
        let body = json!({ "destinationId": to });
        let items = work.items(|id| {
            Ok(Item::change(Method::POST, message(id).then("/copy"), Some(&body))?.once())
        })?;
        work.settle(self.run(&items).await, |_, _, _, _| Ok(()), |_| false);
        work.finish()
    }

    pub(crate) async fn delete_messages(&self, refs: Vec<RemoteRef>) -> Result<OpOutcome> {
        let mut work = Work::new(refs);
        self.touch(work.open.iter().map(|(_, id)| id.as_str()));
        self.purge(&mut work, &HashMap::new()).await?;
        // The ids are immutable, so what does not exist is not somewhere else either.
        work.outcome.missing.clear();
        work.finish()
    }

    /// Deletes those that are still in this mailbox, at the revision we know if we know one, and still drafts if
    /// `drafts`. The others are in `failed` with `Conflict`: a draft that somebody has sent or filed keeps its id.
    ///
    /// Where there is no function that deletes for good, a message goes to the deleted ones first. If the connection is
    /// lost then, the next attempt finds it there, and has to know that we have put it there ourselves.
    pub(crate) async fn delete_unchanged(
        &self,
        mailbox: &str,
        messages: Vec<(RemoteRef, Option<String>)>,
        drafts: bool,
    ) -> Result<OpOutcome> {
        let mut known: HashMap<String, String> = HashMap::new();
        for (r, revision) in &messages {
            if let Ok(id) = id_of(r)
                && let Some(revision) = revision.clone().or_else(|| self.created.version(id))
            {
                known.insert(id.to_owned(), revision);
            }
        }
        let mut work = Work::new(messages.into_iter().map(|(r, _)| r).collect());
        self.touch(work.open.iter().map(|(_, id)| id.as_str()));
        let leaving: HashSet<String> = {
            let all = self.leaving.lock().unwrap_or_else(PoisonError::into_inner);
            let ids = work.open.iter().map(|(_, id)| id);
            ids.filter(|id| all.contains(*id)).cloned().collect()
        };
        let trash = if leaving.is_empty() {
            None
        } else {
            let folders = self.folders.list(&self.api, Lane::Background).await?;
            let trash = folders.iter().find(|f| f.role == Some(MailboxRole::Trash));
            trash.map(|f| f.remote_id.clone())
        };
        let mut last: HashMap<String, String> = HashMap::new();
        for _ in 0..ROUNDS {
            if work.open.is_empty() {
                break;
            }
            let select = "id,changeKey,isDraft,parentFolderId";
            let items = work.items(|id| Ok(Item::get(message(id).query("$select", select))))?;
            let (mut due, mut versions) = (Vec::new(), HashMap::new());
            work.settle(
                self.run(&items).await,
                |r, id, answer, _| {
                    let now: Message = answer.json()?;
                    let revision = known.get(id);
                    let same = revision.is_none_or(|r| now.change_key.as_ref() == Some(r));
                    let parent = now.parent_folder_id;
                    let was_ours = leaving.contains(id) && parent.is_some() && parent == trash;
                    let is_here = parent.is_none_or(|f| f == mailbox);
                    if !(same && is_here || was_ours) || drafts && now.is_draft == Some(false) {
                        return Err(Error::conflict("The draft was changed at the same time"));
                    }
                    due.push((r.clone(), id.to_owned()));
                    versions.extend(now.etag.map(|etag| (id.to_owned(), etag)));
                    Ok(())
                },
                |_| false,
            );
            // Refused because of the version that it still has: the service compares something else, and what we have
            // just seen has to do.
            if versions.iter().any(|(id, v)| last.get(id) == Some(v)) {
                remember(&self.refused.versions);
            }
            if is(&self.refused.versions) {
                versions.clear();
            }
            work.open = due.clone();
            self.change_leaving(|all| all.extend(due.iter().map(|(_, id)| id.clone())));
            self.purge(&mut work, &versions).await?;
            // Changed since we looked, so we look again.
            let is_due = |r: &RemoteRef| due.iter().any(|(d, _)| d == r);
            let failed = std::mem::take(&mut work.outcome.failed);
            let (again, failed): (Vec<_>, Vec<_>) = failed
                .into_iter()
                .partition(|(r, e)| e.kind == ErrorKind::Conflict && is_due(r));
            work.outcome.failed = failed;
            let tried = due.clone();
            work.open = due;
            work.open
                .retain(|(r, _)| again.iter().any(|(again, _)| again == r));
            // Only where nobody knows what has become of it, we may have moved it.
            for (r, id) in &tried {
                if work.outcome.failed.iter().all(|(failed, _)| failed != r) {
                    self.change_leaving(|all| {
                        all.remove(id);
                    });
                }
            }
            last = versions;
        }
        // They are still what was meant, only something else happens to them all the time. The store asks again.
        for (r, _) in std::mem::take(&mut work.open) {
            let e = Error::network("Too much is happening to this draft to delete it now");
            work.outcome.failed.push((r, e));
        }
        work.outcome.missing.clear();
        work.finish()
    }

    fn change_leaving(&self, change: impl FnOnce(&mut HashSet<String>)) {
        let mut all = self.leaving.lock().unwrap_or_else(PoisonError::into_inner);
        if all.len() >= MAX_LEAVING {
            all.clear();
        }
        change(&mut all);
    }

    /// Deletes for good, each only at its version if there is one in `versions`. What does not exist ends up in
    /// `missing`.
    async fn purge(&self, work: &mut Work, versions: &HashMap<String, String>) -> Result<()> {
        let mut doubtful = Vec::new();
        if !is(&self.refused.purge) {
            let items = work.items(|id| {
                let path = message(id).then("/permanentDelete");
                let item = Item::change::<()>(Method::POST, path, None)?;
                Ok(item.if_match(versions.get(id).cloned()))
            })?;
            let answers = self.run(&items).await;
            let any = answers.iter().any(Result::is_ok);
            // For each message that is kept, whether that is because it cannot be deleted.
            let mut denied = Vec::new();
            work.settle(
                answers,
                |_, _, _, _| Ok(()),
                |refusal| {
                    let Some(p) = refusal.problem() else {
                        return false;
                    };
                    let no = p.is(CANNOT);
                    let keep = no || p.is_not_understood();
                    if keep {
                        denied.push(no);
                    }
                    keep
                },
            );
            let mut rest = Vec::new();
            for (entry, no) in std::mem::take(&mut work.open).into_iter().zip(denied) {
                if no {
                    doubtful.push(entry)
                } else {
                    rest.push(entry)
                }
            }
            if !rest.is_empty() && !any {
                remember(&self.refused.purge);
            }
            work.open = rest;
        }
        // Without that function, the first time moves a message to the deleted ones and the second
        // time removes it from there.
        for round in 0..2 {
            let items = work.items(|id| {
                let item = Item::change::<()>(Method::DELETE, message(id), None)?;
                // The first time changes the version.
                let version = versions.get(id).filter(|_| round == 0);
                Ok(item.if_match(version.cloned()))
            })?;
            let mut again = Vec::new();
            work.settle(
                self.run(&items).await,
                |r, id, _, _| {
                    again.push((r.clone(), id.to_owned()));
                    Ok(())
                },
                |refusal| refusal.problem().is_some_and(|p| p.is(CANNOT)),
            );
            doubtful.append(&mut work.open);
            work.open = again;
        }
        work.open = doubtful;
        if work.open.is_empty() {
            return Ok(());
        }
        // Some clients report that a message answers so when it has just been deleted. It is then in
        // a folder that nobody sees, if it is anywhere.
        let folders = self.folders.list(&self.api, Lane::Background).await?;
        let items =
            work.items(|id| Ok(Item::get(message(id).query("$select", "id,parentFolderId"))))?;
        let there = |_: &RemoteRef, _: &str, answer: Answer, _: &mut OpOutcome| {
            let parent = answer.json::<Message>()?.parent_folder_id;
            if folders
                .iter()
                .any(|f| Some(&f.remote_id) == parent.as_ref())
            {
                return Err(Error::permission(
                    "Microsoft does not allow this message to be deleted",
                ));
            }
            Ok(())
        };
        work.settle(self.run(&items).await, there, |_| false);
        Ok(())
    }

    async fn empty(&self, mailbox: &str, until: Timestamp) -> Result<OpOutcome> {
        let before = crate::time::format(until.saturating_add(1));
        let place = Path::new("/me/mailFolders")
            .id(mailbox)
            .then("/messages")
            .query("$select", "id");
        let place = place.query("$filter", &format!("receivedDateTime lt {before}"));
        // Those that stay, and what the last round has deleted.
        let mut resisting: HashMap<String, Error> = HashMap::new();
        let mut last: HashSet<String> = HashSet::new();
        loop {
            // So many more as cannot be deleted, so that they do not hide the others.
            let size = (SWEEP + resisting.len()).to_string();
            let call = Call::get(place.clone().query("$top", &size), Lane::Background);
            let page: Page<Message> = self.api.json(&call, LIMIT).await?;
            let mut open: Vec<String> = page.value.items.into_iter().map(|m| m.id).collect();
            open.retain(|id| !id.is_empty() && !resisting.contains_key(id));
            for id in open.iter().filter(|id| last.contains(*id)) {
                let e = Error::protocol("Microsoft lists a message that it has deleted");
                resisting.insert(id.clone(), e);
            }
            open.retain(|id| !last.contains(id));
            if open.is_empty() || resisting.len() > SWEEP {
                let failed = resisting
                    .into_iter()
                    .map(|(id, e)| (RemoteRef::Id(id), e))
                    .collect();
                return Ok(OpOutcome {
                    failed,
                    ..OpOutcome::default()
                });
            }
            last = open.iter().cloned().collect();
            let mut work = Work::new(open.into_iter().map(RemoteRef::Id).collect());
            self.touch(work.open.iter().map(|(_, id)| id.as_str()));
            self.purge(&mut work, &HashMap::new()).await?;
            for (r, e) in work.outcome.failed {
                if concerns_account(&e) {
                    return Err(e);
                }
                if let RemoteRef::Id(id) = r {
                    resisting.insert(id, e);
                }
            }
        }
    }
}

/// Categories are the same if they differ in case only, as Outlook sees it.
fn changed(before: &[String], add: &[String], remove: &[String]) -> Vec<String> {
    let same = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    let mut out: Vec<String> = before
        .iter()
        .filter(|c| !remove.iter().any(|r| same(r, c)))
        .cloned()
        .collect();
    for name in add {
        if !out.iter().any(|c| same(c, name)) {
            out.push(name.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_of_categories() {
        let list = |s: &str| s.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
        assert_eq!(changed(&list("A B"), &list("C"), &list("a X")), list("B C"));
        assert_eq!(changed(&list("A B"), &list("b"), &[]), list("A B"));
        assert_eq!(changed(&[], &list("A a"), &[]), list("A"));
    }
}
