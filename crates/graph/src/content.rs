//! The content of messages: the text of many at once, whole messages and parts as streams.
//!
//! The service keeps one body per message, as plain text or as HTML, and converts it. It is asked
//! for in the form in which the message has it. Two kinds of messages are only complete in their
//! MIME form (`concepts/outlook-get-mime-message.md`): signed and encrypted ones, which are handed
//! on as they are, and invitations, whose calendar entry is nowhere else.

use crate::GraphProvider;
use crate::api::{Call, Failure, Item, Lane, Path, Refusal, concerns_account};
use crate::json_text::TextReader;
use crate::message::id_of;
use crate::message::parts::{CALENDAR, ELSEWHERE, HTML, TEXT};
use crate::mime::{Event, Splitter, decode};
use crate::model::Text;
use base64::Engine as _;
use base64::alphabet::URL_SAFE;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use bytes::Bytes;
use futures_util::stream::{self, StreamExt, TryStreamExt};
use pr_types::transfer::TransferDecoder;
use pr_types::{
    ContentRequest, ContentSink, EncodedPart, Error, ErrorKind, Priority, RemoteContent,
    RemotePart, RemoteRef, Result,
};
use serde::Deserialize;
use tokio::io::{AsyncWrite, AsyncWriteExt};

/// Text or messages expected in one answer.
const BATCH: u64 = 4 << 20;
const ITEMS: usize = 20;
/// Something larger comes alone, so that reading can stop where enough of it is there.
const LARGE: u64 = 1 << 20;
/// What a batch may have at most. Characters can take six bytes in JSON.
const LIMIT: usize = 32 << 20;
/// Requests under way at once, as far as the lane allows.
const AHEAD: usize = 4;
/// Whole messages up to this size are handed over in memory. For larger ones there is `fetch_raw`.
const MAX_RAW: usize = 64 << 20;
/// More text of one part than this is never kept in memory.
const MAX_TEXT: u64 = 16 << 20;
/// The largest that Exchange can be configured to accept has 150 MB, before encoding.
const MAX_MESSAGE: u64 = 512 << 20;

/// `concepts/json-batching.md` calls it "base64 URL-encoded". Whether it is padded it does not say.
const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &URL_SAFE,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// One message of a request.
struct Wanted {
    token: u64,
    id: String,
    /// The part that is the body.
    body: Option<RemotePart>,
    calendar: Option<RemotePart>,
    /// An estimate.
    size: u64,
    max: usize,
}

enum Job {
    Texts(Vec<Wanted>),
    /// One whose text may be large.
    Text(Wanted),
    Meeting(Wanted),
    Raws(Vec<Wanted>),
    Raw(Wanted),
}

fn is_protected(p: &RemotePart) -> bool {
    p.mime.contains("pkcs7-mime") || p.mime == "application/pgp-encrypted"
}

impl Job {
    fn sort(requests: Vec<ContentRequest>) -> (Vec<Self>, Vec<(u64, Error)>) {
        let (mut jobs, mut failed) = (Vec::new(), Vec::new());
        let (mut texts, mut raws) = (Vec::new(), Vec::new());
        for r in requests {
            let id = match id_of(&r.r#ref) {
                Ok(id) => id.to_owned(),
                Err(e) => {
                    failed.push((r.token, e));
                    continue;
                }
            };
            let total = r
                .parts
                .iter()
                .fold(0u64, |sum, p| sum.saturating_add(p.size));
            let whole = r.want_raw || r.parts.iter().any(is_protected);
            let find = |ids: &[&str]| {
                r.parts
                    .iter()
                    .find(|p| ids.contains(&p.id.as_str()))
                    .cloned()
            };
            let body = find(&[HTML, TEXT]);
            let calendar = find(&[CALENDAR]);
            let max = usize::try_from(r.max_part_bytes.clamp(1, MAX_TEXT)).unwrap_or(usize::MAX);
            let mut w = Wanted {
                token: r.token,
                id,
                body,
                calendar,
                size: 0,
                max,
            };
            // Without a body of ours, the message is one we could not make sense of, or it has been
            // read as MIME already.
            if whole || w.body.is_none() {
                // Without attachments, the size of a sealed message is that of its only part.
                w.size = if r.parts.is_empty() {
                    u64::MAX
                } else {
                    total.saturating_mul(4) / 3
                };
                if w.size <= LARGE {
                    raws.push(w)
                } else {
                    jobs.push(Self::Raw(w))
                }
            } else if w.calendar.is_some() {
                jobs.push(Self::Meeting(w));
            } else {
                w.size = w.body.as_ref().map_or(0, |p| p.size);
                if w.size <= LARGE {
                    texts.push(w)
                } else {
                    jobs.push(Self::Text(w))
                }
            }
        }
        let batches = into_batches(texts).into_iter().map(Self::Texts);
        jobs.splice(
            0..0,
            batches.chain(into_batches(raws).into_iter().map(Self::Raws)),
        );
        (jobs, failed)
    }
}

