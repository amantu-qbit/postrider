//! Letters that the program writes itself.
//!
//! They take the same way as everything else, only without a draft and without time for second thoughts.
//!
//! Whoever posts a letter has to remember that it is done, and the program can end between the two. Then
//! the same letter is posted again. The store recognises those that are not kept by their Message-ID,
//! whatever has become of them.

use super::{Letter, copies};
use crate::account::read;
use crate::compute::compute;
use crate::session::Session;
use pr_store::{BodyText, Outgoing, OutgoingCopy};
use pr_types::{Error, MessageHeaders, RemoteContent, RemotePart, Result};
use std::sync::Arc;
use tokio::io::AsyncReadExt;

/// The user may want to read what was sent in their name. More text than this has no letter.
const LONGEST_TEXT: u64 = 2 << 20;

/// Send it. It is on the disk when this returns, so whatever happens then, it goes out, once.
pub(crate) async fn post(s: &Arc<Session>, letter: Letter) -> Result<()> {
    #[cfg(test)]
    super::lock(&s.outbox.posted).push(letter.clone());
    if letter.envelope.rcpt_to.is_empty() {
        return Err(Error::invalid("There is nobody to send this to"));
    }
    let (file, head) = copies::write(&*letter.message, s.store.create_file()?).await?;
    copies::check(&head, head.message_id.as_deref(), false)?;
    let (headers, parts, body) = readable(&letter, head).await?;
    let outgoing = Outgoing {
        account_id: letter.account_id,
        headers,
        parts,
        body,
        copies: vec![OutgoingCopy {
            envelope: letter.envelope,
            file,
        }],
        sent_copy: None,
        keep: letter.keep,
        send_at: s.now(),
        scheduled: false,
        thread_id: None,
        related: letter.related,
        archive: false,
        draft: None,
    };
    let me = s.clone();
    s.finish(async move {
        let (_, changes) = me.store.enqueue(outgoing).await?;
        me.tell(changes);
        me.outbox.bell.notify_one();
        Ok(())
    })
    .await
}

/// What the user can read of it as long as it is here.
async fn readable(
    letter: &Letter,
    head: MessageHeaders,
) -> Result<(MessageHeaders, Vec<RemotePart>, BodyText)> {
    if !letter.keep || letter.message.len() > LONGEST_TEXT {
        return Ok((head, Vec::new(), BodyText::default()));
    }
    let mut raw = Vec::new();
    let from = letter.message.open().await?;
    from.take(LONGEST_TEXT).read_to_end(&mut raw).await?;
    let raw = RemoteContent::Raw(raw.into());
    let read = compute(move || read::content(&[], &raw)).await?;
    Ok((
        read.headers.unwrap_or(head),
        read.parts.unwrap_or_default(),
        read.body,
    ))
}
