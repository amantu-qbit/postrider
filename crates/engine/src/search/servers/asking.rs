//! The task that asks one server one question, and does not give up as long as somebody waits.

use super::what::Question;
use super::{Answer, What, pause_after};
use crate::account::{Account, Arriving, take_in};
use crate::session::Session;
use pr_store::{Change, Changes, Query};
use pr_types::api::View;
use pr_types::{
    AccountId, Error, ErrorKind, MessageId, RemoteChange, RemoteQuery, RemoteRef, Result, SyncBatch,
};
use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Messages in one request, so that the first of them show while the others are on their way.
const PORTION: usize = 50;
/// Messages that have left a mailbox which is not kept here are looked for one by one. The others have to wait
/// until it is opened again.
const LOOKED_FOR: usize = 1000;
/// Some servers read all messages when they are asked for a word. But one that has stopped talking must not
/// keep the others from being asked.
const PATIENCE: Duration = Duration::from_secs(120);
/// After so many failures in a row the next attempt has to wait until the list is asked for again.
const ATTEMPTS: u32 = 5;
/// How long an account may be missing while its settings are being changed.
const REPLACED_WITHIN: Duration = Duration::from_secs(20);

/// The task that asks one server one question.
pub(super) struct Asking {
    pub s: Arc<Session>,
    pub account: AccountId,
    pub what: What,
    pub limit: u32,
    /// So many of the newest have been looked at a moment ago.
    pub seen: u32,
    pub number: u64,
}

impl Asking {
    pub async fn run(self) {
        while let Some(account) = self.connected().await {
            let Ok(slot) = self.s.search.servers.slots.acquire().await else {
                return;
            };
            let Some(waited) =
                self.change(|a, _| a.job.as_mut().is_some_and(|j| std::mem::take(&mut j.waits)))
            else {
                return;
            };
            if waited {
                // The list said that nobody was asking.
                account.coverage_changed(&self.s, None);
            }
            let result = self.ask(&account).await;
            drop(slot);
            let error = result.err();
            account.heard(error.as_ref());
            let ended = self.change(|a, now| {
                let mut pause = None;
                if let Some(e) = &error {
                    let times = a.failed.map_or(1, |f| f.1.saturating_add(1));
                    a.failed = Some((now, times));
                    pause = (e.is_transient() && times < ATTEMPTS).then(|| pause_after(times));
                }
                match &mut a.job {
                    Some(j) if pause.is_some() => j.waits = true,
                    _ => a.job = None,
                }
                pause
            });
            if ended.is_some() {
                account.coverage_changed(&self.s, error.as_ref());
            }
            let Some(Some(pause)) = ended else { return };
            // Once more when the connection is back. If only this request has failed, it was never gone.
            let mut online = account.online();
            drop(account);
            let _ = tokio::time::timeout(self.s.pace(pause), online.wait_for(|o| !*o)).await;
        }
    }

    /// Wait for a connection. `None` if the account does not exist any more.
    async fn connected(&self) -> Option<Arc<Account>> {
        let mut missing_since = None;
        loop {
            // After its settings have changed, the account is another one.
            match self.s.account(self.account) {
                Ok(a) => {
                    if !a.is_online() {
                        self.wait_openly(&a);
                    }
                    let mut online = a.online();
                    drop(a);
                    if online.wait_for(|o| *o).await.is_ok() {
                        return self.s.account(self.account).ok();
                    }
                    missing_since = None;
                }
                Err(_) => {
                    let since = *missing_since.get_or_insert_with(Instant::now);
                    if since.elapsed() > REPLACED_WITHIN {
                        return None;
                    }
                }
            }
            tokio::time::sleep(self.s.pace(Duration::from_secs(1))).await;
        }
    }

    /// The connection was lost after the list had said that the server was being asked.
    fn wait_openly(&self, a: &Account) {
        let is_news = |a: &mut Answer, _| {
            a.job
                .as_mut()
                .is_some_and(|j| !std::mem::replace(&mut j.waits, true))
        };
        if self.change(is_news) == Some(true) {
            a.coverage_changed(&self.s, None);
        }
    }

