//! What a draft says, ready to be put into a message: its text, its pictures and its files.
//!
//! No file is read into memory for this. What the finished message looks like from the inside is found out
//! by making it a second time with empty files, see [`Written::outline`].

use crate::account::read;
use crate::compute::compute;
use crate::session::Session;
use crate::writing::original::Original;
use bytes::Bytes;
use pr_mime::{
    Attachment, ComposeContext, Content, Entity, OutgoingHeaders, OutgoingHtml, PictureSource,
    html_to_text, outgoing_html,
};
use pr_store::BodyText;
use pr_types::api::{CryptoScheme, Draft, DraftAttachment, DraftKind};
use pr_types::{
    Address, DraftId, Error, MessageHeaders, MessageSource, RemoteContent, RemotePart, Result,
};
use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::runtime::Handle;
use tokio::task::JoinSet;
use tokio::time::Instant;

/// Files that are fetched or copied at the same time.
const AT_ONCE: usize = 4;
/// For a picture in the quote of an answer. Whoever gets it has the original.
const PATIENCE: Duration = Duration::from_secs(10);
/// For all others together after one that did not come. Those that are here already take much less.
const FOR_THE_REST: Duration = Duration::from_secs(2);

pub(in crate::writing) struct Written {
    text: String,
    html: Option<String>,
    /// Pictures in the text.
    inline: Vec<Attachment>,
    files: Vec<Attachment>,
}

/// A message as its reader finds it.
pub(in crate::writing) struct Outline {
    pub headers: MessageHeaders,
    pub parts: Vec<RemotePart>,
    pub body: BodyText,
}

/// A picture in the text, and where it comes from.
struct Placed {
    content_id: String,
    source: PictureSource,
    /// If it is a file of the draft.
    file: Option<DraftAttachment>,
    /// What to call it if it has no name.
    name: String,
}

impl Written {
    /// `original` is needed if the draft shows pictures from it.
    pub async fn read(
        s: &Arc<Session>,
        draft: &Draft,
        original: Option<&Original>,
    ) -> Result<Self> {
        let (OutgoingHtml { mut html, pictures }, text) = outgoing(s, draft, original).await?;
        let is_forward = draft.kind == DraftKind::Forward;
        let mut placed = Vec::new();
        for (n, p) in pictures.into_iter().enumerate() {
            let file = match &p.source {
                PictureSource::Attachment(id) => {
                    draft.attachments.iter().find(|a| a.id == *id).cloned()
                }
                PictureSource::Part { .. } | PictureSource::Data { .. } => None,
            };
            let name = match &p.source {
                PictureSource::Data { mime, .. } => format!("image{}.{}", n + 1, extension(mime)),
                _ => format!("image{}", n + 1),
            };
            // Whoever wants plain text sees no pictures. Those of the draft are files like others then, and so
            // are those of a forwarded message, because nothing of that may be missing.
            let is_wanted =
                !draft.plain_text || is_forward && matches!(p.source, PictureSource::Part { .. });
            if is_wanted {
                placed.push(Placed {
                    content_id: p.content_id,
                    source: p.source,
                    file,
                    name,
                });
            }
        }
        let rest = draft
            .attachments
            .iter()
            .filter(|a| !placed.iter().any(|p| p.file.as_ref() == Some(*a)));
        let rest: Vec<DraftAttachment> = rest.cloned().collect();
        let ids: Vec<String> = placed.iter().map(|p| p.content_id.clone()).collect();

        let (session, id, from) = (s.clone(), draft.id, original.cloned());
        let patience = Patience::default();
        let pictures = a_few_at_a_time(placed, move |p| {
            let (s, original, patience) = (session.clone(), from.clone(), patience.clone());
            async move {
                if !matches!(p.source, PictureSource::Part { .. }) || is_forward {
                    return picture(&s, id, original, p).await.map(Some);
                }
                let found = patience.wait_for(picture(&s, id, original, p)).await;
                Ok(found.and_then(Result::ok))
            }
        });
        let mut inline: Vec<Attachment> = pictures.await?.into_iter().flatten().collect();
        for id in ids {
            if !inline.iter().any(|a| a.content_id.as_ref() == Some(&id)) {
                // Some programs show a broken picture otherwise.
                html = html.replace(&format!(" src=\"cid:{id}\""), "");
            }
        }
        let (session, id) = (s.clone(), draft.id);
        let files = a_few_at_a_time(rest, move |a: DraftAttachment| {
            let s = session.clone();
            async move { attached(&s, id, &a).await }
        });
        let mut files = files.await?;
        if draft.plain_text {
            files.extend(inline.drain(..).map(|a| Attachment {
                content_id: None,
                ..a
            }));
        }
        let html = (!draft.plain_text).then_some(html);
        Ok(Self {
            text,
            html,
            inline,
            files,
        })
    }

