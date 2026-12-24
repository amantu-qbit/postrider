//! The message that a draft answers, forwards or goes on with, as its reader gets it.
//!
//! What it says comes from [`reading::decoded`] and from nowhere else, so that an answer quotes what the user has
//! read, and goes to the people whom the author has written to.

pub(super) use crate::reading::Correspondents;

use super::drafts;
use super::spool::Spool;
use crate::reading::{self, Decoded, copy_part, copy_whole};
use crate::session::Session;
use pr_types::api::{CryptoScheme, Draft, SignatureState};
use pr_types::{
    AccountId, Error, ErrorKind, MessageHeaders, MessageId, MessageSource, RemotePart, Result,
    Timestamp,
};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWrite};

/// A picture in a text that is larger than this is none.
const MAX_PICTURE: u64 = 25 << 20;
/// For a single field of the header, of a message that is not here. Not all servers give a header alone.
const SMALL: u64 = 1 << 20;

#[derive(Clone)]
pub(super) struct Original {
    message: Arc<Decoded>,
    /// How to encrypt it if it is a draft of this device that lies in the trash, and nobody else may read that. The
    /// message that shows it says nothing about this.
    secret_draft: Option<CryptoScheme>,
}

impl Original {
    /// An error if it cannot be had this time. One that nobody can read is none, see [`Self::closed`].
    pub async fn load(s: &Arc<Session>, id: MessageId) -> Result<Self> {
        let message = reading::decoded(s, id).await?;
        let draft = match s.store.draft_of(id).await? {
            Some(draft) => drafts::stored(s, draft).await?,
            None => None,
        };
        let is_secret = |d: &Draft| {
            d.encrypt || d.quote_encrypted || d.attachments.iter().any(|a| a.was_encrypted)
        };
        Ok(Self {
            message,
            secret_draft: draft.filter(is_secret).map(|d| d.scheme),
        })
    }

    pub fn id(&self) -> MessageId {
        self.message.id
    }
    pub fn account_id(&self) -> AccountId {
        self.message.account_id
    }
    pub fn received_at(&self) -> Timestamp {
        self.message.received_at
    }
    /// As everybody on the way could read and change them.
    pub fn headers(&self) -> &MessageHeaders {
        &self.message.headers
    }
    pub fn people(&self) -> &Correspondents {
        &self.message.correspondents
    }
    /// It was encrypted, or has to be.
    pub fn is_private(&self) -> bool {
        self.message.is_private() || self.is_secret_draft()
    }
    /// It has to be encrypted, and is not yet.
    pub fn is_secret_draft(&self) -> bool {
        self.secret_draft.is_some()
    }
    pub fn is_signed(&self) -> bool {
        let state = self.message.security.signature;
        matches!(state, SignatureState::Trusted | SignatureState::Valid)
    }
    /// If it is signed or encrypted.
    pub fn scheme(&self) -> Option<CryptoScheme> {
        self.message.security.scheme.or(self.secret_draft)
    }
    pub fn subject(&self) -> &str {
        self.message.subject()
    }
    /// The subject, if it was only inside of the encryption.
    pub fn secret_subject(&self) -> Option<&str> {
        if self.is_secret_draft() {
            return Some(self.subject());
        }
        let subject = self.message.protected_subject.as_deref();
        subject.filter(|_| self.is_private())
    }
    /// Why nobody can read it.
    pub fn closed(&self) -> Option<Error> {
        let security = &self.message.security;
        if let Some(why) = &self.message.unreadable {
            return Some(why.clone());
        }
        (security.encrypted && !security.decrypted).then(|| {
            let why = security.problem.as_deref();
            Error::new(
                ErrorKind::Crypto,
                why.unwrap_or("This message is encrypted, and there is no key for it here"),
            )
        })
    }
    /// Its end is missing here, because it is very long.
    pub fn is_cut(&self) -> bool {
        self.message.truncated
    }
    pub fn text(&self) -> Option<&str> {
        self.message.text.as_deref()
    }
    /// As it came, not cleaned.
    pub fn html(&self) -> Option<&str> {
        self.message.html.as_deref()
    }
    pub fn calendar(&self) -> Option<&str> {
        self.message.calendar.as_deref()
    }
    pub fn parts(&self) -> &[RemotePart] {
        &self.message.parts
    }
    pub fn part(&self, id: &str) -> Option<&RemotePart> {
        self.message.part(id)
    }
    pub fn name_of(&self, p: &RemotePart) -> String {
        reading::file_name(p)
    }

    /// The content of a picture in the text. To read it afterwards takes neither a connection nor a processor.
    pub async fn source(&self, s: &Arc<Session>, p: &RemotePart) -> Result<Arc<dyn MessageSource>> {
        if p.size > MAX_PICTURE {
            return Err(Error::quota("This picture is too large to be quoted"));
        }
        // What was encrypted is never there.
        if let Some(file) = s.store.part(self.id(), &p.id).await? {
            return Ok(Arc::new(file));
        }
        let mut to = Spool::for_picture(s);
        let copied = copy_part(s, &self.message, p, &mut to).await;
        to.check()?;
        copied?;
        to.finish().await
    }

    pub async fn copy(
        &self,
        s: &Arc<Session>,
        p: &RemotePart,
        to: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<()> {
        copy_part(s, &self.message, p, to).await
    }

    /// The complete message, as it came.
    pub async fn copy_whole(
        &self,
        s: &Arc<Session>,
        to: &mut (dyn AsyncWrite + Send + Unpin),
    ) -> Result<()> {
        copy_whole(s, &s.store.message(self.id()).await?, to).await
    }

    /// Its raw header, with some of what follows. `None` if the message is not here and too large to be fetched
    /// only for this.
    pub async fn header(&self, s: &Arc<Session>) -> Result<Option<Vec<u8>>> {
        let mut start = Vec::new();
        if let Some(file) = s.store.raw(self.id()).await? {
            let reader = file.reader().await?;
            let read = reader.take(SMALL).read_to_end(&mut start).await;
            read.map_err(|e| {
                Error::storage("The message could not be read").with_detail(e.to_string())
            })?;
            return Ok(Some(start));
        }
        let sizes = self.parts().iter().map(|p| p.size);
        if sizes.fold(0, u64::saturating_add) > SMALL {
            return Ok(None);
        }
        self.copy_whole(s, &mut start).await?;
        Ok(Some(start))
    }
}
