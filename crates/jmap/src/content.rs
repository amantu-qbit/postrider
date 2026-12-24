//! The content of messages: their text for many at once, and parts or whole messages as streams.
//!
//! JMAP servers decode text themselves (RFC 8621, 4.1.4), so one answer brings what is needed to
//! show some dozens of messages. Where a server had trouble with that, for example because a sender
//! named the wrong character set, the original bytes are fetched and `pr-mime` has a try with rules
//! of its own.

use crate::email::without_half_characters;
use crate::fetch::Blobs;
use crate::provider::JmapProvider;
use crate::session::Session;
use crate::structure::{Structure, blob_of};
use crate::wire::{Few, Request, or_default, result};
use bytes::Bytes;
use futures_util::stream::{self, StreamExt, TryStreamExt};
use pr_types::{
    ContentRequest, ContentSink, EncodedPart, Error, ErrorKind, PartRole, Priority, RemoteContent,
    RemotePart, RemoteRef, Result, TransferEncoding,
};
use serde::Deserialize;
use serde_json::json;
use serde_json::value::RawValue;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::io::{AsyncWrite, AsyncWriteExt};

/// The text expected in one answer.
const BATCH: u64 = 4 * 1024 * 1024;
/// Messages in one request for texts.
const MESSAGES: usize = 50;
/// Requests under way at once, as far as the lane of their priority allows.
const AHEAD: usize = 4;
/// Up to this size, a blob comes with an API request (RFC 9404) if the server can do that. It is
/// often quicker, because some servers close the connection after a download.
const SMALL: u64 = 256 * 1024;
/// That many of them at once.
const SMALL_AT_ONCE: usize = 16;
/// Whole messages up to this size are handed over in memory. For larger ones there is `fetch_raw`.
const MAX_RAW: u64 = 64 * 1024 * 1024;
/// More text of one part than this is never asked for.
const MAX_TEXT: u64 = 16 * 1024 * 1024;
const MAX_VALUES: usize = 5_000;

/// The text of one message is wanted.
struct Wanted {
    token: u64,
    id: String,
    parts: Vec<RemotePart>,
    max: u64,
}

impl Wanted {
    fn new(r: ContentRequest) -> Self {
        let is_text = |p: &RemotePart| p.in_text || p.in_html || p.role == PartRole::Calendar;
        Self {
            token: r.token,
            id: id_of(&r.r#ref).to_owned(),
            parts: r.parts.into_iter().filter(is_text).collect(),
            max: r.max_part_bytes.clamp(1, MAX_TEXT),
        }
    }

    fn size(&self) -> u64 {
        self.parts
            .iter()
            .map(|p| p.size.min(self.max).saturating_add(200))
            .fold(1000, u64::saturating_add)
    }

    /// Calendar entries are not among what JMAP takes for the text of a message.
    fn has_more_than_body(&self) -> bool {
        self.parts.iter().any(|p| !p.in_text && !p.in_html)
    }
}

/// What one request is about.
enum Job {
    Texts(Vec<Wanted>),
    /// Whole messages: token and id.
    Messages(Vec<(u64, String)>),
}

/// One entry of `bodyValues`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct BodyValue {
    #[serde(deserialize_with = "or_default")]
    value: String,
    #[serde(deserialize_with = "or_default")]
    is_encoding_problem: bool,
    #[serde(deserialize_with = "or_default")]
    is_truncated: bool,
}

impl BodyValue {
    /// `charset`: that of the original.
    fn into_text(mut self, charset: Option<&str>) -> (Bytes, bool) {
        if self.is_truncated && self.value.ends_with("...") {
            // Stalwart adds these.
            self.value.truncate(self.value.len().saturating_sub(3));
        }
        let is = |names: &[&str]| {
            charset.is_some_and(|c| names.iter().any(|n| c.eq_ignore_ascii_case(n)))
        };
        let western = is(&["iso-8859-1", "windows-1252"]);
        if western
            && !self.value.is_ascii()
            && let Some(meant) = undo_western(&self.value, self.is_truncated)
        {
            self.value = meant;
        }
        // Whoever puts the parts together may go by the charset in the structure of the message,
        // and that is no longer the one of this text. A byte order mark leaves no doubt.
        let is_clear =
            self.value.is_ascii() && (charset.is_none() || western || is(&["us-ascii", "utf-8"]));
        if !is_clear {
            self.value.insert(0, '\u{feff}');
        }
        (Bytes::from(self.value), self.is_truncated)
    }
}

