//! Fetching messages and handing them over to the store.
//!
//! Requests are sent ahead of the answers, but only as many as are answered in a third of a second
//! at the present speed, because all of that has to be read before anybody else can use the
//! connection.

use crate::{
    identity::{Fingerprint, Id, header_len, received_at},
    line::Urgent,
    plan::{By, Candidate, Check, Plan},
    session::Session,
};
use bytes::Bytes;
use pr_types::{
    Error, Flags, HeaderData, RemoteChange, RemoteContent, RemoteFlags, RemoteMessage, RemoteRef,
    Result, SyncBatch, SyncContext, SyncState, Timestamp,
};
use std::{
    collections::VecDeque,
    ops::RangeInclusive,
    time::{Duration, SystemTime},
};
use tokio::time::Instant;

/// The only mailbox.
pub(crate) const INBOX: &str = "INBOX";
/// A message that is longer comes without its content, and no batch has more.
pub(crate) const MAX_CONTENT: usize = 4 * 1024 * 1024;
const MAX_BATCH: usize = 200;
/// How long messages wait for the store. The user wants to see them.
const COMMIT_EVERY: Duration = Duration::from_millis(400);
/// How long to go on before other work gets a turn.
const SLICE: Duration = Duration::from_secs(1);
/// How many bytes may be on their way in addition to the current message: at least enough for a
/// slow line with long delays, at most what the server has to keep for us.
const AHEAD: RangeInclusive<u64> = 32 * 1024..=256 * 1024;
const MAX_AHEAD: usize = 100;
/// What a header takes, more or less.
const HEADER: u64 = 4096;

/// Fetches the messages at the end of `list` for about a second, or until somebody more important
/// needs the connection. At least one message is worked off, and every one that was asked for.
/// What has arrived last stays in `batch`, so that it can be committed together with a state.
pub(crate) async fn download(
    session: &mut Session,
    plan: &mut Plan,
    list: &mut Vec<Candidate>,
    batch: &mut Batch<'_>,
    urgent: &Urgent,
) -> Result<()> {
    let start = Instant::now();
    let ctx = batch.ctx;
    let before = list.len();
    list.retain(|candidate| !session.trouble.is_left_out(candidate.number));
    plan.is_incomplete |= list.len() < before;
    let go_on = || start.elapsed() < SLICE && !urgent.is_waiting() && !ctx.is_cancelled();
    let mut download = Download {
        session,
        plan,
        list,
        asked: VecDeque::new(),
        ahead: 0,
        start,
        received: 0,
        batch,
    };
    let mut outcome = download.run(&go_on).await;
    if ctx.is_cancelled() {
        outcome = Err(Error::cancelled("Stopped"));
    }
    if outcome.is_err() {
        // Even if the connection broke: what has arrived is complete.
        batch.commit(None).await?;
    }
    outcome
}

struct Download<'a, 'c> {
    session: &'a mut Session,
    plan: &'a mut Plan,
    list: &'a mut Vec<Candidate>,
    /// Requests without an answer yet.
    asked: VecDeque<Request>,
    /// How much the answers take, more or less.
    ahead: u64,
    start: Instant,
    /// How much has been answered since then.
    received: u64,
    batch: &'a mut Batch<'c>,
}

struct Request {
    candidate: Candidate,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Message,
    /// The header, with TOP.
    Top,
    /// The header, with RETR because there is no TOP.
    Header,
}

impl Request {
    fn weight(&self) -> u64 {
        match self.kind {
            Kind::Top => HEADER,
            Kind::Message | Kind::Header => self.candidate.size.into(),
        }
    }
}

impl Download<'_, '_> {
    async fn run(&mut self, go_on: &(dyn Fn() -> bool + Send + Sync)) -> Result<()> {
        let mut is_first = true;
        loop {
            while (is_first || go_on())
                && self.has_room()
                && let Some(candidate) = self.list.pop()
            {
                self.ask(candidate);
                is_first = false;
            }
            let Some(request) = self.asked.pop_front() else {
                return Ok(());
            };
            let weight = request.weight();
            self.ahead = self.ahead.saturating_sub(weight);
            self.receive(request).await?;
            self.received = self.received.saturating_add(weight);
            if self.session.is_lost {
                // The others are not going to be answered.
                let asked = std::mem::take(&mut self.asked).into_iter().rev();
                self.list.extend(asked.map(|request| request.candidate));
                return Ok(());
            }
            self.report();
        }
    }

    /// Whether more can be asked for before the next answer.
    fn has_room(&self) -> bool {
        if self.asked.is_empty() {
            return true;
        }
        let millis = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        let speed = self.received.saturating_mul(1000) / millis.max(1);
        let limit = (speed / 3).clamp(*AHEAD.start(), *AHEAD.end());
        self.session.caps.pipelining && self.ahead < limit && self.asked.len() < MAX_AHEAD
    }

    fn ask(&mut self, candidate: Candidate) {
        let fits = candidate.size as usize <= MAX_CONTENT;
        let is_missing = candidate.check != Check::Needed;
        // Without TOP a header takes as long as the message.
        let kind = if fits && (is_missing || !self.session.has_top()) {
            self.session
                .queue(format_args!("RETR {}", candidate.number));
            Kind::Message
        } else if self.session.ask_header(candidate.number) {
            Kind::Top
        } else {
            Kind::Header
        };
        let request = Request { candidate, kind };
        self.ahead += request.weight();
        self.asked.push_back(request);
    }