fn into_batches(wanted: Vec<Wanted>) -> Vec<Vec<Wanted>> {
    let mut out: Vec<Vec<Wanted>> = Vec::new();
    let mut size = 0;
    for w in wanted {
        size += w.size + 2000;
        match out.last_mut() {
            Some(last) if last.len() < ITEMS && size <= BATCH => last.push(w),
            _ => {
                size = w.size + 2000;
                out.push(vec![w]);
            }
        }
    }
    out
}

async fn deliver(sink: &dyn ContentSink, token: u64, content: Result<RemoteContent>) -> Result<()> {
    match content {
        Err(e) if concerns_account(&e) => Err(e),
        content => sink.content(token, content).await,
    }
}

#[derive(Deserialize)]
struct WithBody {
    #[serde(default, deserialize_with = "crate::model::lenient")]
    body: Option<Text>,
}

fn message(id: &str) -> Path {
    Path::new("/me/messages").id(id)
}

/// The body in the form that `part` says, and as it was sent.
fn body_of(id: &str, part: Option<&RemotePart>) -> (Path, &'static str) {
    let text = part.is_some_and(|p| p.id == TEXT);
    // `concepts/outlook-create-send-messages.md`: without the second preference the service removes
    // what it takes for unsafe. We do that ourselves, and must not depend on both ideas agreeing.
    let prefer = if text {
        "outlook.body-content-type=\"text\""
    } else {
        "outlook.body-content-type=\"html\", outlook.allow-unsafe-html"
    };
    (message(id).query("$select", "body"), prefer)
}

/// Texts that belong to one message, in UTF-8, and whether they are cut off.
#[derive(Default)]
struct Texts {
    text: Option<(String, bool)>,
    html: Option<(String, bool)>,
    calendar: Option<(String, bool)>,
}

impl Texts {
    fn into_content(self, w: &Wanted) -> RemoteContent {
        let cut = [&self.text, &self.html, &self.calendar]
            .into_iter()
            .flatten()
            .any(|(_, cut)| *cut);
        if !cut {
            let [text, html, calendar] =
                [self.text, self.html, self.calendar].map(|t| t.map(|(t, _)| t));
            return RemoteContent::Decoded {
                text,
                html,
                calendar,
            };
        }
        // Only this form can say so. It needs the parts that the store knows.
        let body = w
            .body
            .as_ref()
            .and_then(|p| Some((p, if p.id == TEXT { self.text } else { self.html }?)));
        let calendar = w.calendar.as_ref().zip(self.calendar);
        let encoded = |(part, (text, truncated)): (&RemotePart, (String, bool))| EncodedPart {
            part: part.clone(),
            data: text.into(),
            truncated,
        };
        RemoteContent::Encoded(body.into_iter().chain(calendar).map(encoded).collect())
    }
}

/// At most `max` bytes of it.
fn cut(mut text: String, max: usize) -> (String, bool) {
    let long = text.len() > max;
    if long {
        text.truncate(text.floor_char_boundary(max));
    }
    (text, long)
}

impl GraphProvider {
    pub(crate) async fn contents(
        &self,
        requests: Vec<ContentRequest>,
        priority: Priority,
        sink: &dyn ContentSink,
    ) -> Result<()> {
        let (jobs, failed) = Job::sort(requests);
        for (token, e) in failed {
            sink.content(token, Err(e)).await?;
        }
        let lane = Lane::from(priority);
        stream::iter(jobs)
            .map(|job| self.job(job, lane, sink))
            .buffer_unordered(AHEAD)
            .try_collect::<()>()
            .await
    }

