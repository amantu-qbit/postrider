//! Reading mail: conversations, messages, attachments and pictures.
//!
//! Everything about a single message begins with [`decoded`](decoded()): the message as its reader gets
//! it, after decryption, with what is known about its author. Showing it, printing it, saving a file from
//! it, answering an invitation in it all look at the same result, so that there is one place where it is
//! decided what a message says and how far to trust it.
//!
//! A conversation is different. It is shown before anything in it has been opened, and has to be there at
//! once, however long it is. So [`conversation`] works with what the store has in one read, and judges the
//! headers. Whatever takes longer comes with the text of each message ([`body`]).
//!
//! Strangers decide what is in a message. Therefore
//!
//! * their data is read and rendered only inside of [`compute`](crate::compute::compute), and a message
//!   that makes this fail is remembered as unreadable ([`marks`]);
//! * nothing is loaded from the web unless the user has agreed, which is checked again for each picture
//!   ([`remote`]);
//! * a file gets out of here only under a name and in a folder that we have chosen ([`files`],
//!   [`opened`]);
//! * what was encrypted stays in memory. It goes neither to the store nor into anything that is sent.
//!
//! Downloads and decryption are shared by everybody who asks for the same thing ([`share`]), and go on if
//! the result is kept. Letters that reading leads to, such as an answer to an invitation, are written in
//! tasks of the session, because half of one is worse than none.

mod attached;
mod attachments;
mod body;
mod conversation;
mod correspondents;
mod decoded;
mod domains;
mod facts;
mod files;
mod invites;
mod latest;
mod letters;
mod marks;
mod names;
mod opened;
mod parts;
mod pieces;
mod receipts;
mod remote;
mod resource;
mod sealed;
mod senders;
mod share;
mod source;
#[cfg(test)]
mod tests;
mod unsubscribe;
mod warnings;

pub(crate) use opened::clear as clear_opened;

// For answers and for what is forwarded. `writing` begins with [`decoded`], and copies files from there
// into its drafts.
#[allow(unused_imports)]
pub(crate) use attachments::{file_name, name_of};
#[allow(unused_imports)]
pub(crate) use correspondents::Correspondents;
#[allow(unused_imports)]
pub(crate) use decoded::{Decoded, decoded};
/// The part of a domain that somebody has registered.
pub(crate) use domains::registered;
pub(crate) use letters::Confirmed;
#[allow(unused_imports)]
pub(crate) use parts::{copy as copy_part, copy_whole};
#[allow(unused_imports)]
pub(crate) use pieces::Piece;
pub(crate) use sealed::{forget_subjects, look_into};

use crate::Resource;
use crate::session::Session;
use pr_store::{Changes, StoredMessage};
use pr_types::api::{
    AppEvent, BlockSenderReq, BodyReq, ExportReq, MessageBody, MessageRef, OpenAttachmentReq,
    OpenAttachmentRes, RespondInviteReq, RespondInviteRes, SaveAttachmentsReq, SavedPaths,
    SenderEntry, SourceRes, ThreadDetail, ThreadRef, TrustSenderReq, UnsubscribeRes,
};
use pr_types::{MessageId, Result};
use share::Shared;
use std::collections::BTreeSet;
use std::sync::Arc;
use tokio::sync::Semaphore;

/// Pictures of messages that are fetched from servers at a time. A newsletter can have a hundred.
const DOWNLOADS: usize = 4;

/// What this part keeps in memory while the data is open.
pub(crate) struct Memory {
    /// Messages that were read lately.
    recent: decoded::Recent,
    attached: attached::Attached,
    decoding: Shared<MessageId, Arc<Decoded>>,
    marks: marks::Marks,
    /// Complete messages on their way here.
    whole: Shared<MessageId, ()>,
    /// Attachments on their way here.
    downloads: Shared<(MessageId, String), ()>,
    serving: Semaphore,
    /// To cut a file out of a message, all of it has to be in memory. One at a time.
    cutting: Semaphore,
    web: remote::Web,
    facts: facts::Facts,
    texts: conversation::Asked,
    near: warnings::Near,
    sealed: sealed::Sealed,
    /// Held while a receipt is written, and while an invitation is answered: each looks at what the last
    /// one has noted.
    receipts: tokio::sync::Mutex<()>,
    answers: tokio::sync::Mutex<()>,
    /// Opens files in place of the host.
    #[cfg(test)]
    hands: std::sync::Mutex<tests::Hands>,
    /// How often it was decided whether to send a receipt.
    #[cfg(test)]
    confirmed: std::sync::atomic::AtomicUsize,
}

