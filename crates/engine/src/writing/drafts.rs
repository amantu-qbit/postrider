//! Keeping drafts: `drafts.get`, `drafts.save` and `drafts.discard`.
//!
//! The caller decides what the user has written, and the engine about everything it knows better: which files
//! there are, whether the original was encrypted, and what a server has.

use super::length::whole;
use super::original::Original;
use super::templates::one_line;
use super::{Beginning, Quote, files, nudge, people};
use crate::account::read;
use crate::compute::compute;
use crate::session::Session;
use pr_mime::{ComposeContext, clean_html, parse_part_path};
use pr_store::Changes;
use pr_types::api::{ActionRes, AppEvent, Draft, SaveDraftReq, SaveDraftRes};
use pr_types::{
    Address, DraftId, Error, ErrorKind, MessageId, PartRole, RemotePart, Result, TransferEncoding,
};
use std::collections::BTreeSet;
use std::sync::Arc;

/// `drafts.get`
pub(super) async fn get(s: &Arc<Session>, id: DraftId) -> Result<Draft> {
    let mut draft = s.store.draft(id).await?;
    // An older version of the program may have been less strict.
    clean(s, &mut draft).await?;
    let base = &s.options.resource_base;
    for a in &mut draft.attachments {
        a.preview_url = files::preview(base, id, a);
    }
    Ok(draft)
}

/// `drafts.save`
pub(super) async fn save(s: &Arc<Session>, req: SaveDraftReq) -> Result<SaveDraftRes> {
    let SaveDraftReq { mut draft, force } = req;
    let id = draft.id;
    people::sender(s, &draft).await?;
    draft.subject = one_line(&draft.subject);
    for a in draft
        .to
        .iter_mut()
        .chain(&mut draft.cc)
        .chain(&mut draft.bcc)
    {
        *a = Address {
            name: a.name.as_deref().map(one_line).filter(|n| !n.is_empty()),
            email: one_line(&a.email),
        };
    }

    let begun = s.writing.begun(id);
    // The attachments are here for the pictures in the text. The store has a list of its own.
    let known = match (stored(s, id).await?, &begun) {
        (Some(d), _) => Some((d.related, d.quote_encrypted, d.attachments)),
        (None, Some(b)) => Some((b.related, b.secret, b.files.clone())),
        (None, None) => None,
    };
    if let Some(known) = known {
        (draft.related, draft.quote_encrypted, draft.attachments) = known;
    } else if let Some(original) = draft.related {
        // It was begun a thousand drafts ago.
        draft.quote_encrypted |= was_encrypted(s, original).await;
    }
    let html = std::mem::take(&mut draft.html);
    draft.html = compute(move || whole(html)).await??;
    clean(s, &mut draft).await?;
    let me = s.clone();
    s.finish(async move { put(&me, draft, force, begun).await })
        .await
}

/// The new version takes the place of the old one, and everybody hears of it.
async fn put(
    s: &Arc<Session>,
    draft: Draft,
    force: bool,
    begun: Option<Beginning>,
) -> Result<SaveDraftRes> {
    let id = draft.id;
    let order = s.writing.order.lock().await;
    let before = stored(s, id).await?;
    let mut changes = Changes::default();
    if let Some(b) = &before
        && draft.encrypt
        && !b.encrypt
        && (force || b.rev == draft.rev)
    {
        // At once, and before anything else can fail: what is on the server can be read there. After it is
        // stored, this would count as the news that the new version may not be uploaded.
        changes = s.store.withdraw_draft(id).await?;
    }
    if let (None, Some(message)) = (&before, begun.and_then(|b| b.continues)) {
        match s.store.adopt_draft(id, message).await {
            Ok(c) => changes.merge(c),
            // It goes on as a draft of its own. It was a draft when it was opened, so if it is none any more
            // (`Invalid`), it has been sent or thrown away elsewhere.
            Err(e)
                if force
                    && matches!(
                        e.kind,
                        ErrorKind::NotFound | ErrorKind::Conflict | ErrorKind::Invalid
                    ) => {}
            Err(e) if matches!(e.kind, ErrorKind::NotFound | ErrorKind::Invalid) => {
                return Err(Error::conflict(
                    "This draft was changed or deleted in the meantime",
                ));
            }
            Err(e) => return Err(e),
        }
    }
    let account = draft.account_id;
    let saved = s.store.save_draft(draft, force).await;
    let accounts: BTreeSet<_> = before
        .map(|b| b.account_id)
        .into_iter()
        .chain([account])
        .collect();
    let done = saved.map(|(done, c)| {
        changes.merge(c);
        s.writing.forget(done.draft_id);
        done
    });
    drop(order);
    // Also after an error: a copy may have been withdrawn.
    s.tell(changes);
    nudge(s, accounts);
    let done = done?;
    s.writing.uploads.touch(done.draft_id);
    Ok(done)
}

/// `drafts.discard`
pub(super) async fn discard(s: &Arc<Session>, id: DraftId) -> Result<ActionRes> {
    let me = s.clone();
    s.finish(async move { throw_away(&me, id).await }).await
}

