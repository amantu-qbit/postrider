//! The content of the parts of a message, wherever it is: in memory, in the store, inside the complete
//! message, or still on the server.
//!
//! What is downloaded is kept in the store and is there the next time, also without a connection.
//! Large things are the exception, because a second copy of a film helps nobody: they go straight to
//! where the user wants them.

use super::decoded::{Decoded, MAX_WHOLE};
use super::share::Alone;
use crate::account::{Account, Arriving, read};
use crate::compute::compute;
use crate::session::Session;
use bytes::Bytes;
use pr_store::{FileReader, StoredFile, StoredMessage};
use pr_types::{AccountId, Error, ErrorKind, MessageId, Priority, RemotePart, RemoteRef, Result};
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

/// What is larger is not kept.
const KEEP: u64 = 25 << 20;
/// Read and written at a time.
const CHUNK: usize = 256 << 10;
/// How long to wait for the new address of a message that is just being moved.
const MOVING: Duration = Duration::from_millis(300);
const MOVING_TRIES: u32 = 20;

/// Content that is on this device.
pub(super) enum Content {
    Here(Bytes),
    /// It is open, and can be read even if the store deletes it now.
    File(Box<FileReader>),
}

impl Content {
    /// All of it. `Quota` if it is longer than `limit`.
    pub async fn read(self, limit: u64) -> Result<Bytes> {
        match self {
            Self::Here(data) if data.len() as u64 <= limit => Ok(data),
            Self::File(mut file) if file.len() <= limit => {
                let mut data = Vec::with_capacity(usize::try_from(file.len()).unwrap_or(0));
                file.read_to_end(&mut data).await.map_err(disk)?;
                Ok(data.into())
            }
            Self::Here(_) | Self::File(_) => {
                Err(Error::quota("This file is too large to be shown"))
            }
        }
    }

    pub async fn copy(self, out: &mut (dyn AsyncWrite + Send + Unpin)) -> Result<()> {
        match self {
            Self::Here(data) => {
                // In pieces, so that dropping the request ends it.
                for piece in data.chunks(CHUNK) {
                    out.write_all(piece).await.map_err(disk)?;
                }
            }
            Self::File(file) => {
                let mut from = BufReader::with_capacity(CHUNK, file);
                tokio::io::copy_buf(&mut from, out).await.map_err(disk)?;
            }
        }
        Ok(())
    }
}

async fn opened(file: StoredFile) -> Result<Content> {
    Ok(Content::File(Box::new(file.reader().await?)))
}

/// A file of a message which the server may have as well. What this disk has lost or damaged is fetched again
/// then, as if it had never been here.
async fn kept(s: &Session, id: MessageId, file: Option<StoredFile>) -> Result<Option<Content>> {
    let Some(file) = file else {
        return Ok(None);
    };
    match opened(file).await {
        Err(e) if e.kind == ErrorKind::Storage && s.store.message(id).await?.r#ref.is_some() => {
            tracing::warn!("a stored file cannot be read, and is fetched again");
            Ok(None)
        }
        found => found.map(Some),
    }
}

/// The complete message. It is fetched if necessary, and stays.
pub(super) async fn complete(s: &Arc<Session>, m: &StoredMessage) -> Result<Content> {
    if let Some(here) = kept(s, m.id, s.store.raw(m.id).await?).await? {
        return Ok(here);
    }
    let (session, id, account_id) = (s.clone(), m.id, m.account_id);
    let work = async move {
        let mut route = Route::new(&session, account_id, id).await?;
        loop {
            let mut file = session.store.create_file()?;
            let result = route.fetch(What::Message, &mut file).await;
            if route.follow(result).await? {
                return session.store.set_raw(id, file.finish(false).await?).await;
            }
        }
    };
    s.reading
        .whole
        .get(&s.tasks, id, Alone::Finish, work)
        .await?;
    opened(s.store.raw(id).await?.ok_or_else(gone)?).await
}

/// A part of the message, decoded. It is downloaded if necessary, and kept.
pub(super) async fn content(s: &Arc<Session>, d: &Decoded, part: &RemotePart) -> Result<Content> {
    match find(s, d, part).await? {
        Some(found) => Ok(found),
        None => download(s, d, part).await,
    }
}