/// The text that somebody wrote in UTF-8 and labelled with a Western charset, which the server then
/// believed. `None` if it is what it says: every accented letter would have to be followed by a
/// symbol for this to be a mistake.
fn undo_western(text: &str, truncated: bool) -> Option<String> {
    // What windows-1252 has from 0x80 to 0x9F. The five that it leaves out stand for themselves.
    const SYMBOLS: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    let mut bytes = Vec::with_capacity(text.len());
    for c in text.chars() {
        let byte = u8::try_from(u32::from(c)).ok();
        let symbol = || {
            SYMBOLS
                .iter()
                .position(|s| *s == c)
                .and_then(|n| u8::try_from(n.saturating_add(0x80)).ok())
        };
        bytes.push(byte.or_else(symbol)?);
    }
    match std::str::from_utf8(&bytes) {
        Ok(meant) => Some(meant.to_owned()),
        // The last character may be incomplete.
        Err(e) if truncated && e.error_len().is_none() => {
            let whole = bytes.get(..e.valid_up_to())?;
            std::str::from_utf8(whole)
                .ok()
                .filter(|w| !w.is_ascii())
                .map(str::to_owned)
        }
        Err(_) => None,
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Texts<'a> {
    id: String,
    #[serde(borrow, default)]
    body_structure: Option<&'a RawValue>,
    #[serde(default)]
    body_values: HashMap<String, BodyValue>,
}

impl Texts<'_> {
    /// By blob.
    fn read(raw: &RawValue) -> Option<(String, HashMap<String, BodyValue>)> {
        let read = |json: &str| {
            serde_json::from_str::<Texts<'_>>(json)
                .ok()
                .map(Texts::by_blob)
        };
        read(raw.get()).or_else(|| read(&without_half_characters(raw.get())))
    }

    fn by_blob(mut self) -> (String, HashMap<String, BodyValue>) {
        let mut blobs = HashMap::new();
        if let Some(structure) = self.body_structure.and_then(Structure::read) {
            structure.part_ids(&mut blobs);
        }
        let values = blobs
            .into_iter()
            .take(MAX_VALUES)
            .filter_map(|(part, blob)| Some((blob, self.body_values.remove(&part)?)));
        (self.id, values.collect())
    }
}