async fn throw_away(s: &Arc<Session>, id: DraftId) -> Result<ActionRes> {
    let _order = s.writing.order.lock().await;
    let Some(before) = stored(s, id).await? else {
        return give_back(s, id).await;
    };
    let (done, changes) = s.store.discard_draft(id).await?;
    s.writing.forget(id);
    s.writing.uploads.forget(id);
    s.tell(changes);
    nudge(s, [before.account_id]);
    // It can be open in another window.
    s.send(AppEvent::DraftChanged {
        draft_id: id,
        gone: true,
    });
    Ok(done)
}

/// A window is closed, and nothing in it was ever saved. Nobody needs its files any more. If it was to go on with what
/// another device has left on the server, that stays as it is: it was only looked at.
async fn give_back(s: &Session, id: DraftId) -> Result<ActionRes> {
    if let Some(begun) = s.writing.begun(id) {
        if begun.continues.is_none() {
            s.store.discard_draft(id).await?;
        } else {
            // After a save that has failed, the store may take the message for a part of this draft, and would throw
            // away both. The rest is gone after the next start.
            for a in &begun.files {
                s.store.detach(id, &a.id).await?;
            }
        }
        s.writing.forget(id);
    }
    s.writing.uploads.forget(id);
    Ok(ActionRes {
        undo: None,
        count: 0,
        error: None,
    })
}

/// The stored version. `None` if there is none that can be written.
pub(super) async fn stored(s: &Session, id: DraftId) -> Result<Option<Draft>> {
    match s.store.draft(id).await {
        Ok(d) => Ok(Some(d)),
        Err(e) if e.kind == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Whether this message was encrypted, for when nobody has taken note of it.
pub(super) async fn was_encrypted(s: &Arc<Session>, id: MessageId) -> bool {
    match Original::load(s, id).await {
        Ok(o) => o.is_private(),
        // As far as anybody can tell from the outside.
        Err(_) => s
            .store
            .message(id)
            .await
            .is_ok_and(|m| read::is_protected(&m.headers, &m.parts)),
    }
}

/// A text that belongs to no draft yet, cleaned.
pub(super) async fn cleaned(s: &Session, html: String) -> Result<String> {
    let options = s.options.clone();
    let work = move || {
        let context = ComposeContext {
            resource_base: &options.resource_base,
            ..ComposeContext::default()
        };
        Ok(clean_html(&whole(html)?, &context))
    };
    compute(work).await?
}

/// Clean the text and the quote of a draft.
pub(super) async fn clean(s: &Session, draft: &mut Draft) -> Result<()> {
    let quote = draft.quote_html.take().filter(|q| !q.trim().is_empty());
    let (related, secret) = (draft.related, draft.quote_encrypted);
    let is_clean = quote.as_deref().is_some_and(|html| {
        s.writing.is_clean(&Quote {
            html,
            related,
            secret,
        })
    });
    let options = s.options.clone();
    let (id, html, attachments) = (
        draft.id,
        std::mem::take(&mut draft.html),
        draft.attachments.clone(),
    );
    let (html, quote) = compute(move || {
        let base = &options.resource_base;
        let texts = [Some(html.as_str()), quote.as_deref()];
        let parts = related
            .map(|id| parts_in(texts.into_iter().flatten(), base, id))
            .unwrap_or_default();
        let context = ComposeContext {
            resource_base: base,
            draft_id: Some(id),
            attachments: &attachments,
            related: related.map(|id| (id, &parts[..])),
            images: None,
            encrypted: secret,
        };
        let own = clean_html(&html, &context);
        let quote = quote.map(|q| {
            if is_clean {
                q
            } else {
                clean_html(&q, &context)
            }
        });
        (own, quote)
    })
    .await?;
    if let Some(html) = quote.as_deref() {
        s.writing.mark_clean(&Quote {
            html,
            related,
            secret,
        });
    }
    (draft.html, draft.quote_html) = (html, quote);
    Ok(())
}

/// The parts of the original that a text shows. The original itself may be gone, or out of reach at the moment,
/// and that is no reason to take its pictures out of the draft. Whether they are pictures is looked at by those
/// who show or send them.
pub(super) fn parts_in<'a>(
    texts: impl Iterator<Item = &'a str>,
    base: &str,
    message: MessageId,
) -> Vec<RemotePart> {
    let prefix = format!("{base}/part/{message}/");
    let mut found = BTreeSet::new();
    for rest in texts.flat_map(|t| t.split(prefix.as_str()).skip(1)) {
        let end = rest
            .find(['"', '\'', '<', '>', ' ', '&', '?', '#'])
            .unwrap_or(rest.len());
        let part = rest.get(..end).unwrap_or_default();
        if let Some((_, part)) = parse_part_path(&format!("/part/{message}/{part}")) {
            found.insert(part);
        }
    }
    let picture = |id| RemotePart {
        id,
        mime: "image/png".to_owned(),
        charset: None,
        encoding: TransferEncoding::Identity,
        name: None,
        size: 0,
        content_id: None,
        role: PartRole::Inline,
        in_text: false,
        in_html: false,
    };
    found.into_iter().map(picture).collect()
}

#[cfg(test)]
mod tests;
