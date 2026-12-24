//! The content of a response, as it arrives.

use super::Head;
use super::head::Framing;
use super::pool::Lease;
use flate2::write::MultiGzDecoder;
use pr_net::Conn;
use pr_types::{Error, Result};
use std::io::Write;
use std::time::{Duration, Instant};

/// Taken from the network at a time.
const PIECE: usize = 32 * 1024;
/// Compressed bytes unpacked at a time. They can become a thousand times as many.
const PACKED: usize = 2 * 1024;
const MAX_LINE: usize = 1024;
const MAX_TRAILER: usize = 16 * 1024;
/// A server that is slower than this on average, after a while, only keeps us busy.
const MIN_BYTES_PER_SECOND: f64 = 200.0;
const GRACE: Duration = Duration::from_secs(300);

/// A response whose body is still to be read, with the connection it arrives on.
///
/// Dropping it closes the connection. [`finish`](Self::finish) keeps it for the next request.
pub(crate) struct Response {
    pub head: Head,
    lease: Lease,
    reader: Reader,
}

impl Response {
    pub fn new(head: Head, lease: Lease, patience: Duration) -> Result<Self> {
        let reader = Reader::new(&head, patience)?;
        Ok(Self {
            head,
            lease,
            reader,
        })
    }

    /// Lifts the limit on the whole duration, for a stream of notifications.
    pub fn never_ends(&mut self) {
        self.reader.endless = true;
    }

    /// Waits for the next piece and hands it over. False at the end of the body.
    pub async fn next(&mut self, take: impl FnMut(&[u8]) + Send) -> Result<bool> {
        self.reader.next(self.lease.conn(), take).await
    }

    /// Reads what is left and gives the connection back for the next request. If that would take
    /// long, the connection is closed instead.
    pub async fn finish(mut self) {
        if self.head.keeps_open() && self.reader.skip(self.lease.conn()).await {
            self.lease.give_back();
        }
    }
}

/// Finds its way through the body of one response.
pub(super) struct Reader {
    state: State,
    gunzip: Option<MultiGzDecoder<Vec<u8>>>,
    /// Longest silence.
    patience: Duration,
    /// Is allowed to take forever as long as there is a sign of life.
    endless: bool,
    /// The connection ends with the body.
    until_closed: bool,
    begun: Instant,
    received: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// So much is left of the body, or of a chunk.
    Counted(u64),
    InChunk(u64),
    /// A line end after a chunk is due.
    AfterChunk,
    /// A line with the length of the next chunk is due.
    BeforeChunk,
    Trailer(usize),
    UntilClosed,
    Done,
}

impl Reader {
    pub fn new(head: &Head, patience: Duration) -> Result<Self> {
        let framing = head.framing()?;
        Ok(Self {
            gunzip: head.is_gzip().then(|| MultiGzDecoder::new(Vec::new())),
            until_closed: framing == Framing::UntilClosed,
            state: match framing {
                Framing::Counted(0) => State::Done,
                Framing::Counted(n) => State::Counted(n),
                Framing::Chunked => State::BeforeChunk,
                Framing::UntilClosed => State::UntilClosed,
            },
            patience,
            endless: false,
            begun: Instant::now(),
            received: 0,
        })
    }

    /// Waits for the next piece and hands it over. False at the end of the body.
    pub async fn next(
        &mut self,
        conn: &mut Conn,
        mut take: impl FnMut(&[u8]) + Send,
    ) -> Result<bool> {
        loop {
            let limit = match self.state {
                State::Done => {
                    return match self.gunzip.take() {
                        // Nothing at all is not damaged: some servers mark empty bodies too.
                        Some(mut gunzip) if self.received > 0 => {
                            gunzip.try_finish().map_err(|_| damaged())?;
                            take(gunzip.get_ref());
                            Ok(true)
                        }
                        _ => Ok(false),
                    };
                }
                State::Counted(left) | State::InChunk(left) => left,
                State::UntilClosed => u64::MAX,
                State::AfterChunk => {
                    if !self.line(conn, 2).await?.is_empty() {
                        return Err(damaged());
                    }
                    self.state = State::BeforeChunk;
                    continue;
                }
                State::BeforeChunk => {
                    let line = self.line(conn, MAX_LINE).await?;
                    self.state = match chunk_length(&line).ok_or_else(damaged)? {
                        0 => State::Trailer(0),
                        n => State::InChunk(n),
                    };
                    continue;
                }
                State::Trailer(so_far) => {
                    let line = self.line(conn, MAX_LINE).await?;
                    self.state = match so_far + line.len() + 2 {
                        _ if line.is_empty() => State::Done,
                        length if length > MAX_TRAILER => return Err(damaged()),
                        length => State::Trailer(length),
                    };
                    continue;
                }
            };
            self.check_pace()?;
            if conn.buffer().is_empty() {
                match conn.fill_within(PIECE, self.patience).await {
                    Ok(_) => {}
                    Err(e) if self.state == State::UntilClosed && was_closed(&e) => {
                        self.state = State::Done;
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            }
            let ready = conn.buffer();
            let size = ready
                .len()
                .min(PIECE)
                .min(usize::try_from(limit).unwrap_or(usize::MAX));
            let piece = ready.get(..size).unwrap_or_default();
            match &mut self.gunzip {
                None => take(piece),
                Some(gunzip) => {
                    for packed in piece.chunks(PACKED) {
                        gunzip.write_all(packed).map_err(|_| damaged())?;
                        take(gunzip.get_ref());
                        gunzip.get_mut().clear();
                    }
                }
            }
            conn.consume(size);
            self.received += size as u64;
            let left = limit - size as u64;
            self.state = match self.state {
                State::Counted(_) if left == 0 => State::Done,
                State::Counted(_) => State::Counted(left),
                State::InChunk(_) if left == 0 => State::AfterChunk,
                State::InChunk(_) => State::InChunk(left),
                other => other,
            };
            return Ok(true);
        }
    }

    /// Reads what is left. False if that would take long or fails, and the connection is of no use
    /// any more.
    pub async fn skip(&mut self, conn: &mut Conn) -> bool {
        const MAX_REST: u64 = 256 * 1024;
        const MAX_TIME: Duration = Duration::from_secs(2);
        let until = self.received + MAX_REST;
        let rest = async {
            while self.received <= until {
                match self.next(conn, |_| {}).await {
                    Ok(true) => {}
                    Ok(false) => return true,
                    Err(_) => return false,
                }
            }
            false
        };
        let complete = tokio::time::timeout(MAX_TIME, rest).await.unwrap_or(false);
        complete && self.state == State::Done && !self.until_closed
    }

    async fn line(&self, conn: &mut Conn, limit: usize) -> Result<bytes::Bytes> {
        conn.read_line_within(limit, self.patience).await
    }

    fn check_pace(&self) -> Result<()> {
        let time = self.begun.elapsed();
        if self.endless || time < GRACE {
            return Ok(());
        }
        if (self.received as f64) < time.as_secs_f64() * MIN_BYTES_PER_SECOND {
            return Err(Error::timeout("The server answers too slowly"));
        }
        Ok(())
    }
}

/// The number at the start of the line, before any extension.
fn chunk_length(line: &[u8]) -> Option<u64> {
    let digits = line.split(|b| *b == b';').next()?.trim_ascii();
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u64::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()
}

/// The server has ended the connection in an orderly way or not. There is no difference for a body
/// that ends with it: what is missing shows in the XML.
fn was_closed(e: &Error) -> bool {
    e.kind == pr_types::ErrorKind::Network
}

fn damaged() -> Error {
    Error::protocol("The server sent a damaged response")
}