    async fn job(&self, job: Job, lane: Lane, sink: &dyn ContentSink) -> Result<()> {
        match job {
            Job::Texts(some) => {
                let item = |w: &Wanted| {
                    let (path, prefer) = body_of(&w.id, w.body.as_ref());
                    Item::get(path).prefer(prefer)
                };
                let answers = self
                    .api
                    .batch(
                        lane,
                        &some.iter().map(item).collect::<Vec<_>>(),
                        ITEMS,
                        LIMIT,
                    )
                    .await;
                for (w, answer) in some.iter().zip(answers) {
                    let content = match answer {
                        Ok(answer) => answer.json::<WithBody>().and_then(|body| text_of(body, w)),
                        Err(refusal) if is_too_much(&refusal) => self.text(w, lane).await,
                        Err(refusal) => Err(refusal.into()),
                    };
                    deliver(sink, w.token, content).await?;
                }
                Ok(())
            }
            Job::Text(w) => deliver(sink, w.token, self.text(&w, lane).await).await,
            Job::Meeting(w) => {
                let content = self
                    .texts_of_mime(&w.id, w.max, lane)
                    .await
                    .map(|t| t.into_content(&w));
                deliver(sink, w.token, content).await
            }
            Job::Raws(some) => {
                let items: Vec<Item> = some
                    .iter()
                    .map(|w| Item::get(message(&w.id).then("/$value")))
                    .collect();
                let answers = self.api.batch(lane, &items, ITEMS, LIMIT).await;
                for (w, answer) in some.iter().zip(answers) {
                    let content =
                        match answer.map(|a| a.json::<String>().ok().and_then(|s| decoded(&s))) {
                            Ok(Some(raw)) => Ok(RemoteContent::Raw(raw)),
                            // Not in a form that we understand.
                            Ok(None) => self.raw(w, lane).await,
                            Err(refusal) if is_too_much(&refusal) => self.raw(w, lane).await,
                            Err(refusal) => Err(refusal.into()),
                        };
                    deliver(sink, w.token, content).await?;
                }
                Ok(())
            }
            Job::Raw(w) => deliver(sink, w.token, self.raw(&w, lane).await).await,
        }
    }

    async fn raw(&self, w: &Wanted, lane: Lane) -> Result<RemoteContent> {
        let reply = self
            .api
            .call(&Call::get(message(&w.id).then("/$value"), lane))
            .await?;
        match reply.bytes(MAX_RAW).await {
            Ok(raw) => Ok(RemoteContent::Raw(raw)),
            Err(e) if e.kind == ErrorKind::Protocol => Err(Error::unsupported(
                "The message is too large to be shown at once",
            )),
            Err(e) => Err(e),
        }
    }

    /// The body of one message, no more of it than is wanted.
    async fn text(&self, w: &Wanted, lane: Lane) -> Result<RemoteContent> {
        let (path, prefer) = body_of(&w.id, w.body.as_ref());
        let mut reply = self.api.call(&Call::get(path, lane).prefer(prefer)).await?;
        let mut reader = TextReader::new(&["body", "content"]);
        let mut text = Vec::new();
        while !reader.done
            && text.len() <= w.max
            && let Some(chunk) = reply.chunk().await?
        {
            reader.push(&chunk, &mut text)?;
        }
        if !reader.done && text.len() <= w.max {
            return Err(no_text());
        }
        let text = Some(cut(String::from_utf8_lossy(&text).into_owned(), w.max));
        let is_text = w.body.as_ref().is_some_and(|p| p.id == TEXT);
        let texts = if is_text {
            Texts {
                text,
                ..Texts::default()
            }
        } else {
            Texts {
                html: text,
                ..Texts::default()
            }
        };
        Ok(texts.into_content(w))
    }

    /// Text and calendar entry from the MIME form of a message.
    async fn texts_of_mime(&self, id: &str, max: usize, lane: Lane) -> Result<Texts> {
        let mut reply = self
            .api
            .call(&Call::get(message(id).then("/$value"), lane))
            .await?;
        let mut splitter = Splitter::new();
        let mut found = Collector {
            max,
            open: false,
            parts: Vec::new(),
        };
        while !found.has_all()
            && let Some(chunk) = reply.chunk().await?
        {
            splitter.push(&chunk, &mut |event| found.take(event))?;
        }
        splitter.finish(&mut |event| found.take(event))?;
        Ok(found.finish())
    }

