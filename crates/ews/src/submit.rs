//! Sending.
//!
//! Exchange reads the recipients from the message itself, so the envelope has to be worked into its
//! header. [`header`] does that, and explains why nobody else can get a copy.
//!
//! A message is sent once or not at all. The connection is proven to work before the message goes
//! out, its last bytes are held back until all others have left, and without them the server has
//! nothing that it could act on. From then on, everything but a clear answer counts as
//! [`Uncertain`](pr_types::ErrorKind::Uncertain).

mod address;
mod header;

use crate::error::Refusal;
use crate::folders;
use crate::http::{Failed, Lane};
use crate::soap::{Call, Soap, Trouble};
use async_trait::async_trait;
use bytes::Bytes;
use pr_types::{Envelope, Error, MessageSource, Result, SubmitCaps, SubmitReceipt};
use tokio::io::{AsyncRead, AsyncReadExt};

/// Real headers have a few kilobytes, long lists of recipients included.
const MAX_HEADER: usize = 1024 * 1024;
/// A smaller limit than this is a misunderstanding of the unit.
const MIN_LIMIT: u64 = 64 * 1024;

/// How large a message may be, as far as the server says so.
pub(crate) async fn capabilities(soap: &Soap) -> Result<SubmitCaps> {
    const ASK: &str = "<m:GetServiceConfiguration><m:RequestedConfiguration>\
        <m:ConfigurationName>MailTips</m:ConfigurationName>\
        </m:RequestedConfiguration></m:GetServiceConfiguration>";
    let mut caps = SubmitCaps::default();
    let answer = soap
        .call(Lane::Interactive, |_| {
            Call::new("GetServiceConfiguration", ASK)
        })
        .await;
    let answer = match answer.map_err(Error::from) {
        Ok(mut answer) => answer.only().await.map(|message| {
            let limit = message
                .descendant("MaxMessageSize")
                .and_then(|size| size.text().trim().parse().ok());
            // The largest number of its kind stands for "no limit".
            limit.filter(|limit| (MIN_LIMIT..i32::MAX as u64).contains(limit))
        }),
        Err(e) => Err(e),
    };
    match answer {
        Ok(limit) => caps.max_size = limit,
        // Not every administrator lets it say that.
        Err(e) if !e.is_transient() && e.kind != pr_types::ErrorKind::Auth => {
            soap.ping(Lane::Interactive).await?;
        }
        Err(e) => return Err(e),
    }
    Ok(caps)
}

/// Sends a message to the recipients of the envelope.
pub(crate) async fn send(
    soap: &Soap,
    envelope: &Envelope,
    message: &dyn MessageSource,
) -> Result<SubmitReceipt> {
    if envelope.require_tls {
        return Err(Error::unsupported(
            "This server cannot promise that the message stays encrypted on its way",
        ));
    }
    let original = read_header(message).await?;
    let header::Rewritten {
        header,
        complete,
        is_secret,
    } = header::rewrite(&original, &envelope.rcpt_to)?;
    if is_secret && shows_everybody(soap).await? {
        return Err(Error::unsupported(
            "This server would show the hidden recipients to everybody, so nothing was sent",
        ));
    }
    let outgoing = Outgoing {
        header: header.into(),
        original: original.into(),
        message,
    };

    // A copy that does not say who it went to is one of several, or a second attempt. It is not
    // what the user would look for among the sent messages.
    let (disposition, folder) = if complete {
        (
            "SendAndSaveCopy",
            format!(
                "<m:SavedItemFolderId>{}</m:SavedItemFolderId>",
                folders::named("sentitems")
            ),
        )
    } else {
        ("SendOnly", String::new())
    };
    let before = format!(
        "<m:CreateItem MessageDisposition=\"{disposition}\">{folder}<m:Items><t:Message><t:MimeContent>"
    );
    const AFTER: &str = "</t:MimeContent></t:Message></m:Items></m:CreateItem>";
    let call = |_: &Soap| {
        Call::new("CreateItem", before.clone())
            .with_message(&outgoing, AFTER)
            .once()
    };
    let mut answer = match soap.call(Lane::Interactive, call).await {
        Ok(answer) => answer,
        Err(Trouble::Transport(Failed {
            error, sent: true, ..
        })) => return Err(uncertain(&error)),
        Err(Trouble::Transport(failed)) => return Err(failed.error),
        Err(Trouble::Fault(refusal)) => return Err(refused(&refusal)),
    };
    let reply = match answer.next().await {
        Ok(Some(reply)) => reply.check().map(|_| ()),
        Ok(None) => return Err(uncertain(&Error::protocol("The answer is empty"))),
        Err(e) => return Err(uncertain(&e)),
    };
    // What becomes of single recipients is not known yet. The server will write a message about it.
    match reply {
        Ok(()) => Ok(SubmitReceipt {
            saved_to_sent: complete,
            ..SubmitReceipt::default()
        }),
        Err(refusal) => Err(refused(&refusal)),
    }
}