    /// One attempt. What has been found shows as it comes in.
    pub async fn ask(&self, a: &Arc<Account>) -> Result<()> {
        let Some(Question { remotes, query }) = self.what.question(&self.s, a).await? else {
            return Ok(());
        };
        let provider = &a.link.provider;
        let is_due = |i: usize, id: &Option<MessageId>| match self.what {
            What::Query(_) => id.is_none(),
            // Nobody has told us what has changed in there.
            What::Mailbox(_) => id.is_none() || i >= self.seen as usize,
        };
        let (mut found, mut twice, mut more) = (BTreeSet::new(), HashSet::new(), false);
        for remote in remotes {
            let mut refs = patiently(&self.s, a, provider.search(&remote, self.limit)).await?;
            let is_cut = refs.len() >= self.limit as usize;
            more |= is_cut;
            refs.truncate(self.limit as usize);
            refs.retain(|r| twice.insert(r.clone()));

            let known = self.s.store.resolve(a.id, refs.clone()).await?;
            let due: Vec<RemoteRef> = refs
                .iter()
                .zip(&known)
                .enumerate()
                .filter(|(i, (_, id))| is_due(*i, id))
                .map(|(_, (r, _))| r.clone())
                .collect();
            self.keep(
                &mut found,
                query.as_ref(),
                known.into_iter().flatten().collect(),
                Changes::default(),
            )
            .await?;
            for refs in due.chunks(PORTION) {
                let brought = bring_in(&self.s, a, refs).await?;
                self.keep(&mut found, query.as_ref(), brought.ids, brought.changes)
                    .await?;
            }
            if let What::Mailbox(mailbox) = &self.what {
                self.look_for(a, mailbox, refs, !is_cut).await?;
                // What was moved there may have been waiting for its address.
                a.operations_queued();
            }
        }
        // Whatever comes after this may be something the server did not know yet.
        let newest = self
            .s
            .store
            .list(View::Scheduled { account_id: None }, 0, 0)
            .await?
            .up_to;
        self.change(|a, now| {
            a.hits = found;
            (a.more, a.came, a.failed) = (more, Some((now, newest)), None);
        });
        Ok(())
    }

    /// These belong to the answer, as far as they match. A server may find more than was asked for: not every
    /// condition can be expressed in its language, and some take them lightly.
    async fn keep(
        &self,
        found: &mut BTreeSet<MessageId>,
        query: Option<&Query>,
        ids: Vec<MessageId>,
        changes: Changes,
    ) -> Result<()> {
        let ids = match query {
            Some(query) if !ids.is_empty() => {
                let m = self.s.store.matching_search(query, ids).await?;
                // About a text that is not here the server knows more than we do.
                m.matching.into_iter().chain(m.text_needed).collect()
            }
            _ => ids,
        };
        self.change(|a, _| a.hits.extend(&ids));
        found.extend(ids);
        self.s.tell(changes);
        Ok(())
    }

    /// Find out what has become of messages that should have been among those a server has listed.
    async fn look_for(
        &self,
        a: &Account,
        mailbox: &str,
        listed: Vec<RemoteRef>,
        whole: bool,
    ) -> Result<()> {
        let all = self.s.store.stored_mailboxes(a.id).await?;
        let Some(here) = all.into_iter().find(|b| b.remote.remote_id == mailbox) else {
            return Ok(());
        };
        let expected = self
            .s
            .store
            .unlisted(here.id, listed, whole, LOOKED_FOR)
            .await?;
        for refs in expected.chunks(PORTION) {
            // Those that are somewhere else say so.
            let missing = match bring_in(&self.s, a, refs).await {
                Ok(brought) => {
                    self.s.tell(brought.changes);
                    brought.missing
                }
                // The server counts anew.
                Err(e) if e.kind == ErrorKind::StateExpired => refs.to_vec(),
                Err(e) => return Err(e),
            };
            if !missing.is_empty() {
                self.s.tell(self.s.store.not_there(a.id, missing).await?);
            }
        }
        Ok(())
    }