    /// Streams a whole message.
    pub(crate) async fn stream_message(
        &self,
        r: &RemoteRef,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        let path = message(id_of(r)?).then("/$value");
        self.api
            .call(&Call::get(path, priority.into()))
            .await?
            .copy(out, MAX_MESSAGE)
            .await
    }

    /// Streams one part.
    pub(crate) async fn stream_part(
        &self,
        r: &RemoteRef,
        part: &RemotePart,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        let (id, lane) = (id_of(r)?, Lane::from(priority));
        match part.id.as_str() {
            HTML | TEXT => self.stream_body(id, part, lane, out).await,
            CALENDAR => {
                let texts = self.texts_of_mime(id, MAX_TEXT as usize, lane).await?;
                let (text, _) = texts
                    .calendar
                    .ok_or_else(|| Error::not_found("The message has no calendar entry"))?;
                write(out, text.as_bytes()).await
            }
            _ if part.mime == ELSEWHERE => Err(elsewhere()),
            section if is_section(section) => self.stream_section(id, section, lane, out).await,
            attachment => {
                let path = message(id)
                    .then("/attachments")
                    .id(attachment)
                    .then("/$value");
                match self.api.call(&Call::get(path, lane)).await {
                    Ok(reply) => reply.copy(out, MAX_MESSAGE).await,
                    // `api-reference/v1.0/api/attachment-get.md`: that is what links answer.
                    Err(Failure::Refused(p)) if p.status == 405 => Err(elsewhere()),
                    Err(e) => Err(e.into()),
                }
            }
        }
    }

    async fn stream_body(
        &self,
        id: &str,
        part: &RemotePart,
        lane: Lane,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        let (path, prefer) = body_of(id, Some(part));
        let mut reply = self.api.call(&Call::get(path, lane).prefer(prefer)).await?;
        let mut reader = TextReader::new(&["body", "content"]);
        let (mut text, mut written) = (Vec::new(), 0u64);
        while !reader.done
            && let Some(chunk) = reply.chunk().await?
        {
            reader.push(&chunk, &mut text)?;
            written = written.saturating_add(write(out, &text).await?);
            text.clear();
            if written > MAX_MESSAGE {
                return Err(Error::protocol("The text of the message does not end"));
            }
        }
        if reader.done {
            Ok(written)
        } else {
            Err(no_text())
        }
    }

    /// A part of the MIME form by its number, for messages that were read in that form.
    async fn stream_section(
        &self,
        id: &str,
        wanted: &str,
        lane: Lane,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        let mut reply = self
            .api
            .call(&Call::get(message(id).then("/$value"), lane))
            .await?;
        let mut splitter = Splitter::new();
        let (mut decoder, mut found, mut data, mut written) = (None, false, Vec::new(), 0u64);
        let mut take = |event: Event<'_>, data: &mut Vec<u8>| {
            match event {
                Event::Part { section, head, .. } => {
                    if let Some(done) = decoder.take() {
                        TransferDecoder::finish(done, data);
                    }
                    if section == wanted {
                        found = true;
                        decoder = Some(TransferDecoder::new(head.encoding()));
                    }
                }
                Event::Data(d) => {
                    if let Some(decoder) = &mut decoder {
                        decoder.push(d, data);
                    }
                }
                Event::Delimiter(_) | Event::Multipart { .. } | Event::Other(_) => {
                    if let Some(done) = decoder.take() {
                        TransferDecoder::finish(done, data);
                    }
                }
            }
            (found, decoder.is_none())
        };
        let mut over = false;
        while !over && let Some(chunk) = reply.chunk().await? {
            splitter.push(&chunk, &mut |event| {
                let (found, ended) = take(event, &mut data);
                over = found && ended;
                Ok(())
            })?;
            written = written.saturating_add(write(out, &data).await?);
            data.clear();
        }
        splitter.finish(&mut |event| {
            take(event, &mut data);
            Ok(())
        })?;
        take(Event::Other(b""), &mut data);
        written = written.saturating_add(write(out, &data).await?);
        if found {
            Ok(written)
        } else {
            Err(Error::not_found(
                "The message does not have this part any more",
            ))
        }
    }
}

