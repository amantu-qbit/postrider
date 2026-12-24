//! [`Conn`], a buffered connection for line protocols.

use crate::{
    context::NetContext,
    host::Host,
    sasl::{Binding, Channel},
    tls::{Endpoint, TlsInfo, broken},
};
use bytes::{Buf, Bytes, BytesMut};
use pr_types::{Error, Result};
use std::{
    fmt,
    future::poll_fn,
    io,
    mem::{self, MaybeUninit},
    pin::Pin,
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf},
    time::timeout,
};
use zeroize::Zeroize;

/// Anything a [`Conn`] can run over.
pub trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin + ?Sized> Io for T {}

/// The transport of a [`Conn`].
pub type BoxIo = Box<dyn Io>;

/// One read. The payload of the largest TLS record.
const CHUNK: usize = 16 * 1024;
/// Queued output is sent once there is this much of it.
const WRITE_SOON: usize = 16 * 1024;
/// How much is read while the server is not taking our output. See [`Conn::flush`].
const READ_AHEAD: usize = 1024 * 1024;
/// How long to say goodbye.
const SHUTDOWN: Duration = Duration::from_secs(2);
/// All that may be said before the connection is encrypted: asking what the server can do, asking
/// for encryption, and leaving. In IMAP a tag precedes the command.
const BEFORE_TLS: [&[u8]; 8] = [
    b"CAPABILITY",
    b"CAPA",
    b"EHLO",
    b"HELO",
    b"STARTTLS",
    b"STLS",
    b"LOGOUT",
    b"QUIT",
];

/// How a connection is protected.
pub(crate) enum Security {
    Tls(Box<(TlsInfo, Option<Binding>)>),
    /// Unencrypted for now, and not fit for credentials.
    StartTlsPending,
    /// Unencrypted, between programs on one machine.
    ThisMachine,
}

impl fmt::Debug for Security {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Tls(tls) => write!(f, "{}", tls.0),
            Self::StartTlsPending => f.write_str("waiting for STARTTLS"),
            Self::ThisMachine => f.write_str("unencrypted on this machine"),
        }
    }
}

/// A connection to a server that speaks lines, with counted binary data in between.
///
/// # Cancellation
///
/// [`fill`](Self::fill), [`read_line`](Self::read_line), [`read_bytes`](Self::read_bytes) and their
/// variants with a timeout can be dropped at any point, for example in `tokio::select!` while
/// waiting for a push notification. Whatever had arrived stays buffered and the next call goes on
/// from there; for `read_bytes` that has to be a call with the same length. The same holds for
/// [`send`](Self::send) and [`flush`](Self::flush): the next `flush` sends the rest.
///
/// [`read_chunks`](Self::read_chunks), [`read_to`](Self::read_to) and
/// [`start_tls`](Self::start_tls) hand data on as they go. When one of them is dropped half-way,
/// the position in the stream is lost, and every later call fails with a network error instead of
/// taking the middle of a message for a response. After a [`write`](Self::write) that was dropped
/// or failed nothing more can be sent, but the server's reason can still be read.
///
/// # Memory
///
/// Buffers exist only while there is something in them, and reads go through the stack, so waiting
/// for data takes no buffer. An idle connection costs about 500 bytes, and 9 KB with TLS. The TLS
/// library's own buffer grows to 32 KB during a large transfer and is given back by the next read
/// that has to wait, so a connection that waits for push notifications is back at 9 KB.
/// `tests/memory.rs` measures it.
pub struct Conn {
    io: BoxIo,
    endpoint: Endpoint,
    security: Security,
    net: Option<NetContext>,
    timeout: Duration,
    input: BytesMut,
    /// This much of `input` is known to contain no line end.
    scanned: usize,
    /// What `read_bytes` has collected so far, and how much it is meant to become.
    partial: Vec<u8>,
    partial_of: usize,
    output: Vec<u8>,
    /// This much of `output` has been sent.
    sent: usize,
    /// `output` contains credentials and has to be wiped.
    secret: bool,
    /// The position in the stream is lost.
    unusable: bool,
    /// The server has got an unknown part of an upload, so nothing can follow it.
    cut_off: bool,
    input_ended: bool,
}

