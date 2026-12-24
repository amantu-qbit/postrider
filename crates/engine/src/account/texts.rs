//! Making sure that the texts of messages are on this device.

use super::answer::Arriving;
use super::read::{self, Reading};
use super::{Account, intake};
use crate::compute::compute;
use crate::session::Session;
use async_trait::async_trait;
use pr_store::{Content, StoredMessage};
use pr_types::api::AppEvent;
use pr_types::{
    ContentRequest, ContentSink, Error, ErrorKind, MessageId, Priority, RemoteContent, RemoteRef,
    Result, SyncScope,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::watch as channel;
use tokio::time::Instant;

/// Per text part. What is longer is a data dump that nobody reads in a mail client.
const MAX_PART: u64 = 2 << 20;
/// Complete messages above this do not go through memory on their way to the disk.
const STREAM_ABOVE: u64 = 4 << 20;
/// Above this a complete message is not taken apart. Its source can still be saved.
const MAX_WHOLE: u64 = 64 << 20;
/// How long somebody waits for the new address of a message that is just being moved.
const MOVING: Duration = Duration::from_millis(300);
const MOVING_TRIES: u32 = 20;
/// How long somebody who holds the turn may wait. It is about round trips, not about patience.
const WITHIN_TURN: Duration = Duration::from_millis(700);

/// A text on its way.
pub(super) struct Loading {
    priority: Priority,
    done: channel::Receiver<Option<Result<()>>>,
}

/// The duty to deliver one text. Whoever waits for it hears of it in any case.
struct Claim {
    account: Arc<Account>,
    id: MessageId,
    tx: channel::Sender<Option<Result<()>>>,
}

impl Claim {
    fn done(self, result: Result<()>) {
        self.tx.send_replace(Some(result));
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut loading = self
            .account
            .loading
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        // Somebody in more of a hurry may have begun to load the same text.
        if loading
            .get(&self.id)
            .is_some_and(|l| l.done.same_channel(&self.tx.subscribe()))
        {
            loading.remove(&self.id);
        }
    }
}

impl Account {
    /// Make sure that the texts of these messages are on this device. Returns those of which this is
    /// not true, with the reason.
    ///
    /// What has begun runs to its end, even if nobody waits for it any more. Not for callers that
    /// hold the turn: an address may turn out to be out of date, and then the mailbox is synced.
    pub async fn texts(
        self: &Arc<Self>,
        session: &Arc<Session>,
        ids: &[MessageId],
        priority: Priority,
    ) -> Vec<(MessageId, Error)> {
        self.load(session, ids, priority, None).await
    }

    /// The same for one message.
    pub async fn text(self: &Arc<Self>, session: &Arc<Session>, id: MessageId) -> Result<()> {
        let failed = self.load(session, &[id], Priority::Interactive, None).await;
        failed.into_iter().next().map_or(Ok(()), |(_, e)| Err(e))
    }

    /// For those who hold the turn, with messages the server has just mentioned. Uses the connection
    /// for urgent things, because the other one may be busy with whatever the turn is for.
    ///
    /// Where there is only one connection, nothing comes before the turn is over. And everybody else
    /// waits as well. So this takes less than a second, and what is not here by then is reported with
    /// [`ErrorKind::Timeout`]. It comes later all the same.
    pub async fn texts_within_turn(
        self: &Arc<Self>,
        session: &Arc<Session>,
        ids: &[MessageId],
    ) -> Vec<(MessageId, Error)> {
        self.load(session, ids, Priority::Interactive, Some(WITHIN_TURN))
            .await
    }

    /// `limit` is for those who hold the turn.
    async fn load(
        self: &Arc<Self>,
        session: &Arc<Session>,
        ids: &[MessageId],
        priority: Priority,
        limit: Option<Duration>,
    ) -> Vec<(MessageId, Error)> {
        let (mut waiting, mut mine) = (Vec::with_capacity(ids.len()), Vec::new());
        {
            let mut loading = self.loading.lock().unwrap_or_else(PoisonError::into_inner);
            for id in ids {
                let under_way = loading.get(id).filter(|l| {
                    l.priority == Priority::Interactive || priority == Priority::Background
                });
                if let Some(l) = under_way {
                    waiting.push((*id, l.done.clone()));
                    continue;
                }
                let (tx, done) = channel::channel(None);
                waiting.push((*id, done.clone()));
                loading.insert(*id, Loading { priority, done });
                mine.push(Claim {
                    account: self.clone(),
                    id: *id,
                    tx,
                });
            }
        }
        if !mine.is_empty() {
            let (session, account, may_sync) = (session.clone(), self.clone(), limit.is_none());
            self.tasks
                .spawn(async move { account.fetch(&session, mine, priority, may_sync).await });
        }
        let until = limit.map(|d| Instant::now() + d);
        let mut failed = Vec::new();
        for (id, mut done) in waiting {
            let result = async {
                match done.wait_for(Option::is_some).await {
                    Ok(r) => r.clone().unwrap_or(Ok(())),
                    Err(_) => Err(Error::cancelled("The account is not connected any more")),
                }
            };
            let result = match until {
                None => result.await,
                Some(until) => tokio::time::timeout_at(until, result)
                    .await
                    .unwrap_or_else(|_| {
                        Err(Error::timeout("The text of this message has not come yet"))
                    }),
            };
            if let Err(e) = result {
                failed.push((id, e));
            }
        }
        failed
    }

    async fn fetch(
        self: &Arc<Self>,
        session: &Arc<Session>,
        claims: Vec<Claim>,
        priority: Priority,
        may_sync: bool,
    ) {
        let mut round = claims;
        // A second time for messages whose address was wrong.
        for last in [!may_sync, true] {
            let mut stale = Vec::new();
            let mut wanted = Vec::with_capacity(round.len());
            for claim in round {
                match session.store.message(claim.id).await {
                    Err(e) => claim.done(Err(e)),
                    Ok(m) if m.body_ready => claim.done(Ok(())),
                    Ok(m) if m.r#ref.is_some() => wanted.push((claim, m)),
                    Ok(m) => stale.push((claim, m)),
                }
            }
            stale.extend(self.request(session, wanted, priority).await);
            if last {
                stale
                    .into_iter()
                    .for_each(|(claim, _)| claim.done(Err(gone())));
                return;
            }
            round = self.find_again(session, stale, priority).await;
            if round.is_empty() {
                return;
            }
        }
    }

    /// Find out what has become of messages that are not where we thought. Returns those that have
    /// another address now.
    async fn find_again(
        self: &Arc<Self>,
        session: &Arc<Session>,
        stale: Vec<(Claim, StoredMessage)>,
        priority: Priority,
    ) -> Vec<Claim> {
        // One look into a mailbox is enough for everything that was in there.
        let mut looks: HashMap<String, Result<()>> = HashMap::new();
        let mut open = Vec::with_capacity(stale.len());
        for (claim, old) in stale {
            let Some((at, scope)) = old
                .r#ref
                .as_ref()
                .and_then(|at| Some((at, self.scope_of(at)?)))
            else {
                open.push((claim, old, false));
                continue;
            };
            if !looks.contains_key(&scope.id) {
                let look = self.refresh(session, at).await;
                looks.insert(scope.id.clone(), look);
            }
            match looks.get(&scope.id) {
                Some(Err(e)) => claim.done(Err(e.clone())),
                _ => open.push((claim, old, true)),
            }
        }
        // If somebody waits for a message that is being moved, it gets a moment to arrive. In the
        // background it is fetched when it has.
        let tries = if priority == Priority::Interactive {
            MOVING_TRIES
        } else {
            1
        };
        let mut found = Vec::new();
        for n in 1..=tries {
            for (claim, old, looked) in std::mem::take(&mut open) {
                match session.store.message(claim.id).await {
                    Ok(m) if m.r#ref.is_some() && m.r#ref != old.r#ref => found.push(claim),
                    Ok(m) if m.r#ref.is_some() && looked => {
                        // The server lists it, but does not find it. There is no point in going on.
                        let _ = session.store.set_unavailable(claim.id).await;
                        claim.done(Err(gone()));
                    }
                    Ok(_) => open.push((claim, old, looked)),
                    Err(e) => claim.done(Err(e)),
                }
            }
            if open.is_empty() {
                break;
            }
            if n == 1 {
                self.look_around();
            }
            if n < tries {
                tokio::time::sleep(session.pace(MOVING)).await;
            }
        }
        open.into_iter()
            .for_each(|(claim, ..)| claim.done(Err(gone())));
        found
    }

    /// The scope that tells what has become of a message with this address, if that follows from it.
    fn scope_of(&self, at: &RemoteRef) -> Option<SyncScope> {
        let scopes = self.scopes.borrow().clone();
        match at {
            RemoteRef::Uid { mailbox, .. } => scopes
                .iter()
                .find(|s| s.mailboxes.contains(mailbox))
                .cloned(),
            RemoteRef::Id(_) => scopes.first().filter(|_| scopes.len() == 1).cloned(),
        }
    }

    /// The address of a message was wrong: bring its mailbox up to date, or let the worker look for it
    /// if it is not known which one that is.
    pub(crate) async fn refresh(
        self: &Arc<Self>,
        session: &Arc<Session>,
        at: &RemoteRef,
    ) -> Result<()> {
        let Some(scope) = self.scope_of(at) else {
            self.look_around();
            return Ok(());
        };
        while intake::sync(session, self, &scope).await?.more {}
        Ok(())
    }

    /// Returns the messages that are not where we thought.
    async fn request(
        self: &Arc<Self>,
        session: &Arc<Session>,
        wanted: Vec<(Claim, StoredMessage)>,
        priority: Priority,
    ) -> Vec<(Claim, StoredMessage)> {
        let only_copy = self.caps().drop_box;
        let (mut requests, mut open, mut whole) = (Vec::new(), HashMap::new(), Vec::new());
        for (n, (claim, m)) in wanted.into_iter().enumerate() {
            let want_raw = only_copy || read::needs_raw(&m);
            let Some(at) = m.r#ref.clone() else { continue };
            if want_raw && m.size > STREAM_ABOVE {
                whole.push((claim, m));
                continue;
            }
            let token = n as u64;
            requests.push(ContentRequest {
                token,
                r#ref: at,
                parts: m.parts.clone(),
                want_raw,
                max_part_bytes: MAX_PART,
            });
            open.insert(token, (claim, m));
        }
        let sink = Sink {
            session,
            account: self,
            priority,
            only_copy,
            open: Mutex::new(open),
            stale: Mutex::default(),
            arriving: Arriving::default(),
        };
        if !requests.is_empty() {
            let call = self.link.provider.fetch_content(requests, priority, &sink);
            let result = self.answer(&sink.arriving, call).await;
            self.heard_while(priority, result.as_ref().err());
            let left =
                std::mem::take(&mut *sink.open.lock().unwrap_or_else(PoisonError::into_inner));
            let error = result
                .err()
                .unwrap_or_else(|| Error::protocol("The server did not send this message"));
            for (claim, _) in left.into_values() {
                self.missed(claim, error.clone(), priority);
            }
        }
        let mut stale = sink
            .stale
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        for (claim, m) in whole {
            match self.stream(session, &m, priority, only_copy).await {
                Err(e) if is_stale(&e) => stale.push((claim, m)),
                Err(e) if concerns_connection(&e) => {
                    self.heard_while(priority, Some(&e));
                    self.missed(claim, e, priority);
                }
                r => claim.done(r),
            }
        }
        stale
    }

    /// Whoever works in the background, like the worker, finds out about errors without our help.
    fn heard_while(&self, priority: Priority, error: Option<&Error>) {
        if priority == Priority::Interactive || error.is_none() {
            self.heard(error);
        }
    }

    /// There was no connection. If somebody waits for the text, the worker gets it as soon as there is
    /// one.
    fn missed(&self, claim: Claim, error: Error, priority: Priority) {
        if concerns_connection(&error) && priority == Priority::Interactive {
            self.due.ask(|w| w.texts.extend([claim.id]));
        }
        claim.done(Err(error));
    }

    /// For messages that are needed complete and are too large to be in memory on their way.
    async fn stream(
        &self,
        session: &Arc<Session>,
        m: &StoredMessage,
        priority: Priority,
        durable: bool,
    ) -> Result<()> {
        let Some(at) = &m.r#ref else {
            return Err(Error::not_found("This message is being moved"));
        };
        let (mut file, arriving) = (session.store.create_file()?, Arriving::default());
        let mut out = arriving.counting(&mut file);
        self.answer(
            &arriving,
            self.link.provider.fetch_raw(at, priority, &mut out),
        )
        .await?;
        session
            .store
            .set_raw(m.id, file.finish(durable).await?)
            .await?;
        let Some(stored) = session.store.raw(m.id).await? else {
            return Ok(());
        };
        let raw = match stored.read_all(MAX_WHOLE).await {
            Ok(raw) => raw,
            Err(e) => {
                session.store.set_unavailable(m.id).await?;
                return Err(e);
            }
        };
        take_in(session, m, RemoteContent::Raw(raw.into()), None).await
    }
}

