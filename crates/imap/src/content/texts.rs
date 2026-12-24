//! The texts of many messages.

use super::{Opening, TOGETHER, gone, is_section};
use crate::{
    refs::{Place, split},
    session::{Event, LONG, Outcome, Session, outcome},
    wire::{
        command::Command,
        fetch::Fetch,
        response::Response,
        set::{from_unsorted, parts},
    },
};
use bytes::Bytes;
use pr_types::{
    ContentRequest, ContentSink, EncodedPart, Error, PartRole, RemoteContent, RemotePart, Result,
};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::AsyncWrite;

/// Texts of one message, all together. A response is collected as a whole, so this has to fit.
const MOST_TEXT: u64 = 12 << 20;
/// Whole messages are kept in memory, too, up to this size.
const MOST_RAW: usize = 64 << 20;

/// Requests that have not been answered yet. Each of them is answered once, whatever happens,
/// unless the connection or the sink fails.
pub(crate) struct Texts<'a> {
    places: Vec<(Place, Vec<Item<'a>>)>,
    sink: &'a dyn ContentSink,
}

/// A message that is still to come.
struct Item<'a> {
    request: &'a ContentRequest,
    uid: u32,
    /// The whole message.
    raw: bool,
    /// The parts to read, each up to `limit` bytes.
    texts: Vec<&'a RemotePart>,
    limit: u64,
    /// It gets a command of its own.
    alone: bool,
    /// The command that asks for it.
    asked: Option<u32>,
    got: Vec<(String, Option<Bytes>)>,
    /// The server has said something about it.
    seen: bool,
    /// The server has nothing to say about it.
    missing: bool,
}

