//! Getting messages from the server that are not on this device.

use super::files::{check_room, disk};
use super::mbox::Mbox;
use super::{Export, Out};
use crate::account::{Account, Arriving};
use async_trait::async_trait;
use pr_store::StoredMessage;
use pr_types::{
    ContentRequest, ContentSink, ErrorKind, Flags, MessageHeaders, MessageId, Priority,
    RemoteContent, RemotePart, RemoteRef, Result, Timestamp,
};
use std::collections::HashMap;
use std::io;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

/// Messages that are asked for together …
const TOGETHER: usize = 50;
/// … as long as they are not larger than this in all. Larger ones never are in memory as a whole.
const SMALL: u64 = if cfg!(test) { 64 << 10 } else { 4 << 20 };
/// Taken for the size of a message if the server has not told it.
const UNKNOWN: u64 = SMALL / 4;
/// So often a message is looked for that is never where it was said to be.
const MOVES: u32 = 5;
/// If the connection breaks on so many messages in a row, that is not because of the messages.
const UNLUCKY: u32 = 3;
/// The server has moved a message, and that is about to be noted here.
const NOTED_WITHIN: Duration = Duration::from_secs(3);

/// A message that the server has.
pub(super) struct Wanted {
    /// If it is known here, it can be found again when it has moved.
    pub id: Option<MessageId>,
    pub r#ref: RemoteRef,
    pub size: u64,
    pub parts: Vec<RemotePart>,
    pub sender: String,
    pub received_at: Timestamp,
    pub flags: Flags,
}

impl Wanted {
    /// `None` if nobody knows just now where it is.
    pub fn known(m: StoredMessage) -> Option<Self> {
        let sender = sender(&m.headers).to_owned();
        let (size, parts, received_at, flags) = (m.size, m.parts, m.received_at, m.flags);
        Some(Self {
            id: Some(m.id),
            r#ref: m.r#ref?,
            size,
            parts,
            sender,
            received_at,
            flags,
        })
    }
}

/// The address that errors would have gone to. Empty if there is none.
pub(super) fn sender(h: &MessageHeaders) -> &str {
    let from = || h.from.first().map_or("", |a| a.email.as_str());
    h.return_path.as_deref().unwrap_or_else(from)
}

/// Where a message is that was looked for.
pub(super) enum Found {
    At(Box<StoredMessage>),
    Gone,
    /// It exists, but its address does not become known.
    Lost,
}

impl Export {
    /// Write this message, together with the next ones.
    pub async fn want(&mut self, out: &mut Out, w: Wanted) -> Result<()> {
        let size = if w.size == 0 { UNKNOWN } else { w.size };
        if out.wanted.len() == TOGETHER || out.size.saturating_add(size) > SMALL {
            self.fetch(out).await?;
        }
        out.size = out.size.saturating_add(size);
        out.wanted.push(w);
        Ok(())
    }

    /// Get those that have been waiting for others.
    pub async fn fetch(&mut self, out: &mut Out) -> Result<()> {
        let mut wanted = std::mem::take(&mut out.wanted);
        check_room(&self.folder, std::mem::take(&mut out.size)).await?;
        if wanted.len() > 1 {
            wanted = self.together(out, wanted).await?;
        }
        for w in wanted {
            self.alone(out, w).await?;
        }
        Ok(())
    }

    /// Ask for all of these at once. Returns those that have to be looked at one by one.
    async fn together(&mut self, out: &mut Out, mut wanted: Vec<Wanted>) -> Result<Vec<Wanted>> {
        let mut odd = Vec::new();
        let mut tries = 0;
        while !wanted.is_empty() {
            let a = self.server.connected(&mut self.progress).await?;
            let request = |(w, token): (&Wanted, u64)| ContentRequest {
                token,
                r#ref: w.r#ref.clone(),
                parts: w.parts.clone(),
                want_raw: true,
                max_part_bytes: SMALL,
            };
            let requests = wanted.iter().zip(0..).map(request).collect();
            let waiting: HashMap<u64, Wanted> = (0..).zip(wanted).collect();
            let taking = Taking {
                mbox: out.mbox().await?,
                waiting,
                odd: Vec::new(),
                disk: None,
                done: 0,
            };
            let sink = Sink {
                taking: Mutex::new(taking),
                arriving: Arriving::default(),
            };
            let call = a
                .link
                .provider
                .fetch_content(requests, Priority::Background, &sink);
            let result = a.answer(&sink.arriving, call).await;
            let taken = sink.taking.into_inner();
            if let Some(e) = taken.disk {
                return Err(disk(e));
            }
            if taken.done > 0 {
                self.worked(&a);
                tries = 0;
            }
            (0..taken.done).for_each(|_| self.progress.one());
            odd.extend(taken.odd);
            let mut left: Vec<(u64, Wanted)> = taken.waiting.into_iter().collect();
            left.sort_by_key(|(token, _)| *token);
            wanted = left.into_iter().map(|(_, w)| w).collect();
            match result {
                // It has not said a word about the others.
                Ok(()) => odd.append(&mut wanted),
                Err(e) => {
                    if let Err(e) = self
                        .server
                        .again(&mut self.progress, &a, &mut tries, e)
                        .await
                    {
                        if e.kind.needs_user() {
                            return Err(e);
                        }
                        odd.append(&mut wanted);
                    }
                }
            }
        }
        Ok(odd)
    }