    /// With these sources in place of the files, the pictures first.
    fn content(&self, sources: Vec<Arc<dyn MessageSource>>) -> Content {
        let mut sources = sources.into_iter();
        let mut with = |list: &[Attachment]| -> Vec<Attachment> {
            list.iter()
                .zip(sources.by_ref())
                .map(|(a, source)| Attachment {
                    source,
                    ..a.clone()
                })
                .collect()
        };
        let (inline, attachments) = (with(&self.inline), with(&self.files));
        Content {
            text: Some(self.text.clone()),
            html: self.html.clone(),
            inline,
            attachments,
            calendar: None,
        }
    }

    fn all(&self) -> impl Iterator<Item = &Attachment> {
        self.inline.iter().chain(&self.files)
    }

    /// What is sent, or signed and encrypted first.
    pub async fn entity(&self) -> Result<Entity> {
        assembled(self.content(self.all().map(|a| a.source.clone()).collect())).await
    }

    /// How the message will look to its reader. `signed` if the signature is a part of its own.
    ///
    /// Reading the finished message would tell, but it is large. So this makes one with the same structure
    /// and nothing in its files.
    pub async fn outline(
        &self,
        headers: &OutgoingHeaders,
        bcc: &[Address],
        signed: Option<CryptoScheme>,
    ) -> Result<Outline> {
        let mut hollow: Vec<Arc<dyn MessageSource>> = Vec::new();
        for a in self.all() {
            let line: &'static [u8] = if is_sent_as_message(a).await? {
                b"\r\n"
            } else {
                b""
            };
            hollow.push(Arc::new(Bytes::from_static(line)));
        }
        let entity = assembled(self.content(hollow)).await?;
        let entity = match signed {
            Some(CryptoScheme::OpenPgp) => entity.signed_pgp("", "pgp-sha512"),
            Some(CryptoScheme::Smime) => entity.signed_smime(Bytes::new(), "sha-256"),
            None => entity,
        };
        let raw = headers.own_copy(bcc, &entity)?.to_bytes(u64::MAX).await?;
        let read = compute(move || read::content(&[], &RemoteContent::Raw(raw))).await?;
        let mut parts = read.parts.unwrap_or_default();
        let texts = 1 + usize::from(self.html.is_some());
        for (part, a) in parts.iter_mut().skip(texts).zip(self.all()) {
            part.size = a.source.len();
        }
        Ok(Outline {
            headers: read.headers.unwrap_or_default(),
            parts,
            body: read.body,
        })
    }
}

/// A quote can have hundreds of pictures. If the server does not answer, nobody wants to wait for each of them.
#[derive(Clone, Default)]
struct Patience(Arc<OnceLock<Instant>>);

impl Patience {
    async fn wait_for<T>(&self, picture: impl Future<Output = T>) -> Option<T> {
        let end = self.0.get().copied();
        let until = end.unwrap_or_else(|| Instant::now() + PATIENCE);
        let found = tokio::time::timeout_at(until, picture).await.ok();
        if found.is_none() {
            self.0.get_or_init(|| Instant::now() + FOR_THE_REST);
        }
        found
    }
}

/// The text of the draft with the quote behind it, as HTML and as plain text.
async fn outgoing(
    s: &Arc<Session>,
    draft: &Draft,
    original: Option<&Original>,
) -> Result<(OutgoingHtml, String)> {
    let (options, draft, original) = (s.options.clone(), draft.clone(), original.cloned());
    compute(move || {
        let context = ComposeContext {
            resource_base: &options.resource_base,
            draft_id: Some(draft.id),
            attachments: &draft.attachments,
            related: original.as_ref().map(|o| (o.id(), o.parts())),
            images: None,
            encrypted: draft.quote_encrypted,
        };
        let out = outgoing_html(&draft.html, draft.quote_html.as_deref(), &context);
        let text = html_to_text(&out.html);
        (out, text)
    })
    .await
}

/// The content of a picture in the text.
async fn picture(
    s: &Arc<Session>,
    draft: DraftId,
    original: Option<Original>,
    p: Placed,
) -> Result<Attachment> {
    let content_id = Some(p.content_id);
    let (name, mime, source) = match p.source {
        PictureSource::Attachment(_) => {
            let a = p
                .file
                .ok_or_else(|| Error::not_found("A picture in the text no longer exists"))?;
            return Ok(Attachment {
                content_id,
                ..attached(s, draft, &a).await?
            });
        }
        PictureSource::Data { mime, bytes } => (
            p.name,
            mime,
            Arc::new(Bytes::from(bytes)) as Arc<dyn MessageSource>,
        ),
        PictureSource::Part { part, .. } => {
            let gone = || Error::not_found("The original message no longer exists");
            let o = original.ok_or_else(gone)?;
            let part = o.part(&part).ok_or_else(gone)?;
            let source = o.source(s, part).await.map_err(|e| {
                let why = "A picture in the quoted message cannot be had at the moment. Try again later, or remove \
                           the quote.";
                Error::new(e.kind, why)
            })?;
            let name = match part.name {
                Some(_) => o.name_of(part),
                None => format!("{}.{}", p.name, extension(&part.mime)),
            };
            (name, part.mime.clone(), source)
        }
    };
    Ok(Attachment {
        name,
        mime,
        content_id,
        source,
    })
}