impl<'a> Texts<'a> {
    /// Answers what can be answered without the server.
    pub async fn new(requests: &'a [ContentRequest], sink: &'a dyn ContentSink) -> Result<Self> {
        let mut places: Vec<(Place, Vec<Item<'a>>)> = Vec::new();
        for request in requests {
            match split(&request.r#ref)
                .and_then(|(place, uid)| Ok((place, Item::new(request, uid)?)))
            {
                // There is nothing to read in it.
                Ok((_, item)) if !item.raw && item.texts.is_empty() => {
                    sink.content(request.token, Ok(RemoteContent::Encoded(Vec::new())))
                        .await?;
                }
                Ok((place, item)) => match places.iter_mut().find(|(p, _)| *p == place) {
                    Some((_, items)) => items.push(item),
                    None => places.push((place, vec![item])),
                },
                Err(e) => sink.content(request.token, Err(e)).await?,
            }
        }
        Ok(Self { places, sink })
    }

    pub fn is_done(&self) -> bool {
        self.places.is_empty()
    }

    /// Asks the server for the rest. After an error it can be called again with another connection.
    pub async fn fetch(&mut self, s: &mut Session) -> Result<()> {
        while let Some((place, items)) = self.places.first_mut() {
            from_one_mailbox(s, place, items, self.sink).await?;
            self.places.remove(0);
        }
        Ok(())
    }
}

impl<'a> Item<'a> {
    fn new(request: &'a ContentRequest, uid: u32) -> Result<Self> {
        let is_text = |p: &&RemotePart| {
            p.mime.starts_with("text/") && (p.in_text || p.in_html || p.role == PartRole::Calendar)
        };
        let texts: Vec<&RemotePart> = request.parts.iter().filter(is_text).collect();
        // When nobody knows what is inside, the server could not say.
        let raw = request.want_raw || request.parts.is_empty();
        if !raw && !texts.iter().all(|p| is_section(&p.id)) {
            return Err(Error::invalid(
                "This is not the number of a part on an IMAP server",
            ));
        }
        let size = request
            .parts
            .iter()
            .fold(0_u64, |n, p| n.saturating_add(p.size));
        if raw && size > MOST_RAW as u64 {
            return Err(too_large());
        }
        let share = MOST_TEXT
            .checked_div(u64::try_from(texts.len()).unwrap_or(u64::MAX))
            .unwrap_or(MOST_TEXT);
        let limit = request.max_part_bytes.clamp(1, share.max(1));
        Ok(Self {
            request,
            uid,
            raw,
            texts,
            limit,
            alone: false,
            asked: None,
            got: Vec::new(),
            seen: false,
            missing: false,
        })
    }

    /// What to ask for.
    fn sections(&self) -> String {
        let one =
            |p: &&RemotePart| format!(" BODY.PEEK[{}]<0.{}>", p.id, self.limit.saturating_add(1));
        self.texts.iter().map(one).collect()
    }

    /// The text of a part, if the server has sent it.
    fn text(&self, part: &RemotePart) -> Option<&Bytes> {
        self.got
            .iter()
            .find(|(id, data)| *id == part.id && data.is_some())?
            .1
            .as_ref()
    }

    /// `None` if something is missing.
    fn content(&self) -> Option<RemoteContent> {
        let parts = self.texts.iter().map(|part| {
            let data = self.text(part)?;
            let limit = usize::try_from(self.limit).unwrap_or(usize::MAX);
            Some(EncodedPart {
                part: (*part).clone(),
                truncated: data.len() > limit,
                // Some servers send more than was asked for.
                data: data.slice(..data.len().min(limit)),
            })
        });
        parts
            .collect::<Option<Vec<_>>>()
            .map(RemoteContent::Encoded)
    }
}

/// Removes an item, and gives its result to the sink.
async fn answer(
    items: &mut Vec<Item<'_>>,
    at: usize,
    sink: &dyn ContentSink,
    result: Result<RemoteContent>,
) -> Result<()> {
    if at >= items.len() {
        return Ok(());
    }
    let token = items.remove(at).request.token;
    sink.content(token, result).await
}

async fn from_one_mailbox(
    s: &mut Session,
    place: &Place,
    items: &mut Vec<Item<'_>>,
    sink: &dyn ContentSink,
) -> Result<()> {
    let mut opening = Opening::begin(s, place).await?;
    loop {
        for item in items.iter_mut() {
            (item.asked, item.seen, item.missing) = (None, false, false);
            item.got.clear();
        }
        let mut problem = some_parts(s, &opening, items, sink).await?;
        if problem.is_none() {
            problem = whole(s, &opening, items, sink).await?;
        }
        // The server knows nothing of those that are left.
        if !items.is_empty() && problem.is_none() && opening.refresh(s).await? {
            continue;
        }
        while !items.is_empty() {
            answer(items, 0, sink, Err(problem.clone().unwrap_or_else(gone))).await?;
        }
        return Ok(());
    }
}

/// Fetches texts. Returns what is wrong with the mailbox.
async fn some_parts(
    s: &mut Session,
    opening: &Opening,
    items: &mut Vec<Item<'_>>,
    sink: &dyn ContentSink,
) -> Result<Option<Error>> {
    let limit = items
        .iter()
        .filter(|i| !i.raw)
        .map(|i| i.limit)
        .max()
        .unwrap_or(0);
    s.set_literal_limit(
        usize::try_from(limit.saturating_add(1))
            .ok()
            .map(|n| n.max(4096)),
    );
    let mut problem = None;
    loop {
        if problem.is_none() {
            ask(s, items).await?;
        }
        if !items.iter().any(|i| i.asked.is_some()) {
            break;
        }
        match s.event(LONG).await? {
            Event::Message(f) if opening.is_right(s) && !f.sections.is_empty() => {
                let at = items.iter().position(|i| {
                    i.asked.is_some() && f.uid == Some(i.uid) && i.content().is_none()
                });
                if let Some((at, item)) = at.and_then(|at| Some((at, items.get_mut(at)?))) {
                    item.seen = true;
                    item.got.extend(f.sections);
                    if let Some(content) = item.content() {
                        answer(items, at, sink, Ok(content)).await?;
                    }
                }
            }
            Event::Done(tag, outcome) => match opening.done(s, tag, &outcome) {
                Some(opened) => problem = opened.err(),
                None => ended(items, tag, outcome.is_ok()),
            },
            _ => {}
        }
    }
    s.set_literal_limit(None);
    Ok(problem)
}

/// A command has ended. What does that say about messages that have not come completely?
fn ended(items: &mut [Item<'_>], tag: u32, ok: bool) {
    let several = items.iter().filter(|i| i.asked == Some(tag)).count() > 1;
    for item in items.iter_mut().filter(|i| i.asked == Some(tag)) {
        item.asked = None;
        if ok && !item.seen {
            item.missing = true;
        } else if !ok && several && !item.seen {
            // One of them may be the reason.
            item.alone = true;
        } else {
            // The server cannot take it apart, but perhaps we can.
            item.raw = true;
        }
    }
}

/// Asks for the texts nobody has asked for yet, those with the same sections together.
async fn ask(s: &mut Session, items: &mut [Item<'_>]) -> Result<()> {
    let is_due = |i: &Item<'_>| !i.raw && !i.missing && i.asked.is_none();
    while let Some(first) = items.iter().find(|i| is_due(i)) {
        let (sections, alone, uid) = (first.sections(), first.alone, first.uid);
        let same = |i: &Item<'_>| {
            is_due(i)
                && if alone {
                    i.uid == uid
                } else {
                    !i.alone && i.sections() == sections
                }
        };
        let uids = from_unsorted(items.iter().filter(|i| same(i)).map(|i| i.uid).collect());
        for (some, text) in parts(&uids, TOGETHER) {
            let tag = s
                .send(&Command::new(format!("UID FETCH {text} (UID{sections})")))
                .await?;
            for item in items.iter_mut().filter(|i| same(i) && some.contains(i.uid)) {
                item.asked = Some(tag);
            }
        }
    }
    Ok(())
}

/// Fetches whole messages, and nothing else at the same time. Returns what is wrong with the
/// mailbox.
async fn whole(
    s: &mut Session,
    opening: &Opening,
    items: &mut Vec<Item<'_>>,
    sink: &dyn ContentSink,
) -> Result<Option<Error>> {
    enum News {
        Message(u32, Bytes),
        Done(u32, Outcome),
    }
    for item in items.iter_mut().filter(|i| i.raw) {
        item.asked = Some(
            s.send(&Command::new(format!(
                "UID FETCH {} (UID BODY.PEEK[])",
                item.uid
            )))
            .await?,
        );
    }
    let mut problem = None;
    while s.is_busy() {
        let mut body = Collect::default();
        let (size, response) = s.next_into(LONG, &mut body).await?;
        let news = match response {
            Response::Fetch(seq, c) => {
                let f = Fetch::parse(seq, c);
                let short = f
                    .sections
                    .into_iter()
                    .find(|(id, _)| id.is_empty())
                    .and_then(|(_, data)| data);
                let data = if size.is_some() {
                    Some(Bytes::from(body.data))
                } else {
                    short
                };
                f.uid.zip(data).map(|(uid, data)| News::Message(uid, data))
            }
            Response::Done(tag, answer) => Some(News::Done(tag, outcome(&answer))),
            _ => None,
        };
        match news {
            Some(News::Message(uid, data)) if opening.is_right(s) => {
                if let Some(at) = items.iter().position(|i| i.uid == uid && i.asked.is_some()) {
                    let content = if body.over {
                        Err(too_large())
                    } else {
                        Ok(RemoteContent::Raw(data))
                    };
                    answer(items, at, sink, content).await?;
                }
            }
            Some(News::Done(tag, outcome)) => {
                if let Some(opened) = opening.done(s, tag, &outcome) {
                    problem = opened.err();
                } else if let Some(at) = items.iter().position(|i| i.asked == Some(tag))
                    && problem.is_none()
                    && let Err(refused) = outcome
                {
                    answer(items, at, sink, Err(refused.error)).await?;
                }
            }
            _ => {}
        }
    }
    Ok(problem)
}

fn too_large() -> Error {
    Error::quota("This message is too large to be opened as a whole")
}

/// Keeps what is written to it, up to a limit.
#[derive(Default)]
struct Collect {
    data: Vec<u8>,
    over: bool,
}

impl AsyncWrite for Collect {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.over |= self.data.len().saturating_add(data.len()) > MOST_RAW;
        if self.over {
            self.data = Vec::new();
        } else {
            self.data.extend_from_slice(data);
        }
        Poll::Ready(Ok(data.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}
