//! Deleting a mailbox with everything under it.
//!
//! The messages come first. They go to Trash like all mail the user throws away: gone from the list at once,
//! carried out by the worker, and to be found there again. Only when the server says that nothing is left
//! the mailboxes are deleted, from the bottom up. So whatever happens in between, every message is either
//! where it was or in Trash, and the user can simply do it once more.
//!
//! On servers with labels, a message that is somewhere else as well only loses the label. Where labels are
//! mere marks on messages that are in some folder, the server takes them off by itself.

use super::{unreachable_server, word};
use crate::account::Account;
use crate::actions;
use crate::filters;
use crate::search::servers::newest_in;
use crate::session::Session;
use pr_types::api::{Mailbox, MailboxRef, View};
use pr_types::{AccountId, Error, ErrorKind, MailboxId, MailboxKind, RemoteOp, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// Messages that the server is asked for at a time.
const PAGE: u32 = 500;
/// How often the same messages are moved, or the same mailbox is deleted, before that counts as impossible.
const ATTEMPTS: u32 = 3;
/// Enough for the largest mailbox. Mail that comes in faster than it can be moved must not keep us forever.
const ROUNDS: u32 = 2000;
/// How long to wait for the next sign of progress …
const PATIENCE: Duration = Duration::from_secs(120);
/// … and for a connection that has been lost.
const RECONNECTED_WITHIN: Duration = Duration::from_secs(20);
/// How long an account may be missing while its settings are being changed.
const REPLACED_WITHIN: Duration = Duration::from_secs(20);

/// Mailboxes that are being deleted.
#[derive(Default)]
pub(crate) struct Doomed(Mutex<Vec<MailboxId>>);

impl Doomed {
    fn lock(&self) -> MutexGuard<'_, Vec<MailboxId>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
    pub fn all(&self) -> Vec<MailboxId> {
        self.lock().clone()
    }
}

/// Keeps others from changing them.
struct Reserved {
    s: Arc<Session>,
    account: AccountId,
    ids: Vec<MailboxId>,
}

impl Reserved {
    fn new(s: &Arc<Session>, account: AccountId, ids: Vec<MailboxId>) -> Result<Self> {
        let mut all = s.mailboxes.doomed.lock();
        if ids.iter().any(|id| all.contains(id)) {
            return Err(Error::conflict("This is being deleted already"));
        }
        all.extend(&ids);
        drop(all);
        Ok(Self {
            s: s.clone(),
            account,
            ids,
        })
    }
}

impl Drop for Reserved {
    fn drop(&mut self) {
        self.s
            .mailboxes
            .doomed
            .lock()
            .retain(|id| !self.ids.contains(id));
        // If they are still there, filters can use them again.
        filters::account_changed(&self.s, self.account);
    }
}

/// `mailboxes.delete`
pub(crate) async fn delete(s: &Arc<Session>, req: MailboxRef) -> Result<()> {
    let top = s.store.mailbox(req.mailbox_id).await?;
    let account = s.account(top.account_id)?;
    let all = family(s, top.id).await?;
    for m in &all {
        let what = word(m.kind);
        let which = if m.id == top.id {
            format!("This {what}")
        } else {
            format!("A {what} inside of it")
        };
        if m.role.is_some() {
            return Err(Error::invalid(format!(
                "{which} has a purpose of its own, so it cannot be deleted"
            )));
        }
        if !m.can_delete {
            return Err(Error::permission(format!(
                "{which} belongs to the server and cannot be deleted"
            )));
        }
    }
    let doomed: Vec<MailboxId> = all.iter().map(|m| m.id).collect();
    let _reserved = Reserved::new(s, top.account_id, doomed)?;
    let work = Deletion {
        s: s.clone(),
        account: top.account_id,
        is_mark: is_mark(s, &account, top.kind).await?,
        top,
        moved: AtomicBool::new(false),
        _reserved,
    };
    // It goes on if nobody waits for it any more, but not when the session ends: that can take a while.
    let (tell, told) = oneshot::channel();
    s.tasks.spawn(async move {
        // Mail that the server files while they are being emptied would be gone with them.
        filters::let_go(&work.s, work.account).await;
        let _ = tell.send(work.run().await);
    });
    told.await.unwrap_or_else(|_| {
        Err(Error::cancelled(
            "Postrider was locked before this was finished",
        ))
    })
}

/// Whether messages lose nothing but a mark when this is deleted: keywords, and the labels of Google. On other
/// servers with labels they are all there is.
async fn is_mark(s: &Session, a: &Account, kind: MailboxKind) -> Result<bool> {
    if kind == MailboxKind::Folder {
        return Ok(false);
    }
    let all = s.store.stored_mailboxes(a.id).await?;
    Ok(!a.caps().multi_mailbox || all.iter().any(|m| m.remote.kind == MailboxKind::Folder))
}

/// A mailbox and everything below it, from the bottom up.
pub(super) async fn family(s: &Session, top: MailboxId) -> Result<Vec<Mailbox>> {
    let mut all = s.store.mailboxes().await?;
    let mut out: Vec<Mailbox> = all.extract_if(.., |m| m.id == top).collect();
    let mut from = 0;
    while let Some(parent) = out.get(from).map(|m| m.id) {
        out.extend(all.extract_if(.., |m| m.parent_id == Some(parent)));
        from += 1;
    }
    out.reverse();
    Ok(out)
}

struct Deletion {
    s: Arc<Session>,
    account: AccountId,
    top: Mailbox,
    is_mark: bool,
    /// Something has gone to Trash.
    moved: AtomicBool,
    _reserved: Reserved,
}

impl Deletion {
    async fn run(self) -> Result<()> {
        let mut said = None;
        for _ in 0..ATTEMPTS {
            // Others can delete or create something in there at the same time.
            let all = family(&self.s, self.top.id).await?;
            if all.is_empty() {
                return Ok(());
            }
            let done = match self.clear(&all, said.is_some()).await {
                Ok(()) => self.remove(&all).await,
                e => return e.map_err(|e| self.explain(e)),
            };
            match done {
                // There is something in it after all.
                Err(e) if e.kind == ErrorKind::Invalid => said = Some(e),
                other => return other.map_err(|e| self.explain(e)),
            }
        }
        Err(self.explain(said.unwrap_or_else(stuck)))
    }

    /// The account as it is now. There is none for a moment while its settings are being changed.
    async fn account(&self) -> Result<Arc<Account>> {
        let start = Instant::now();
        loop {
            match self.s.account(self.account) {
                Err(_) if start.elapsed() < self.s.pace(REPLACED_WITHIN) => {
                    tokio::time::sleep(self.s.pace(Duration::from_millis(500))).await;
                }
                a => return a,
            }
        }
    }

    /// Until nothing is in these mailboxes any more. `thoroughly`: ask the server about each of them, whatever
    /// we believe to know.
    async fn clear(&self, all: &[Mailbox], thoroughly: bool) -> Result<()> {
        if self.is_mark {
            // The server takes it off the messages. But nobody may put it on others after that.
            return self.settled().await;
        }
        let mut unsure = Vec::new();
        for m in all.iter().filter(|m| m.selectable) {
            let coverage = self
                .s
                .store
                .view_coverage(View::Mailbox { mailbox_id: m.id })
                .await?;
            if thoroughly || !coverage.elsewhere.is_empty() || !coverage.incomplete.is_empty() {
                unsure.push(m.id);
            }
        }
        // One question at least, before anything is moved: without a connection there is no point in it.
        self.left_in(self.top.id).await?;
        let mut attempts = 0;
        for _ in 0..ROUNDS {
            let (mut left, mut news) = (0, false);
            for id in &unsure {
                let (n, new) = self.left_in(*id).await?;
                (left, news) = (left + n, news || new);
            }
            for m in all.iter().filter(|m| m.selectable) {
                self.vacate(m.id).await?;
            }
            self.settled().await?;
            if left == 0 {
                return Ok(());
            }
            if !news {
                attempts += 1;
                if attempts == ATTEMPTS {
                    break;
                }
            }
        }
        Err(stuck())
    }

    /// How many messages the server has in this mailbox, as far as we ask, and whether some of them were not
    /// known before. Now they are.
    async fn left_in(&self, id: MailboxId) -> Result<(usize, bool)> {
        let a = self.account().await?;
        let Some(mailbox) = self.remote_id(id).await? else {
            return Ok((0, false));
        };
        match newest_in(&self.s, &a, mailbox, PAGE).await {
            Ok((ids, news)) => Ok((ids.len(), news)),
            // Somebody else has deleted it, or only the attempt to delete it will tell.
            Err(e) if matches!(e.kind, ErrorKind::NotFound | ErrorKind::Unsupported) => {
                Ok((0, false))
            }
            Err(e) => {
                a.heard(Some(&e));
                Err(e)
            }
        }
    }

    async fn remote_id(&self, id: MailboxId) -> Result<Option<String>> {
        let all = self.s.store.stored_mailboxes(self.account).await?;
        Ok(all
            .into_iter()
            .find(|b| b.id == id)
            .map(|b| b.remote.remote_id))
    }

    /// Throw away what is only in this mailbox, and take the rest out of it.
    async fn vacate(&self, id: MailboxId) -> Result<()> {
        let changes = match self.s.store.vacate_mailbox(id).await {
            // Somebody else has deleted it.
            Err(e) if e.kind == ErrorKind::NotFound => return Ok(()),
            done => done?.1,
        };
        if !changes.is_empty() {
            self.moved.store(true, Ordering::Relaxed);
            actions::stored(&self.s, changes);
        }
        Ok(())
    }

    /// Until the worker has told the server everything. If there is no progress, the server is asked
    /// nevertheless: what is waiting may be about something else.
    async fn settled(&self) -> Result<()> {
        let mut least = u32::MAX;
        let mut since = Instant::now();
        loop {
            let waiting = self.s.store.queued_operations(Some(self.account)).await?;
            if waiting == 0 {
                return Ok(());
            }
            if waiting < least {
                (least, since) = (waiting, Instant::now());
            }
            let a = self.account().await?;
            a.operations_queued();
            if !a.is_online() && since.elapsed() > self.s.pace(RECONNECTED_WITHIN) {
                return Err(Error::network("There is no connection"));
            }
            if since.elapsed() > self.s.pace(PATIENCE) {
                return Ok(());
            }
            tokio::time::sleep(self.s.pace(Duration::from_millis(200))).await;
        }
    }

    /// Delete the empty mailboxes. `Invalid` if one is not empty.
    async fn remove(&self, all: &[Mailbox]) -> Result<()> {
        for m in all {
            let a = self.account().await?;
            let turn = a.turn().await;
            if let Some(mailbox) = self.remote_id(m.id).await? {
                match a.apply(&turn, RemoteOp::DeleteMailbox { mailbox }).await {
                    Err(e) if e.kind != ErrorKind::NotFound => {
                        // Nobody knows whether it is still there, or what is in it.
                        a.mailboxes_changed();
                        return Err(e);
                    }
                    _ => {}
                }
            }
            match self.s.store.remove_mailbox(m.id).await {
                Err(e) if e.kind == ErrorKind::NotFound => {}
                // The user has done it, so nobody has to explain that nothing can be put there any more.
                other => self.s.tell(other?.changes),
            }
            drop(turn);
            a.selection_changed();
        }
        Ok(())
    }

    /// What has happened, what became of the mail, and what to do.
    fn explain(&self, e: Error) -> Error {
        if !self.moved.load(Ordering::Relaxed) {
            return unreachable_server(e);
        }
        let what = word(self.top.kind);
        let (happened, now) = match e.kind {
            ErrorKind::Network | ErrorKind::Timeout => (
                "The connection was lost",
                format!("Delete the {what} again when there is one."),
            ),
            // Some of them are several sentences.
            _ => (
                e.message.trim_end_matches('.'),
                format!("The {what} is still there."),
            ),
        };
        let message = format!("{happened}. {now} What is not in it any more is in Trash.");
        Error { message, ..e }
    }
}

/// Messages that the server keeps where they are.
fn stuck() -> Error {
    Error::conflict("Some messages cannot be moved out of it")
}
