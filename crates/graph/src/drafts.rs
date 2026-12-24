//! Making a draft out of a message, whatever its size.
//!
//! `concepts/outlook-send-mime-message.md` allows to create a draft from MIME, as long as it fits
//! into one request. For larger ones, the message is taken apart: the text goes as MIME, and the
//! files follow one by one (`concepts/outlook-large-attachments.md`).

use crate::GraphProvider;
use crate::api::{Body, Call, Failure, Lane, Path, Problem};
use crate::mime::{Cut, File, Files, Step, Survey, without};
use crate::model::Message;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use bytes::Bytes;
use pr_types::{Error, MessageSource, RemoteRef, Result};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde_json::json;
use std::sync::PoisonError;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::time::{sleep, timeout};
use url::Url;

/// A message up to this size goes in one piece. The limit is 4 MB for the request, in which it is in
/// base64, and "MB" can mean two things.
pub(crate) const MAX_MIME: u64 = 3_000_000;
/// Files below this size go in one request, with either meaning of "3 MB".
const SMALL: u64 = 3_000_000;
/// From here on an upload session is needed, with either meaning.
const LARGE: u64 = 3 << 20;
/// One request of an upload session has less than 4 MB.
const PIECE: usize = 12 * (320 << 10);
/// Attempts for each piece.
const ATTEMPTS: u32 = 4;
/// The header of a message we send or store. Real ones have a few thousand bytes.
const MAX_HEADER: usize = 1 << 20;
const LIMIT: usize = 4 << 20;
/// For removing what was only there for a while.
const TIDYING_UP: Duration = Duration::from_secs(10);

/// Something on the server that has to go, unless it is [kept](Self::keep). Deleting takes a request,
/// which a future that is dropped cannot make any more. The next operation does it then.
pub(crate) struct Temporary<'a> {
    provider: &'a GraphProvider,
    id: Option<String>,
}

impl<'a> Temporary<'a> {
    pub fn new(provider: &'a GraphProvider, id: String) -> Self {
        Self {
            provider,
            id: Some(id),
        }
    }

    pub fn id(&self) -> &str {
        self.id.as_deref().unwrap_or_default()
    }

    /// It is there to stay.
    pub fn keep(mut self) -> String {
        self.id.take().unwrap_or_default()
    }

    pub async fn discard(mut self) {
        let Some(id) = self.id.clone() else { return };
        if self.provider.remove(&id).await {
            self.id = None;
        }
    }
}

impl Drop for Temporary<'_> {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            self.provider
                .litter
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(id);
        }
    }
}

/// What a message is made from.
pub(crate) struct Source<'a> {
    pub message: &'a dyn MessageSource,
    /// Its header as it is, without the empty line.
    pub before: &'a [u8],
    /// The one that it gets.
    pub header: &'a [u8],
}

/// A message in one piece, and the files that did not fit in.
pub(crate) struct Fitted {
    pub mime: Vec<u8>,
    pub files: Vec<File>,
}

/// The header of a message, without the empty line at its end.
pub(crate) async fn header_of(message: &dyn MessageSource) -> Result<Vec<u8>> {
    let mut source = message.open().await?.take(MAX_HEADER as u64);
    let (mut raw, mut buffer) = (Vec::new(), vec![0; 16 << 10]);
    loop {
        let n = source
            .read(&mut buffer)
            .await
            .map_err(|e| Error::storage(format!("The message could not be read: {}", e.kind())))?;
        // The end may have begun in the last piece.
        let from = raw.len().saturating_sub(3);
        raw.extend_from_slice(buffer.get(..n).unwrap_or_default());
        let end = if raw.starts_with(b"\r\n") {
            Some(0)
        } else {
            raw.get(from..)
                .unwrap_or_default()
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .map(|at| from + at + 2)
        };
        if let Some(end) = end {
            raw.truncate(end);
            return Ok(raw);
        }
        if n == 0 {
            return Err(Error::invalid("The message has a header without an end"));
        }
    }
}

impl Source<'_> {
    /// Takes out what does not fit into one request.
    pub async fn fit(&self) -> Result<Fitted> {
        let grown = self.header.len() as u64;
        let limit = MAX_MIME
            .saturating_sub(grown)
            .saturating_add(self.before.len() as u64);
        if self.message.len() <= limit {
            return Ok(Fitted {
                mime: self.write(&Cut::default()).await?,
                files: Vec::new(),
            });
        }
        let survey = Survey::of(self.message).await?;
        if survey.is_sealed {
            return Err(Error::unsupported(
                "Microsoft accepts signed and encrypted messages up to 3 MB only. Larger ones would have to be altered",
            ));
        }
        let files = survey.files_beyond(limit).ok_or_else(too_long)?;
        Ok(Fitted {
            mime: self.write(&survey.cut(&files)).await?,
            files,
        })
    }

    /// Takes out all files.
    pub async fn strip(&self) -> Result<(Fitted, Survey)> {
        let survey = Survey::of(self.message).await?;
        let files = survey.files();
        let mime = self.write(&survey.cut(&files)).await?;
        Ok((Fitted { mime, files }, survey))
    }

    async fn write(&self, cut: &Cut) -> Result<Vec<u8>> {
        without(self.message, self.header, cut, MAX_MIME)
            .await?
            .ok_or_else(too_long)
    }
}

