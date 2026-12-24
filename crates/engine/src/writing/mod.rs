//! Writing mail: beginning a message, keeping it safe while it is written, and building what is sent.
//!
//! The draft in the store counts. The interface saves it every few seconds, the copy on the server follows a
//! little later ([`upload`]), and files belong to it from the moment they are attached ([`files`]).
//!
//! * [`start`](mod@start) makes a draft that exists nowhere yet: its id is reserved, so files can be attached, and
//!   the first save creates it. What is known about it until then is in [`Beginning`].
//! * [`draft_save`] and everything else that puts one version in the place of another take turns, see
//!   [`Memory::order`]. Between the look at the stored version and the write nobody else gets in.
//! * Sending is the job of [`outbox`](crate::outbox). It stores the draft with [`draft_save`], reads it again,
//!   because that is what counts, and gets the message for it from [`build`](build::build).
//!
//! What was encrypted must not come out again in an answer, neither when it is sent nor when a server gets a
//! copy of the draft. [`secrets`] decides about both.

pub(crate) mod build;
mod continued;
mod drafts;
mod files;
mod length;
mod original;
mod people;
mod secrets;
mod spool;
mod start;
mod templates;
#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;
mod upload;

use crate::session::Session;
use continued::Continued;
use pr_types::api::{
    ActionRes, AttachReq, ComposeReq, DetachReq, Draft, DraftAttachment, DraftRef, SaveDraftReq,
    SaveDraftRes, Template, TemplateRef,
};
use pr_types::{AccountId, DraftId, MessageId, Result};
use std::collections::{BTreeMap, VecDeque};
use std::hash::{BuildHasher, RandomState};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub(crate) use spool::Spool;
pub(crate) use upload::{finish, run};

/// Drafts that were begun and never saved. Most of them are closed again without a word, and nobody says so.
const BEGUN: usize = 1000;
/// Quotes that are known to be clean.
const CLEAN: usize = 200;

/// What this part keeps in memory while the data is open.
#[derive(Default)]
pub(crate) struct Memory {
    /// Held while one version of a draft takes the place of another, or the draft is thrown away.
    order: tokio::sync::Mutex<()>,
    /// Held while a file is entered, so that the limit for all of them together holds.
    entering: tokio::sync::Mutex<()>,
    begun: Mutex<BTreeMap<DraftId, Beginning>>,
    clean: Mutex<VecDeque<u64>>,
    hasher: RandomState,
    uploads: upload::Uploads,
}

/// What is known about a draft that was never saved, and what the interface need not be believed about it.
#[derive(Debug, Clone, Default)]
struct Beginning {
    /// The message that it answers or forwards.
    related: Option<MessageId>,
    /// It began with something that was encrypted.
    secret: bool,
    /// The message in Drafts that it goes on with. The first save takes its place.
    continues: Option<Continued>,
    /// The store does not list them before the first save.
    files: Vec<DraftAttachment>,
}

impl Memory {
    fn begin(&self, id: DraftId, what: Beginning) {
        let mut all = lock(&self.begun);
        all.insert(id, what);
        while all.len() > BEGUN {
            all.pop_first();
        }
    }
    fn begun(&self, id: DraftId) -> Option<Beginning> {
        lock(&self.begun).get(&id).cloned()
    }
    /// It is stored now, or gone.
    fn forget(&self, id: DraftId) {
        lock(&self.begun).remove(&id);
    }
    /// Something was attached to a draft that is not stored, or taken away.
    fn change_files(&self, id: DraftId, change: impl FnOnce(&mut Vec<DraftAttachment>)) {
        if let Some(b) = lock(&self.begun).get_mut(&id) {
            change(&mut b.files);
        }
    }

    /// A quote can be long, and it comes back with every save, the same as it left here.
    fn mark_clean(&self, quote: &Quote<'_>) {
        let id = self.hasher.hash_one(quote);
        let mut all = lock(&self.clean);
        if !all.contains(&id) {
            all.push_back(id);
        }
        while all.len() > CLEAN {
            all.pop_front();
        }
    }
    fn is_clean(&self, quote: &Quote<'_>) -> bool {
        lock(&self.clean).contains(&self.hasher.hash_one(quote))
    }
}

/// A quote, with everything that its cleaning depended on.
#[derive(Hash)]
struct Quote<'a> {
    html: &'a str,
    related: Option<MessageId>,
    secret: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Something was queued for these accounts.
fn nudge(s: &Session, accounts: impl IntoIterator<Item = AccountId>) {
    for id in accounts {
        // One that was removed meanwhile has nothing to do any more.
        if let Ok(a) = s.account(id) {
            a.operations_queued();
        }
    }
}

/// `compose.start`
pub(crate) async fn start(s: &Arc<Session>, req: ComposeReq) -> Result<Draft> {
    start::start(s, req.from).await
}

/// `drafts.get`
pub(crate) async fn draft_get(s: &Arc<Session>, req: DraftRef) -> Result<Draft> {
    drafts::get(s, req.draft_id).await
}

/// `drafts.save`
pub(crate) async fn draft_save(s: &Arc<Session>, req: SaveDraftReq) -> Result<SaveDraftRes> {
    drafts::save(s, req).await
}

/// `drafts.discard`
pub(crate) async fn draft_discard(s: &Arc<Session>, req: DraftRef) -> Result<ActionRes> {
    drafts::discard(s, req.draft_id).await
}

/// `drafts.attach`
pub(crate) async fn draft_attach(s: &Arc<Session>, req: AttachReq) -> Result<DraftAttachment> {
    files::attach(s, req).await
}

/// `drafts.detach`
pub(crate) async fn draft_detach(s: &Arc<Session>, req: DetachReq) -> Result<()> {
    files::detach(s, req).await
}

/// `templates.save`
pub(crate) async fn save_template(s: &Arc<Session>, req: Template) -> Result<Template> {
    templates::save(s, req).await
}

/// `templates.delete`
pub(crate) async fn delete_template(s: &Arc<Session>, req: TemplateRef) -> Result<()> {
    templates::delete(s, req.template_id).await
}
