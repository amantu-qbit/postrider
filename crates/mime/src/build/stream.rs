//! Messages that are put together while they are being sent, so that attachments never have to be
//! in memory as a whole.

use super::encode::{BASE64_LINE, base64_len, base64_lines};
use async_trait::async_trait;
use bytes::Bytes;
use pr_types::{Error, MessageSource, Result};
use std::fmt;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use tokio::io::{AsyncRead, AsyncReadExt, ReadBuf};

/// Read from a source at once.
const CHUNK: usize = 256 * BASE64_LINE;

#[derive(Clone)]
enum Piece {
    Memory(Bytes),
    Copied(Arc<dyn MessageSource>),
    /// Written as base64 in lines.
    Encoded(Arc<dyn MessageSource>),
}

/// Text and files in the order in which they are sent. Cheap to clone, and can be read any number
/// of times.
#[derive(Clone, Default)]
pub(crate) struct Stream {
    pieces: Vec<Piece>,
    len: u64,
}

impl fmt::Debug for Stream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Stream({} bytes in {} pieces)",
            self.len,
            self.pieces.len()
        )
    }
}

impl Stream {
    pub(crate) fn text(&mut self, text: impl Into<Bytes>) {
        let text = text.into();
        self.len += text.len() as u64;
        self.pieces.push(Piece::Memory(text));
    }

    /// The source has to be in its final form already: seven bits, CRLF, a line break at the end.
    pub(crate) fn copy(&mut self, source: Arc<dyn MessageSource>) {
        self.len += source.len();
        self.pieces.push(Piece::Copied(source));
    }

    pub(crate) fn encode(&mut self, source: Arc<dyn MessageSource>) {
        self.len += base64_len(source.len());
        self.pieces.push(Piece::Encoded(source));
    }

    pub(crate) fn append(&mut self, other: Self) {
        self.len += other.len;
        self.pieces.extend(other.pieces);
    }
}

#[async_trait]
impl MessageSource for Stream {
    fn len(&self) -> u64 {
        self.len
    }

    async fn open(&self) -> Result<Box<dyn AsyncRead + Send + Unpin>> {
        Ok(Box::new(Reader {
            pieces: self.pieces.clone().into_iter(),
            ready: Vec::new(),
            at: 0,
            state: State::Next,
        }))
    }
}

/// Everything at once. For content that is known to be small enough, or has to be in memory
/// because it is signed.
pub(crate) async fn read_all(source: &(impl MessageSource + ?Sized), limit: u64) -> Result<Bytes> {
    if source.len() > limit {
        return Err(Error::invalid("The message is too large"));
    }
    let mut out = Vec::with_capacity(usize::try_from(source.len()).unwrap_or(0));
    source
        .open()
        .await?
        .read_to_end(&mut out)
        .await
        .map_err(|e| unreadable(&e))?;
    Ok(out.into())
}

pub(crate) fn unreadable(e: &io::Error) -> Error {
    Error::storage("An attachment could not be read").with_detail(e.to_string())
}

type Open = Pin<Box<dyn Future<Output = Result<Box<dyn AsyncRead + Send + Unpin>>> + Send>>;

enum State {
    Next,
    Memory(Bytes),
    Opening {
        future: Open,
        left: u64,
        encode: bool,
    },
    Reading {
        source: Box<dyn AsyncRead + Send + Unpin>,
        left: u64,
        encode: bool,
        raw: Vec<u8>,
    },
    Failed,
}

struct Reader {
    pieces: std::vec::IntoIter<Piece>,
    /// Encoded and not handed out yet, from `at`.
    ready: Vec<u8>,
    at: usize,
    state: State,
}

impl Reader {
    /// Fills `ready`, or `out` directly. `false` at the end.
    fn step(&mut self, cx: &mut Context<'_>, out: &mut ReadBuf<'_>) -> Poll<io::Result<bool>> {
        match &mut self.state {
            State::Failed => return Poll::Ready(Err(io::Error::other("reading failed before"))),
            State::Next => {
                self.state = match self.pieces.next() {
                    None => return Poll::Ready(Ok(false)),
                    Some(Piece::Memory(b)) => State::Memory(b),
                    Some(Piece::Copied(s)) => opening(s, false),
                    Some(Piece::Encoded(s)) => opening(s, true),
                };
            }
            State::Memory(bytes) => {
                let n = bytes.len().min(out.remaining());
                out.put_slice(&bytes.split_to(n));
                if bytes.is_empty() {
                    self.state = State::Next;
                }
            }
            State::Opening {
                future,
                left,
                encode,
            } => {
                let source =
                    ready!(future.as_mut().poll(cx)).map_err(|e| io::Error::other(e.message))?;
                self.state = State::Reading {
                    source,
                    left: *left,
                    encode: *encode,
                    raw: Vec::new(),
                };
            }
            State::Reading { left: 0, raw, .. } if raw.is_empty() => self.state = State::Next,
            State::Reading {
                source,
                left,
                encode,
                raw,
            } => {
                // Lines of base64 only fit together if every chunk but the last is full.
                let want = usize::try_from(*left)
                    .unwrap_or(usize::MAX)
                    .min(CHUNK - raw.len());
                if want > 0 {
                    let old = raw.len();
                    raw.resize(old + want, 0);
                    let mut buf = ReadBuf::new(raw.get_mut(old..).unwrap_or_default());
                    let result = Pin::new(source).poll_read(cx, &mut buf);
                    let n = buf.filled().len();
                    raw.truncate(old + n);
                    ready!(result)?;
                    if n == 0 {
                        // The length was promised to the server.
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "a file is shorter than it was when the message was made",
                        )));
                    }
                    *left -= n as u64;
                }
                if raw.len() == CHUNK || *left == 0 {
                    self.ready.clear();
                    self.at = 0;
                    if *encode {
                        base64_lines(raw, &mut self.ready);
                        raw.clear();
                    } else {
                        std::mem::swap(raw, &mut self.ready);
                    }
                }
            }
        }
        Poll::Ready(Ok(true))
    }
}

fn opening(source: Arc<dyn MessageSource>, encode: bool) -> State {
    let left = source.len();
    State::Opening {
        future: Box::pin(async move { source.open().await }),
        left,
        encode,
    }
}

impl AsyncRead for Reader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let start = out.filled().len();
        while out.remaining() > 0 {
            let ready = this.ready.get(this.at..).unwrap_or_default();
            if !ready.is_empty() {
                let n = ready.len().min(out.remaining());
                out.put_slice(ready.get(..n).unwrap_or_default());
                this.at += n;
                continue;
            }
            let has_output = out.filled().len() > start;
            match this.step(cx, out) {
                Poll::Ready(Ok(true)) => {}
                Poll::Ready(Ok(false)) => break,
                Poll::Ready(Err(e)) => {
                    this.state = State::Failed;
                    return Poll::Ready(Err(e));
                }
                // What is there already is handed out; the rest is asked for next time.
                Poll::Pending if has_output => break,
                Poll::Pending => return Poll::Pending,
            }
        }
        Poll::Ready(Ok(()))
    }
}