/// The answer to a batch was too long, or could not be read. One by one it may be possible.
fn is_too_much(refusal: &Refusal) -> bool {
    matches!(refusal, Refusal::Error(e) if e.kind == ErrorKind::Protocol)
}

fn elsewhere() -> Error {
    Error::unsupported(
        "This file is not in the message. It is a link to OneDrive or SharePoint, which opens in the browser",
    )
}

fn is_section(id: &str) -> bool {
    id.len() < 100 && id.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

async fn write(out: &mut (dyn AsyncWrite + Send + Unpin), data: &[u8]) -> Result<u64> {
    let failed =
        |e: std::io::Error| Error::storage(format!("The data could not be saved: {}", e.kind()));
    out.write_all(data).await.map_err(failed)?;
    Ok(data.len() as u64)
}

/// The store keeps what it gets, so an answer that lacks the text must not look like an empty one.
fn no_text() -> Error {
    Error::protocol("Microsoft did not send the text of the message")
}

fn text_of(answer: WithBody, w: &Wanted) -> Result<RemoteContent> {
    let body = answer.body.ok_or_else(no_text)?;
    let text = Some(cut(body.content.unwrap_or_default(), w.max));
    let is_text = body
        .content_type
        .is_some_and(|t| t.eq_ignore_ascii_case("text"));
    let texts = if is_text {
        Texts {
            text,
            ..Texts::default()
        }
    } else {
        Texts {
            html: text,
            ..Texts::default()
        }
    };
    Ok(texts.into_content(w))
}

/// A message from inside of a batch.
fn decoded(text: &str) -> Option<Bytes> {
    let text: String = text.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let raw = LENIENT
        .decode(text.replace('+', "-").replace('/', "_"))
        .ok()?;
    // Whatever else it may be, a message begins with a header field.
    let line = raw.split(|b| *b == b'\n').next()?;
    line.contains(&b':').then(|| raw.into())
}

/// Picks the texts out of a message.
struct Collector {
    max: usize,
    /// The part that comes in is the last one in `parts`.
    open: bool,
    parts: Vec<Collected>,
}

struct Collected {
    mime: &'static str,
    charset: Option<String>,
    decoder: TransferDecoder,
    data: Vec<u8>,
    cut: bool,
    complete: bool,
}

impl Collector {
    fn take(&mut self, event: Event<'_>) -> Result<()> {
        let is_data = matches!(event, Event::Data(_));
        if !is_data
            && std::mem::take(&mut self.open)
            && let Some(last) = self.parts.last_mut()
        {
            last.complete = true;
        }
        match event {
            Event::Part { head, .. } => {
                let kind = head.content_type();
                let known = ["text/plain", "text/html", "text/calendar"]
                    .into_iter()
                    .find(|m| *m == kind.value);
                let first = |mime: &&str| self.parts.iter().all(|p| p.mime != *mime);
                let attached = head.disposition().value == "attachment";
                if let Some(mime) = known.filter(first)
                    && (!attached || mime == "text/calendar")
                {
                    self.open = true;
                    self.parts.push(Collected {
                        mime,
                        charset: kind.param("charset").map(str::to_owned),
                        decoder: TransferDecoder::new(head.encoding()),
                        data: Vec::new(),
                        cut: false,
                        complete: false,
                    });
                }
            }
            Event::Data(data) if self.open => {
                if let Some(part) = self.parts.last_mut() {
                    if part.data.len() <= self.max {
                        part.decoder.push(data, &mut part.data);
                    } else {
                        part.cut = true;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// What follows can only be attachments.
    fn has_all(&self) -> bool {
        self.parts
            .iter()
            .any(|p| p.mime == "text/calendar" && p.complete)
            && self
                .parts
                .iter()
                .any(|p| p.mime == "text/html" && p.complete)
    }

    fn finish(self) -> Texts {
        let mut texts = Texts::default();
        for mut part in self.parts {
            part.decoder.finish(&mut part.data);
            let (text, cut) = cut(decode(&part.data, part.charset.as_deref()), self.max);
            let text = Some((text, cut || part.cut));
            match part.mime {
                "text/plain" => texts.text = text,
                "text/html" => texts.html = text,
                _ => texts.calendar = text,
            }
        }
        texts
    }
}
