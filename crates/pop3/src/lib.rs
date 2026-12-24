//! Mail from a drop box (POP3, RFC 1939).
//!
//! [`Pop3Provider`] implements [`MailProvider`] for servers that know one mailbox, no flags and no
//! folders, and that lock the mailbox while somebody is connected. The store on this device is the
//! only lasting copy. So the provider never reports that a message has disappeared, and it never
//! deletes one whose header is not the header of the message that was asked for.
//!
//! What it promises:
//!
//! * **Nothing is lost.** Every message the server lists is fetched, also if its id is missing, not
//!   unique, or has changed (`plan`). Messages are handed to the store before the session ends
//!   properly, because some servers delete what has been read at that point.
//! * **Nothing is deleted by accident.** Only `Delete` and `Discard` delete, in a session of their
//!   own that counts when the server has confirmed its end (`remove`).
//! * **The mailbox is not blocked.** The connection is closed as soon as nothing is left to do, and
//!   work in the background makes way for whatever the user is waiting for (`line`).
//!
//! | Module | |
//! |---|---|
//! | `session` | greeting, CAPA, STLS, signing in, QUIT |
//! | `line` | who may use the session |
//! | `plan` | what is new, and which ids can be trusted |
//! | `identity` | how a message is recognised |
//! | `download` | fetching for `sync` and `backfill` |
//! | `locate`, `fetch`, `section`, `remove` | single messages and parts of them |
//! | `trouble` | messages that the server cannot read |
//! | `body`, `reply`, `capabilities` | the protocol |

mod body;
mod capabilities;
mod download;
mod fetch;
mod identity;
mod line;
mod locate;
mod plan;
mod remove;
mod reply;
mod section;
mod session;
mod trouble;

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod testing;

use async_trait::async_trait;
use download::{Batch, INBOX, download};
use identity::Id;
use line::{Line, Open, Turn};
use locate::{Ids, Place, locate};
use plan::{Plan, Round, State};
use pr_net::NetContext;
use pr_types::{
    BackfillReport, ContentRequest, ContentSink, CredentialSource, Error, MailProvider,
    MailboxKind, MailboxRole, OpOutcome, Priority, ProviderCaps, RemoteMailbox, RemoteMessage,
    RemoteOp, RemotePart, RemoteQuery, RemoteRef, RemoteSignal, Result, ServerConfig, SyncContext,
    SyncReport, SyncScope, SyncState,
};
use session::Session;
use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{io::AsyncWrite, sync::mpsc, time::Instant};
use trouble::Trouble;

/// There is no push, so this is how long new mail may take to show up.
const POLL: Duration = Duration::from_secs(3 * 60);

/// One account on a POP3 server.
///
/// `sync` and `backfill` do about a second of work and are called again until they are done, as the
/// contract says; the session stays open for two seconds in between. `oldest_wanted` is ignored,
/// since a message that is not fetched exists nowhere else for the user to see. The first `sync`
/// fetches the newest fifty messages.
///
/// The server hands the mailbox to one session at a time. So there should be one provider per
/// account, and one that was only used to check an account has to be closed or dropped before the
/// next one signs in.
pub struct Pop3Provider {
    net: NetContext,
    server: ServerConfig,
    credentials: Arc<dyn CredentialSource>,
    line: Line,
    learned: Mutex<Learned>,
    trouble: Arc<Trouble>,
}

/// What is known about the server until the program ends.
#[derive(Default)]
struct Learned {
    /// How the latest connection was protected.
    security: Option<String>,
    login_delay: Option<Duration>,
    ids: Ids,
    /// When everything was compared, and everything that turned up was fetched.
    compared: Option<Instant>,
}

impl Pop3Provider {
    /// Does not connect yet.
    pub fn new(
        net: NetContext,
        server: ServerConfig,
        credentials: Arc<dyn CredentialSource>,
    ) -> Self {
        Self {
            net,
            server,
            credentials,
            line: Line::default(),
            learned: Mutex::default(),
            trouble: Arc::default(),
        }
    }