/// A file of the draft.
async fn attached(s: &Arc<Session>, draft: DraftId, a: &DraftAttachment) -> Result<Attachment> {
    let (a, file) = s.store.draft_file(draft, &a.id).await?;
    Ok(Attachment {
        name: a.name,
        mime: a.mime,
        content_id: None,
        source: Arc::new(file),
    })
}

/// Encoding the text of a long quote takes a processor a while.
async fn assembled(content: Content) -> Result<Entity> {
    let runtime = Handle::current();
    compute(move || runtime.block_on(content.into_entity())).await?
}

/// A message among the files goes along as it is, unless a server could damage it on the way. Which of the two,
/// only `pr_mime` knows, and it says so in the header of the part.
async fn is_sent_as_message(a: &Attachment) -> Result<bool> {
    if a.mime != "message/rfc822" {
        return Ok(false);
    }
    let alone = Content {
        text: Some(String::new()),
        attachments: vec![a.clone()],
        ..Content::default()
    };
    let mut start = Vec::new();
    // Enough for the headers of both parts. A file name cannot contain a slash.
    let reader = alone.into_entity().await?.open().await?;
    let read = reader.take(4096).read_to_end(&mut start).await;
    read.map_err(|e| Error::storage("An attachment could not be read").with_detail(e.to_string()))?;
    Ok(String::from_utf8_lossy(&start).contains("message/rfc822"))
}

fn extension(mime: &str) -> &str {
    match mime {
        "image/jpeg" | "image/jpg" | "image/pjpeg" => "jpg",
        "image/x-ms-bmp" => "bmp",
        other => other.strip_prefix("image/").unwrap_or("bin"),
    }
}

/// Does the same for every item, a few at a time, and gives the results in the order of the items. The first
/// error ends it.
pub(in crate::writing) async fn a_few_at_a_time<T, R, F>(
    items: Vec<T>,
    work: impl Fn(T) -> F,
) -> Result<Vec<R>>
where
    R: Send + 'static,
    F: Future<Output = Result<R>> + Send + 'static,
{
    let mut done: Vec<Option<R>> = items.iter().map(|_| None).collect();
    let mut left = items.into_iter().enumerate();
    // They end with this if nobody is interested any more.
    let mut running = JoinSet::new();
    loop {
        while running.len() < AT_ONCE
            && let Some((n, item)) = left.next()
        {
            let work = work(item);
            running.spawn(async move { (n, work.await) });
        }
        let Some(next) = running.join_next().await else {
            break;
        };
        let (n, result) = next.map_err(|_| {
            Error::internal("A file could not be processed, because of a mistake in Postrider")
        })?;
        if let Some(place) = done.get_mut(n) {
            *place = Some(result?);
        }
    }
    Ok(done.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The server has stopped to answer, and a few of the pictures are here already.
    #[tokio::test(start_paused = true)]
    async fn many_pictures_that_do_not_come_take_no_longer_than_a_few() {
        let started = Instant::now();
        let patience = Patience::default();
        let pictures = a_few_at_a_time((0..500).collect(), move |n: usize| {
            let patience = patience.clone();
            async move {
                let picture = async {
                    if !n.is_multiple_of(50) {
                        std::future::pending::<()>().await;
                    }
                    n
                };
                Ok(patience.wait_for(picture).await)
            }
        });
        let found: Vec<usize> = pictures.await.unwrap().into_iter().flatten().collect();
        assert_eq!(found, [0, 50, 100, 150, 200, 250, 300, 350, 400, 450]);
        assert!(started.elapsed() < PATIENCE * 2, "{:?}", started.elapsed());
    }

    #[tokio::test(start_paused = true)]
    async fn pictures_can_be_slow_as_long_as_they_come() {
        let patience = Patience::default();
        let pictures = a_few_at_a_time((0..50).collect(), move |n: u32| {
            let patience = patience.clone();
            async move {
                let picture = tokio::time::sleep(PATIENCE - Duration::from_secs(1));
                Ok(patience.wait_for(picture).await.map(|()| n))
            }
        });
        let found: Vec<u32> = pictures.await.unwrap().into_iter().flatten().collect();
        assert_eq!(found, (0..50).collect::<Vec<_>>());
    }
}