fn gone() -> Error {
    Error::not_found("This message is no longer on the server")
}

/// Another address may help.
fn is_stale(e: &Error) -> bool {
    matches!(e.kind, ErrorKind::NotFound | ErrorKind::StateExpired)
}

/// Says nothing about the message.
pub(super) fn concerns_connection(e: &Error) -> bool {
    e.is_transient()
        || e.kind.needs_user()
        || matches!(e.kind, ErrorKind::Cancelled | ErrorKind::Storage)
}

struct Sink<'a> {
    session: &'a Arc<Session>,
    account: &'a Arc<Account>,
    priority: Priority,
    only_copy: bool,
    open: Mutex<HashMap<u64, (Claim, StoredMessage)>>,
    stale: Mutex<Vec<(Claim, StoredMessage)>>,
    arriving: Arriving,
}

#[async_trait]
impl ContentSink for Sink<'_> {
    async fn content(&self, token: u64, result: Result<RemoteContent>) -> Result<()> {
        let _storing = self.arriving.storing();
        let found = self
            .open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&token);
        let Some((claim, m)) = found else {
            return Ok(());
        };
        match result {
            Ok(content) => {
                let result = take_in(self.session, &m, content, Some(self.only_copy)).await;
                self.account.has_received(result.is_ok().into());
                // If the disk is full, there is no point in downloading the rest.
                let fatal = result.clone().err().filter(concerns_connection);
                claim.done(result);
                fatal.map_or(Ok(()), Err)
            }
            Err(e) if is_stale(&e) => {
                self.stale
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push((claim, m));
                Ok(())
            }
            Err(e) if concerns_connection(&e) => {
                self.account.missed(claim, e, self.priority);
                Ok(())
            }
            Err(e) => {
                let stored = self.session.store.set_unavailable(m.id).await;
                claim.done(Err(e));
                stored
            }
        }
    }
}

/// Read what came and store it. `keep` says whether the message has to be kept as it is, durably if
/// it is the only copy; `None` if this has been done.
async fn take_in(
    session: &Arc<Session>,
    m: &StoredMessage,
    content: RemoteContent,
    keep: Option<bool>,
) -> Result<()> {
    if let Some(only_copy) = keep
        && let Some(raw) = read::raw_to_keep(&content, only_copy)
    {
        session
            .store
            .set_raw(m.id, intake::keep(&session.store, &raw, only_copy).await?)
            .await?;
    }
    let parts = m.parts.clone();
    let read = match compute(move || read::content(&parts, &content)).await {
        Ok(read) => read,
        Err(e) => {
            session.store.set_unavailable(m.id).await?;
            return Err(e);
        }
    };
    let Reading {
        body,
        preview,
        parts,
        headers,
    } = read;
    session.tell(
        session
            .store
            .set_content(
                m.id,
                Content {
                    body,
                    preview,
                    parts,
                    headers,
                },
            )
            .await?,
    );
    session.send(AppEvent::BodyReady { message_id: m.id });
    Ok(())
}