impl Conn {
    pub(crate) fn new(
        io: BoxIo,
        endpoint: Endpoint,
        security: Security,
        net: Option<NetContext>,
        timeout: Duration,
    ) -> Self {
        Self {
            io,
            endpoint,
            security,
            net,
            timeout,
            input: BytesMut::new(),
            scanned: 0,
            partial: Vec::new(),
            partial_of: 0,
            output: Vec::new(),
            sent: 0,
            secret: false,
            unusable: false,
            cut_off: false,
            input_ended: false,
        }
    }

    /// Wraps a transport that stays within this machine, such as `tokio::io::duplex` in the tests
    /// of a protocol. It counts as safe for credentials and cannot be upgraded to TLS.
    pub fn local(io: impl Io + 'static) -> Self {
        let endpoint = Endpoint {
            host: Host::Name("localhost".into()),
            port: 0,
        };
        Self::new(
            Box::new(io),
            endpoint,
            Security::ThisMachine,
            None,
            Duration::from_secs(60),
        )
    }

    /// The server's name in canonical form: lower case, ASCII, without a final dot.
    pub fn host(&self) -> String {
        self.endpoint.host.to_string()
    }

    /// The port that was connected to.
    pub fn port(&self) -> u16 {
        self.endpoint.port
    }

    /// The outcome of the TLS handshake. `None` while the connection is not encrypted.
    pub fn tls(&self) -> Option<&TlsInfo> {
        match &self.security {
            Security::Tls(tls) => Some(&tls.0),
            _ => None,
        }
    }

    /// How the connection is protected, for diagnostics: `TLS 1.3, X25519MLKEM768, AES-256-GCM` or a
    /// note that it is not encrypted.
    pub fn security(&self) -> String {
        format!("{:?}", self.security)
    }

    /// The connection still has to be encrypted with [`start_tls`](Self::start_tls).
    pub fn needs_start_tls(&self) -> bool {
        matches!(self.security, Security::StartTlsPending)
    }

    /// What signing in needs to know about the connection. Fails with `TlsRequired` while
    /// STARTTLS is outstanding.
    pub fn channel(&self) -> Result<Channel> {
        let binding = match &self.security {
            Security::Tls(tls) => tls.1.clone(),
            Security::ThisMachine => None,
            Security::StartTlsPending => return Err(self.not_encrypted()),
        };
        Ok(Channel::new(self.host(), self.port(), binding))
    }

    // --- Reading ---

    /// Waits for more input and appends it to the [`buffer`](Self::buffer). Returns how much.
    ///
    /// Fails with `Protocol` when the buffer already holds `limit` bytes that nobody consumed, so
    /// a parser that needs more data can simply call this again. The connection is of no use after
    /// that. The buffer may exceed the limit by one read of 16 KiB.
    pub async fn fill(&mut self, limit: usize) -> Result<usize> {
        self.fill_within(limit, self.timeout).await
    }

    /// Like [`fill`](Self::fill) with another timeout than the default, such as the 29 minutes for
    /// which an IMAP server may stay silent. The connection stays usable after a timeout.
    pub async fn fill_within(&mut self, limit: usize, wait: Duration) -> Result<usize> {
        self.check_readable()?;
        if self.input.len() >= limit {
            return Err(self.too_long());
        }
        match timeout(wait, poll_fn(|cx| self.poll_fill(cx))).await {
            Err(_) => Err(self.silent()),
            Ok(Err(e)) => Err(self.lost(&e)),
            Ok(Ok(0)) => Err(self.closed()),
            Ok(Ok(n)) => Ok(n),
        }
    }

    /// What has arrived and was not consumed yet.
    pub fn buffer(&self) -> &[u8] {
        &self.input
    }

    /// Removes the first `n` bytes from the buffer.
    pub fn consume(&mut self, n: usize) {
        self.input.advance(n.min(self.input.len()));
        self.scanned = self.scanned.saturating_sub(n);
        if self.input.is_empty() {
            // Gives the memory back after a large response.
            self.input = BytesMut::new();
        }
    }