impl Default for Memory {
    fn default() -> Self {
        Self {
            recent: decoded::recent(),
            attached: Default::default(),
            decoding: Default::default(),
            marks: Default::default(),
            whole: Default::default(),
            downloads: Default::default(),
            serving: Semaphore::new(DOWNLOADS),
            cutting: Semaphore::new(1),
            web: Default::default(),
            facts: Default::default(),
            texts: Default::default(),
            near: Default::default(),
            sealed: Default::default(),
            receipts: Default::default(),
            answers: Default::default(),
            #[cfg(test)]
            hands: Default::default(),
            #[cfg(test)]
            confirmed: Default::default(),
        }
    }
}

/// `threads.get`
pub(crate) async fn thread(s: &Arc<Session>, req: ThreadRef) -> Result<ThreadDetail> {
    conversation::get(s, req.thread_id).await
}

/// Who has sent a message, if that is certain.
pub(crate) async fn confirmed(s: &Arc<Session>, id: MessageId) -> Result<Option<Confirmed>> {
    letters::confirmed(s, &s.store.message(id).await?).await
}

/// S/MIME usually encrypts without noticing changes. Without a signature, somebody on the way could have put
/// a part of the text into the address of a link.
pub(crate) async fn could_be_altered(s: &Arc<Session>, id: MessageId) -> bool {
    use pr_types::api::{CryptoScheme, SignatureState};
    let Ok(d) = decoded::decoded(s, id).await else {
        return false;
    };
    d.security.scheme == Some(CryptoScheme::Smime)
        && d.is_private()
        && !matches!(
            d.security.signature,
            SignatureState::Trusted | SignatureState::Valid
        )
}

/// `messages.body`
pub(crate) async fn body(s: &Arc<Session>, req: BodyReq) -> Result<MessageBody> {
    body::get(s, req).await
}

/// `messages.source`
pub(crate) async fn source(s: &Arc<Session>, req: MessageRef) -> Result<SourceRes> {
    source::get(s, req.message_id).await
}

/// `messages.export`
pub(crate) async fn export(s: &Arc<Session>, req: ExportReq) -> Result<SavedPaths> {
    files::export(s, req).await
}

/// `messages.unsubscribe`
pub(crate) async fn unsubscribe(s: &Arc<Session>, req: MessageRef) -> Result<UnsubscribeRes> {
    unsubscribe::unsubscribe(s, req.message_id).await
}

/// `messages.respond_invite`
pub(crate) async fn respond_invite(
    s: &Arc<Session>,
    req: RespondInviteReq,
) -> Result<RespondInviteRes> {
    invites::respond(s, req).await
}

/// `messages.send_receipt`
pub(crate) async fn send_receipt(s: &Arc<Session>, req: MessageRef) -> Result<()> {
    receipts::send_receipt(s, req.message_id).await
}

/// `attachments.open`
pub(crate) async fn attachment_open(
    s: &Arc<Session>,
    req: OpenAttachmentReq,
) -> Result<OpenAttachmentRes> {
    opened::open(s, req).await
}

/// `attachments.save`
pub(crate) async fn attachment_save(
    s: &Arc<Session>,
    req: SaveAttachmentsReq,
) -> Result<SavedPaths> {
    files::save(s, req).await
}

/// `senders.trust`
pub(crate) async fn sender_trust(s: &Arc<Session>, req: TrustSenderReq) -> Result<()> {
    senders::trust(s, req).await
}

/// `senders.block`
pub(crate) async fn sender_block(s: &Arc<Session>, req: BlockSenderReq) -> Result<()> {
    senders::block(s, req).await
}

/// `senders.list`
pub(crate) async fn sender_list(s: &Arc<Session>) -> Result<Vec<SenderEntry>> {
    senders::list(s).await
}

/// Answer a request of the webview for a picture. `path` is still percent-encoded.
pub(crate) async fn resource(s: &Arc<Session>, path: &str) -> Resource {
    resource::get(s, path).await
}

/// Give back the memory of messages that were read lately. Nobody may find text here after the interface
/// was locked.
pub(crate) fn forget(s: &Session) {
    s.reading.recent.clear();
    s.reading.sealed.start_again();
    s.reading.web.clear();
}

/// The interface is being told something that may concern what is remembered here.
pub(crate) fn heard(s: &Session, event: &AppEvent) {
    match event {
        // What was a signature by somebody unknown may be a good one now.
        AppEvent::KeysChanged => {
            s.reading.recent.clear();
            s.reading.sealed.start_again();
        }
        AppEvent::ContactsChanged => s.reading.near.clear(),
        _ => {}
    }
}

/// Have the interface ask for this conversation again.
fn refresh(s: &Session, m: &StoredMessage) {
    s.tell(Changes {
        threads: [(m.account_id, BTreeSet::from([m.thread_id]))].into(),
        ..Changes::default()
    });
}