impl JmapProvider {
    pub(crate) async fn read_contents(
        &self,
        requests: Vec<ContentRequest>,
        priority: Priority,
        sink: &dyn ContentSink,
    ) -> Result<()> {
        let session = self.client.session().await?;
        // Without parts the message is one we could not make sense of. Perhaps `pr-mime` can.
        let (raw, text): (Vec<_>, Vec<_>) = requests
            .into_iter()
            .partition(|r| r.want_raw || r.parts.is_empty());
        let (text, empty): (Vec<_>, Vec<_>) = text
            .into_iter()
            .map(Wanted::new)
            .partition(|w| !w.parts.is_empty());
        for w in empty {
            sink.content(w.token, Ok(RemoteContent::Encoded(Vec::new())))
                .await?;
        }
        let raw: Vec<(u64, String)> = raw
            .into_iter()
            .map(|r| (r.token, id_of(&r.r#ref).to_owned()))
            .collect();
        let texts = batches(text, session.limits.objects_in_get.min(MESSAGES))
            .into_iter()
            .map(Job::Texts);
        let raws = raw
            .chunks(blobs_at_once(&session))
            .map(|some| Job::Messages(some.to_vec()));
        let jobs: Vec<Job> = texts.chain(raws).collect();
        stream::iter(jobs)
            .map(|job| self.read_job(&session, job, priority, sink))
            .buffer_unordered(AHEAD)
            .try_collect::<()>()
            .await
    }

    async fn read_job(
        &self,
        session: &Arc<Session>,
        job: Job,
        priority: Priority,
        sink: &dyn ContentSink,
    ) -> Result<()> {
        match job {
            Job::Texts(batch) => self.read_texts(session, batch, priority, sink).await,
            Job::Messages(some) => self.read_messages(session, some, priority, sink).await,
        }
    }

    /// Reads the text of some messages. When the server fails on them, it is asked for fewer, until
    /// the message that causes it is alone.
    async fn read_texts(
        &self,
        session: &Arc<Session>,
        batch: Vec<Wanted>,
        priority: Priority,
        sink: &dyn ContentSink,
    ) -> Result<()> {
        let mut left = vec![batch];
        while let Some(mut batch) = left.pop() {
            match self.try_texts(session, &batch, priority, sink).await? {
                None => {}
                Some(_) if batch.len() > 1 => {
                    let second = batch.split_off(batch.len().div_ceil(2));
                    left.extend([second, batch]);
                }
                Some(error) => {
                    tracing::debug!(error = %error, "reading the text of a message part by part");
                    for w in batch {
                        let texts = self.read_parts(session, &w, HashMap::new(), priority).await;
                        deliver(sink, w.token, texts).await?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Returns the error if fewer messages at once could work, and nothing was delivered.
    async fn try_texts(
        &self,
        session: &Arc<Session>,
        batch: &[Wanted],
        priority: Priority,
        sink: &dyn ContentSink,
    ) -> Result<Option<Error>> {
        #[derive(Deserialize)]
        struct Got<'a> {
            #[serde(borrow)]
            list: Few<&'a RawValue, MAX_VALUES>,
        }
        let ids: Vec<&str> = batch.iter().map(|w| w.id.as_str()).collect();
        let mut request = Request::new(session.clone());
        let call = request.call(
            "Email/get",
            json!({
                "ids": ids,
                "properties": ["id", "bodyStructure", "bodyValues"],
                "bodyProperties": ["partId", "blobId", "subParts"],
                "fetchTextBodyValues": true,
                "fetchHTMLBodyValues": true,
                "fetchAllBodyValues": batch.iter().any(Wanted::has_more_than_body),
                "maxBodyValueBytes": batch.iter().map(|w| w.max).max(),
            }),
        );
        let reply = match self.client.send(&request, priority).await {
            Ok(reply) => reply,
            Err(f) if f.smaller_may_work => return Ok(Some(f.error)),
            Err(f) => return Err(f.error),
        };
        let got: Got<'_> = match reply.get::<Got<'_>>(call, "Email/get") {
            Ok(got) => got,
            Err(e) if e.smaller_may_work() || e.is("unreadable") => return Ok(Some(e.into())),
            Err(e) => return Err(e.into()),
        };
        let mut open: HashMap<&str, Vec<&Wanted>> = HashMap::new();
        batch
            .iter()
            .for_each(|w| open.entry(w.id.as_str()).or_default().push(w));
        for raw in got.list.0 {
            let Some((id, mut values)) = Texts::read(raw) else {
                continue;
            };
            let Some(wanted) = open.remove(id.as_str()) else {
                continue;
            };
            for w in wanted {
                // Should somebody ask twice for the same message, the second request is answered
                // from the blobs.
                let texts = self
                    .read_parts(session, w, std::mem::take(&mut values), priority)
                    .await;
                deliver(sink, w.token, texts).await?;
            }
        }
        for w in open.into_values().flatten() {
            deliver(sink, w.token, Err(gone())).await?;
        }
        Ok(None)
    }

    /// The parts of one message, as far as possible from `values`.
    async fn read_parts(
        &self,
        session: &Arc<Session>,
        w: &Wanted,
        mut values: HashMap<String, BodyValue>,
        priority: Priority,
    ) -> Result<RemoteContent> {
        let mut texts: HashMap<&str, (Bytes, bool)> = HashMap::new();
        let mut from_blobs: Vec<(&str, u64)> = Vec::new();
        for part in &w.parts {
            let blob = blob_of(&part.id);
            match values.remove(blob) {
                Some(value) if !value.is_encoding_problem => {
                    texts.insert(blob, value.into_text(part.charset.as_deref()));
                }
                _ if texts.contains_key(blob) || from_blobs.iter().any(|(b, _)| *b == blob) => {}
                _ => from_blobs.push((blob, part.size)),
            }
        }
        let originals = self
            .read_blobs(session, &from_blobs, w.max, priority)
            .await?;
        let mut parts = Vec::with_capacity(w.parts.len());
        for part in &w.parts {
            let blob = blob_of(&part.id);
            let mut part = part.clone();
            // Blobs are not transfer-encoded.
            part.encoding = TransferEncoding::Identity;
            let (data, truncated) = match (texts.get(blob), originals.get(blob)) {
                (Some(text), _) => {
                    part.charset = Some("utf-8".into());
                    text.clone()
                }
                (None, Some(original)) => original.clone(),
                (None, None) => return Err(gone()),
            };
            let max = usize::try_from(w.max).unwrap_or(usize::MAX);
            let truncated = truncated || data.len() > max;
            parts.push(EncodedPart {
                part,
                data: data.slice(..data.len().min(max)),
                truncated,
            });
        }
        Ok(RemoteContent::Encoded(parts))
    }

    /// The first `max` bytes of each blob, and whether there are more. Those that do not exist are
    /// left out.
    async fn read_blobs(
        &self,
        session: &Arc<Session>,
        blobs: &[(&str, u64)],
        max: u64,
        priority: Priority,
    ) -> Result<HashMap<String, (Bytes, bool)>> {
        let mut found = HashMap::new();
        let is_small = |size: u64| session.blob && size.min(max) <= SMALL;
        let small: Vec<&str> = blobs
            .iter()
            .filter(|(_, size)| is_small(*size))
            .map(|(blob, _)| *blob)
            .collect();
        for some in small.chunks(blobs_at_once(session)) {
            let length = max.min(SMALL);
            let mut request = Request::new(session.clone());
            let properties = ["data:asBase64", "size"];
            let arguments =
                json!({ "ids": some, "properties": properties, "offset": 0, "length": length });
            let call = request.call("Blob/get", arguments);
            // If this does not work, downloads will.
            let reply = match self.client.send(&request, priority).await {
                Ok(reply) => reply,
                Err(f) if f.smaller_may_work => continue,
                Err(f) => return Err(f.error),
            };
            let Ok(mut got) = Blobs::read(&reply, call) else {
                continue;
            };
            for blob in some {
                if let Some(b) = got
                    .take(blob)
                    .filter(|b| b.is_complete || b.data.len() as u64 >= max)
                {
                    found.insert((*blob).to_owned(), (Bytes::from(b.data), !b.is_complete));
                }
            }
        }
        let limit = usize::try_from(max).unwrap_or(usize::MAX);
        let left = blobs
            .iter()
            .filter(|(blob, _)| !found.contains_key(*blob))
            .map(|(blob, _)| (*blob).to_owned());
        let downloads: Vec<(String, Result<(Bytes, bool)>)> =
            stream::iter(left.collect::<Vec<_>>())
                .map(|blob| async move {
                    let read = self.read_blob(&blob, limit, priority).await;
                    (blob, read)
                })
                .buffer_unordered(AHEAD)
                .collect()
                .await;
        for (blob, read) in downloads {
            match read {
                Ok(read) => drop(found.insert(blob, read)),
                Err(e) if e.kind == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(found)
    }

    /// Reads whole messages into memory. One that the server cannot describe does not keep us from
    /// the others.
    async fn read_messages(
        &self,
        session: &Arc<Session>,
        some: Vec<(u64, String)>,
        priority: Priority,
        sink: &dyn ContentSink,
    ) -> Result<()> {
        let mut left = vec![some];
        while let Some(mut some) = left.pop() {
            match self.try_messages(session, &some, priority, sink).await? {
                None => {}
                Some(_) if some.len() > 1 => {
                    let second = some.split_off(some.len().div_ceil(2));
                    left.extend([second, some]);
                }
                Some(error) => {
                    for (token, _) in some {
                        deliver(sink, token, Err(error.clone())).await?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Returns the error if fewer messages at once could work, and nothing was delivered.
    async fn try_messages(
        &self,
        session: &Arc<Session>,
        some: &[(u64, String)],
        priority: Priority,
        sink: &dyn ContentSink,
    ) -> Result<Option<Error>> {
        let mut request = Request::new(session.clone());
        let ids: Vec<&str> = some.iter().map(|(_, id)| id.as_str()).collect();
        let described = request.call("Email/get", json!({ "ids": ids, "properties": SOURCE }));
        let small = (session.blob && request.has_room()).then(|| {
            request.call(
                "Blob/get",
                json!({
                    "#ids": result(described, "Email/get", "/list/*/blobId"),
                    "properties": ["data:asBase64", "size"],
                    "offset": 0,
                    "length": SMALL,
                }),
            )
        });
        let reply = match self.client.send(&request, priority).await {
            Ok(reply) => reply,
            Err(f) if f.smaller_may_work => return Ok(Some(f.error)),
            Err(f) => return Err(f.error),
        };
        let sources: Sources = match reply.get(described, "Email/get") {
            Ok(sources) => sources,
            Err(e) if e.smaller_may_work() || e.is("unreadable") => return Ok(Some(e.into())),
            Err(e) => return Err(e.into()),
        };
        let sources: HashMap<String, (String, u64)> = sources
            .list
            .0
            .into_iter()
            .filter_map(|s| Some((s.id, (s.blob_id?, s.size))))
            .collect();
        let mut small = small.and_then(|call| Blobs::read(&reply, call).ok());
        drop(reply);
        for (token, id) in some {
            let content = match sources.get(id) {
                None => Err(gone()),
                Some((blob, size)) => match small
                    .as_mut()
                    .and_then(|s| s.take(blob))
                    .filter(|b| b.is_complete)
                {
                    Some(blob) => Ok(Bytes::from(blob.data)),
                    None if *size > MAX_RAW => Err(Error::unsupported(
                        "The message is too large to be shown at once",
                    )),
                    None => self
                        .read_blob(blob, MAX_RAW as usize, priority)
                        .await
                        .and_then(|(data, more)| {
                            if more {
                                Err(Error::protocol(
                                    "The message is larger than the mail server says",
                                ))
                            } else {
                                Ok(data)
                            }
                        }),
                },
            };
            deliver(sink, *token, content.map(RemoteContent::Raw)).await?;
        }
        Ok(None)
    }

    /// Streams a whole message.
    pub(crate) async fn stream_message(
        &self,
        r: &RemoteRef,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        let session = self.client.session().await?;
        let mut request = Request::new(session);
        let call = request.call(
            "Email/get",
            json!({ "ids": [id_of(r)], "properties": SOURCE }),
        );
        let reply = self.client.send(&request, priority).await?;
        let sources: Sources = reply.get(call, "Email/get").map_err(Error::from)?;
        let source = sources
            .list
            .0
            .into_iter()
            .find(|s| s.id == id_of(r))
            .ok_or_else(gone)?;
        let blob = source.blob_id.ok_or_else(gone)?;
        self.download(&blob, source.size, priority, out).await
    }

    /// Streams one part.
    pub(crate) async fn stream_part(
        &self,
        part: &RemotePart,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        let session = self.client.session().await?;
        let blob = blob_of(&part.id);
        if blob.is_empty() {
            return Err(Error::not_found(
                "The mail server does not offer this part of the message",
            ));
        }
        if session.blob && part.size <= SMALL {
            let mut request = Request::new(session);
            let properties = ["data:asBase64", "size"];
            let call = request.call(
                "Blob/get",
                json!({ "ids": [blob], "properties": properties }),
            );
            if let Ok(reply) = self.client.send(&request, priority).await
                && let Ok(mut got) = Blobs::read(&reply, call)
                && let Some(blob) = got.take(blob).filter(|b| b.is_complete)
            {
                out.write_all(&blob.data).await?;
                return Ok(blob.data.len() as u64);
            }
        }
        self.download(blob, part.size, priority, out).await
    }
}

fn blobs_at_once(session: &Session) -> usize {
    SMALL_AT_ONCE.min(session.limits.objects_in_get).max(1)
}

/// Where the original of a message is.
const SOURCE: [&str; 3] = ["id", "blobId", "size"];

#[derive(Deserialize)]
struct Sources {
    list: Few<Source, MAX_VALUES>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Source {
    id: String,
    blob_id: Option<String>,
    #[serde(default, deserialize_with = "or_default")]
    size: u64,
}

/// Hands over what became of one message. A failure that has nothing to do with it ends the whole
/// call instead.
async fn deliver(sink: &dyn ContentSink, token: u64, content: Result<RemoteContent>) -> Result<()> {
    match content {
        Err(e) if e.is_transient() || matches!(e.kind, ErrorKind::Auth | ErrorKind::Cancelled) => {
            Err(e)
        }
        other => sink.content(token, other).await,
    }
}

/// Divides messages so that each answer has a reasonable size.
fn batches(mut wanted: Vec<Wanted>, most: usize) -> Vec<Vec<Wanted>> {
    // Those with the same options belong together. The order within is kept.
    wanted.sort_by_key(|w| (w.max, w.has_more_than_body()));
    let mut batches: Vec<Vec<Wanted>> = Vec::new();
    let mut size = 0_u64;
    for w in wanted {
        let with_this = size.saturating_add(w.size());
        let fits = |last: &&mut Vec<Wanted>| {
            let same = last.last().is_some_and(|l| {
                (l.max, l.has_more_than_body()) == (w.max, w.has_more_than_body())
            });
            same && last.len() < most && with_this <= BATCH
        };
        match batches.last_mut().filter(fits) {
            Some(last) => {
                size = with_this;
                last.push(w);
            }
            None => {
                size = w.size();
                batches.push(vec![w]);
            }
        }
    }
    batches
}

fn id_of(r: &RemoteRef) -> &str {
    match r {
        RemoteRef::Id(id) => id,
        // Not one of ours, and the server will say that it does not know it.
        RemoteRef::Uid { .. } => "",
    }
}

fn gone() -> Error {
    Error::not_found("The message does not exist on the mail server any more")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(text: &str, charset: Option<&str>) -> Vec<u8> {
        let value = BodyValue {
            value: text.into(),
            ..BodyValue::default()
        };
        value.into_text(charset).0.to_vec()
    }

    #[test]
    fn the_encoding_of_a_text_is_never_in_doubt() {
        assert_eq!(value("plain", Some("utf-8")), b"plain");
        assert_eq!(value("plain", None), b"plain");
        // ASCII means something else in these.
        for charset in ["utf-16", "utf-7", "iso-2022-jp", "nonsense"] {
            assert_eq!(
                value("plain", Some(charset)),
                "\u{feff}plain".as_bytes(),
                "{charset}"
            );
        }
        assert_eq!(
            value("Příliš", Some("iso-8859-2")),
            "\u{feff}Příliš".as_bytes()
        );
    }

    #[test]
    fn utf8_with_a_western_label() {
        let mistaken = |text: &str| encoding(text.as_bytes());
        for text in ["Grüße aus Köln – 10 €", "«Ça va ?» 🎉", "Ý\u{9d}Í"] {
            assert_eq!(
                value(&mistaken(text), Some("ISO-8859-1")),
                format!("\u{feff}{text}").into_bytes(),
                "{text}"
            );
        }
        for right in ["Grüße aus Köln – 10 €", "« élevé »", "Ã", "ÃƒÂ©x é", "ğ"] {
            assert_eq!(
                value(right, Some("windows-1252")),
                format!("\u{feff}{right}").into_bytes(),
                "{right}"
            );
        }
        // Cut in the middle of the last letter.
        assert_eq!(undo_western("GrÃ¼Ã", true), Some("Grü".into()));
        assert_eq!(undo_western("GrÃ¼Ã", false), None);
        assert_eq!(undo_western("Café", true), None);
    }

    /// Reads bytes as windows-1252.
    fn encoding(bytes: &[u8]) -> String {
        let high = "€\u{81}‚ƒ„…†‡ˆ‰Š‹Œ\u{8d}Ž\u{8f}\u{90}‘’“”•–—˜™š›œ\u{9d}žŸ";
        let high: Vec<char> = high.chars().collect();
        bytes
            .iter()
            .map(|b| {
                if (0x80..0xa0).contains(b) {
                    high[usize::from(b - 0x80)]
                } else {
                    char::from(*b)
                }
            })
            .collect()
    }

    fn wanted(token: u64, sizes: &[u64], max: u64, calendar: bool) -> Wanted {
        let part = |size: &u64| RemotePart {
            id: "b".into(),
            mime: "text/plain".into(),
            charset: None,
            encoding: TransferEncoding::Identity,
            name: None,
            size: *size,
            content_id: None,
            role: if calendar {
                PartRole::Calendar
            } else {
                PartRole::Body
            },
            in_text: !calendar,
            in_html: !calendar,
        };
        Wanted {
            token,
            id: format!("m{token}"),
            parts: sizes.iter().map(part).collect(),
            max,
        }
    }

    #[test]
    fn batches_have_a_reasonable_size() {
        let mb = 1024 * 1024;
        let all = vec![
            wanted(1, &[3 * mb], u64::MAX, false),
            wanted(2, &[3 * mb], u64::MAX, false),
            wanted(3, &[100], u64::MAX, false),
            wanted(4, &[100 * mb], u64::MAX, false),
            wanted(5, &[100], u64::MAX, true),
            wanted(6, &[100 * mb], 100, false),
            wanted(7, &[], 100, false),
            wanted(8, &[5], 100, false),
            wanted(9, &[5], 100, false),
        ];
        let tokens: Vec<Vec<u64>> = batches(all, 3)
            .iter()
            .map(|b| b.iter().map(|w| w.token).collect())
            .collect();
        assert_eq!(
            tokens,
            [
                vec![6, 7, 8],
                vec![9],
                vec![1],
                vec![2, 3],
                vec![4],
                vec![5]
            ]
        );
    }
}