    /// Nothing can go wrong half-way while the lock is held.
    fn learned(&self) -> MutexGuard<'_, Learned> {
        self.learned.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn connect(&self) -> Result<Open> {
        let mut session = Session::open(&self.net, &self.server, &*self.credentials).await?;
        session.trouble = self.trouble.clone();
        let mut learned = self.learned();
        learned.security = Some(session.conn.security());
        learned.login_delay = session.caps.login_delay;
        let plan = None;
        Ok(Open { session, plan })
    }

    /// The session that is there, or a new one.
    async fn open(&self, turn: &mut Turn) -> Result<Open> {
        match turn.take().await {
            Some(open) => Ok(open),
            None => self.connect().await,
        }
    }

    /// Compares the mailbox with the store.
    async fn plan(
        &self,
        session: &mut Session,
        ctx: &dyn SyncContext,
        state: State,
        thorough: bool,
    ) -> Result<Plan> {
        let compared = self.learned().compared;
        let is_due = compared.is_none_or(|at| at.elapsed() > trouble::PAUSE);
        Plan::make(session, ctx, state, thorough || is_due).await
    }

    /// `sync` or `backfill` has done something for this plan.
    fn learn_from(&self, plan: &Plan) {
        let mut learned = self.learned();
        learned.ids = plan.state.ids();
        // Only the end counts. A connection that breaks in between would hide what the store does
        // not know about yet for as long as nothing changes. What `backfill` has left is in the
        // state.
        if plan.is_thorough && plan.new.is_empty() {
            learned.compared = Some(Instant::now());
        }
    }

    /// Runs something that reads single messages, in a session that others can go on with.
    async fn read<T>(
        &self,
        r: &RemoteRef,
        priority: Priority,
        work: impl AsyncFnOnce(&mut Session, u32) -> Result<T>,
    ) -> Result<T> {
        let id = address(r)?;
        let mut turn = self.line.turn(priority).await;
        let mut open = self.open(&mut turn).await?;
        let ids = self.learned().ids.clone();
        let mut places = locate(&mut open.session, &[id], &ids).await?;
        let number = match number_of(places.pop()) {
            Ok(number) => number,
            Err(e) => {
                turn.keep(open);
                return Err(e);
            }
        };
        let outcome = work(&mut open.session, number).await;
        // After an error nobody knows what is still on its way.
        if outcome.is_ok() && !open.session.is_lost {
            turn.keep(open);
        }
        outcome
    }
}

/// Leaves the session to whoever goes on with the plan, or ends it.
fn release(turn: Turn, open: Open) {
    match &open.plan {
        _ if open.session.is_lost => {}
        Some(plan) if !plan.is_done() => turn.keep(open),
        _ => turn.finish(open),
    }
}

fn address(r: &RemoteRef) -> Result<Id> {
    let id = match r {
        RemoteRef::Id(id) => Id::parse(id),
        RemoteRef::Uid { .. } => None,
    };
    id.ok_or_else(|| Error::not_found("This is not an address of a message in this account"))
}

/// The number of the message, or of one of its copies.
fn number_of(place: Option<Place>) -> Result<u32> {
    match place {
        Some(Place::At(numbers)) if let Some(number) = numbers.first().copied() => Ok(number),
        Some(Place::Hidden) => Err(locate::hidden()),
        _ => Err(Error::not_found(
            "The message is not on the server any more",
        )),
    }
}

/// Empty before the first `sync`.
fn state_of(ctx: &dyn SyncContext) -> Result<State> {
    let state = ctx.state().map(|state| state.decode()).transpose()?;
    Ok(state.unwrap_or_default())
}

#[async_trait]
impl MailProvider for Pop3Provider {
    async fn verify(&self) -> Result<ProviderCaps> {
        let mut turn = self.line.turn(Priority::Interactive).await;
        let mut open = self.open(&mut turn).await?;
        if let Err(refusal) = open.session.command("NOOP").await? {
            return Err(refusal.command());
        }
        let caps = ProviderCaps {
            drop_box: true,
            features: open.session.caps.features(),
            ..ProviderCaps::default()
        };
        // Whoever checks an account goes on with it.
        turn.keep(open);
        Ok(caps)
    }

