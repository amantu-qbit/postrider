//! Texts, complete messages and attachments.
//!
//! The text comes from the property that Exchange keeps it in, already decoded. Everything where
//! that would lose something is read in its MIME form instead: what is signed or encrypted has to
//! be complete to the byte, and only the MIME form of a message about a meeting has the invitation
//! itself.

use crate::http::Lane;
use crate::items::headers::{completed, missing_in_draft};
use crate::items::{self, parts};
use crate::provider::id;
use crate::soap::{Call, Soap};
use crate::xml::escape;
use bytes::Bytes;
use futures_util::{StreamExt, TryStreamExt, stream};
use pr_types::{
    ContentRequest, ContentSink, EncodedPart, Error, ErrorKind, PartRole, Priority, RemoteContent,
    RemotePart, RemoteRef, Result, TransferEncoding,
};
use std::collections::HashMap;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncWrite, AsyncWriteExt};

/// Texts per request, and complete messages.
const TEXTS: usize = 25;
const MESSAGES: usize = 5;
/// The largest message that is held in memory because the caller wants it whole. Exchange itself
/// takes 25 MB through this interface unless it is told otherwise.
const MAX_MESSAGE: usize = 160 << 20;
/// Exchange counts characters here, and one of them has up to three bytes.
const MAX_BODY: u64 = i32::MAX as u64;

pub(crate) fn lane(priority: Priority) -> Lane {
    match priority {
        Priority::Interactive => Lane::Interactive,
        Priority::Background => Lane::Background,
    }
}

/// How a message is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Form {
    /// One of the values of `BodyType`.
    Body(&'static str),
    Mime,
}

impl Form {
    fn of(request: &ContentRequest) -> Self {
        let special =
            |part: &RemotePart| matches!(part.role, PartRole::Calendar | PartRole::Plumbing);
        if request.want_raw || request.parts.iter().any(special) {
            return Self::Mime;
        }
        let has = |id: &str| request.parts.iter().any(|part| part.id == id);
        match () {
            () if has(parts::HTML) => Self::Body("HTML"),
            () if has(parts::TEXT) => Self::Body("Text"),
            // Nothing is known about it.
            () => Self::Mime,
        }
    }
}

pub(crate) async fn deliver(
    soap: &Soap,
    requests: Vec<ContentRequest>,
    priority: Priority,
    sink: &dyn ContentSink,
) -> Result<()> {
    let mut forms: HashMap<Form, Vec<ContentRequest>> = HashMap::new();
    for request in requests {
        if let Err(e) = id(&request.r#ref) {
            sink.content(request.token, Err(e)).await?;
        } else {
            forms.entry(Form::of(&request)).or_default().push(request);
        }
    }
    let mut jobs = Vec::new();
    for (form, mut requests) in forms {
        let size = if form == Form::Mime { MESSAGES } else { TEXTS };
        while !requests.is_empty() {
            let rest = requests.split_off(requests.len().min(size));
            jobs.push((form, std::mem::replace(&mut requests, rest)));
        }
    }
    let lane = lane(priority);
    let parallel = if lane == Lane::Interactive { 3 } else { 2 };
    let jobs = stream::iter(jobs).map(|(form, requests)| async move {
        match form {
            Form::Body(kind) => bodies(soap, lane, kind, &requests, sink).await,
            Form::Mime => messages(soap, lane, &requests, sink).await,
        }
    });
    jobs.buffer_unordered(parallel).try_collect::<()>().await
}

/// Whether the trouble may be with a single message, so that the others should be tried again.
fn may_be_one(e: &Error) -> bool {
    matches!(
        e.kind,
        ErrorKind::Protocol | ErrorKind::Invalid | ErrorKind::Internal
    )
}