/// Write a part to `out`, decoded. A large one needs little memory on its way, except where it has
/// to be cut out of a message that is signed or exists only here.
pub(crate) async fn copy(
    s: &Arc<Session>,
    d: &Decoded,
    part: &RemotePart,
    out: &mut (dyn AsyncWrite + Send + Unpin),
) -> Result<()> {
    match find(s, d, part).await? {
        Some(found) => found.copy(out).await,
        None if part.size <= KEEP => download(s, d, part).await?.copy(out).await,
        None => stream(s, d.account_id, d.id, What::Part(part), out).await,
    }
}

/// Write the complete message to `out`, as it is.
pub(crate) async fn copy_whole(
    s: &Arc<Session>,
    m: &StoredMessage,
    out: &mut (dyn AsyncWrite + Send + Unpin),
) -> Result<()> {
    match kept(s, m.id, s.store.raw(m.id).await?).await? {
        Some(here) => here.copy(out).await,
        None => stream(s, m.account_id, m.id, What::Message, out).await,
    }
}

/// The part, if it is on this device.
pub(super) async fn find(
    s: &Arc<Session>,
    d: &Decoded,
    part: &RemotePart,
) -> Result<Option<Content>> {
    if let Some((_, data)) = d.closed.iter().find(|(id, _)| *id == part.id) {
        return Ok(Some(Content::Here(data.clone())));
    }
    if let Some(whole) = &d.whole {
        // Whatever was decrypted is found here or nowhere.
        return cut(whole.clone(), part)
            .await?
            .map(Content::Here)
            .ok_or_else(gone)
            .map(Some);
    }
    if let Some(here) = kept(s, d.id, s.store.part(d.id, &part.id).await?).await? {
        return Ok(Some(here));
    }
    let mut whole = kept(s, d.id, s.store.raw(d.id).await?).await?;
    if whole.is_none() && read::is_protected(&d.headers, &d.parts) {
        // Its parts have the numbers of the complete message, which mean nothing to some servers.
        whole = Some(complete(s, &s.store.message(d.id).await?).await?);
    }
    let Some(whole) = whole.filter(|_| is_section(&part.id)) else {
        return Ok(None);
    };
    // One at a time, as each has a complete message in memory.
    let _alone = s.reading.cutting.acquire().await.map_err(|_| gone())?;
    let whole = whole.read(MAX_WHOLE).await?;
    Ok(cut(whole, part).await?.map(Content::Here))
}

async fn cut(whole: Bytes, part: &RemotePart) -> Result<Option<Bytes>> {
    let id = part.id.clone();
    compute(move || pr_mime::part_bytes(&whole, &id).map(Bytes::from)).await
}

/// `1.2`, as opposed to the names that some servers give to parts.
fn is_section(id: &str) -> bool {
    id.split('.')
        .all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// From the server into the store.
async fn download(s: &Arc<Session>, d: &Decoded, part: &RemotePart) -> Result<Content> {
    let (session, id, account_id, wanted) = (s.clone(), d.id, d.account_id, part.clone());
    let work = async move {
        let mut route = Route::new(&session, account_id, id).await?;
        loop {
            let mut file = session.store.create_file()?;
            let result = route.fetch(What::Part(&wanted), &mut file).await;
            if route.follow(result).await? {
                let file = file.finish(false).await?;
                return session.store.set_part(id, &wanted.id, file).await;
            }
        }
    };
    s.reading
        .downloads
        .get(&s.tasks, (id, part.id.clone()), Alone::Finish, work)
        .await?;
    opened(s.store.part(id, &part.id).await?.ok_or_else(gone)?).await
}

/// From the server to `out`, without anything in between.
async fn stream(
    s: &Arc<Session>,
    account: AccountId,
    id: MessageId,
    what: What<'_>,
    out: &mut (dyn AsyncWrite + Send + Unpin),
) -> Result<()> {
    let mut route = Route::new(s, account, id).await?;
    let mut out = Watched {
        out,
        written: false,
        failure: None,
    };
    loop {
        let result = route.fetch(what, &mut out).await;
        // If the disk is full, this is no reason to doubt the connection.
        if let Some(e) = out.failure.take() {
            return Err(disk(e));
        }
        if out.written {
            // What has been written cannot be taken back.
            route.tries = 0;
        }
        if route.follow(result).await? {
            return Ok(());
        }
    }
}

#[derive(Clone, Copy)]
enum What<'a> {
    /// The complete message.
    Message,
    Part(&'a RemotePart),
}

/// The way to a message on the server. It may be moved while we look at it.
struct Route<'a> {
    s: &'a Arc<Session>,
    account: Arc<Account>,
    id: MessageId,
    at: RemoteRef,
    /// How often another address may still be tried.
    tries: u32,
}