    async fn list_mailboxes(&self) -> Result<Vec<RemoteMailbox>> {
        Ok(vec![RemoteMailbox {
            remote_id: INBOX.into(),
            path: vec!["Inbox".into()],
            parent: None,
            stable_id: None,
            role: Some(MailboxRole::Inbox),
            kind: MailboxKind::Folder,
            selectable: true,
            subscribed: true,
            can_rename: false,
            can_delete: false,
            total: None,
            unread: None,
            color: None,
        }])
    }

    fn scopes(&self, mailboxes: &[RemoteMailbox]) -> Vec<SyncScope> {
        if !mailboxes.iter().any(|m| m.remote_id == INBOX) {
            return Vec::new();
        }
        let delay = self.learned().login_delay.unwrap_or_default();
        vec![SyncScope {
            id: "pop3".into(),
            mailboxes: vec![INBOX.into()],
            rank: 0,
            poll: Some(POLL.max(delay)),
        }]
    }

    async fn sync(&self, _: &SyncScope, ctx: &dyn SyncContext) -> Result<SyncReport> {
        let state = state_of(ctx)?;
        let mut turn = self.line.turn(Priority::Background).await;
        let mut open = match turn.take().await {
            Some(open) if !is_outdated(&open) => open,
            // What arrived after that session began is not in it.
            old => {
                if let Some(old) = old {
                    old.session.quit().await;
                }
                self.connect().await?
            }
        };
        let session = &mut open.session;
        let mut plan = match open.plan.take() {
            Some(plan) => plan,
            None => self.plan(session, ctx, state.clone(), false).await?,
        };
        plan.round = Round::Begun;
        let interim = State {
            open: true,
            doubt: plan.doubt,
            ..state.clone()
        };
        let mut batch = Batch::new(ctx, SyncState::encode(&interim)?);
        let mut new = std::mem::take(&mut plan.new);
        download(session, &mut plan, &mut new, &mut batch, &turn.urgent).await?;
        plan.new = new;
        let more = !plan.new.is_empty();
        if more {
            batch.commit(None).await?;
        } else {
            plan.round = Round::Done;
            plan.state.missing |= plan.is_incomplete;
            let new = (plan.state != state).then(|| SyncState::encode(&plan.state));
            batch.commit(new.transpose()?).await?;
        }
        let added = batch.added;
        self.learn_from(&plan);
        open.plan = Some(plan);
        release(turn, open);
        Ok(SyncReport {
            added,
            more,
            ..SyncReport::default()
        })
    }

    async fn backfill(&self, _: &SyncScope, ctx: &dyn SyncContext) -> Result<BackfillReport> {
        let state = state_of(ctx)?;
        if state.complete {
            return Ok(BackfillReport {
                added: 0,
                done: true,
            });
        }
        let mut turn = self.line.turn(Priority::Background).await;
        let mut open = self.open(&mut turn).await?;
        let session = &mut open.session;
        let mut plan = match open.plan.take() {
            Some(plan) if plan.older.is_some() => plan,
            old => {
                let mut plan = self.plan(session, ctx, state.clone(), true).await?;
                plan.round = old.map_or(Round::NotBegun, |p| p.round);
                plan
            }
        };
        let mut older = plan.older.take().unwrap_or_default();
        let interim = State {
            doubt: plan.doubt,
            ..state.clone()
        };
        let mut batch = Batch::new(ctx, SyncState::encode(&interim)?);
        download(session, &mut plan, &mut older, &mut batch, &turn.urgent).await?;
        let done = older.is_empty();
        plan.older = Some(older);
        if !done {
            batch.commit(None).await?;
        } else {
            plan.state.complete = true;
            plan.state.doubt = false;
            plan.state.missing |= plan.is_incomplete;
            // The plan may know about new mail that `sync` has not fetched yet, so the rest stays.
            let state = State {
                complete: true,
                doubt: false,
                missing: state.missing || plan.state.missing,
                again: plan.state.again,
                ..state
            };
            batch.commit(Some(SyncState::encode(&state)?)).await?;
        }
        let added = batch.added;
        self.learn_from(&plan);
        open.plan = Some(plan);
        release(turn, open);
        Ok(BackfillReport { added, done })
    }

