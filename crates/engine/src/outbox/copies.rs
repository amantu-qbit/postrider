//! Messages on their way into the store, and the last look at them before anybody else gets them.

use crate::compute::compute;
use pr_store::{FileWriter, NewFile};
use pr_types::{Error, MessageHeaders, MessageSource, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// What is longer than this without an empty line is no header. It has room for tens of thousands of recipients,
/// and the Message-ID comes after them.
const LONGEST_HEADER: usize = 2 << 20;
const END_OF_HEADER: &[u8] = b"\r\n\r\n";

fn not_written(error: std::io::Error) -> Error {
    tracing::warn!(kind = ?error.kind(), "a message could not be written");
    Error::storage("The message could not be written to the disk")
}

/// Write a message to a file, however large it is. Returns what its header says.
pub(super) async fn write(
    message: &dyn MessageSource,
    mut to: FileWriter,
) -> Result<(NewFile, MessageHeaders)> {
    let mut from = message.open().await?;
    let mut buffer = vec![0; 64 << 10];
    let (mut head, mut in_head) = (Vec::new(), true);
    loop {
        let n = from.read(&mut buffer).await.map_err(not_written)?;
        let piece = buffer.get(..n).unwrap_or_default();
        if piece.is_empty() {
            break;
        }
        if in_head {
            // The end may lie across two pieces.
            let looked_at = head.len().saturating_sub(END_OF_HEADER.len());
            head.extend_from_slice(piece);
            let rest = head.get(looked_at..).unwrap_or_default();
            let end = rest
                .windows(END_OF_HEADER.len())
                .position(|w| w == END_OF_HEADER);
            if let Some(end) = end {
                head.truncate(looked_at + end + END_OF_HEADER.len());
            }
            in_head = end.is_none() && head.len() < LONGEST_HEADER;
        }
        to.write_all(piece).await.map_err(not_written)?;
    }
    let file = to.finish(false).await?;
    let headers = compute(move || pr_mime::parse_headers(&head)).await?;
    Ok((file, headers))
}

/// Whoever has built the message: nobody finds a hidden recipient in it, and it is as secret as the user
/// wants. `id`: the Message-ID by which its copy in Sent will be recognised.
pub(super) fn check(copy: &MessageHeaders, id: Option<&str>, encrypted: bool) -> Result<()> {
    if !copy.bcc.is_empty() {
        return Err(Error::internal(
            "The message was not sent, because it would have shown its hidden recipients",
        ));
    }
    let looks_encrypted = matches!(
        copy.content_type.as_deref(),
        Some("multipart/encrypted" | "application/pkcs7-mime" | "application/x-pkcs7-mime")
    );
    if encrypted && !looks_encrypted {
        return Err(Error::crypto(
            "The message was not sent, because it could not be encrypted",
        ));
    }
    if id.is_none() || copy.message_id.as_deref() != id {
        return Err(Error::internal(
            "The message was not sent, because it has no proper Message-ID",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Bench;
    use crate::testing::server::{FakeServer, Style};
    use async_trait::async_trait;
    use bytes::Bytes;
    use pr_types::ErrorKind;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    use tokio::io::{AsyncRead, ReadBuf};

    /// Comes in pieces of this size, like from a network.
    struct Pieces(Bytes, usize);

    impl AsyncRead for Pieces {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            to: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            let n = self.1.min(self.0.len()).min(to.remaining());
            to.put_slice(&self.0.split_to(n));
            Poll::Ready(Ok(()))
        }
    }

    struct Slowly(Bytes, usize);

    #[async_trait]
    impl MessageSource for Slowly {
        fn len(&self) -> u64 {
            self.0.len() as u64
        }
        async fn open(&self) -> Result<Box<dyn AsyncRead + Send + Unpin>> {
            Ok(Box::new(Pieces(self.0.clone(), self.1)))
        }
    }

    #[tokio::test]
    async fn the_header_is_found_wherever_the_pieces_end() {
        let b = Bench::idle(FakeServer::new(Style::Folders)).await;
        let raw = "Message-ID: <a@b>\r\nSubject: x\r\nBcc: c@d.e\r\n\r\nBcc: not@a.header\r\n\r\ny";
        for size in 1..raw.len() {
            let to = b.session.store.create_file().unwrap();
            let from = Slowly(raw.into(), size);
            let (file, head) = write(&from, to).await.unwrap();
            assert_eq!(file.len(), raw.len() as u64);
            assert_eq!(head.message_id.as_deref(), Some("a@b"), "{size}");
            assert_eq!((head.subject.as_str(), head.bcc.len()), ("x", 1));
            assert_eq!(head.bcc[0].email, "c@d.e");
        }
        // Whoever writes endless headers does not get us to remember them.
        let endless = Bytes::from(vec![b'a'; 3 << 20]);
        let to = b.session.store.create_file().unwrap();
        let (file, head) = write(&endless, to).await.unwrap();
        assert_eq!((file.len(), head.message_id), (3 << 20, None));
        let to = b.session.store.create_file().unwrap();
        assert_eq!(write(&Bytes::new(), to).await.unwrap().0.len(), 0);
    }

    #[test]
    fn only_a_copy_that_betrays_nothing_goes_out() {
        let head = |raw: &str| pr_mime::parse_headers(raw.as_bytes());
        let plain = head("Message-ID: <a@b>\r\nContent-Type: text/plain\r\n\r\n");
        assert!(check(&plain, Some("a@b"), false).is_ok());
        assert_eq!(
            check(&plain, Some("a@b"), true).unwrap_err().kind,
            ErrorKind::Crypto
        );
        assert!(check(&plain, Some("b@a"), false).is_err());
        assert!(check(&plain, None, false).is_err());
        let hidden = head("Message-ID: <a@b>\r\nBCC: x@y.z\r\n\r\n");
        assert!(check(&hidden, Some("a@b"), false).is_err());
        for kind in [
            "multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=x",
            "Multipart/Encrypted; boundary=x",
            "application/pkcs7-mime; smime-type=enveloped-data",
        ] {
            let secret = head(&format!(
                "Message-ID: <a@b>\r\nContent-Type: {kind}\r\n\r\n"
            ));
            assert!(check(&secret, Some("a@b"), true).is_ok(), "{kind}");
        }
    }
}
