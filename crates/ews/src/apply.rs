//! Changes to the mailbox.
//!
//! Exchange takes many items in one request and says for each what became of it, so a change to 500
//! messages is a few round trips, and one message that is gone does not keep the others from being
//! changed.

mod append;
pub(crate) mod delete;
mod flags;
pub(crate) mod labels;
mod moves;

pub(crate) use append::Created;

use crate::error::Refusal;
use crate::folders::Folders;
use crate::http::Lane;
use crate::labels as names;
use crate::provider::id;
use crate::soap::{Call, Soap};
use crate::xml::Element;
use pr_types::{Error, MailboxKind, OpOutcome, RemoteOp, RemoteRef, Result};
use std::sync::atomic::AtomicBool;

/// Items per request. Exchange checks its limits after each of them and slows the rest down, so
/// more would not be faster.
const BATCH: usize = 100;

/// One call of `apply`.
pub(crate) struct Apply<'a> {
    pub soap: &'a Soap,
    pub folders: &'a Folders,
    pub labels: &'a names::Labels,
    pub created: &'a Created,
    /// This server wants a change key with every update.
    pub needs_keys: &'a AtomicBool,
}

/// What became of one item.
#[derive(Debug, Clone)]
enum Fate<T> {
    Done(T),
    /// It is not there (any more).
    Missing,
    /// Somebody else changed it at the same time, or the change key is not the current one.
    Conflict(Error),
    Failed(Error),
}

impl<T> Fate<T> {
    fn of(refusal: &Refusal) -> Self {
        match refusal {
            r if r.is_missing_item() => Self::Missing,
            r if r.is_conflict() => Self::Conflict(r.error()),
            r => Self::Failed(r.error()),
        }
    }
}

impl Apply<'_> {
    /// Nothing else that changes the account runs at the same time.
    const LANE: Lane = Lane::Background;

    pub async fn run(&self, op: RemoteOp<'_>, retry: bool) -> Result<OpOutcome> {
        // How senders are kept from hearing what happens to their messages depends on it.
        self.soap.settle_version(Self::LANE).await?;
        match op {
            RemoteOp::SetFlags { refs, add, remove } => self.set_flags(&refs, add, remove).await,
            RemoteOp::SetLabels { refs, add, remove } => {
                self.set_labels(&refs, &add, &remove).await
            }
            RemoteOp::Move { refs, from, to } => self.move_to(&refs, &from, &to).await,
            RemoteOp::Copy { refs, to } => self.copy_to(&refs, &to, retry).await,
            RemoteOp::Delete { refs } => self.delete(&refs).await,
            // An item gets another id in another folder, so there is no need to look where it is.
            RemoteOp::DeleteDrafts { drafts, .. } => self.delete_drafts(&drafts).await,
            RemoteOp::Discard { .. } => Err(Error::invalid(
                "Messages are not discarded on a server that keeps them",
            )),
            RemoteOp::Append {
                mailbox,
                message,
                flags,
                received_at,
                message_id,
                replace,
            } => {
                let new = append::New {
                    mailbox: &mailbox,
                    message,
                    flags,
                    received_at,
                    id: &message_id,
                };
                self.append(new, replace, retry).await
            }
            RemoteOp::CreateMailbox { name, parent, kind } => match kind {
                MailboxKind::Label => {
                    let mailbox = Some(names::create(&name)?);
                    Ok(OpOutcome {
                        mailbox,
                        ..OpOutcome::default()
                    })
                }
                _ => {
                    self.folders
                        .create(self.soap, &name, parent.as_deref())
                        .await
                }
            },
            RemoteOp::RenameMailbox {
                mailbox,
                name,
                parent,
            } => {
                if names::name(&mailbox).is_some() {
                    return Err(Error::unsupported(
                        "Labels cannot be renamed on this server",
                    ));
                }
                let parent = parent.as_ref().map(Option::as_deref);
                self.folders
                    .rename(self.soap, &mailbox, &name, parent)
                    .await
            }
            RemoteOp::DeleteMailbox { mailbox } => match names::name(&mailbox) {
                Some(name) => self.delete_label(name).await,
                None => self.folders.delete(self.soap, &mailbox).await,
            },
            RemoteOp::EmptyMailbox {
                mailbox,
                received_until,
                ..
            } => self.empty(&mailbox, received_until).await,
        }
    }

    /// Sends requests for some items each and reads what became of every item. When a request as a
    /// whole fails, so do its items and all after them.
    async fn each<T>(
        &self,
        operation: &'static str,
        ids: &[&str],
        build: impl Fn(&[&str]) -> String,
        read: impl Fn(Element<'_>) -> T,
        repeatable: bool,
    ) -> Vec<Fate<T>> {
        let mut fates = Vec::with_capacity(ids.len());
        for some in ids.chunks(BATCH) {
            if let Err(e) = self
                .some(operation, some, &build, &read, repeatable, &mut fates)
                .await
            {
                while fates.len() < ids.len() {
                    fates.push(Fate::Failed(e.clone()));
                }
                break;
            }
        }
        fates
    }

    async fn some<T>(
        &self,
        operation: &'static str,
        ids: &[&str],
        build: &impl Fn(&[&str]) -> String,
        read: &impl Fn(Element<'_>) -> T,
        repeatable: bool,
        fates: &mut Vec<Fate<T>>,
    ) -> Result<()> {
        let call = |_: &Soap| {
            let call = Call::new(operation, build(ids));
            if repeatable { call } else { call.once() }
        };
        let mut answer = self.soap.call(Self::LANE, call).await?;
        for _ in ids {
            let reply = answer.next().await?.ok_or_else(|| {
                Error::protocol("The server did not say what became of each message")
            })?;
            fates.push(match reply.check() {
                Ok(message) => Fate::Done(read(message)),
                Err(refusal) => Fate::of(&refusal),
            });
        }
        // The connection is worth waiting for the end.
        while answer.next().await?.is_some() {}
        Ok(())
    }
}

/// Collects what became of the messages of an operation.
#[derive(Default)]
struct Tally {
    outcome: OpOutcome,
    failed: usize,
    total: usize,
}

impl Tally {
    /// Counts one message. Returns what came out of it if it was done.
    fn add<T>(&mut self, r: &RemoteRef, fate: Fate<T>) -> Option<T> {
        self.total += 1;
        match fate {
            Fate::Done(result) => return Some(result),
            Fate::Missing => self.outcome.missing.push(r.clone()),
            Fate::Conflict(e) | Fate::Failed(e) => {
                self.failed += 1;
                self.outcome.failed.push((r.clone(), e));
            }
        }
        None
    }

    /// An error if nothing at all was done, as the contract wants it.
    fn finish(self) -> Result<OpOutcome> {
        if self.failed == self.total
            && let Some((_, e)) = self.outcome.failed.first()
        {
            return Err(e.clone());
        }
        Ok(self.outcome)
    }
}

fn ids(refs: &[RemoteRef]) -> Result<Vec<&str>> {
    refs.iter().map(id).collect()
}