impl<'a> Route<'a> {
    async fn new(s: &'a Arc<Session>, account: AccountId, id: MessageId) -> Result<Self> {
        let account = s.account(account)?;
        let at = address(s, &account, id, None).await?;
        Ok(Self {
            s,
            account,
            id,
            at,
            tries: 2,
        })
    }

    async fn fetch(
        &self,
        what: What<'_>,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<u64> {
        let provider = &self.account.link.provider;
        let arriving = Arriving::default();
        let mut out = arriving.counting(out);
        let call = match what {
            What::Message => provider.fetch_raw(&self.at, Priority::Interactive, &mut out),
            What::Part(part) => {
                provider.fetch_part(&self.at, part, Priority::Interactive, &mut out)
            }
        };
        self.account.answer(&arriving, call).await
    }

    /// `true` if it has worked, and `false` if there is a new address to try.
    async fn follow(&mut self, result: Result<u64>) -> Result<bool> {
        self.account.heard(result.as_ref().err());
        match result {
            Ok(_) => Ok(true),
            Err(e) if is_stale(&e) && self.tries > 0 => {
                self.tries -= 1;
                self.at = address(self.s, &self.account, self.id, Some(&self.at)).await?;
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }
}

/// Where the message is on the server. `wrong` is the address that has turned out not to be true any
/// more. An error if there is no other.
async fn address(
    s: &Arc<Session>,
    account: &Arc<Account>,
    id: MessageId,
    wrong: Option<&RemoteRef>,
) -> Result<RemoteRef> {
    if let Some(at) = wrong {
        account.refresh(s, at).await?;
    }
    for n in 0..MOVING_TRIES {
        match s.store.message(id).await?.r#ref {
            Some(at) if Some(&at) != wrong => return Ok(at),
            // The mailbox was looked at a moment ago, and the message is said to be where it is not.
            Some(_) => break,
            None if n == 0 => account.sync_now(),
            None => {}
        }
        tokio::time::sleep(s.pace(MOVING)).await;
    }
    Err(Error::not_found("This message is no longer on the server"))
}

/// Another address may help.
fn is_stale(e: &Error) -> bool {
    matches!(e.kind, ErrorKind::NotFound | ErrorKind::StateExpired)
}

pub(super) fn gone() -> Error {
    Error::not_found("This file is not there any more")
}

/// An error of the disk in words that help.
pub(super) fn disk(e: io::Error) -> Error {
    use io::ErrorKind as K;
    let message = match e.kind() {
        K::StorageFull | K::QuotaExceeded | K::FileTooLarge => {
            "There is not enough space on the disk"
        }
        K::PermissionDenied | K::ReadOnlyFilesystem => {
            "Postrider may not write to this folder. Choose another one."
        }
        K::NotFound | K::NotADirectory => {
            "This folder does not exist any more. Choose another one."
        }
        K::InvalidData | K::UnexpectedEof => "The copy of this file on this device is damaged",
        _ => "The file could not be written",
    };
    Error::storage(message).with_detail(e.to_string())
}

/// Remembers what went wrong with writing. Whoever reads from a server takes any error for one of
/// the connection.
struct Watched<'a> {
    out: &'a mut (dyn AsyncWrite + Send + Unpin),
    written: bool,
    failure: Option<io::Error>,
}

impl Watched<'_> {
    fn note<T>(&mut self, result: Poll<io::Result<T>>) -> Poll<io::Result<T>> {
        let Poll::Ready(Err(e)) = result else {
            return result;
        };
        let again = e
            .raw_os_error()
            .map_or_else(|| e.kind().into(), io::Error::from_raw_os_error);
        self.failure = Some(e);
        Poll::Ready(Err(again))
    }
}

impl AsyncWrite for Watched<'_> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.written = true;
        let result = Pin::new(&mut *self.out).poll_write(cx, buf);
        self.note(result)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut *self.out).poll_flush(cx);
        self.note(result)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut *self.out).poll_shutdown(cx);
        self.note(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_section_number_is_no_name_of_a_server() {
        assert!(is_section("1") && is_section("1.2.13"));
        for other in ["", ".", "1.", "Gdeadbeef", "1.2~3", "pgp-1", "AAMkAD=="] {
            assert!(!is_section(other), "{other}");
        }
    }
}