/// Goes through requests in order with `ask`, which returns how many it has dealt with and why it
/// stopped. A message that breaks an answer gets the error, and the rest is asked for again.
async fn each<'a, F, R>(
    requests: &'a [ContentRequest],
    sink: &dyn ContentSink,
    ask: F,
) -> Result<()>
where
    F: Fn(&'a [ContentRequest]) -> R,
    R: Future<Output = (usize, Result<()>)>,
{
    let mut rest = requests;
    let mut size = requests.len();
    while !rest.is_empty() {
        let now = rest.get(..size.clamp(1, rest.len())).unwrap_or(rest);
        let (done, result) = ask(now).await;
        rest = rest.get(done.min(now.len())..).unwrap_or_default();
        match result {
            Ok(()) if done == 0 => return Err(Error::protocol("The server did not answer")),
            Ok(()) => {}
            Err(e) if !may_be_one(&e) => return Err(e),
            Err(_) if done == 0 && now.len() > 1 => size = now.len() / 2,
            Err(e) => {
                if let Some((first, others)) = rest.split_first() {
                    sink.content(first.token, Err(e)).await?;
                    rest = others;
                }
            }
        }
    }
    Ok(())
}

fn refs(requests: &[ContentRequest]) -> String {
    items::item_ids(
        requests
            .iter()
            .filter_map(|request| id(&request.r#ref).ok()),
    )
}

async fn bodies(
    soap: &Soap,
    lane: Lane,
    kind: &str,
    requests: &[ContentRequest],
    sink: &dyn ContentSink,
) -> Result<()> {
    each(requests, sink, |some| async move {
        let mut done = 0;
        let result = some_bodies(soap, lane, kind, some, sink, &mut done).await;
        (done, result)
    })
    .await
}

async fn some_bodies(
    soap: &Soap,
    lane: Lane,
    kind: &str,
    requests: &[ContentRequest],
    sink: &dyn ContentSink,
    done: &mut usize,
) -> Result<()> {
    let limit = requests
        .iter()
        .map(|r| r.max_part_bytes)
        .max()
        .unwrap_or(0)
        .clamp(1, MAX_BODY);
    let body = format!(
        "<m:GetItem><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:BodyType>{kind}</t:BodyType>\
         <t:MaximumBodySize>{limit}</t:MaximumBodySize><t:AdditionalProperties>\
         <t:FieldURI FieldURI=\"item:Body\"/></t:AdditionalProperties></m:ItemShape>{}</m:GetItem>",
        refs(requests)
    );
    let mut answer = soap
        .call(lane, |_| Call::new("GetItem", body.clone()))
        .await?;
    // Texts that are attachments, such as the footer of a mailing list, need another request.
    let mut waiting: Vec<(&ContentRequest, EncodedPart)> = Vec::new();
    for request in requests {
        let Some(reply) = answer.next().await? else {
            break;
        };
        let part = request
            .parts
            .iter()
            .find(|p| matches!(p.id.as_str(), parts::HTML | parts::TEXT));
        let result = match (reply.check(), part) {
            (Ok(message), Some(part)) => {
                let item = message
                    .child("Items")
                    .and_then(|items| items.children().next());
                let body = item.and_then(|item| item.child("Body"));
                let text = body.map(|body| body.text()).unwrap_or_default();
                let cut = body
                    .and_then(|b| b.attribute("IsTruncated"))
                    .is_some_and(|t| t == "true");
                let end = usize::try_from(request.max_part_bytes).unwrap_or(usize::MAX);
                let end = text.floor_char_boundary(end);
                let text_part = EncodedPart {
                    part: RemotePart {
                        encoding: TransferEncoding::Identity,
                        charset: Some("utf-8".into()),
                        ..part.clone()
                    },
                    data: Bytes::copy_from_slice(text.get(..end).unwrap_or_default().as_bytes()),
                    truncated: cut || end < text.len(),
                };
                if texts(request).next().is_some() {
                    waiting.push((request, text_part));
                    None
                } else {
                    Some(Ok(RemoteContent::Encoded(vec![text_part])))
                }
            }
            (Ok(_), None) => Some(Err(Error::invalid("The message has no such part"))),
            (Err(refusal), _) => Some(Err(refusal.error())),
        };
        match result {
            // The server wants to be left alone, so the others would hear the same. Any other code
            // can be about this message, even one that sounds as if it would pass.
            Some(Err(e)) if e.kind == ErrorKind::RateLimited => return Err(e),
            Some(result) => sink.content(request.token, result).await?,
            None => {}
        }
        *done += 1;
    }
    drop(answer);
    for (request, body) in waiting {
        let result = with_texts(soap, lane, request, body).await;
        sink.content(request.token, result).await?;
    }
    Ok(())
}

/// Attachments that are shown as part of the message.
fn texts(request: &ContentRequest) -> impl Iterator<Item = &RemotePart> {
    request.parts.iter().filter(|part| {
        part.role == PartRole::Body && !matches!(part.id.as_str(), parts::HTML | parts::TEXT)
    })
}

async fn with_texts(
    soap: &Soap,
    lane: Lane,
    request: &ContentRequest,
    body: EncodedPart,
) -> Result<RemoteContent> {
    let mut all = vec![body];
    let limit = usize::try_from(request.max_part_bytes).unwrap_or(usize::MAX);
    let ids: Vec<&str> = texts(request).map(|part| part.id.as_str()).collect();
    let mut answer = soap
        .call(lane, |_| Call::new("GetAttachment", get_attachments(&ids)))
        .await?;
    for part in texts(request) {
        let mut buffer = Buffer::new(limit);
        let Some((reply, _)) = answer.next_into(&["Content"], &mut buffer).await? else {
            break;
        };
        if let Err(refusal) = reply.check() {
            if refusal.is_missing() {
                continue;
            }
            return Err(refusal.error());
        }
        all.push(EncodedPart {
            part: RemotePart {
                encoding: TransferEncoding::Identity,
                ..part.clone()
            },
            data: buffer.data.into(),
            truncated: buffer.full,
        });
    }
    // In the order of the message.
    all.sort_by_key(|p| request.parts.iter().position(|part| part.id == p.part.id));
    Ok(RemoteContent::Encoded(all))
}

async fn messages(
    soap: &Soap,
    lane: Lane,
    requests: &[ContentRequest],
    sink: &dyn ContentSink,
) -> Result<()> {
    each(requests, sink, |some| async move {
        let mut done = 0;
        let result = some_messages(soap, lane, some, sink, &mut done).await;
        (done, result)
    })
    .await
}

async fn some_messages(
    soap: &Soap,
    lane: Lane,
    requests: &[ContentRequest],
    sink: &dyn ContentSink,
    done: &mut usize,
) -> Result<()> {
    let body = get_mime(&refs(requests));
    let mut answer = soap
        .call(lane, |_| Call::new("GetItem", body.clone()))
        .await?;
    for request in requests {
        let mut buffer = Buffer::new(MAX_MESSAGE);
        let Some((reply, _)) = answer.next_into(&["MimeContent"], &mut buffer).await? else {
            break;
        };
        let result = match reply.check() {
            Ok(_) if buffer.full => Err(Error::quota("The message is too large to be shown")),
            Ok(_) if buffer.data.is_empty() => Err(empty()),
            Ok(message) => {
                let item = message
                    .child("Items")
                    .and_then(|items| items.children().next());
                let data = match item.and_then(missing_in_draft) {
                    Some(line) => completed(buffer.data, &line),
                    None => buffer.data,
                };
                Ok(RemoteContent::Raw(data.into()))
            }
            Err(refusal) => Err(refusal.error()),
        };
        match result {
            Err(e) if e.kind == ErrorKind::RateLimited => return Err(e),
            result => sink.content(request.token, result).await?,
        }
        *done += 1;
    }
    Ok(())
}

fn empty() -> Error {
    Error::protocol("The server did not send the content")
}

/// Tells what the MIME form of a draft lacks.
const HIDDEN: &str = "<t:AdditionalProperties><t:FieldURI FieldURI=\"item:IsDraft\"/>\
    <t:FieldURI FieldURI=\"message:BccRecipients\"/></t:AdditionalProperties>";

fn get_mime(ids: &str) -> String {
    format!(
        "<m:GetItem><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape>\
         <t:IncludeMimeContent>true</t:IncludeMimeContent>{HIDDEN}</m:ItemShape>{ids}</m:GetItem>"
    )
}

/// `IncludeMimeContent` is for attached messages. Attached files do not mind.
fn get_attachments(ids: &[&str]) -> String {
    let ids: String = ids
        .iter()
        .map(|id| format!("<t:AttachmentId Id=\"{}\"/>", escape(id)))
        .collect();
    format!(
        "<m:GetAttachment><m:AttachmentShape><t:IncludeMimeContent>true</t:IncludeMimeContent>\
         </m:AttachmentShape><m:AttachmentIds>{ids}</m:AttachmentIds></m:GetAttachment>"
    )
}

/// The complete message as MIME, streamed.
pub(crate) async fn raw(
    soap: &Soap,
    r: &RemoteRef,
    priority: Priority,
    out: &mut (dyn AsyncWrite + Send + Unpin),
) -> Result<u64> {
    const NAMES: [&str; 1] = ["MimeContent"];
    let ids = items::item_ids([id(r)?]);
    let body = get_mime(&ids);
    // What has to go into the header would come after the body, so it is asked for before.
    let ask = format!(
        "<m:GetItem><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape>{HIDDEN}</m:ItemShape>{ids}</m:GetItem>"
    );
    let mut answer = soap
        .call(lane(priority), |_| Call::new("GetItem", ask.clone()))
        .await?;
    let line = answer
        .only()
        .await?
        .child("Items")
        .and_then(|items| items.children().next())
        .and_then(missing_in_draft);
    drop(answer);
    let Some(line) = line else {
        return download(soap, priority, "GetItem", body, &NAMES, out).await;
    };
    // There are few of these, and they are small.
    let mut draft = Buffer::new(MAX_MESSAGE);
    download(soap, priority, "GetItem", body, &NAMES, &mut draft).await?;
    if draft.full {
        return Err(Error::quota("The message is too large to be shown"));
    }
    let draft = completed(draft.data, &line);
    out.write_all(&draft).await?;
    Ok(draft.len() as u64)
}

/// One part, decoded and streamed.
pub(crate) async fn part(
    soap: &Soap,
    r: &RemoteRef,
    part: &RemotePart,
    priority: Priority,
    out: &mut (dyn AsyncWrite + Send + Unpin),
) -> Result<u64> {
    let kind = match part.id.as_str() {
        parts::HTML => "HTML",
        parts::TEXT => "Text",
        parts::CALENDAR => {
            return Err(Error::unsupported(
                "The invitation can only be read with the whole message",
            ));
        }
        _ if part.mime == parts::ELSEWHERE => {
            return Err(Error::unsupported(
                "This file is not in the message but in another place",
            ));
        }
        attachment => {
            let body = get_attachments(&[attachment]);
            return download(
                soap,
                priority,
                "GetAttachment",
                body,
                &["Content", "MimeContent"],
                out,
            )
            .await;
        }
    };
    let body = format!(
        "<m:GetItem><m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:BodyType>{kind}</t:BodyType>\
         <t:AdditionalProperties><t:FieldURI FieldURI=\"item:Body\"/></t:AdditionalProperties>\
         </m:ItemShape>{}</m:GetItem>",
        items::item_ids([id(r)?])
    );
    let mut answer = soap
        .call(lane(priority), |_| Call::new("GetItem", body.clone()))
        .await?;
    let message = answer.only().await?;
    let text = message
        .descendant("Body")
        .map(|body| body.text())
        .unwrap_or_default();
    out.write_all(text.as_bytes()).await?;
    Ok(text.len() as u64)
}

async fn download(
    soap: &Soap,
    priority: Priority,
    operation: &'static str,
    body: String,
    names: &[&str],
    out: &mut (dyn AsyncWrite + Send + Unpin),
) -> Result<u64> {
    let mut answer = soap
        .call(lane(priority), |_| Call::new(operation, body.clone()))
        .await?;
    let (reply, written) = answer.next_into(names, out).await?.ok_or_else(empty)?;
    let element = reply.check().map_err(|refusal| refusal.error())?;
    // A file may be empty, but then the server says so.
    if written == 0 && !names.iter().any(|name| element.descendant(name).is_some()) {
        return Err(empty());
    }
    // The connection is worth waiting for the few bytes that follow.
    while answer.next().await?.is_some() {}
    Ok(written)
}

/// Takes what it gets up to a limit, and remembers if there was more.
struct Buffer {
    data: Vec<u8>,
    limit: usize,
    full: bool,
}

impl Buffer {
    fn new(limit: usize) -> Self {
        Self {
            data: Vec::new(),
            limit,
            full: false,
        }
    }
}

impl AsyncWrite for Buffer {
    fn poll_write(
        self: Pin<&mut Self>,
        _: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        let room = this.limit.saturating_sub(this.data.len()).min(data.len());
        this.data
            .extend_from_slice(data.get(..room).unwrap_or_default());
        this.full |= room < data.len();
        Poll::Ready(Ok(data.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}
