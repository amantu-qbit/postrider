//! What is made here and read by somebody else: encrypted copies of a message on their way to the outbox, and pictures
//! that were cut out of the quoted message.
//!
//! Every hidden recipient gets a copy of their own, each is as large as the files in it, and all of them exist at the
//! same time: nothing is sent before everybody's copy could be made. So a large one lies on the disk, in a file of
//! the store, which is encrypted like all others there.
//!
//! The store keeps no file that belongs to nothing, so this one belongs to a draft that is only reserved. Nobody ever
//! sees it, and if the program ends too early, the store throws it away at the next start.
//!
//! Reading it takes the disk and nothing else. This matters because whoever encrypts a message reads it while they
//! have one of the few places in [`compute`](crate::compute::compute). If a picture had to wait for such a place to
//! be cut out, a few messages with pictures would wait for each other, and everybody else for them.

use crate::session::Session;
use async_trait::async_trait;
use bytes::Bytes;
use pr_store::{FileWriter, NewAttachment, StoredFile};
use pr_types::{DraftId, Error, MessageSource, Result};
use std::io::{self, Write};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::runtime::Handle;

/// Hardly any message without a file is larger, and those need not wait for the disk.
const IN_MEMORY: usize = 1 << 20;
/// The same for a picture, of which one text can have hundreds.
const PICTURE_IN_MEMORY: usize = 64 << 10;

/// Takes what is written to it.
pub(crate) struct Spool {
    s: Arc<Session>,
    /// What is not in the file, which is everything as long as there is none.
    start: Vec<u8>,
    room: usize,
    file: Option<FileWriter>,
    failure: Option<io::Error>,
}

impl Spool {
    pub fn new(s: &Arc<Session>) -> Self {
        Self {
            s: s.clone(),
            start: Vec::new(),
            room: IN_MEMORY,
            file: None,
            failure: None,
        }
    }

    pub fn for_picture(s: &Arc<Session>) -> Self {
        Self {
            room: PICTURE_IN_MEMORY,
            ..Self::new(s)
        }
    }

    /// Whether everything could be written. Whoever writes takes any error for one of the keys, of the content or
    /// of a server.
    pub fn check(&mut self) -> Result<()> {
        self.failure.take().map_or(Ok(()), |e| {
            let why = "The message could not be written to the disk. Look whether there is still space on it.";
            Err(Error::storage(why).with_detail(e.to_string()))
        })
    }

    /// Everything that was written, to be read as often as somebody wants to.
    pub async fn finish(self) -> Result<Arc<dyn MessageSource>> {
        let Some(file) = self.file else {
            return Ok(Arc::new(Bytes::from(self.start)));
        };
        let store = &self.s.store;
        let file = file.finish(false).await?;
        let owner = Owner {
            draft: store.reserve_draft().await?,
            s: self.s.clone(),
        };
        let new = NewAttachment {
            name: String::new(),
            mime: String::new(),
            content_id: None,
            was_encrypted: false,
        };
        let a = store.attach(owner.draft, new, file).await?;
        let (_, file) = store.draft_file(owner.draft, &a.id).await?;
        Ok(Arc::new(Spooled {
            file,
            _owner: owner,
        }))
    }

    fn poll_file(&mut self, cx: &mut Context<'_>, data: &[u8]) -> Poll<io::Result<usize>> {
        let file = match &mut self.file {
            Some(file) => file,
            None => {
                let new = self.s.store.create_file().map_err(io::Error::other)?;
                self.file.insert(new)
            }
        };
        while !self.start.is_empty() {
            let n = ready!(Pin::new(&mut *file).poll_write(cx, &self.start))?;
            self.start.drain(..n);
        }
        Pin::new(file).poll_write(cx, data)
    }
}

impl AsyncWrite for Spool {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.file.is_none() && self.start.len().saturating_add(data.len()) <= self.room {
            self.start.extend_from_slice(data);
            return Poll::Ready(Ok(data.len()));
        }
        let written = ready!(self.poll_file(cx, data));
        Poll::Ready(written.map_err(|e| {
            let kind = e.kind();
            self.failure = Some(e);
            kind.into()
        }))
    }
    /// It is complete after [`Spool::finish`].
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// To be used where waiting is allowed.
impl Write for Spool {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        Handle::current().block_on(tokio::io::AsyncWriteExt::write(self, data))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Spooled {
    file: StoredFile,
    _owner: Owner,
}

#[async_trait]
impl MessageSource for Spooled {
    fn len(&self) -> u64 {
        self.file.len()
    }
    async fn open(&self) -> Result<Box<dyn AsyncRead + Send + Unpin>> {
        self.file.open().await
    }
}

/// The draft that keeps the file in the store, for as long as somebody can still read it.
struct Owner {
    s: Arc<Session>,
    draft: DraftId,
}

impl Drop for Owner {
    fn drop(&mut self) {
        if Handle::try_current().is_err() {
            // The program ends.
            return;
        }
        let (s, id) = (self.s.clone(), self.draft);
        self.s.tasks.spawn(async move {
            if let Err(error) = s.store.discard_draft(id).await {
                tracing::debug!(%error, "a file that is no longer needed could not be deleted");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compute::compute;
    use crate::testing::Bench;
    use crate::writing::testing::{bytes, files, idle, swept_up};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// As those write who encrypt, or as those who copy a picture.
    async fn spooled(b: &Bench, data: &'static [u8], is_picture: bool) -> Arc<dyn MessageSource> {
        let pieces = data.chunks(70_001);
        if is_picture {
            let mut spool = Spool::for_picture(&b.session);
            for piece in pieces {
                AsyncWriteExt::write_all(&mut spool, piece).await.unwrap();
            }
            return spool.finish().await.unwrap();
        }
        let mut spool = Spool::new(&b.session);
        let work = move || {
            for piece in pieces {
                Write::write_all(&mut spool, piece).unwrap();
            }
            spool
        };
        compute(work).await.unwrap().finish().await.unwrap()
    }

    #[tokio::test]
    async fn only_what_is_large_lies_on_the_disk_and_only_for_a_while() {
        let mut b = idle().await;
        static LARGE: [u8; 3 * IN_MEMORY] = [7; 3 * IN_MEMORY];
        let before = files(&b);
        for (is_picture, room) in [(false, IN_MEMORY), (true, PICTURE_IN_MEMORY)] {
            for length in [0, 1, room, room + 1, LARGE.len()] {
                let data = LARGE.get(..length).unwrap();
                let made = spooled(&b, data, is_picture).await;
                let on_disk = usize::from(length > room);
                assert_eq!(files(&b) - before, on_disk, "{length}");
                assert_eq!(made.len(), length as u64);
                for _ in 0..2 {
                    assert!(bytes(&made).await == data, "{length}");
                }
                // Somebody still reads it when the last one who knows of it is gone.
                let mut reader = made.open().await.unwrap();
                drop(made);
                let mut read = Vec::new();
                reader.read_to_end(&mut read).await.unwrap();
                assert!(read == data, "{length}");
                drop(reader);
                b.until("the file is gone", || async { files(&b) == before })
                    .await;
            }
        }

        let left = spooled(&b, &LARGE, false).await;
        std::mem::forget(left);
        assert_eq!(files(&b), before + 1);
        b.restart().await;
        swept_up(&b).await;
        assert_eq!(files(&b), before);
    }
}
