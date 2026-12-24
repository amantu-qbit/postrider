//! A message as it was sent, for looking at its headers.

use super::parts;
use crate::compute::compute;
use crate::session::Session;
use pr_types::api::SourceRes;
use pr_types::{MessageId, Result};
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::io::AsyncWrite;
use tokio::sync::Notify;

/// Nobody reads on after this.
const SHOWN: usize = 1 << 20;
/// Up to this size the message is loaded completely. It is then there for next time, and the connection
/// can be used again.
const LOAD_ALL: u64 = 4 << 20;

pub(super) async fn get(s: &Arc<Session>, id: MessageId) -> Result<SourceRes> {
    let m = s.store.message(id).await?;
    let mut head = Head::default();
    let full = head.full.clone();
    let copying = async {
        if m.size <= LOAD_ALL {
            parts::complete(s, &m).await?.copy(&mut head).await
        } else {
            parts::copy_whole(s, &m, &mut head).await
        }
    };
    tokio::select! {
        result = copying => result?,
        // Leaving a transfer ends it.
        () = full.notified() => {}
    }
    let data = head.data;
    compute(move || SourceRes {
        truncated: data.len() > SHOWN,
        source: text(data.get(..SHOWN).unwrap_or(&data)),
    })
    .await
}

/// Bytes that are not text are shown as the Latin letters they would be in the oldest mails.
fn text(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len());
    for chunk in data.utf8_chunks() {
        out.push_str(chunk.valid());
        out.extend(chunk.invalid().iter().map(|b| char::from(*b)));
    }
    out.replace("\r\n", "\n")
}

/// Takes the beginning of whatever is written, and says when it has enough.
#[derive(Default)]
struct Head {
    data: Vec<u8>,
    full: Arc<Notify>,
}

impl AsyncWrite for Head {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let room = (SHOWN + 1).saturating_sub(self.data.len());
        self.data.extend(buf.iter().take(room));
        if self.data.len() > SHOWN {
            self.full.notify_one();
        }
        Poll::Ready(Ok(buf.len()))
    }
    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whatever_is_in_a_message_becomes_text() {
        assert_eq!(
            text(b"Subject: x\r\n\r\nGr\xfc\xdfe\r\n"),
            "Subject: x\n\nGr\u{fc}\u{df}e\n"
        );
        assert_eq!(text("Grüße 🙂".as_bytes()), "Grüße 🙂");
        // Cut in the middle of a letter.
        assert_eq!(text(&"ü".as_bytes()[..1]), "\u{c3}");
    }
}
