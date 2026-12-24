//! Attached messages without the names of their hidden recipients.
//!
//! The user's own copy of a sent message has a `Bcc` field. Whoever gets that copy as an attachment
//! must not read it.

use super::stream::unreadable;
use async_trait::async_trait;
use pr_types::{MessageSource, Result};
use std::io;
use std::ops::Range;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll, ready};
use tokio::io::{AsyncRead, AsyncReadExt, ReadBuf};

/// Leaves out `Bcc` and `Resent-Bcc` with everything folded into them. Nothing else changes, and
/// signatures stay valid because they cover the content. Reads no further than the header.
pub(super) async fn without_hidden_recipients(
    source: Arc<dyn MessageSource>,
) -> Result<Arc<dyn MessageSource>> {
    let mut reader = source.open().await?;
    let mut scan = Scan::default();
    let mut buf = vec![0; 16 << 10];
    while !scan.is_done {
        let n = reader.read(&mut buf).await.map_err(|e| unreadable(&e))?;
        if n == 0 {
            scan.end_field();
            break;
        }
        scan.read(buf.get(..n).unwrap_or_default());
    }
    if scan.found.is_empty() {
        return Ok(source);
    }
    Ok(Arc::new(Without {
        source,
        cuts: scan.found,
    }))
}

/// Where in a line the next byte is.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Place {
    #[default]
    Start,
    Name,
    /// Behind the colon, or in a line that is no field.
    Value,
    /// Behind a CR, which LF may still follow.
    End,
}

/// Looks for the fields in a header that arrives in pieces.
#[derive(Default)]
struct Scan {
    /// Bytes read so far.
    at: u64,
    place: Place,
    /// Where the current field starts, and its name in lower case as far as it matters.
    field: u64,
    name: Vec<u8>,
    is_hidden: bool,
    found: Vec<Range<u64>>,
    /// The empty line has been reached.
    is_done: bool,
}

impl Scan {
    fn read(&mut self, bytes: &[u8]) {
        for b in bytes {
            if self.place == Place::End {
                self.place = Place::Start;
                if *b == b'\n' {
                    self.at += 1;
                    continue;
                }
            }
            if self.place == Place::Start && !matches!(b, b' ' | b'\t') {
                self.end_field();
                if matches!(b, b'\r' | b'\n') {
                    self.is_done = true;
                    return;
                }
                self.field = self.at;
                self.name.clear();
                self.place = Place::Name;
            }
            self.at += 1;
            match (b, self.place) {
                (b'\r', _) => self.place = Place::End,
                (b'\n', _) => self.place = Place::Start,
                (b':', Place::Name) => {
                    let name = self.name.trim_ascii_end();
                    self.is_hidden = matches!(name, b"bcc" | b"resent-bcc");
                    self.place = Place::Value;
                }
                // No name that is looked for is that long.
                (_, Place::Name) if self.name.len() < 100 => {
                    self.name.push(b.to_ascii_lowercase());
                }
                (_, Place::Name) => {}
                // The line goes on with what the one before was about.
                _ => self.place = Place::Value,
            }
        }
    }

    fn end_field(&mut self) {
        if std::mem::take(&mut self.is_hidden) {
            match self.found.last_mut() {
                Some(last) if last.end == self.field => last.end = self.at,
                _ => self.found.push(self.field..self.at),
            }
        }
    }
}

/// A source with some of its bytes left out.
struct Without {
    source: Arc<dyn MessageSource>,
    /// In their order, without touching each other.
    cuts: Vec<Range<u64>>,
}

#[async_trait]
impl MessageSource for Without {
    fn len(&self) -> u64 {
        let cut: u64 = self.cuts.iter().map(|c| c.end - c.start).sum();
        self.source.len().saturating_sub(cut)
    }

    async fn open(&self) -> Result<Box<dyn AsyncRead + Send + Unpin>> {
        let mut cuts = self.cuts.clone();
        cuts.reverse();
        Ok(Box::new(Reader {
            source: self.source.open().await?,
            at: 0,
            cuts,
        }))
    }
}

struct Reader {
    source: Box<dyn AsyncRead + Send + Unpin>,
    at: u64,
    /// Those still to come, the next one last.
    cuts: Vec<Range<u64>>,
}