    async fn watch(&self, _: &[SyncScope], _: mpsc::Sender<RemoteSignal>) -> Result<()> {
        Err(Error::unsupported("POP3 does not announce new mail"))
    }

    async fn fetch_messages(&self, refs: &[RemoteRef]) -> Result<Vec<RemoteMessage>> {
        // Only for messages found by `search`, which does not exist here.
        let _ = refs;
        Err(Error::unsupported("POP3 cannot search"))
    }

    async fn fetch_content(
        &self,
        requests: Vec<ContentRequest>,
        priority: Priority,
        sink: &dyn ContentSink,
    ) -> Result<()> {
        let mut left = Vec::new();
        for request in requests {
            match address(&request.r#ref) {
                Ok(id) => left.push((request, id)),
                Err(e) => sink.content(request.token, Err(e)).await?,
            }
        }
        // Worked off from the end.
        left.reverse();
        while !left.is_empty() {
            let mut turn = self.line.turn(priority).await;
            let mut open = self.open(&mut turn).await?;
            let addresses: Vec<Id> = left.iter().map(|(_, id)| id.clone()).collect();
            let ids = self.learned().ids.clone();
            let mut places = locate(&mut open.session, &addresses, &ids).await?;
            let is_urgent = priority == Priority::Interactive;
            while let Some((request, _)) = left.pop() {
                let content = match number_of(places.pop()) {
                    Ok(number) => fetch::content(&mut open.session, number, &request).await?,
                    Err(e) => Err(e),
                };
                sink.content(request.token, content).await?;
                if open.session.is_lost || !is_urgent && turn.urgent.is_waiting() {
                    break;
                }
            }
            if !open.session.is_lost {
                turn.keep(open);
            }
        }
        Ok(())
    }

    async fn fetch_raw(
        &self,
        r: &RemoteRef,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        self.read(r, priority, async |session, number| {
            fetch::raw(session, number, out).await
        })
        .await
    }

    async fn fetch_part(
        &self,
        r: &RemoteRef,
        part: &RemotePart,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        self.read(r, priority, async |session, number| {
            fetch::part(session, number, part, out).await
        })
        .await
    }

    /// `Delete` and `Discard`, which do the same. A message that is not on the server any more
    /// counts as deleted.
    async fn apply(&self, op: RemoteOp<'_>, _retry: bool) -> Result<OpOutcome> {
        let (RemoteOp::Delete { refs } | RemoteOp::Discard { refs }) = op else {
            return Err(Error::unsupported(
                "A POP3 server can only keep a message or delete it",
            ));
        };
        if refs.is_empty() {
            return Ok(OpOutcome::default());
        }
        let mut turn = self.line.turn(Priority::Interactive).await;
        let open = match turn.take().await {
            // To delete something the session has to end, and with it goes what has been read.
            Some(open) if !open.session.unsaved => open,
            _ => self.connect().await?,
        };
        let ids = self.learned().ids.clone();
        remove::remove(open.session, refs, &ids).await
    }

    async fn search(&self, _: &RemoteQuery, _: u32) -> Result<Vec<RemoteRef>> {
        Err(Error::unsupported("POP3 cannot search"))
    }

    /// Of the latest connection, since there rarely is one at the moment.
    fn security(&self) -> Option<String> {
        self.learned().security.clone()
    }

    async fn trim(&self) {
        // If somebody has it, it is not idle.
        if let Some(mut turn) = self.line.idle()
            && let Some(open) = turn.take().await
        {
            open.session.quit().await;
        }
    }

    async fn close(&self) {
        let mut turn = self.line.turn(Priority::Interactive).await;
        if let Some(open) = turn.take().await {
            open.session.quit().await;
        }
    }
}

/// Whether `sync` needs a new session to see what is new.
fn is_outdated(open: &Open) -> bool {
    let has_begun = open.plan.as_ref().is_none_or(|p| p.round == Round::Begun);
    !has_begun && !open.session.is_too_early_for_another()
}