/// A file as `api-reference/v1.0/api/message-post-attachments.md` takes it.
pub(crate) fn attachment(file: &File, data: &[u8]) -> serde_json::Value {
    let mut json = json!({
        "@odata.type": "#microsoft.graph.fileAttachment",
        "name": file.name,
        "contentType": file.mime,
        "isInline": file.is_inline,
        "contentBytes": BASE64.encode(data),
    });
    if let Some(id) = &file.content_id {
        json["contentId"] = json!(id);
    }
    json
}

/// The address to which a file goes.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    upload_url: String,
}

/// What became of a piece of a file.
#[derive(Debug, PartialEq, Eq)]
enum Piece {
    Taken,
    /// It was the last one, and the message has the file now.
    Last,
    /// The connection broke after it was sent, and now it is refused. That is what happens when it
    /// had arrived.
    Doubtful,
}

fn too_long() -> Error {
    Error::quota("The text of the message is larger than Microsoft accepts")
}

fn changed() -> Error {
    Error::internal("The message has changed while it was read")
}

impl GraphProvider {
    /// Creates a draft in the folder for drafts. The first element of the result removes it again
    /// unless it is told otherwise.
    pub(crate) async fn create_draft(
        &self,
        mime: &[u8],
        lane: Lane,
    ) -> Result<(Temporary<'_>, Message)> {
        let body = Body::Mime(BASE64.encode(mime).into());
        let made: Message = self
            .api
            .json(&Call::post(Path::new("/me/messages"), body, lane), LIMIT)
            .await?;
        if made.id.is_empty() {
            return Err(Error::protocol("Microsoft did not say where the draft is"));
        }
        Ok((Temporary::new(self, made.id.clone()), made))
    }

    /// Adds files to a message, in order.
    pub(crate) async fn attach(
        &self,
        id: &str,
        message: &dyn MessageSource,
        files: &[File],
    ) -> Result<()> {
        if files.is_empty() {
            return Ok(());
        }
        let place = Path::new("/me/messages").id(id).then("/attachments");
        let mut reader = Files::open(message, files).await?;
        while let Some(step) = reader.next().await? {
            let Step::Begin(file) = step else { continue };
            if file.size >= SMALL {
                match self.open_session(&place, &file).await {
                    Ok(address) => {
                        self.upload(&address, &file, &mut reader).await?;
                        continue;
                    }
                    // Too small after all.
                    Err(Failure::Refused(p)) if file.size < LARGE && p.is_not_understood() => {}
                    Err(e) => return Err(e.into()),
                }
            }
            let data = whole(&file, &mut reader).await?;
            let body = Body::json(&attachment(&file, &data))?;
            drop(data);
            self.api
                .call(&Call::post(place.clone(), body, Lane::Interactive))
                .await?;
        }
        Ok(())
    }

    async fn open_session(&self, place: &Path, file: &File) -> Result<Url, Failure> {
        let mut item = json!({
            "attachmentType": "file",
            "name": file.name,
            "size": file.size,
            "contentType": file.mime,
            "isInline": file.is_inline,
        });
        if let Some(id) = &file.content_id {
            item["contentId"] = json!(id);
        }
        let body = Body::json(&json!({ "AttachmentItem": item })).map_err(Failure::NotSent)?;
        // A session that nobody uses expires, so it does no harm to open two.
        let call = Call::post(
            place.clone().then("/createUploadSession"),
            body,
            Lane::Interactive,
        )
        .repeatable();
        let session: Session = self.api.json(&call, LIMIT).await?;
        self.api
            .base
            .upload(&session.upload_url)
            .map_err(Failure::NotSent)
    }

