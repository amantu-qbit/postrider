//! The copy of a draft for the user's own Drafts, with which any program can go on.

use super::{header, shown_header, written};
use crate::keys;
use crate::session::Session;
use crate::writing::secrets::{self, Outside};
use pr_mime::wire_address;
use pr_types::api::Draft;
use pr_types::{Error, ErrorKind, MessageHeaders, MessageSource, Result};
use std::sync::Arc;

pub(in crate::writing) struct Copy {
    /// Complete, with a Bcc line. Recipients that are no addresses yet are missing.
    pub message: Arc<dyn MessageSource>,
    /// Its header, with the real subject.
    pub headers: MessageHeaders,
}

/// `None` if nobody else may read it, and there is no key of the user's own to encrypt it with.
pub(in crate::writing) async fn copy(s: &Arc<Session>, draft: &Draft) -> Result<Option<Copy>> {
    let mut draft = draft.clone();
    for list in [&mut draft.to, &mut draft.cc, &mut draft.bcc] {
        // Somebody is still typing.
        list.retain(|a| wire_address(&a.email, true).is_ok());
    }
    let draft = &draft;
    let account = s.store.account(draft.account_id).await?;
    let own = account.identities.iter();
    // A sender that was deleted has to be replaced before the message is sent, but not before it is safe.
    let me = own
        .clone()
        .find(|i| i.id == draft.identity_id)
        .or_else(|| own.clone().find(|i| i.is_default));
    let mut me = me
        .cloned()
        .ok_or_else(|| Error::not_found("This account has no sender"))?;
    me.reply_to = me.reply_to.filter(|r| wire_address(r, true).is_ok());

    let is_open = !draft.encrypt
        && match secrets::check(s, draft, Outside::Everything { but_files: false }).await {
            Ok(()) => true,
            Err(e) if e.kind == ErrorKind::Crypto => false,
            Err(e) => return Err(e),
        };
    let inside = header(s, &me, draft, s.now()).await?;
    let mut entity = written(s, draft).await?.entity().await?;
    let outside = if is_open {
        inside.clone()
    } else {
        inside.without_subject()
    };
    if !is_open {
        entity = entity.with_header(&inside, Some(&outside))?;
        entity = match keys::protect_draft(s, &me, entity).await? {
            Some(e) => e,
            None => return Ok(None),
        };
    }
    let message = outside.own_copy(&draft.bcc, &entity)?;
    let headers = shown_header(&message, draft.subject.clone()).await?;
    Ok(Some(Copy {
        message: Arc::new(message),
        headers,
    }))
}
