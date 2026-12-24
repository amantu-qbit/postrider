//! Uploads and downloads (RFC 8620, 6). Both are streamed, so their size does not matter for
//! memory.

use crate::client::{Failure, Waits};
use crate::provider::JmapProvider;
use bytes::{Bytes, BytesMut};
use pr_types::{Error, ErrorKind, MessageSource, Priority, Result};
use reqwest::Body;
use reqwest::header::{ACCEPT, CONTENT_LENGTH, CONTENT_TYPE, HeaderValue};
use serde::Deserialize;
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::time::timeout;
use url::Url;

/// An upload is given up when nothing has moved for this long.
const SILENCE: Duration = Duration::from_secs(60);
/// A server that asks for a longer pause is not just busy.
const A_MOMENT: Duration = Duration::from_secs(60);
const CHUNK: usize = 64 * 1024;
const MAX_ANSWER: usize = 64 * 1024;

/// What went wrong with the source of an upload. Not what the HTTP client makes of it, which
/// would be a broken connection.
type SourceError = Arc<Mutex<Option<Error>>>;

impl JmapProvider {
    /// Stores a message on the server for the requests that follow. Returns its blob id.
    pub(crate) async fn upload(&self, message: &dyn MessageSource) -> Result<String> {
        let session = self.client.session().await?;
        if message.len() > session.limits.upload_size {
            return Err(Error::quota(
                "The message is larger than the mail server accepts",
            ));
        }
        let url = session.upload()?;
        let _pass = self.client.upload_pass().await?;
        let mut credential = self.client.authorization().await?;
        let (mut renewed, mut again) = (false, false);
        let mut waits = Waits::default();
        loop {
            // An upload changes nothing that anybody can see, so repeating it does no harm.
            match self.try_upload(&url, message, credential.clone()).await {
                Err(f) if f.error.kind == ErrorKind::Auth && !renewed => {
                    renewed = true;
                    credential = self.client.renew(&credential).await?.ok_or(f.error)?;
                }
                Err(f) if f.is_broken_connection() && !again => again = true,
                Err(f) if f.too_many_at_once && waits.again().await => {}
                Err(f) => return Err(f.error),
                Ok(blob) => return Ok(blob),
            }
        }
    }