impl AsyncRead for Reader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        while let Some(cut) = this.cuts.last() {
            let is_kept = this.at < cut.start;
            let left = if is_kept { cut.start } else { cut.end } - this.at;
            let mut space = [0; 4096];
            let room = if is_kept {
                out.remaining()
            } else {
                space.len()
            };
            let room = room.min(usize::try_from(left).unwrap_or(usize::MAX));
            if room == 0 {
                return Poll::Ready(Ok(()));
            }
            let room = room.min(space.len());
            let mut buf = ReadBuf::new(space.get_mut(..room).unwrap_or_default());
            ready!(Pin::new(&mut this.source).poll_read(cx, &mut buf))?;
            let read = buf.filled();
            this.at += read.len() as u64;
            if this.at >= cut.end {
                this.cuts.pop();
            }
            // At the end of a file that has become shorter, too. Whoever reads this knows how long
            // it was.
            if is_kept || read.is_empty() {
                out.put_slice(read);
                return Poll::Ready(Ok(()));
            }
        }
        Pin::new(&mut this.source).poll_read(cx, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;

    fn cut(raw: &str) -> String {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let source: Arc<dyn MessageSource> = Arc::new(Bytes::from(raw.to_owned()));
            let source = without_hidden_recipients(source).await.unwrap();
            let mut out = Vec::new();
            let mut reader = source.open().await.unwrap();
            // In small steps, as a slow connection reads it.
            let mut buf = [0; 7];
            loop {
                let n = reader.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..n]);
            }
            assert_eq!(out.len() as u64, source.len(), "{raw:?}");
            String::from_utf8(out).unwrap()
        })
    }

    #[test]
    fn only_the_fields_of_hidden_recipients_go() {
        for (raw, want) in [
            (
                "To: a\r\nBcc: b,\r\n\tc\r\n  d\r\nCc: e\r\n\r\nBcc: f\r\n",
                "To: a\r\nCc: e\r\n\r\nBcc: f\r\n",
            ),
            ("Bcc: b\r\nbcc : c\r\nRESENT-Bcc:\r\n\r\nx", "\r\nx"),
            (
                "BCC: a\r\nTo: b\r\nBcc: c\r\nCc: d\r\n",
                "To: b\r\nCc: d\r\n",
            ),
            // Unix, a forgotten line break, the end of the header missing.
            ("To: a\nBcc: b\n c\nCc: d\n\nx", "To: a\nCc: d\n\nx"),
            ("To: a\r\nBcc: b", "To: a\r\n"),
            (
                "To: a\rBcc: b\r c\rCc: d\r\rBcc: x",
                "To: a\rCc: d\r\rBcc: x",
            ),
            ("Bcc: a", ""),
            // Folded so that nothing is left in the first line, and a line of white space.
            ("Bcc:\r\n a\r\n \r\n b\r\nTo: c\r\n\r\n", "To: c\r\n\r\n"),
        ] {
            assert_eq!(cut(raw), want, "{raw:?}");
        }
        for raw in [
            "",
            "\r\nBcc: a\r\n",
            "To: a\r\n Bcc: b\r\n\r\n",
            "Bcc\r\nTo: a\r\n\r\n",
            "X-Bcc: a\r\nBcc-X: b\r\nNo colon Bcc\r\n Bcc: c\r\n\r\nBcc: d",
            "Subject: a\r\n\r\n",
        ] {
            assert_eq!(cut(raw), raw);
        }
    }

    #[test]
    fn long_headers_and_long_messages() {
        let hidden = format!("Bcc: {}\r\n", "someone@example.org,\r\n ".repeat(5_000));
        let other = format!("X: {}\r\n", "x".repeat(50_000));
        let body = "Bcc: in the text\r\n".repeat(5_000);
        let raw = format!("{hidden}{other}{hidden}{hidden}{other}{hidden}\r\n{body}");
        assert_eq!(cut(&raw), format!("{other}{other}\r\n{body}"));
        // There may be no text at all, and no end of the header.
        let raw = "Bcc: a\r\nTo: b\r\n".repeat(20_000);
        assert_eq!(cut(&raw), "To: b\r\n".repeat(20_000));
    }
}
