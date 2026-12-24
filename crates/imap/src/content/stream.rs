//! One message or attachment, passed on while it arrives.

use super::{Opening, gone, is_section};
use crate::{
    refs::split,
    session::{Event, LONG, Outcome, Session, outcome},
    wire::{command::Command, fetch::Fetch, response::Response},
};
use pr_types::{Error, RemotePart, RemoteRef, Result, transfer::TransferDecoder};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};
use tokio::io::{AsyncWrite, AsyncWriteExt};

type Out<'a> = &'a mut (dyn AsyncWrite + Send + Unpin);

/// The complete message. Returns its size.
pub(crate) async fn raw(s: &mut Session, r: &RemoteRef, out: Out<'_>) -> Result<u64> {
    let size = section(s, r, "", out).await?.ok_or_else(empty)?;
    out.flush().await.map_err(|e| not_saved(&e))?;
    Ok(size)
}

/// One part, decoded. Returns how many bytes were written.
pub(crate) async fn part(
    s: &mut Session,
    r: &RemoteRef,
    part: &RemotePart,
    out: Out<'_>,
) -> Result<u64> {
    if !is_section(&part.id) {
        return Err(Error::invalid(
            "This is not the number of a part on an IMAP server",
        ));
    }
    let mut decoded = Decoded::new(TransferDecoder::new(part.encoding), out);
    let mut found = section(s, r, &part.id, &mut decoded).await?;
    if found.is_none() && part.id == "1" {
        // Some servers know this section only in messages with several parts.
        found = section(s, r, "TEXT", &mut decoded).await?;
    }
    if found.is_none() && part.size > 0 {
        return Err(empty());
    }
    decoded.finish().await.map_err(|e| not_saved(&e))
}

fn empty() -> Error {
    Error::protocol("The server did not send the content of this message")
}

fn not_saved(e: &io::Error) -> Error {
    Error::storage(format!("The data could not be saved: {}", e.kind()))
}

/// Writes a section to `out`. `None` if the message exists, but the section does not.
async fn section(s: &mut Session, r: &RemoteRef, name: &str, out: Out<'_>) -> Result<Option<u64>> {
    let (place, uid) = split(r)?;
    let mut opening = Opening::begin(s, &place).await?;
    loop {
        let tag = s
            .send(&Command::new(format!(
                "UID FETCH {uid} (UID BODY.PEEK[{name}])"
            )))
            .await?;
        // Nothing may be written before it is clear that this is the right mailbox.
        while !opening.is_right(s) {
            if let Event::Done(tag, outcome) = s.event(LONG).await?
                && let Some(Err(e)) = opening.done(s, tag, &outcome)
            {
                // What the other command brings is about something else.
                s.settle().await?;
                return Err(e);
            }
        }
        let got = receive(s, tag, uid, name, out).await?;
        if got.seen {
            return Ok(got.written);
        }
        if !opening.refresh(s).await? {
            return Err(gone());
        }
    }
}

#[derive(Default)]
struct Got {
    /// The message exists.
    seen: bool,
    written: Option<u64>,
}

/// Passes on what one command brings.
async fn receive(s: &mut Session, tag: u32, uid: u32, name: &str, out: Out<'_>) -> Result<Got> {
    enum News {
        Data(u64),
        Text(Vec<u8>),
        Nothing,
        Done(u32, Outcome),
    }
    let mut got = Got::default();
    while s.is_busy() {
        let (size, response) = s.next_into(LONG, out).await?;
        let news = match response {
            Response::Fetch(seq, c) => {
                let f = Fetch::parse(seq, c);
                if size.is_some() && f.uid.is_some_and(|u| u != uid) {
                    return Err(Error::protocol(
                        "The server sent another message than the one asked for",
                    ));
                }
                got.seen |= f.uid == Some(uid) && !f.sections.is_empty();
                let short = f
                    .sections
                    .into_iter()
                    .find(|(id, _)| id.eq_ignore_ascii_case(name));
                match (size, short) {
                    (Some(n), _) => News::Data(n),
                    // Short ones may come as a quoted string.
                    (None, Some((_, Some(data)))) if f.uid == Some(uid) => {
                        News::Text(data.to_vec())
                    }
                    _ => News::Nothing,
                }
            }
            Response::Done(tag, answer) => News::Done(tag, outcome(&answer)),
            _ => News::Nothing,
        };
        let more = match news {
            News::Data(n) => n,
            News::Text(data) => {
                out.write_all(&data).await.map_err(|e| not_saved(&e))?;
                data.len() as u64
            }
            News::Done(t, Err(refused)) if t == tag => return Err(refused.error),
            _ => continue,
        };
        got.seen = true;
        got.written = Some(more.saturating_add(got.written.unwrap_or(0)));
    }
    Ok(got)
}

/// Decodes what is written to it, and writes the result to the next.
struct Decoded<'a> {
    decoder: TransferDecoder,
    out: Out<'a>,
    ready: Vec<u8>,
    sent: usize,
    written: u64,
}

impl<'a> Decoded<'a> {
    fn new(decoder: TransferDecoder, out: Out<'a>) -> Self {
        Self {
            decoder,
            out,
            ready: Vec::new(),
            sent: 0,
            written: 0,
        }
    }

    fn poll_drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while let Some(rest) = self.ready.get(self.sent..).filter(|r| !r.is_empty()) {
            match ready!(Pin::new(&mut *self.out).poll_write(cx, rest))? {
                0 => return Poll::Ready(Err(io::ErrorKind::WriteZero.into())),
                n => {
                    self.sent = self.sent.saturating_add(n);
                    self.written = self.written.saturating_add(n as u64);
                }
            }
        }
        self.ready.clear();
        self.sent = 0;
        Poll::Ready(Ok(()))
    }

    /// Writes what the decoder has kept back.
    async fn finish(mut self) -> io::Result<u64> {
        std::future::poll_fn(|cx| self.poll_drain(cx)).await?;
        let mut rest = Vec::new();
        self.decoder.finish(&mut rest);
        self.out.write_all(&rest).await?;
        self.out.flush().await?;
        Ok(self.written.saturating_add(rest.len() as u64))
    }
}

impl AsyncWrite for Decoded<'_> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        ready!(this.poll_drain(cx))?;
        let data = data.get(..data.len().min(16 * 1024)).unwrap_or_default();
        this.decoder.push(data, &mut this.ready);
        // What does not leave now does so with the next write.
        match this.poll_drain(cx) {
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            _ => Poll::Ready(Ok(data.len())),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.poll_drain(cx))?;
        Pin::new(&mut *this.out).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll_flush(cx)
    }
}
