//! Mailboxes in Microsoft 365 and on Outlook.com, through Microsoft Graph 1.0.
//!
//! [`GraphProvider`] implements both [`MailProvider`](pr_types::MailProvider) and
//! [`MailSubmitter`](pr_types::MailSubmitter). This is where the service differs most from other
//! mail servers, and what is done about it:
//!
//! * **There is no push for programs on a computer**, and no single question for "what is new?".
//!   Every folder has its own feed of changes. The links into all of them are followed together,
//!   twenty in a request, and what comes along is kept for the call of `sync` that follows.
//! * **The feed names all messages of a folder before it tells of changes**, and may forget
//!   everything at any time. So reading a folder and following its changes are two things that go on
//!   side by side. The module `sync` explains how, and why nothing is lost or wrongly removed.
//! * **The feed says little about a message**, not always correctly, and in any order. It is only
//!   asked *which* messages have changed. What they are like now is read from the messages.
//! * **Ids are immutable** if every request asks for that. A message keeps its id when it is moved,
//!   so a move in another client costs nothing but an update.
//! * **Four requests at a time and mailbox** are allowed. Two of them are for work in the background,
//!   and none of these begins while something on the screen is waiting. If the service asks to slow
//!   down, the whole account does.
//! * **There is no envelope.** Whoever the header of a message names gets it. The module `submit`
//!   compares the header with the envelope of the contract, writes it anew where they differ, and has
//!   the service say whom it has understood before anything is sent.
//! * **Sending has no transaction.** The request that sends is never repeated when it may have
//!   arrived. The mailbox is asked what became of the message instead.
//! * **MIME is accepted up to 4 MB.** Larger messages are taken apart, and their files follow one by
//!   one. What is signed or encrypted would not survive that and is refused.
//!
//! Much of this rests on Microsoft's documentation alone. Comments name the documents, and where
//! these say nothing or contradict each other, the code does what is safe either way.
//!
//! [`GraphCalendars`] is separate from that: it has a permission of its own, which not everybody gives.
//!
//! The feature `mock` adds `pr_graph::mock`, a server with the same rules in memory. It is strict: what
//! the documentation forbids is an error there, and it can be told to behave in any of the ways that
//! the documentation leaves open.

mod api;
mod append;
mod calendar;
mod content;
mod drafts;
mod folders;
mod json_text;
mod labels;
mod message;
mod mime;
#[cfg(feature = "mock")]
pub mod mock;
mod model;
mod ops;
mod provider;
mod search;
mod settings;
mod submit;
mod sync;
mod time;
mod trouble;

pub use calendar::GraphCalendars;
pub use provider::GraphProvider;

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use pr_types::{Credential, MessageSource, Result, StaticCredential};
    use std::pin::Pin;
    use std::sync::Arc;
    use std::task::{Context, Poll};
    use tokio::io::{AsyncRead, ReadBuf};

    /// One that is never connected.
    pub(crate) fn provider() -> GraphProvider {
        let net = pr_net::NetContext::new(pr_net::NetOptions::default()).unwrap();
        GraphProvider::new(
            net,
            Arc::new(StaticCredential(Credential::Bearer("x".to_owned().into()))),
        )
    }

    /// A message that comes in pieces of this size at most.
    pub(crate) struct Slow(pub Bytes, pub usize);

    #[async_trait::async_trait]
    impl MessageSource for Slow {
        fn len(&self) -> u64 {
            self.0.len() as u64
        }
        async fn open(&self) -> Result<Box<dyn AsyncRead + Send + Unpin>> {
            Ok(Box::new(Self(self.0.clone(), self.1)))
        }
    }

    impl AsyncRead for Slow {
        fn poll_read(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            out: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            let n = self.1.min(self.0.len()).min(out.remaining());
            let piece = self.0.split_to(n);
            out.put_slice(&piece);
            Poll::Ready(Ok(()))
        }
    }
}