    /// `None` if nobody waits for this any more.
    fn change<T>(&self, f: impl FnOnce(&mut Answer, Instant) -> T) -> Option<T> {
        let mut b = self.s.search.servers.lock();
        let answer = b.answer(&self.what, self.account)?;
        let mine = answer.job.as_ref().is_some_and(|j| j.number == self.number);
        mine.then(|| f(answer, Instant::now()))
    }
}

/// What has become of a request for messages.
pub(crate) struct Brought {
    pub ids: Vec<MessageId>,
    /// The server has not given these away, and may not have them any more.
    pub missing: Vec<RemoteRef>,
    pub changes: Changes,
}

/// Get messages that are not known here, or may have changed.
pub(crate) async fn bring_in(s: &Session, a: &Account, refs: &[RemoteRef]) -> Result<Brought> {
    // While the server is asked, a sync can find out something newer.
    let look = s.store.begin_look(a.id, refs.to_vec()).await?;
    let mut messages = patiently(s, a, a.link.provider.fetch_messages(refs)).await?;
    // Nobody has asked for others.
    let mut missing: HashSet<&RemoteRef> = refs.iter().collect();
    messages.retain(|m| missing.remove(&m.r#ref));
    let missing = refs
        .iter()
        .filter(|r| missing.contains(r))
        .cloned()
        .collect();
    let upsert = |m| RemoteChange::Upsert(Box::new(m));
    let batch = SyncBatch {
        changes: messages.into_iter().map(upsert).collect(),
        state: None,
    };
    let batch = take_in(&s.store, batch, a.auth_server(), false).await?;
    let read = batch.changes.into_iter().filter_map(|c| match c {
        Change::Upsert(m) => Some(*m),
        _ => None,
    });
    let changes = s.store.add_found(&look, read.collect()).await?.changes;
    if changes.mailbox_list {
        // One of them has a label that was in no list.
        a.mailbox_appeared();
    }
    let ids = s.store.resolve(a.id, refs.to_vec()).await?;
    Ok(Brought {
        ids: ids.into_iter().flatten().collect(),
        missing,
        changes,
    })
}

/// The newest messages that a server has in a mailbox. Whatever is not known here is fetched. The second says
/// whether there was anything like that.
pub(crate) async fn newest_in(
    s: &Session,
    a: &Account,
    mailbox: String,
    limit: u32,
) -> Result<(Vec<MessageId>, bool)> {
    let question = RemoteQuery {
        mailbox: Some(mailbox),
        ..RemoteQuery::default()
    };
    let refs = patiently(s, a, a.link.provider.search(&question, limit)).await?;
    let known = s.store.resolve(a.id, refs.clone()).await?;
    let unknown: Vec<RemoteRef> = refs
        .into_iter()
        .zip(&known)
        .filter(|(_, id)| id.is_none())
        .map(|(r, _)| r)
        .collect();
    let mut ids: Vec<MessageId> = known.into_iter().flatten().collect();
    let mut news = false;
    for some in unknown.chunks(PORTION) {
        let brought = bring_in(s, a, some).await?;
        s.tell(brought.changes);
        news |= !brought.ids.is_empty();
        ids.extend(brought.ids);
    }
    Ok((ids, news))
}

/// Wait for a server, but not forever, and not for one that has disappeared while the computer was asleep.
pub(crate) async fn patiently<T>(
    s: &Session,
    a: &Account,
    call: impl Future<Output = Result<T>>,
) -> Result<T> {
    // Not even in tests do servers answer in no time.
    let limit = s.pace(PATIENCE).max(Duration::from_secs(2));
    let late = |_| Err(Error::timeout("The server has not answered in time"));
    tokio::time::timeout(limit, a.answer(&Arriving::default(), call))
        .await
        .unwrap_or_else(late)
}

/// Nobody may wait for a task that has ended without a word, whatever the reason.
impl Drop for Asking {
    fn drop(&mut self) {
        let left = self.change(|a, now| {
            a.job = None;
            a.failed = Some((now, 1));
        });
        if left.is_some()
            && !self.s.tasks.stopping()
            && let Ok(a) = self.s.account(self.account)
        {
            a.coverage_changed(&self.s, None);
        }
    }
}