    /// The next line without its CRLF or LF. More than `limit` bytes without a line end fail with
    /// `Protocol`, and the connection is of no use afterwards.
    pub async fn read_line(&mut self, limit: usize) -> Result<Bytes> {
        self.read_line_within(limit, self.timeout).await
    }

    /// Like [`read_line`](Self::read_line) with another timeout than the default.
    pub async fn read_line_within(&mut self, limit: usize, wait: Duration) -> Result<Bytes> {
        self.check_readable()?;
        loop {
            let unseen = self.input.get(self.scanned..).unwrap_or_default();
            if let Some(at) = memchr::memchr(b'\n', unseen) {
                let end = self.scanned.saturating_add(at);
                let line = self.input.get(..end).unwrap_or_default();
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                if line.len() > limit {
                    return Err(self.too_long());
                }
                // A copy, so that a short line someone keeps does not hold on to a large buffer.
                let line = Bytes::copy_from_slice(line);
                self.consume(end.saturating_add(1));
                return Ok(line);
            }
            self.scanned = self.input.len();
            // One more than the limit: the last byte may be the CR of the line end.
            if self.scanned > limit.saturating_add(1) {
                return Err(self.too_long());
            }
            self.fill_within(usize::MAX, wait).await?;
        }
    }

    /// Exactly `n` bytes. Fails with `Protocol` if `n` exceeds `limit`, in which case nothing was
    /// read and the caller can skip the data with [`read_chunks`](Self::read_chunks).
    ///
    /// Memory grows with what arrives, not with what the server announces.
    pub async fn read_bytes(&mut self, n: usize, limit: usize) -> Result<Bytes> {
        if n > limit {
            return Err(Error::protocol(format!(
                "{} wants to send {n} bytes where at most {limit} are expected",
                self.endpoint
            )));
        }
        if self.partial.is_empty() {
            self.check_readable()?;
            self.partial_of = n;
        } else if self.unusable || self.partial_of != n {
            return Err(self.unusable());
        }
        loop {
            let missing = n.saturating_sub(self.partial.len());
            let buffered = self
                .input
                .get(..missing.min(self.input.len()))
                .unwrap_or_default();
            let taken = buffered.len();
            reserve(&mut self.partial, taken, n);
            self.partial.extend_from_slice(buffered);
            self.consume(taken);
            let missing = missing.saturating_sub(taken);
            if missing == 0 {
                return Ok(Bytes::from(mem::take(&mut self.partial)));
            }
            let read = poll_fn(|cx| {
                poll_chunk(&mut self.io, cx, missing, |chunk| {
                    reserve(&mut self.partial, chunk.len(), n);
                    self.partial.extend_from_slice(chunk);
                })
            });
            match timeout(self.timeout, read).await {
                Err(_) => return Err(self.silent()),
                Ok(Err(e)) => return Err(self.lost(&e)),
                Ok(Ok(0)) => return Err(self.closed()),
                Ok(Ok(_)) => {}
            }
        }
    }

    /// Passes the next `n` bytes to `sink` in pieces, without collecting them. An error from `sink`
    /// ends the transfer and, because the rest is still on its way, the use of the connection.
    pub async fn read_chunks(
        &mut self,
        n: u64,
        mut sink: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        self.check_readable()?;
        // Stays set if this future is dropped or fails.
        self.unusable = true;
        let mut left = n;
        while left > 0 {
            let want = usize::try_from(left).unwrap_or(usize::MAX);
            let got = if self.input.is_empty() {
                let mut outcome = Ok(());
                let read =
                    poll_fn(|cx| poll_chunk(&mut self.io, cx, want, |chunk| outcome = sink(chunk)));
                let read = timeout(self.timeout, read).await;
                outcome?;
                match read {
                    Err(_) => return Err(self.silent()),
                    Ok(Err(e)) => return Err(self.lost(&e)),
                    Ok(Ok(0)) => return Err(self.closed()),
                    Ok(Ok(got)) => got,
                }
            } else {
                let buffered = self
                    .input
                    .get(..want.min(self.input.len()))
                    .unwrap_or_default();
                let got = buffered.len();
                sink(buffered)?;
                self.consume(got);
                got
            };
            left = left.saturating_sub(got as u64);
        }
        self.unusable = false;
        Ok(())
    }

