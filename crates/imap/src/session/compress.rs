//! COMPRESS=DEFLATE (RFC 4978), for the connection that moves much data.
//!
//! Only one direction gains from it: what we send is short, and compressing it would cost 300 KB of
//! memory, so it leaves in uncompressed blocks. That also means that nothing about our commands
//! can be guessed from their compressed size.

use super::{SHORT, Session};
use crate::wire::command::Command;
use flate2::{Decompress, FlushDecompress, Status};
use pr_net::BoxIo;
use pr_types::Result;
use std::{
    io,
    pin::Pin,
    task::{Context, Poll, ready},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// A server that answers faster than this is close by, and unpacking would take longer than what it
/// saves.
const FAR_AWAY: Duration = Duration::from_millis(5);
/// How much is read at once.
const CHUNK: usize = 16 * 1024;

impl Session {
    /// Switches compression on if it is worth it.
    pub async fn compress(&mut self) -> Result<()> {
        if self.compressed
            || !self.caps.has("COMPRESS=DEFLATE")
            || self.round_trip.is_none_or(|t| t < FAR_AWAY)
        {
            return Ok(());
        }
        self.settle().await?;
        match self.ask(Command::new("COMPRESS DEFLATE"), SHORT).await? {
            Ok(_) => {
                self.conn
                    .map_io(|io| Box::new(Deflated::new(io)))
                    .inspect_err(|_| self.broken = true)?;
                self.compressed = true;
            }
            Err(_) => self.give_up("COMPRESS=DEFLATE"),
        }
        Ok(())
    }
}

/// Unpacks what is read, and wraps what is written.
pub(super) struct Deflated {
    io: BoxIo,
    unpack: Decompress,
    packed: Vec<u8>,
    /// So much of `packed` has been unpacked.
    used: usize,
    /// There may be more output without more input.
    more: bool,
    /// The block that is being written, and how much of it has left.
    block: Vec<u8>,
    sent: usize,
}

impl Deflated {
    pub fn new(io: BoxIo) -> Self {
        Self {
            io,
            // Without the zlib header.
            unpack: Decompress::new(false),
            packed: Vec::new(),
            used: 0,
            more: false,
            block: Vec::new(),
            sent: 0,
        }
    }

    fn send_block(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while let Some(rest) = self.block.get(self.sent..).filter(|r| !r.is_empty()) {
            match ready!(Pin::new(&mut self.io).poll_write(cx, rest))? {
                0 => return Poll::Ready(Err(io::ErrorKind::WriteZero.into())),
                n => self.sent = self.sent.saturating_add(n),
            }
        }
        self.block.clear();
        self.sent = 0;
        Poll::Ready(Ok(()))
    }
}

impl AsyncRead for Deflated {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        loop {
            let input = this.packed.get(this.used..).unwrap_or_default();
            if !input.is_empty() || this.more {
                let (had_in, had_out) = (this.unpack.total_in(), this.unpack.total_out());
                let status = this
                    .unpack
                    .decompress(input, buf.initialize_unfilled(), FlushDecompress::None)
                    .map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
                let taken = usize::try_from(this.unpack.total_in().saturating_sub(had_in))
                    .unwrap_or(usize::MAX);
                let made =
                    usize::try_from(this.unpack.total_out().saturating_sub(had_out)).unwrap_or(0);
                this.used = this.used.saturating_add(taken);
                buf.advance(made.min(buf.remaining()));
                // A full buffer means that there may be more.
                this.more = buf.remaining() == 0;
                if this.used >= this.packed.len() {
                    this.packed.clear();
                    this.used = 0;
                }
                if made > 0 || matches!(status, Status::StreamEnd) {
                    return Poll::Ready(Ok(()));
                }
                if taken > 0 {
                    continue;
                }
                this.more = false;
                if !this.packed.is_empty() {
                    // Neither input nor output moved: this is not a deflate stream.
                    return Poll::Ready(Err(io::ErrorKind::InvalidData.into()));
                }
            }
            let mut chunk = [std::mem::MaybeUninit::uninit(); CHUNK];
            let mut chunk = ReadBuf::uninit(&mut chunk);
            if ready!(Pin::new(&mut this.io).poll_read(cx, &mut chunk)).is_err()
                || chunk.filled().is_empty()
            {
                return Poll::Ready(Ok(()));
            }
            this.packed.extend_from_slice(chunk.filled());
        }
    }
}

