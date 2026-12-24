//! Our version of a message in the place of the one that the server has filed.
//!
//! A JMAP server keeps what it was given to send, and that does not name the hidden recipients. If the
//! message is encrypted, each of them gets a copy of their own, and the server keeps them all. Users want to
//! find one message, and to see to whom it went. So whenever the server has filed something of a message with
//! hidden recipients, ours takes its place.
//!
//! Ours comes with the first copy that was sent, and whatever the server files for the others goes. Until ours
//! is there no other copy is sent: it would look the same to somebody who searches Sent for it, which is what
//! we do if the program has ended in between. If all this does not work, the message was sent nevertheless,
//! and is in Sent without the hidden recipients.
//!
//! Servers that take a message by SMTP do not say what they have filed. Microsoft writes the hidden
//! recipients into its copy by itself.

use super::{habits, lock};
use crate::account::Account;
use crate::session::Session;
use async_trait::async_trait;
use pr_store::{Sending, StoredFile};
use pr_types::{
    Flags, Incoming, MessageSource, OutboxId, RemoteOp, RemoteRef, Result, SubmitReceipt, Timestamp,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncRead;
use tokio::sync::oneshot;

/// So long the other copies wait for ours to be filed. Their recipients matter more.
const PATIENCE: Duration = Duration::from_secs(60);

/// Where ours is, for messages of which more copies will follow. The store knows it only after the next
/// sync, and not even then if that has seen the version of the server first.
#[derive(Default)]
pub(super) struct Filed(Mutex<HashMap<OutboxId, RemoteRef>>);

/// Our version.
pub(super) enum Own {
    /// Nobody has it yet, as far as we know.
    Here { file: Opened, message_id: String },
    /// Another copy of the message was sent before, and the one that is to stay has been there since then.
    Filed(RemoteRef),
}

type Reader = Box<dyn AsyncRead + Send + Unpin>;

/// A file that can be read once even if the store deletes it in the meantime, which it does as soon as a
/// sync has found the version of the server.
pub(super) struct Opened {
    file: StoredFile,
    first: Mutex<Option<Reader>>,
}

#[async_trait]
impl MessageSource for Opened {
    fn len(&self) -> u64 {
        self.file.len()
    }
    async fn open(&self) -> Result<Reader> {
        let first = lock(&self.first).take();
        match first {
            Some(reader) => Ok(reader),
            None => self.file.open().await,
        }
    }
}

/// What will have to be in Sent, if the server is going to put something else there. To be asked before the
/// message goes out.
pub(super) async fn version(s: &Session, sending: &Sending) -> Option<Own> {
    let filed = lock(&s.outbox.filed.0).get(&sending.outbox_id).cloned();
    if let Some(ours) = filed {
        return Some(Own::Filed(ours));
    }
    match find(s, sending).await {
        Ok(own) => own,
        Err(error) => {
            tracing::warn!(%error, "the copy in Sent will not name everybody");
            None
        }
    }
}

async fn find(s: &Session, sending: &Sending) -> Result<Option<Own>> {
    let config = s.store.account(sending.account_id).await?.config;
    if !matches!(config.incoming, Incoming::Jmap { .. }) {
        return Ok(None);
    }
    let id = sending.outbox_id;
    let Some(item) = sending.changes.outbox.iter().find(|i| i.id == id) else {
        return Ok(None);
    };
    let thread = s.store.thread(item.thread_id).await?;
    let shown = thread.detail.messages.iter().zip(&thread.messages);
    let mut its = shown.filter(|(m, _)| m.outbox.as_ref().is_some_and(|o| o.id == id));
    // If nobody is hidden, the version of the server is as good as ours.
    let Some((_, message)) = its.next().filter(|(_, m)| !m.headers.bcc.is_empty()) else {
        return Ok(None);
    };
    // A sync has found one of them, perhaps that of the server. Then ours is gone, but the store has kept to whom
    // the message went.
    if let Some(at) = &message.r#ref {
        return Ok(Some(Own::Filed(at.clone())));
    }
    let (Some(message_id), Some(file)) = (
        message.headers.message_id.clone(),
        s.store.raw(message.id).await?,
    ) else {
        return Ok(None);
    };
    let first = Mutex::new(Some(file.open().await?));
    let file = Opened { file, first };
    Ok(Some(Own::Here { file, message_id }))
}

/// A copy of the message was sent. If the server has filed what it was given, put ours there instead. `more`:
/// it was not the last one. Then this returns when the next one may go out.
pub(super) async fn put(
    s: &Arc<Session>,
    account: &Arc<Account>,
    id: OutboxId,
    own: Own,
    receipt: &SubmitReceipt,
    more: bool,
) {
    if !more {
        forget(s, id);
    }
    let Some(theirs) = receipt.server_id.clone().filter(|_| receipt.saved_to_sent) else {
        return;
    };
    let is_first = matches!(own, Own::Here { .. });
    // In the list it stands where it belongs, however long it takes to get there.
    let sent_at = s.now();
    let (me, account) = (s.clone(), account.clone());
    let (tell, done) = oneshot::channel::<()>();
    s.tasks.finish(async move {
        let _tell = tell;
        match replace(&me, &account, &own, theirs, sent_at).await {
            Ok(Some(ours)) if more => drop(lock(&me.outbox.filed.0).insert(id, ours)),
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "the copy in Sent does not name everybody"),
        }
    });
    if more && is_first {
        // Fails when it is over.
        let _ = tokio::time::timeout(s.pace(PATIENCE), done).await;
    }
}

/// No more copies of this message will be sent.
pub(super) fn forget(s: &Session, id: OutboxId) {
    lock(&s.outbox.filed.0).remove(&id);
}

/// Returns where ours is, if it was put there now.
async fn replace(
    s: &Session,
    account: &Account,
    own: &Own,
    theirs: String,
    sent_at: Timestamp,
) -> Result<Option<RemoteRef>> {
    let Some(sent) = habits::sent(s, account.id).await? else {
        return Ok(None);
    };
    let theirs = RemoteRef::Id(theirs);
    let op = match own {
        Own::Here { file, message_id } => RemoteOp::Append {
            mailbox: sent.clone(),
            message: file,
            flags: Flags::SEEN,
            received_at: Some(sent_at),
            message_id: message_id.clone(),
            replace: Some((theirs, None)),
        },
        Own::Filed(ours) if *ours == theirs => return Ok(None),
        Own::Filed(_) => RemoteOp::Delete { refs: vec![theirs] },
    };
    // At once, so that no sync sees two of them.
    let turn = account.turn().await;
    // As if it had been tried before: it may have been, by the program before it ended.
    let done = account.apply_again(&turn, op, true).await;
    drop(turn);
    let done = done?;
    account.mailbox_changed(&sent);
    match done.failed.into_iter().next() {
        Some((_, error)) if done.created.is_none() => Err(error),
        // Ours is there in any case. Theirs may still be there as well.
        Some((_, error)) => {
            tracing::warn!(%error, "the server keeps its own copy in Sent as well");
            Ok(done.created)
        }
        None => Ok(done.created),
    }
}