    /// Ask for one message, which may be of any size.
    async fn alone(&mut self, out: &mut Out, mut w: Wanted) -> Result<()> {
        let (mut tries, mut moves) = (0, 0);
        loop {
            let a = self.server.connected(&mut self.progress).await?;
            let mbox = out.mbox().await?;
            mbox.begin(&w.sender, w.received_at, w.flags)
                .await
                .map_err(disk)?;
            let arriving = Arriving::default();
            let mut counted = arriving.counting(mbox);
            let call = a
                .link
                .provider
                .fetch_raw(&w.r#ref, Priority::Background, &mut counted);
            let result = a.answer(&arriving, call).await;
            if let Some(e) = mbox.trouble() {
                return Err(disk(e));
            }
            let Err(e) = result else {
                mbox.end().await.map_err(disk)?;
                self.worked(&a);
                self.progress.one();
                return Ok(());
            };
            mbox.forget().await.map_err(disk)?;
            if matches!(e.kind, ErrorKind::NotFound | ErrorKind::StateExpired) {
                a.heard(None);
                moves += 1;
                let found = match w.id {
                    Some(id) if moves <= MOVES => self.find(id, Some(&w.r#ref)).await?,
                    _ => Found::Gone,
                };
                match found {
                    Found::At(m) if m.r#ref.is_some() => w.r#ref = m.r#ref.unwrap_or(w.r#ref),
                    Found::Lost => {
                        self.withhold();
                        return Ok(());
                    }
                    _ => {
                        self.miss();
                        return Ok(());
                    }
                }
                continue;
            }
            if let Err(e) = self
                .server
                .again(&mut self.progress, &a, &mut tries, e)
                .await
            {
                if e.is_transient() {
                    self.unlucky += 1;
                }
                // One that wants to be left alone for hours means all of them.
                if e.kind.needs_user()
                    || e.kind == ErrorKind::RateLimited
                    || self.unlucky >= UNLUCKY
                {
                    return Err(e);
                }
                tracing::warn!(kind = ?e.kind, size = w.size, "a message could not be exported");
                {
                    self.withhold();
                    return Ok(());
                }
            }
        }
    }

    /// Look a message up. If it has no address, or only the one that is wrong, that may change in a moment.
    pub async fn find(&mut self, id: MessageId, wrong: Option<&RemoteRef>) -> Result<Found> {
        let start = Instant::now();
        loop {
            let m = match self.s.store.message(id).await {
                Err(e) if e.kind == ErrorKind::NotFound => return Ok(Found::Gone),
                m => m?,
            };
            let (limit, otherwise) = match &m.r#ref {
                Some(r) if Some(r) != wrong => return Ok(Found::At(Box::new(m))),
                None if self.is_shown(&m).await? => (self.patience, Found::Lost),
                // It may turn up in another mailbox.
                _ => (self.patience.min(NOTED_WITHIN), Found::Gone),
            };
            if start.elapsed() >= self.s.pace(limit) {
                // Many can be gone at once.
                self.patience = self.patience.saturating_sub(limit);
                return Ok(otherwise);
            }
            if let Ok(a) = self.s.account(self.account) {
                a.operations_queued();
            }
            tokio::time::sleep(self.s.pace(Duration::from_millis(300))).await;
        }
    }

    /// Whether the user still sees a message.
    async fn is_shown(&self, m: &StoredMessage) -> Result<bool> {
        match self.s.store.thread(m.thread_id).await {
            Err(e) if e.kind == ErrorKind::NotFound => Ok(false),
            t => Ok(t?.messages.iter().any(|shown| shown.id == m.id)),
        }
    }

    fn worked(&mut self, a: &Account) {
        self.server.answered(a);
        self.unlucky = 0;
    }
    /// The message does not exist any more.
    pub fn miss(&mut self) {
        self.gone += 1;
        self.progress.one();
    }
    /// The message exists, but cannot be had.
    pub fn withhold(&mut self) {
        self.withheld += 1;
        self.progress.one();
    }
}

/// Writes messages to the file as they come in.
struct Sink<'a> {
    taking: Mutex<Taking<'a>>,
    arriving: Arriving,
}

struct Taking<'a> {
    mbox: &'a mut Mbox,
    waiting: HashMap<u64, Wanted>,
    /// Those that could not be had like this.
    odd: Vec<Wanted>,
    disk: Option<io::Error>,
    done: u32,
}

#[async_trait]
impl ContentSink for Sink<'_> {
    async fn content(&self, token: u64, result: Result<RemoteContent>) -> Result<()> {
        let _storing = self.arriving.storing();
        let mut t = self.taking.lock().await;
        let Some(w) = t.waiting.remove(&token) else {
            return Ok(());
        };
        let raw = match result {
            Ok(RemoteContent::Raw(raw)) => raw,
            Err(e) if e.is_transient() => {
                t.waiting.insert(token, w);
                return Err(e);
            }
            _ => {
                t.odd.push(w);
                return Ok(());
            }
        };
        let written = async {
            t.mbox.begin(&w.sender, w.received_at, w.flags).await?;
            t.mbox.write_all(&raw).await?;
            t.mbox.end().await
        };
        match written.await {
            Ok(()) => {
                t.done += 1;
                Ok(())
            }
            Err(e) => {
                let error = disk(e.kind().into());
                t.disk = Some(e);
                Err(error)
            }
        }
    }
}