impl AsyncWrite for Deflated {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        ready!(this.send_block(cx))?;
        // An uncompressed block (RFC 1951, 3.2.4): not the last one, its length, and the length
        // inverted.
        let data = data.get(..data.len().min(CHUNK)).unwrap_or_default();
        let length = u16::try_from(data.len()).unwrap_or(0);
        this.block.push(0);
        this.block.extend_from_slice(&length.to_le_bytes());
        this.block.extend_from_slice(&(!length).to_le_bytes());
        this.block.extend_from_slice(data);
        // What does not leave now does so with the next write or flush.
        if let Poll::Ready(Err(e)) = this.send_block(cx) {
            return Poll::Ready(Err(e));
        }
        Poll::Ready(Ok(data.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.send_block(cx))?;
        Pin::new(&mut this.io).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.send_block(cx))?;
        Pin::new(&mut this.io).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
    use std::io::{Read, Write};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Input that compresses well in places and not at all in others.
    fn sample() -> Vec<u8> {
        let mut seed = 1_u32;
        let noise = std::iter::repeat_with(move || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        });
        let mut data = vec![b'a'; 200_000];
        data.extend(noise.take(100_000));
        data.extend(b"* 1 FETCH (UID 1)\r\n".repeat(5000));
        data
    }

    #[tokio::test]
    async fn what_a_server_packs_is_unpacked() {
        let data = sample();
        let mut packed = DeflateEncoder::new(Vec::new(), Compression::default());
        // Flushed after each response, as servers do.
        for piece in data.chunks(7001) {
            packed.write_all(piece).unwrap();
            packed.flush().unwrap();
        }
        let packed = packed.finish().unwrap();
        assert!(packed.len() < data.len() / 2);
        for piece in [1, 13, 5000] {
            let (client, mut server) = tokio::io::duplex(8000);
            let packed = packed.clone();
            let sent = tokio::spawn(async move {
                for p in packed.chunks(piece) {
                    server.write_all(p).await.unwrap();
                }
            });
            let mut got = Vec::new();
            Deflated::new(Box::new(client))
                .read_to_end(&mut got)
                .await
                .unwrap();
            assert!(got == data, "pieces of {piece}");
            sent.await.unwrap();
        }
    }

    /// Data that has arrived must not wait for more data to come.
    #[tokio::test]
    async fn nothing_is_held_back() {
        let (client, mut server) = tokio::io::duplex(100_000);
        let mut io = Deflated::new(Box::new(client));
        let mut packed = DeflateEncoder::new(Vec::new(), Compression::default());
        for line in ["* OK first\r\n", "* 2 EXISTS\r\n", &"x".repeat(50_000)] {
            packed.write_all(line.as_bytes()).unwrap();
            packed.flush().unwrap();
            server
                .write_all(&std::mem::take(packed.get_mut()))
                .await
                .unwrap();
            let mut got = vec![0; line.len()];
            tokio::time::timeout(Duration::from_secs(5), io.read_exact(&mut got))
                .await
                .expect("held back")
                .unwrap();
            assert!(got == line.as_bytes());
        }
    }

    #[tokio::test]
    async fn what_we_write_is_a_deflate_stream() {
        let data = sample();
        let (client, mut server) = tokio::io::duplex(777);
        let expected = data.clone();
        let sent = tokio::spawn(async move {
            let mut io = Deflated::new(Box::new(client));
            for piece in data.chunks(40_000) {
                io.write_all(piece).await.unwrap();
            }
            io.flush().await.unwrap();
        });
        let mut packed = Vec::new();
        server.read_to_end(&mut packed).await.unwrap();
        sent.await.unwrap();
        // The stream has no end, because the connection has none.
        let mut got = vec![0; expected.len()];
        DeflateDecoder::new(packed.as_slice())
            .read_exact(&mut got)
            .unwrap();
        assert!(got == expected);
    }

    #[tokio::test]
    async fn rubbish_is_an_error() {
        let (client, mut server) = tokio::io::duplex(1000);
        server.write_all(&[0xff; 100]).await.unwrap();
        let mut got = Vec::new();
        let read = tokio::time::timeout(Duration::from_secs(5), async {
            Deflated::new(Box::new(client)).read_to_end(&mut got).await
        });
        assert!(read.await.expect("it ends").is_err());
    }
}