    async fn try_upload(
        &self,
        url: &Url,
        message: &dyn MessageSource,
        credential: HeaderValue,
    ) -> Result<String, Failure> {
        let len = message.len();
        let reader = message.open().await?;
        let failed = SourceError::default();
        let progress = Arc::new(AtomicU64::new(0));
        let body = read_exactly(reader, len, progress.clone(), failed.clone());
        let request = self
            .client
            .net
            .http_account_transfer()
            .post(url.clone())
            .header(reqwest::header::AUTHORIZATION, credential)
            .header(CONTENT_TYPE, "message/rfc822")
            .header(ACCEPT, "application/json")
            .header(CONTENT_LENGTH, len)
            .body(Body::wrap_stream(body));
        let mut send = pin!(request.send());
        let mut before = 0;
        let response = loop {
            if let Ok(response) = timeout(SILENCE, &mut send).await {
                break response;
            }
            let now = progress.load(Ordering::Relaxed);
            if now == before {
                return Err(Error::timeout("The mail server stopped taking the upload").into());
            }
            before = now;
        };
        if let Some(error) = failed.lock().unwrap_or_else(PoisonError::into_inner).take() {
            return Err(error.into());
        }
        let response = response.map_err(Failure::of_connection)?;
        if !response.status().is_success() {
            let mut failure = Failure::of_response(response).await;
            failure.error = match failure.error {
                e if e.kind == ErrorKind::NotFound => {
                    Error::protocol("The mail server takes no uploads where it said")
                }
                e if e.kind == ErrorKind::Quota => {
                    Error::quota("The message is larger than the mail server accepts")
                }
                // Only so much can be uploaded within an hour. Whoever waits for this wants to know
                // that it is not about the messages.
                e if e.retry_after.is_some_and(|pause| pause > A_MOMENT) => Error {
                    message: "The mail server takes no more mail for now".into(),
                    ..e
                },
                e => e,
            };
            return Err(failure);
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Uploaded {
            blob_id: String,
            #[serde(default)]
            size: Option<u64>,
        }
        let uploaded: Uploaded = timeout(SILENCE, pr_net::http::read_json(response, MAX_ANSWER))
            .await
            .map_err(|_| Error::timeout("The mail server did not confirm the upload"))??;
        if uploaded.size.is_some_and(|size| size != len) {
            return Err(Error::network("The upload arrived incomplete").into());
        }
        Ok(uploaded.blob_id)
    }

    /// Writes a blob to `out`. `size` is what the server says about it.
    pub(crate) async fn download(
        &self,
        blob: &str,
        size: u64,
        priority: Priority,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        let (response, _pass) = self.client.download(blob, priority).await?;
        let announced = response.content_length();
        // Not to be taken too literally, but not to fill the disk either.
        let limit = size.saturating_add(size / 2).saturating_add(1024 * 1024);
        let written = pr_net::http::copy_body(response, out, limit).await?;
        if announced.is_none() && written < size {
            return Err(Error::network("The download is incomplete"));
        }
        Ok(written)
    }

    /// The first `limit` bytes of a blob, and whether there are more.
    pub(crate) async fn read_blob(
        &self,
        blob: &str,
        limit: usize,
        priority: Priority,
    ) -> Result<(Bytes, bool)> {
        let (mut response, _pass) = self.client.download(blob, priority).await?;
        let mut data = BytesMut::new();
        while let Some(chunk) = response.chunk().await.map_err(pr_net::http::error)? {
            let room = limit.saturating_sub(data.len());
            match chunk.get(..room).filter(|_| chunk.len() > room) {
                Some(start) => {
                    data.extend_from_slice(start);
                    return Ok((data.freeze(), true));
                }
                None => data.extend_from_slice(&chunk),
            }
        }
        Ok((data.freeze(), false))
    }
}

/// A body that is what was promised or fails. One that is too short would otherwise be waited for,
/// and one that is too long cut off.
fn read_exactly(
    reader: Box<dyn AsyncRead + Send + Unpin>,
    len: u64,
    progress: Arc<AtomicU64>,
    failed: SourceError,
) -> impl futures_util::Stream<Item = std::io::Result<Bytes>> + Send + 'static {
    futures_util::stream::try_unfold((reader, len), move |(mut reader, left)| {
        let (progress, failed) = (progress.clone(), failed.clone());
        async move {
            let mut chunk = BytesMut::with_capacity(CHUNK);
            let read = reader.read_buf(&mut chunk).await;
            let error = match read.map(|n| (n, left.checked_sub(n as u64))) {
                Ok((0, _)) if left == 0 => return Ok(None),
                Ok((n, Some(left))) if n > 0 => {
                    progress.fetch_add(n as u64, Ordering::Relaxed);
                    return Ok(Some((chunk.freeze(), (reader, left))));
                }
                Ok(_) => Error::storage("The message has not the length it is said to have"),
                Err(e) => Error::storage(format!("The message could not be read: {}", e.kind())),
            };
            *failed.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
            Err(std::io::Error::other("the source failed"))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::TryStreamExt;

    async fn read(data: &'static [u8], len: u64) -> (Option<Vec<u8>>, Option<ErrorKind>) {
        let failed = SourceError::default();
        let stream = read_exactly(Box::new(data), len, Arc::default(), failed.clone());
        let read: std::io::Result<Vec<Bytes>> = stream.try_collect().await;
        let error = failed.lock().unwrap().take().map(|e| e.kind);
        (read.ok().map(|chunks| chunks.concat()), error)
    }

    #[tokio::test]
    async fn a_source_has_to_keep_its_word() {
        assert_eq!(read(b"hello", 5).await, (Some(b"hello".to_vec()), None));
        assert_eq!(read(b"", 0).await, (Some(vec![]), None));
        assert_eq!(read(b"hello", 6).await, (None, Some(ErrorKind::Storage)));
        assert_eq!(read(b"hello", 4).await, (None, Some(ErrorKind::Storage)));
    }
}
