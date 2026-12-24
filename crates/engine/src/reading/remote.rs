//! What is fetched from addresses that a message contains.
//!
//! The request for a picture tells the sender that the message was read, when and from where. So none is
//! made unless the user has agreed: for this message, for its sender, or in the settings. Trusting a
//! sender means nothing for a message that only claims to be theirs, so it counts where the user's own
//! server has confirmed the sender, or never says anything about senders.
//!
//! The addresses in the text of a message are ours and carry a signature that only this session can make
//! ([`pr_mime::ImageKey`]), so a message cannot have us fetch something that was not in it as a picture.
//! Whether that is allowed is looked up again for each picture.

use super::attached::is_attached;
use super::decoded::{Decoded, decoded};
use super::latest::Latest;
use super::share::{Alone, Shared};
use super::{facts, letters};
use crate::session::Session;
use bytes::Bytes;
use pr_mime::ImageKey;
use pr_types::api::RemoteImages;
use pr_types::{Error, MessageId, Result};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::sync::Semaphore;

const AT_ONCE: usize = 6;
const MAX_PICTURE: usize = 10 << 20;
/// Kept so that scrolling, printing and opening a message again need no second request. Only in memory.
const KEEP: usize = 8 << 20;
/// Messages for which the user has asked for pictures.
const AGREED: usize = 500;

#[derive(Clone)]
pub(super) struct Picture {
    pub kind: &'static str,
    pub data: Bytes,
}

pub(super) struct Web {
    /// New at every start.
    key: [u8; 32],
    slots: Semaphore,
    under_way: Shared<String, Picture>,
    kept: Latest<String, Picture>,
    agreed: Mutex<VecDeque<MessageId>>,
    /// Answers in place of the web.
    #[cfg(test)]
    pub stand_in: Mutex<super::tests::StandIn>,
}

impl Default for Web {
    fn default() -> Self {
        Self {
            key: rand::random(),
            slots: Semaphore::new(AT_ONCE),
            under_way: Shared::default(),
            kept: Latest::new(KEEP),
            agreed: Mutex::default(),
            #[cfg(test)]
            stand_in: Mutex::default(),
        }
    }
}

impl Web {
    pub fn key(&self) -> [u8; 32] {
        self.key
    }

    /// The user wants to see the pictures of this message. Whoever shows it without them has no
    /// addresses to ask for, so there is no need to take this back.
    pub fn agree(&self, id: MessageId) {
        let mut list = self.agreed.lock().unwrap_or_else(PoisonError::into_inner);
        list.retain(|other| *other != id);
        if list.len() >= AGREED {
            list.pop_front();
        }
        list.push_back(id);
    }

    fn has_agreed(&self, id: MessageId) -> bool {
        self.agreed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(&id)
    }

    /// Drop the pictures.
    pub fn clear(&self) {
        self.kept.clear();
    }

    /// How much memory they need.
    #[cfg(test)]
    pub fn kept(&self) -> usize {
        self.kept.weight()
    }
}

/// Whether pictures from the web belong to this message without anybody asking for them.
pub(super) async fn is_allowed(s: &Arc<Session>, d: &Decoded) -> Result<bool> {
    if d.is_private() {
        return Ok(false);
    }
    let policy = s.settings().load_remote_images;
    if policy == RemoteImages::Always {
        // It would tell a spammer that the address is worth something.
        let m = s.store.message(s.reading.attached.outermost(d.id)).await?;
        return Ok(!facts::of(s, &m).await?.junk);
    }
    // Whoever has attached a message can have written any name into it.
    if is_attached(d.id) {
        return Ok(false);
    }
    let [from] = d.headers.from.as_slice() else {
        return Ok(false);
    };
    let known = s.store.senders(vec![from.email.clone()]).await?;
    let Some(sender) = known.first().filter(|s| !s.blocked) else {
        return Ok(false);
    };
    if !sender.allow_images
        && !(policy == RemoteImages::Contacts && (sender.saved || sender.written_to))
    {
        return Ok(false);
    }
    let server = letters::auth_server(s, d.account_id);
    let reports = server.is_some();
    let verdict = letters::verdict(server, &d.headers).await?;
    Ok(verdict.dmarc.unwrap_or(!reports))
}

/// The picture behind an address that starts with `/img/`. `None` if there is none, or if the message is
/// not allowed to have one at the moment.
pub(super) async fn picture(s: &Arc<Session>, path: &str) -> Option<Picture> {
    let web = &s.reading.web;
    let (id, url) = ImageKey(&web.key).verify(path)?;
    let d = decoded(s, id).await.ok()?;
    // Whatever the user has agreed to: what was in the encryption might be in the address, too.
    if d.is_private() || !(web.has_agreed(id) || is_allowed(s, &d).await.ok()?) {
        return None;
    }
    if let Some(known) = web.kept.get(&url) {
        return Some(known);
    }
    let (session, wanted, era) = (s.clone(), url.clone(), web.kept.era());
    let work = async move {
        let web = &session.reading.web;
        let _slot = web.slots.acquire().await.map_err(|_| not_shown())?;
        // It may have taken a while until it was its turn.
        if session.is_shut() {
            return Err(Error::locked("Postrider is locked"));
        }
        let data = fetch(&session, &wanted).await?;
        let kind = pr_mime::image_type(&data).ok_or_else(not_shown)?;
        let picture = Picture { kind, data };
        web.kept
            .put(wanted, picture.clone(), picture.data.len(), era);
        Ok(picture)
    };
    web.under_way
        .get(&s.tasks, url, Alone::Stop, work)
        .await
        .ok()
}

fn not_shown() -> Error {
    Error::invalid("This is not a picture")
}

#[cfg(not(test))]
async fn fetch(s: &Session, url: &str) -> Result<Bytes> {
    s.net().fetch_public(url, MAX_PICTURE).await
}

/// Leave a mailing list (RFC 8058).
#[cfg(not(test))]
pub(super) async fn one_click(s: &Session, url: &str) -> Result<()> {
    s.net().unsubscribe(url).await
}

// No test asks the real web for anything.
#[cfg(test)]
async fn fetch(s: &Session, url: &str) -> Result<Bytes> {
    super::tests::StandIn::ask(s, "GET", url, MAX_PICTURE).await
}

#[cfg(test)]
pub(super) async fn one_click(s: &Session, url: &str) -> Result<()> {
    super::tests::StandIn::ask(s, "POST", url, usize::MAX)
        .await
        .map(drop)
}