/// Exchange takes the `Bcc` line out before a message leaves. grommunio does not.
async fn shows_everybody(soap: &Soap) -> Result<bool> {
    if soap.server().is_none() {
        soap.ping(Lane::Interactive).await?;
    }
    Ok(soap.server().is_some_and(|server| server.is_grommunio()))
}

fn uncertain(why: &Error) -> Error {
    tracing::warn!(kind = ?why.kind, "no clear answer to a message that was sent");
    let error = Error::uncertain("The server did not confirm that the message was sent");
    match &why.detail {
        Some(detail) => error.with_detail(detail.clone()),
        None => error,
    }
}

/// The error for a refusal. Some of them only say that the server lost track.
fn refused(refusal: &Refusal) -> Error {
    match refusal.code.as_str() {
        "ErrorInternalServerError"
        | "ErrorInternalServerTransientError"
        | "ErrorTimeoutExpired"
        | "ErrorRequestAborted"
        | "ErrorConnectionFailed"
        | "ErrorProxyCallFailed"
        | "ErrorProxyRequestProcessingFailed"
        | "" => uncertain(&refusal.error()),
        _ => refusal.error(),
    }
}

/// The header fields of a message, without the empty line after them.
async fn read_header(message: &dyn MessageSource) -> Result<Vec<u8>> {
    let mut source = message.open().await?;
    let mut data = Vec::with_capacity(8 * 1024);
    loop {
        let seen = data.len();
        let n = (&mut source).take(8 * 1024).read_to_end(&mut data).await?;
        // The end may have been cut in two.
        let from = seen.saturating_sub(3);
        let end = data
            .get(from..)
            .and_then(|new| memchr::memmem::find(new, b"\r\n\r\n"));
        if let Some(at) = end {
            data.truncate(from + at + 2);
            return Ok(data);
        }
        if n == 0 || data.len() > MAX_HEADER {
            return Err(Error::invalid(
                "The message has no header, or one that is far too long",
            ));
        }
    }
}

/// A message with another header.
struct Outgoing<'a> {
    header: Bytes,
    original: Bytes,
    message: &'a dyn MessageSource,
}

#[async_trait]
impl MessageSource for Outgoing<'_> {
    fn len(&self) -> u64 {
        let body = self
            .message
            .len()
            .saturating_sub(self.original.len() as u64);
        body.saturating_add(self.header.len() as u64)
    }

    async fn open(&self) -> Result<Box<dyn AsyncRead + Send + Unpin>> {
        let mut source = self.message.open().await?;
        let mut header = vec![0; self.original.len()];
        source.read_exact(&mut header).await?;
        if header != self.original {
            return Err(Error::storage(
                "The message changed while it was being sent",
            ));
        }
        Ok(Box::new(
            std::io::Cursor::new(self.header.clone()).chain(source),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn all(source: &dyn MessageSource) -> Vec<u8> {
        let mut data = Vec::new();
        source
            .open()
            .await
            .unwrap()
            .read_to_end(&mut data)
            .await
            .unwrap();
        assert_eq!(data.len() as u64, source.len());
        data
    }

    #[tokio::test]
    async fn only_the_header_is_exchanged() {
        // The end of the header at every position within the pieces that are read.
        for padding in 8150..8230 {
            let header = format!("From: a@example.org\r\nX: {}\r\n", "x".repeat(padding - 24));
            let body = b"\r\nBcc: not a header\r\n\r\n\0\xff\n\n.\r\n";
            let message = Bytes::from([header.as_bytes(), body].concat());
            let original = read_header(&message).await.unwrap();
            assert_eq!(original, header.as_bytes());
            let outgoing = Outgoing {
                header: Bytes::from_static(b"To: b@example.org\r\n"),
                original: original.into(),
                message: &message,
            };
            assert_eq!(
                all(&outgoing).await,
                [b"To: b@example.org\r\n", &body[..]].concat()
            );
        }
    }

    #[tokio::test]
    async fn refuses_what_has_no_header() {
        for bad in [
            "",
            "From: a@example.org\r\n",
            "From: a@example.org\n\nHello",
        ] {
            assert!(read_header(&Bytes::from(bad)).await.is_err(), "{bad:?}");
        }
        let endless = Bytes::from(b"X: y\r\n".repeat(400_000));
        assert!(read_header(&endless).await.is_err());
    }
}
