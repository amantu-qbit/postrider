//! A file on its way into the store.

use crate::session::Session;
use pr_mime::safe_file_name;
use pr_store::{FileWriter, NewFile};
use pr_types::{Error, Result};
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use tokio::io::{AsyncWrite, AsyncWriteExt};

/// Enough to recognise a picture.
const START: usize = 64;

/// Takes what is copied, up to a limit.
pub(in crate::writing) struct Incoming {
    to: FileWriter,
    start: Vec<u8>,
    room: u64,
    /// Whoever copies into this from a server takes any error for one of the server, so the real one waits here.
    failure: Option<Error>,
}

/// A copy that does not belong to a draft yet. It is deleted if it is dropped.
pub(in crate::writing) struct Copied {
    pub file: NewFile,
    /// Safe to show and to use for a file.
    pub name: String,
    /// What it is said to be, which can be anything.
    pub said: String,
    /// Its first bytes.
    pub start: Vec<u8>,
    /// It comes from an encrypted message.
    pub was_encrypted: bool,
}

pub(in crate::writing) fn too_large() -> Error {
    Error::quota("This is too large for mail. Share it in another way and send a link.")
}

impl Incoming {
    pub fn new(s: &Session, room: u64) -> Result<Self> {
        Ok(Self {
            to: s.store.create_file()?,
            start: Vec::new(),
            room,
            failure: None,
        })
    }

    pub async fn put(&mut self, data: &[u8]) -> Result<()> {
        let written = self.write_all(data).await;
        self.check()?;
        Ok(written?)
    }

    /// What went wrong here, and not where the data comes from.
    pub fn check(&mut self) -> Result<()> {
        self.failure.take().map_or(Ok(()), Err)
    }

    pub async fn finish(self, name: &str, said: &str) -> Result<Copied> {
        // It is made durable together with the entry that refers to it.
        let file = self.to.finish(false).await?;
        let (name, said) = (safe_file_name(name), said.to_owned());
        Ok(Copied {
            file,
            name,
            said,
            start: self.start,
            was_encrypted: false,
        })
    }

    fn fail(&mut self, e: io::Error) -> io::Error {
        let kind = e.kind();
        self.failure = Some(match kind {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => {
                Error::storage("There is not enough space on the disk")
            }
            _ => Error::storage("The file could not be copied"),
        });
        kind.into()
    }
}

impl AsyncWrite for Incoming {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        if data.len() as u64 > self.room {
            self.failure = Some(too_large());
            return Poll::Ready(Err(io::ErrorKind::FileTooLarge.into()));
        }
        let n = match ready!(Pin::new(&mut self.to).poll_write(cx, data)) {
            Ok(n) => n,
            Err(e) => return Poll::Ready(Err(self.fail(e))),
        };
        self.room = self.room.saturating_sub(n as u64);
        let more = START.saturating_sub(self.start.len()).min(n);
        self.start.extend(data.iter().take(more));
        Poll::Ready(Ok(n))
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let done = ready!(Pin::new(&mut self.to).poll_flush(cx));
        Poll::Ready(done.map_err(|e| self.fail(e)))
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let done = ready!(Pin::new(&mut self.to).poll_shutdown(cx));
        Poll::Ready(done.map_err(|e| self.fail(e)))
    }
}