    async fn receive(&mut self, Request { candidate, kind }: Request) -> Result<()> {
        if kind == Kind::Message {
            self.batch.make_room(candidate.size as usize).await?;
        }
        self.session.send_requests().await?;
        let trouble = self.session.trouble.clone();
        trouble.wait_for(candidate.number);
        if let Err(refusal) = self.session.answer().await? {
            let error = refusal.command();
            if error.kind.is_transient() {
                return Err(error);
            }
            trouble.is_over(candidate.number);
            if kind == Kind::Top {
                // Perhaps it only pretends to know the command.
                self.session.no_top = true;
                self.list.push(candidate);
            } else {
                tracing::warn!(kind = ?error.kind, "the server does not hand out a message");
                self.plan.is_incomplete = true;
            }
            return Ok(());
        }
        let mut size = u64::from(candidate.size);
        let (header, content) = if kind == Kind::Message {
            let (raw, is_complete) = self.session.message(candidate.size, MAX_CONTENT).await?;
            let raw = Bytes::from(raw);
            size = match is_complete {
                true => raw.len() as u64,
                false => size.max(raw.len() as u64),
            };
            (raw.slice(..header_len(&raw)), is_complete.then_some(raw))
        } else {
            (self.session.header().await?, None)
        };
        trouble.is_over(candidate.number);
        let fingerprint = Fingerprint::of(&header);
        if candidate.number == self.plan.state.count {
            self.plan.state.last = fingerprint.to_string();
        }
        let is_needed = candidate.check == Check::Needed;
        if is_needed && let Some(by) = self.plan.known.find(fingerprint, &candidate.uidl) {
            let again = &mut self.plan.state.again;
            *again = again.saturating_add(u32::from(by == By::Content));
            return Ok(());
        }
        if kind != Kind::Message && candidate.size as usize <= MAX_CONTENT {
            // It is not here, so now for all of it.
            let check = Check::Done;
            self.list.push(Candidate { check, ..candidate });
            return Ok(());
        }
        if candidate.check != Check::Settled {
            self.plan.known.add(fingerprint, &candidate.uidl);
        }
        let uidl = candidate.uidl.into();
        let id = Id { fingerprint, uidl };
        self.batch.add(describe(&id, header, size, content)).await
    }

    fn report(&self) {
        let older = self.plan.older.as_ref().map_or(0, Vec::len);
        let left = self.list.len() + self.asked.len() + self.plan.new.len() + older;
        let total = u64::from(self.plan.state.count);
        let done = total.saturating_sub(left as u64);
        self.batch.ctx.progress(done, Some(total));
    }
}

/// A message as the store wants it.
pub(crate) fn describe(id: &Id, header: Bytes, size: u64, content: Option<Bytes>) -> RemoteMessage {
    RemoteMessage {
        r#ref: RemoteRef::Id(id.to_string()),
        global_id: None,
        thread_key: None,
        mailboxes: vec![INBOX.to_owned()],
        // POP3 knows nothing of the kind.
        flags: RemoteFlags {
            known: Flags::empty(),
            set: Flags::empty(),
        },
        revision: None,
        received_at: received_at(&header, now()),
        size,
        headers: HeaderData::Raw(header),
        parts: Vec::new(),
        preview: None,
        content: content.map(RemoteContent::Raw),
    }
}

fn now() -> Timestamp {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0, |d| {
        Timestamp::try_from(d.as_secs()).unwrap_or(Timestamp::MAX)
    })
}

/// Collects messages until they are worth a transaction.
pub(crate) struct Batch<'a> {
    ctx: &'a dyn SyncContext,
    /// The state that goes with every batch but the last one.
    interim: SyncState,
    changes: Vec<RemoteChange>,
    bytes: usize,
    since: Instant,
    /// How many have been committed.
    pub added: u32,
}

impl<'a> Batch<'a> {
    pub fn new(ctx: &'a dyn SyncContext, interim: SyncState) -> Self {
        Self {
            ctx,
            interim,
            changes: Vec::new(),
            bytes: 0,
            since: Instant::now(),
            added: 0,
        }
    }

    /// Makes sure that this much more does not make the batch too large.
    async fn make_room(&mut self, bytes: usize) -> Result<()> {
        if self.bytes.saturating_add(bytes) > MAX_CONTENT {
            self.commit(None).await?;
        }
        Ok(())
    }

    async fn add(&mut self, message: RemoteMessage) -> Result<()> {
        let bytes = match &message.content {
            Some(RemoteContent::Raw(raw)) => raw.len(),
            _ => HEADER as usize,
        };
        // Not afterwards, because the last messages should go together with the state.
        if self.changes.len() >= MAX_BATCH || self.since.elapsed() >= COMMIT_EVERY {
            self.commit(None).await?;
        }
        // The announced size may have been wrong.
        self.make_room(bytes).await?;
        self.bytes += bytes;
        self.changes.push(RemoteChange::Upsert(Box::new(message)));
        Ok(())
    }

    /// `state` is what holds with everything that has been added.
    pub async fn commit(&mut self, state: Option<SyncState>) -> Result<()> {
        let changes = std::mem::take(&mut self.changes);
        self.bytes = 0;
        self.since = Instant::now();
        if changes.is_empty() && state.is_none() {
            return Ok(());
        }
        let added = u32::try_from(changes.len()).unwrap_or(u32::MAX);
        let state = Some(state.unwrap_or_else(|| self.interim.clone()));
        self.ctx.commit(SyncBatch { changes, state }).await?;
        self.added = self.added.saturating_add(added);
        Ok(())
    }
}
