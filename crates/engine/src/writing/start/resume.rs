//! Beginning with a text that was written before: a message that was sent already, or a draft that another program
//! has left on the server.

use super::recipients::Question;
use super::taken::{Taken, or_forget, take};
use super::{EMPTY_LINE, Writer, empty, has_key};
use crate::compute::compute;
use crate::session::Session;
use crate::writing::continued::Continued;
use crate::writing::length::is_too_long;
use crate::writing::original::Original;
use crate::writing::{Beginning, drafts};
use pr_mime::{ComposeContext, split_draft, text_to_html};
use pr_store::StoredMessage;
use pr_types::api::{Account, Draft, DraftAttachment, DraftKind, Identity};
use pr_types::{Error, ErrorKind, Flags, MessageId, PartRole, RemotePart, Result, ThreadId};
use std::sync::Arc;

/// `EditAsNew`
pub(super) async fn again(s: &Arc<Session>, id: MessageId) -> Result<Draft> {
    if let Some(draft) = s.store.draft_of(id).await? {
        // It is in the trash. The next save takes it out of there, with everything that belongs to it.
        return drafts::get(s, draft).await;
    }
    let (o, writer) = tokio::try_join!(Original::load(s, id), Writer::load(s))?;
    let begun = Beginning {
        // Somebody may have been able to read it only because of the encryption. Its text is compared with this.
        related: o.is_private().then_some(id),
        secret: o.is_private(),
        ..Beginning::default()
    };
    written_before(s, &o, &writer, begun).await
}

/// `Continue`. The first save takes the place of the message. Until then nothing has happened to it.
pub(super) async fn go_on(s: &Arc<Session>, id: MessageId) -> Result<Draft> {
    if let Some(draft) = s.store.draft_of(id).await? {
        // It is one of ours.
        return drafts::get(s, draft).await;
    }
    let ((o, continued), writer, m) =
        tokio::try_join!(Continued::load(s, id), Writer::load(s), s.store.message(id))?;
    let h = o.headers();
    let answered = h.in_reply_to.first().or(h.references.last());
    let related = match answered {
        Some(message_id) => find(s, m.thread_id, message_id).await?,
        None => None,
    };
    // What the author of the draft has encrypted is a secret of theirs. One of somebody else can be in it if it
    // is an answer to something that was encrypted. Whether the other program has encrypted the draft says nothing
    // about that: many leave drafts on the server as they are.
    let secret = match &related {
        Some(r) => drafts::was_encrypted(s, r.id).await,
        // What it answers is not here, so nobody knows.
        None => {
            o.is_private()
                && (answered.is_some() || o.html().is_some_and(|h| h.contains("gmail_quote")))
        }
    };
    let begun = Beginning {
        related: related.as_ref().map(|r| r.id),
        secret,
        continues: Some(continued),
        ..Beginning::default()
    };
    let mut draft = written_before(s, &o, &writer, begun).await?;
    if related.is_some() {
        draft.kind = match (h.in_reply_to.is_empty(), draft.to.len() + draft.cc.len()) {
            (true, _) => DraftKind::Forward,
            (false, 0 | 1) => DraftKind::Reply,
            (false, _) => DraftKind::ReplyAll,
        };
    }
    (draft.thread_id, draft.on_server) = (Some(m.thread_id), true);
    Ok(draft)
}

/// The message with this Message-ID in the conversation.
async fn find(s: &Session, thread: ThreadId, message_id: &str) -> Result<Option<StoredMessage>> {
    let t = s.store.thread(thread).await?;
    let is_it = |m: &StoredMessage| {
        m.headers.message_id.as_deref() == Some(message_id) && !m.flags.contains(Flags::DRAFT)
    };
    Ok(t.messages.into_iter().find(is_it))
}

/// The text, taken apart, and what it needs from the message.
struct Text {
    html: String,
    quote: Option<String>,
    taken: Vec<Taken>,
}

/// Everything that the author has written, chosen and attached.
async fn written_before(
    s: &Arc<Session>,
    o: &Original,
    writer: &Writer,
    begun: Beginning,
) -> Result<Draft> {
    if let Some(why) = o.closed() {
        return Err(why);
    }
    if is_too_long(o).await? {
        return Err(Error::new(
            ErrorKind::Quota,
            "The text of this message is too long to be edited",
        ));
    }
    let h = o.headers();
    let own = writer.own();
    let asked = Question {
        own: &own,
        people: o.people(),
        bcc: &[],
        delivered_to: &h.delivered_to,
        account: o.account_id(),
    };
    let (account, me): (&Account, &Identity) = asked
        .sender()
        .ok_or_else(|| Error::invalid("This account has no sender"))?;
    let (options, original, secret) = (s.options.clone(), o.clone(), begun.secret);
    let text = compute(move || take_apart(&original, &options.resource_base, secret)).await?;

    let mut draft = empty(s, &writer.settings, account, me).await?;
    let (id, related) = (draft.id, begun.related);
    s.writing.begin(id, begun);
    let taken = take(s, id, o, text.taken, secret);
    let attachments = or_forget(s, id, taken).await?;
    let people = o.people();
    draft = Draft {
        related,
        quote_encrypted: secret,
        to: people.to.clone(),
        cc: people.cc.clone(),
        bcc: h.bcc.clone(),
        subject: o.subject().to_owned(),
        html: text.html,
        quote_html: text.quote,
        plain_text: o.html().is_none(),
        attachments,
        encrypt: o.is_private(),
        request_receipt: !h.disposition_notification_to.is_empty(),
        high_priority: h.high_priority,
        ..draft
    };
    if let Some(scheme) = o.scheme() {
        draft.scheme = scheme;
        draft.sign = (o.is_signed() || me.sign_by_default) && has_key(me, scheme);
    }
    Ok(draft)
}

fn take_apart(o: &Original, base: &str, encrypted: bool) -> Text {
    let html = match (o.html(), o.text()) {
        (Some(html), _) => html.to_owned(),
        (None, text) => text_to_html(text.unwrap_or_default()),
    };
    // As if they were attached already.
    let as_attached = |p: &RemotePart| DraftAttachment {
        id: p.id.clone(),
        name: String::new(),
        mime: p.mime.clone(),
        size: p.size,
        content_id: p.content_id.clone(),
        preview_url: None,
        was_encrypted: false,
    };
    let attached: Vec<DraftAttachment> = o
        .parts()
        .iter()
        .filter(|p| p.content_id.is_some())
        .map(as_attached)
        .collect();
    let context = ComposeContext {
        resource_base: base,
        attachments: &attached,
        encrypted,
        ..ComposeContext::default()
    };
    let (html, quote) = split_draft(&html, &context);
    // Otherwise the line end after a message would become a part of it, one more each time.
    let html = match html.trim() {
        "" => EMPTY_LINE.to_owned(),
        text => text.to_owned(),
    };
    let shown = |id: &str| {
        let name = format!("cid:{}\"", id.replace('&', "&amp;"));
        html.contains(&name) || quote.as_ref().is_some_and(|q| q.contains(&name))
    };
    let mut taken = Vec::new();
    for p in o.parts() {
        match p.content_id.as_deref().filter(|id| shown(id)) {
            Some(id) => taken.push(Taken {
                part: p.id.clone(),
                content_id: Some(id.to_owned()),
            }),
            None if matches!(p.role, PartRole::Attachment | PartRole::Inline) => {
                taken.push(Taken::file(&p.id))
            }
            None => {}
        }
    }
    Text { html, quote, taken }
}