    /// Like [`read_chunks`](Self::read_chunks) for an asynchronous destination such as a file. Does
    /// not flush it.
    pub async fn read_to(
        &mut self,
        n: u64,
        out: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<()> {
        self.check_readable()?;
        self.unusable = true;
        let mut left = n;
        while left > 0 {
            if self.input.is_empty() {
                let want = usize::try_from(left).unwrap_or(usize::MAX);
                let input = &mut self.input;
                let read = poll_fn(|cx| {
                    poll_chunk(&mut self.io, cx, want, |chunk| {
                        input.extend_from_slice(chunk)
                    })
                });
                match timeout(self.timeout, read).await {
                    Err(_) => return Err(self.silent()),
                    Ok(Err(e)) => return Err(self.lost(&e)),
                    Ok(Ok(0)) => return Err(self.closed()),
                    Ok(Ok(_)) => {}
                }
            }
            let piece = self
                .input
                .len()
                .min(usize::try_from(left).unwrap_or(usize::MAX));
            let written = out
                .write_all(self.input.get(..piece).unwrap_or_default())
                .await;
            written.map_err(|e| {
                Error::storage(format!("The data could not be saved: {}", e.kind()))
            })?;
            self.consume(piece);
            left = left.saturating_sub(piece as u64);
        }
        self.unusable = false;
        Ok(())
    }

    // --- Writing ---

    /// Adds to the output without sending it. Commands queued together go out together.
    ///
    /// While STARTTLS is outstanding, nothing but the commands that lead to it can be sent, whatever
    /// the caller tries: `CAPABILITY`, `CAPA`, `EHLO`, `HELO`, `STARTTLS`, `STLS`, `LOGOUT`, `QUIT`.
    pub fn queue(&mut self, data: &[u8]) {
        self.output.extend_from_slice(data);
    }

    /// Sends what is queued.
    ///
    /// While the server is not taking it, input is read into the buffer. Otherwise two sides that
    /// both have much to say, as with pipelined commands, would wait for each other forever. It
    /// also preserves the reason when a server turns down a message half-way and hangs up: after a
    /// failed `flush` or [`write`](Self::write) the buffered input can still be read.
    pub async fn flush(&mut self) -> Result<()> {
        self.check_writable()?;
        self.drain().await
    }

    /// Queues `data` and sends everything queued.
    pub async fn send(&mut self, data: &[u8]) -> Result<()> {
        self.queue(data);
        self.flush().await
    }

    /// Queues `data` and sends once enough has gathered. For uploads, finished by a `flush`.
    pub async fn write(&mut self, data: &[u8]) -> Result<()> {
        self.check_writable()?;
        // Stays set if this future is dropped or fails, because nobody knows how much of `data`
        // was queued by then.
        self.cut_off = true;
        for chunk in data.chunks(WRITE_SOON) {
            self.queue(chunk);
            if self.output.len() >= WRITE_SOON {
                self.drain().await?;
            }
        }
        self.cut_off = false;
        Ok(())
    }

    async fn drain(&mut self) -> Result<()> {
        if self.needs_start_tls() && !leads_to_tls(&self.output) {
            self.clear_output();
            return Err(Error::internal(
                "Only commands that lead to encryption may be sent before it",
            ));
        }
        loop {
            match timeout(self.timeout, poll_fn(|cx| self.poll_send(cx))).await {
                Ok(Ok(false)) => {}
                Ok(Ok(true)) => {
                    self.clear_output();
                    return Ok(());
                }
                Ok(Err(e)) => {
                    self.clear_output();
                    return Err(self.lost(&e));
                }
                Err(_) => return Err(self.silent()),
            }
        }
    }

    /// Sends a command that contains credentials, given in parts so that the caller need not
    /// assemble it. Fails with `TlsRequired` while STARTTLS is outstanding. The buffer is wiped
    /// afterwards.
    pub async fn send_secret(&mut self, parts: &[&[u8]]) -> Result<()> {
        if self.needs_start_tls() {
            return Err(self.not_encrypted());
        }
        // Reserved at once, because a growing vector leaves copies behind.
        self.output
            .reserve_exact(parts.iter().map(|p| p.len()).sum());
        self.secret = true;
        for part in parts {
            self.queue(part);
        }
        self.flush().await
    }

    // --- Changing the transport ---

    /// Encrypts the connection, after the server has agreed to it. The certificate has to be valid
    /// for `host`, normally the name that was connected to.
    ///
    /// Fails with `Protocol` if the server sent anything after its agreement: someone on the way
    /// could have put it there, and it would be taken for an authentic response afterwards. There
    /// is no way back to the unencrypted connection, whatever goes wrong.
    pub async fn start_tls(&mut self, host: &str) -> Result<()> {
        if self.tls().is_some() {
            return Err(Error::internal("The connection is encrypted already"));
        }
        let Some(net) = self.net.clone() else {
            return Err(Error::internal("This connection cannot be encrypted"));
        };
        let endpoint = Endpoint {
            host: Host::parse(host)?,
            port: self.endpoint.port,
        };
        let io = self.take_transport()?;
        let (io, security) = net.handshake(io, &endpoint).await?;
        tracing::debug!(port = endpoint.port, ?security, "encrypted");
        self.endpoint = endpoint;
        self.security = security;
        self.io = io;
        self.unusable = false;
        Ok(())
    }

    /// Puts a layer on top of the transport, as for IMAP's `COMPRESS=DEFLATE`. Subject to the same
    /// condition as [`start_tls`](Self::start_tls): nothing may be buffered in either direction.
    pub fn map_io(&mut self, wrap: impl FnOnce(BoxIo) -> BoxIo) -> Result<()> {
        if self.needs_start_tls() {
            return Err(self.not_encrypted());
        }
        let io = self.take_transport()?;
        self.io = wrap(io);
        self.unusable = false;
        Ok(())
    }

    /// Leaves the connection unusable until the caller has put a new transport in place.
    fn take_transport(&mut self) -> Result<BoxIo> {
        self.check_readable()?;
        self.check_writable()?;
        if !self.output.is_empty() {
            return Err(Error::internal("There is unsent output"));
        }
        self.unusable = true;
        if !self.input.is_empty() {
            self.consume(usize::MAX);
            return Err(Error::protocol(format!(
                "{} sent data that does not belong there before switching the connection",
                self.endpoint
            )));
        }
        Ok(mem::replace(&mut self.io, Box::new(tokio::io::empty())))
    }

    /// Closes the connection the polite way. Not needed, dropping it is fine too.
    pub async fn shutdown(mut self) {
        let _ = timeout(SHUTDOWN, self.io.shutdown()).await;
    }

    // --- Internals ---

    fn poll_fill(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<usize>> {
        let input = &mut self.input;
        poll_chunk(&mut self.io, cx, CHUNK, |chunk| {
            input.extend_from_slice(chunk)
        })
    }

    /// Makes progress with sending. `true` when everything is out, `false` when something moved in
    /// either direction, which starts the timeout anew.
    fn poll_send(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<bool>> {
        let mut moved = false;
        loop {
            let left = self.output.get(self.sent..).unwrap_or_default();
            let step = if left.is_empty() {
                // rustls may hold on to the last bytes until it is flushed.
                Pin::new(&mut self.io).poll_flush(cx).map_ok(|()| None)
            } else {
                Pin::new(&mut self.io).poll_write(cx, left).map_ok(Some)
            };
            match step {
                Poll::Ready(Ok(None)) => return Poll::Ready(Ok(true)),
                Poll::Ready(Ok(Some(0))) => {
                    return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
                }
                Poll::Ready(Ok(Some(n))) => {
                    self.sent = self.sent.saturating_add(n);
                    moved = true;
                }
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => break,
            }
        }
        while !self.input_ended && self.input.len() < READ_AHEAD {
            match self.poll_fill(cx) {
                // Whatever ended the input will be found again by the next read.
                Poll::Ready(Ok(0) | Err(_)) => self.input_ended = true,
                Poll::Ready(Ok(_)) => moved = true,
                Poll::Pending => break,
            }
        }
        if moved {
            Poll::Ready(Ok(false))
        } else {
            Poll::Pending
        }
    }

    fn clear_output(&mut self) {
        if self.secret {
            self.output.zeroize();
            self.secret = false;
        }
        self.output = Vec::new();
        self.sent = 0;
    }

    fn check_readable(&self) -> Result<()> {
        // A `read_bytes` that was dropped and not taken up again leaves its beginning behind.
        if self.unusable || !self.partial.is_empty() {
            Err(self.unusable())
        } else {
            Ok(())
        }
    }

    fn check_writable(&self) -> Result<()> {
        if self.unusable || self.cut_off {
            Err(self.unusable())
        } else {
            Ok(())
        }
    }

    fn unusable(&self) -> Error {
        Error::network(format!("The connection to {} was given up", self.endpoint))
    }

    fn too_long(&mut self) -> Error {
        self.unusable = true;
        Error::protocol(format!(
            "{} sent a response that is too long",
            self.endpoint
        ))
    }

    fn silent(&self) -> Error {
        Error::timeout(format!("{} did not answer in time", self.endpoint))
    }

    fn closed(&self) -> Error {
        Error::network(format!("{} closed the connection", self.endpoint))
    }

    fn not_encrypted(&self) -> Error {
        Error::tls_required(format!(
            "The connection to {} is not encrypted yet",
            self.endpoint
        ))
    }

    fn lost(&self, e: &io::Error) -> Error {
        match e.get_ref().and_then(|inner| inner.downcast_ref()) {
            Some(tls) => broken(tls, &self.endpoint),
            None if e.kind() == io::ErrorKind::TimedOut => self.silent(),
            None => self.closed(),
        }
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        if self.secret {
            self.output.zeroize();
        }
    }
}

impl fmt::Debug for Conn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Neither the server's name nor any buffered content.
        f.debug_struct("Conn")
            .field("security", &self.security)
            .finish_non_exhaustive()
    }
}

fn leads_to_tls(output: &[u8]) -> bool {
    let harmless = |line: &[u8]| {
        let mut words = line.split(u8::is_ascii_whitespace).take(2);
        line.trim_ascii().is_empty()
            || words.any(|w| BEFORE_TLS.iter().any(|c| w.eq_ignore_ascii_case(c)))
    };
    output.split(|b| *b == b'\n').all(harmless)
}

/// Reads once, at most `max` bytes, and passes them on in the same poll, so that no data is in
/// flight when the caller is dropped. 0 means the end of the stream.
fn poll_chunk(
    io: &mut BoxIo,
    cx: &mut Context<'_>,
    max: usize,
    sink: impl FnOnce(&[u8]),
) -> Poll<io::Result<usize>> {
    let mut space = [MaybeUninit::<u8>::uninit(); CHUNK];
    let space = space.get_mut(..max.min(CHUNK)).unwrap_or_default();
    let mut buf = ReadBuf::uninit(space);
    ready!(Pin::new(io).poll_read(cx, &mut buf))?;
    let read = buf.filled();
    if !read.is_empty() {
        sink(read);
    }
    Poll::Ready(Ok(read.len()))
}

/// Room for `more` bytes in a vector that ends up with `total`: doubles like a vector does, but
/// does not overshoot at the end.
fn reserve(v: &mut Vec<u8>, more: usize, total: usize) {
    let needed = v.len().saturating_add(more);
    if needed > v.capacity() {
        let capacity = needed
            .max(v.capacity().saturating_mul(2))
            .min(total.max(needed));
        v.reserve_exact(capacity.saturating_sub(v.len()));
    }
}