    /// Sends a file in pieces, one after the other as the document wants it.
    async fn upload(&self, address: &Url, file: &File, reader: &mut Files) -> Result<()> {
        let mut piece: Vec<u8> = Vec::with_capacity(PIECE);
        let (mut sent, mut last, mut at_end) = (0u64, Piece::Taken, false);
        while !at_end {
            match reader.next().await?.ok_or_else(changed)? {
                Step::Data(data) => piece.extend_from_slice(&data),
                Step::End => at_end = true,
                Step::Begin(_) => return Err(changed()),
            }
            while piece.len() >= PIECE || at_end && !piece.is_empty() {
                let rest = piece.split_off(piece.len().min(PIECE));
                let data = Bytes::from(std::mem::replace(&mut piece, rest));
                let next = sent + data.len() as u64;
                if next > file.size {
                    return Err(changed());
                }
                let range = format!("bytes {sent}-{}/{}", next - 1, file.size);
                last = self.upload_piece(address, &range, data).await?;
                sent = next;
            }
        }
        if sent != file.size {
            return Err(changed());
        }
        match last {
            Piece::Last => Ok(()),
            Piece::Taken => Err(Error::protocol(
                "Microsoft did not confirm that a file has arrived",
            )),
            // Looking whether it is there would not tell it from another one with the same name.
            Piece::Doubtful => Err(Error::network(
                "The connection broke before Microsoft confirmed a file",
            )),
        }
    }

    async fn upload_piece(&self, address: &Url, range: &str, data: Bytes) -> Result<Piece> {
        let mut attempt = 1;
        loop {
            let failure = match self
                .api
                .upload(Method::PUT, address, Some(range.to_owned()), data.clone())
                .await
            {
                Ok(reply) if reply.status() == StatusCode::CREATED => return Ok(Piece::Last),
                Ok(_) => return Ok(Piece::Taken),
                Err(failure) => failure,
            };
            match &failure {
                Failure::Refused(p) if p.is_throttled() => self.api.gate.refused(p.retry_after),
                Failure::Refused(p) if !p.is_transient() && attempt > 1 => {
                    return Ok(Piece::Doubtful);
                }
                Failure::Refused(p) if !p.is_transient() => return Err(failure.into()),
                _ => sleep(Duration::from_secs(u64::from(attempt))).await,
            }
            if attempt == ATTEMPTS {
                return Err(failure.into());
            }
            attempt += 1;
        }
    }

    /// Removes something that was only there for a while. Returns whether it is gone.
    async fn remove(&self, id: &str) -> bool {
        let refs = vec![RemoteRef::Id(id.to_owned())];
        match timeout(TIDYING_UP, self.delete_messages(refs)).await {
            Ok(Ok(outcome)) if outcome.failed.is_empty() => true,
            _ => {
                tracing::debug!("a temporary draft could not be removed yet");
                false
            }
        }
    }

    /// Removes what earlier operations have left behind because they were interrupted.
    pub(crate) async fn sweep(&self) {
        let litter =
            std::mem::take(&mut *self.litter.lock().unwrap_or_else(PoisonError::into_inner));
        // If this is interrupted as well, those that are left go back onto the list.
        let litter: Vec<Temporary<'_>> = litter
            .into_iter()
            .map(|id| Temporary::new(self, id))
            .collect();
        for one in litter {
            one.discard().await;
        }
    }
}

/// A small file in memory.
async fn whole(file: &File, reader: &mut Files) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(usize::try_from(file.size.min(LARGE)).unwrap_or(0));
    loop {
        match reader.next().await?.ok_or_else(changed)? {
            Step::Data(data) => out.extend_from_slice(&data),
            Step::End if out.len() as u64 == file.size => return Ok(out),
            Step::End | Step::Begin(_) => return Err(changed()),
        }
        if out.len() as u64 > file.size {
            return Err(changed());
        }
    }
}

/// The service cannot do what was asked, or does not let us.
pub(crate) fn is_no(p: &Problem) -> bool {
    p.is_not_understood() || p.status == StatusCode::FORBIDDEN
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Slow;

    #[tokio::test]
    async fn the_header_ends_at_the_first_empty_line() {
        let long = format!("A: {}\r\n", "x".repeat(40_000));
        for (raw, header) in [
            ("A: b\r\n\r\nx\r\n\r\n", Some("A: b\r\n")),
            ("\r\nx\r\n\r\n", Some("")),
            ("A: b\r\n\r\n", Some("A: b\r\n")),
            ("A: b\r\n", None),
            ("A: b\n\nx", None),
            ("", None),
            (&format!("{long}\r\n{long}\r\n"), Some(long.as_str())),
        ] {
            for size in [1, 2, 3, 5, 16 << 10, usize::MAX] {
                let found = header_of(&Slow(raw.to_owned().into(), size)).await;
                let expected = header.map(|h| h.as_bytes().to_vec());
                assert_eq!(
                    found.ok(),
                    expected,
                    "{:?} in pieces of {size}",
                    raw.get(..20)
                );
            }
        }
        let endless = "x".repeat(3 * MAX_HEADER);
        assert!(header_of(&Bytes::from(endless)).await.is_err());
    }
}
