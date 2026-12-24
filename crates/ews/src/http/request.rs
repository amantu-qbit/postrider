//! What goes to the server.

use super::Endpoint;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use pr_types::{Error, MessageSource, Result};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};

/// How long the server may think before it answers, and be silent in the middle of an answer.
/// Exchange gives up on its own requests after one minute.
const PATIENCE: Duration = Duration::from_secs(120);

/// Read and encoded at a time. Divisible by three, so that the pieces can be joined.
const PIECE: usize = 24 * 1024;

/// A POST request.
#[derive(Clone)]
pub(crate) struct Request<'a> {
    pub body: Body<'a>,
    /// The value of the `SOAPAction` field.
    pub action: String,
    /// Longest silence before and during the answer.
    pub patience: Duration,
    /// Ask for a compressed answer. A compressed stream of notifications would get stuck in the
    /// compressor's buffer.
    pub compressed: bool,
    /// May be sent again when an idle connection turns out to be dead: doing it twice is the same
    /// as doing it once.
    pub repeatable: bool,
}

/// The body of a request.
#[derive(Clone)]
pub(crate) enum Body<'a> {
    Text(Bytes),
    /// A message, encoded on the way, between two pieces of text.
    Message {
        before: Bytes,
        message: &'a dyn MessageSource,
        after: Bytes,
    },
}

impl<'a> Request<'a> {
    pub fn new(action: impl Into<String>, body: Body<'a>) -> Self {
        Self {
            body,
            action: action.into(),
            patience: PATIENCE,
            compressed: true,
            repeatable: true,
        }
    }

    /// A request without content, for the first step of signing in.
    pub fn empty(&self) -> Request<'static> {
        Request {
            body: Body::Text(Bytes::new()),
            action: self.action.clone(),
            patience: self.patience,
            compressed: self.compressed,
            repeatable: true,
        }
    }

    /// Everything up to the body. The authorization is in it, so the caller wipes it.
    pub(super) fn head(
        &self,
        endpoint: &Endpoint,
        authorization: Option<&str>,
        cookies: Option<&str>,
    ) -> Result<String> {
        let mut head = String::with_capacity(1024 + authorization.map_or(0, str::len));
        let mut field = |name: &str, value: &str| {
            head.push_str(name);
            head.push_str(value);
            head.push_str("\r\n");
        };
        field("POST ", &format!("{} HTTP/1.1", endpoint.target));
        field("Host: ", &endpoint.authority);
        field(
            "User-Agent: ",
            concat!("Postrider/", env!("CARGO_PKG_VERSION")),
        );
        field("Accept: ", "text/xml");
        if self.compressed {
            field("Accept-Encoding: ", "gzip");
        }
        field("Content-Type: ", "text/xml; charset=utf-8");
        field("Content-Length: ", &self.body.len()?.to_string());
        field("SOAPAction: ", &format!("\"{}\"", self.action));
        // Tells the front end to use the cookies for finding the right server.
        field("X-PreferServerAffinity: ", "true");
        if let Some(cookies) = cookies {
            field("Cookie: ", cookies);
        }
        if let Some(authorization) = authorization {
            field("Authorization: ", authorization);
        }
        field("", "");
        Ok(head)
    }
}

impl Body<'_> {
    pub fn len(&self) -> Result<u64> {
        match self {
            Self::Text(text) => Ok(text.len() as u64),
            Self::Message {
                before,
                message,
                after,
            } => {
                let encoded = message
                    .len()
                    .div_ceil(3)
                    .checked_mul(4)
                    .and_then(|n| n.checked_add((before.len() + after.len()) as u64));
                encoded.ok_or_else(|| Error::invalid("The message is too large"))
            }
        }
    }
}

/// Reads a message and gives it out in base64.
pub(super) struct Encoder {
    source: Box<dyn AsyncRead + Send + Unpin>,
    left: u64,
    piece: Vec<u8>,
    encoded: String,
}

impl Encoder {
    pub async fn open(message: &dyn MessageSource) -> Result<Self> {
        Ok(Self {
            source: message.open().await?,
            left: message.len(),
            piece: Vec::new(),
            encoded: String::new(),
        })
    }

    /// The next piece, `None` after the last. Fails if the message is not as long as announced.
    pub async fn next(&mut self) -> Result<Option<&str>> {
        let changed = || Error::storage("The message changed while it was being sent");
        if self.left == 0 {
            // One byte more would end up in the middle of the XML.
            return match self.source.read(&mut [0]).await? {
                0 => Ok(None),
                _ => Err(changed()),
            };
        }
        let want = usize::try_from(self.left).unwrap_or(PIECE).min(PIECE);
        self.piece.resize(want, 0);
        self.source
            .read_exact(&mut self.piece)
            .await
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::UnexpectedEof => changed(),
                _ => e.into(),
            })?;
        self.left -= want as u64;
        self.encoded.clear();
        STANDARD.encode_string(&self.piece, &mut self.encoded);
        Ok(Some(&self.encoded))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn encode(message: &dyn MessageSource) -> Result<String> {
        let mut encoder = Encoder::open(message).await?;
        let mut all = String::new();
        while let Some(piece) = encoder.next().await? {
            all += piece;
        }
        Ok(all)
    }

    struct Wrong(Bytes, u64);
    #[async_trait::async_trait]
    impl MessageSource for Wrong {
        fn len(&self) -> u64 {
            self.1
        }
        async fn open(&self) -> Result<Box<dyn AsyncRead + Send + Unpin>> {
            self.0.open().await
        }
    }

    #[tokio::test]
    async fn announces_exactly_what_it_sends() {
        for size in [0, 1, 2, 3, 4, PIECE - 1, PIECE, PIECE + 1, 3 * PIECE + 2] {
            let message = Bytes::from((0..size).map(|n| n as u8).collect::<Vec<_>>());
            let body = Body::Message {
                before: Bytes::from_static(b"<a>"),
                message: &message,
                after: Bytes::from_static(b"</a>"),
            };
            let encoded = encode(&message).await.unwrap();
            assert_eq!(body.len().unwrap(), encoded.len() as u64 + 7, "{size}");
            assert_eq!(STANDARD.decode(&encoded).unwrap(), message);
        }
    }

    #[tokio::test]
    async fn notices_a_message_of_another_length() {
        let text = Bytes::from_static(b"twelve bytes");
        assert!(encode(&Wrong(text.clone(), 12)).await.is_ok());
        for wrong in [0, 11, 13, 100_000] {
            assert!(
                encode(&Wrong(text.clone(), wrong)).await.is_err(),
                "{wrong}"
            );
        }
        let huge = Wrong(text, u64::MAX);
        let body = Body::Message {
            before: Bytes::new(),
            message: &huge,
            after: Bytes::new(),
        };
        assert!(body.len().is_err());
    }
}
