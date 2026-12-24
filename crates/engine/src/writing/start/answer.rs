//! Answers, and messages that are forwarded.

use super::recipients::{MOST, Question, Recipients, has_list, list_address};
use super::taken::{Taken, or_forget, take};
use super::{Writer, empty, has_key, opening};
use crate::compute::compute;
use crate::session::Session;
use crate::writing::Beginning;
use crate::writing::files::{self, Copied};
use crate::writing::length::is_too_long;
use crate::writing::original::Original;
use crate::writing::people::Own;
use pr_mime::{ComposeContext, forward_subject, quote_forward, quote_reply, reply_subject};
use pr_types::api::{Account, Draft, DraftKind, Identity};
use pr_types::{Address, Error, ErrorKind, MessageId, PartRole, RemotePart, Result, ThreadId};
use std::sync::Arc;
use std::time::Duration;

/// For something that an answer can do without.
const PATIENCE: Duration = Duration::from_secs(5);

pub(super) async fn reply(s: &Arc<Session>, id: MessageId, all: bool) -> Result<Draft> {
    let (o, writer, thread) = begin(s, id).await?;
    let own = writer.own();
    let question = question(&o, &own);
    let list = if all && !o.is_private() {
        list(s, &o).await
    } else {
        None
    };
    if question.is_crowd(all) {
        return Err(Error::quota(format!(
            "This message went to more than {MOST} people, which is too many for one answer. Reply to its author \
             alone, or write a new message."
        )));
    }
    let Recipients { to, cc, bcc } = question.recipients(all, list);
    let me = question.sender().ok_or_else(no_sender)?;
    // Whoever cannot read the original can still answer it.
    let quote = if o.closed().is_none() {
        Some(quote(s, &o, quote_reply).await?)
    } else {
        None
    };
    let mut draft = answer(s, &writer, me, &o, thread).await?;
    draft.kind = if all {
        DraftKind::ReplyAll
    } else {
        DraftKind::Reply
    };
    draft.subject = reply_subject(o.subject());
    (draft.to, draft.cc, draft.bcc, draft.quote_html) = (to, cc, bcc, quote);
    Ok(draft)
}

/// The text of the message, with its files.
pub(super) async fn forward(s: &Arc<Session>, id: MessageId) -> Result<Draft> {
    let (o, writer, thread) = begin(s, id).await?;
    if o.closed().is_some() {
        let why = "This message cannot be read, so its text cannot be forwarded. Forward it as an attachment.";
        return Err(Error::new(ErrorKind::Unsupported, why));
    }
    if is_too_long(&o).await? {
        return Err(Error::quota(
            "This message is too long to be quoted. Forward it as an attachment.",
        ));
    }
    let own = writer.own();
    let me = question(&o, &own).sender().ok_or_else(no_sender)?;
    let quote = quote(s, &o, quote_forward).await?;
    let taken = files_of(s, &o, &quote);
    let mut draft = answer(s, &writer, me, &o, thread).await?;
    draft.kind = DraftKind::Forward;
    draft.subject = forward_subject(o.subject());
    draft.quote_html = Some(quote);
    draft.attachments = or_forget(s, draft.id, async {
        let mut files = take(s, draft.id, &o, taken, o.is_private()).await?;
        // Most programs send an invitation as another way to write the text, and it would be missing.
        if let Some(invitation) = o
            .calendar()
            .filter(|_| !files.iter().any(|a| a.mime == "text/calendar"))
        {
            let copy =
                files::written(s, "invite.ics", "text/calendar", invitation.as_bytes()).await?;
            let copy = Copied {
                was_encrypted: o.is_private(),
                ..copy
            };
            files.push(files::enter(s, draft.id, copy, None).await?);
        }
        Ok(files)
    })
    .await?;
    Ok(draft)
}

/// The complete message, as it came. One that is encrypted stays so.
pub(super) async fn enclose(s: &Arc<Session>, id: MessageId) -> Result<Draft> {
    let (o, writer, thread) = begin(s, id).await?;
    let own = writer.own();
    let me = question(&o, &own).sender().ok_or_else(no_sender)?;
    let mut draft = answer(s, &writer, me, &o, thread).await?;
    draft.kind = DraftKind::Forward;
    draft.subject = forward_subject(o.subject());
    // Whoever gets it without a key reads the name of the file.
    let name = o.headers().subject.trim();
    let name = if name.is_empty() {
        "message.eml".to_owned()
    } else {
        format!("{name}.eml")
    };
    draft.attachments = or_forget(s, draft.id, async {
        let copy = files::copy_whole(s, &o, &name).await?;
        Ok(vec![files::enter(s, draft.id, copy, None).await?])
    })
    .await?;
    Ok(draft)
}

/// What all of them begin with.
async fn begin(s: &Arc<Session>, id: MessageId) -> Result<(Original, Writer, ThreadId)> {
    let thread = async { Ok(s.store.message(id).await?.thread_id) };
    tokio::try_join!(Original::load(s, id), Writer::load(s), thread)
}

fn question<'a>(o: &'a Original, own: &'a Own<'a>) -> Question<'a> {
    let h = o.headers();
    let are_known = !(o.is_private() && o.people().protected);
    Question {
        own,
        people: o.people(),
        // Nothing protects this line. Whoever has added it to a message that was encrypted would get the answer.
        bcc: if are_known { &h.bcc } else { &[] },
        delivered_to: &h.delivered_to,
        account: o.account_id(),
    }
}

fn no_sender() -> Error {
    Error::invalid("This account has no sender")
}

/// A draft that goes on with the conversation of `o`. If that was encrypted, this is, too.
async fn answer(
    s: &Arc<Session>,
    writer: &Writer,
    (account, me): (&Account, &Identity),
    o: &Original,
    thread: ThreadId,
) -> Result<Draft> {
    let (draft, html) = tokio::join!(empty(s, &writer.settings, account, me), opening(s, me));
    let mut draft = Draft {
        related: Some(o.id()),
        thread_id: (account.id == o.account_id()).then_some(thread),
        html: html?,
        quote_encrypted: o.is_private(),
        ..draft?
    };
    if let Some(scheme) = o
        .scheme()
        .filter(|scheme| o.is_private() || has_key(me, *scheme))
    {
        draft.scheme = scheme;
        // Without a signature nobody could tell who has encrypted it.
        draft.sign = (o.is_private() || me.sign_by_default) && has_key(me, scheme);
        draft.encrypt = o.is_private();
    }
    let begun = Beginning {
        related: draft.related,
        secret: draft.quote_encrypted,
        ..Beginning::default()
    };
    s.writing.begin(draft.id, begun);
    Ok(draft)
}

type Quoting = fn(&pr_mime::Original<'_>, &ComposeContext<'_>) -> String;

async fn quote(s: &Session, o: &Original, quoting: Quoting) -> Result<String> {
    let (options, o) = (s.options.clone(), o.clone());
    let quote = compute(move || {
        let (people, h) = (o.people(), o.headers());
        let unknown = Address::new(None, "");
        let original = pr_mime::Original {
            from: people
                .from
                .first()
                .or(h.sender.as_ref())
                .unwrap_or(&unknown),
            to: people.to.get(..100).unwrap_or(&people.to),
            cc: people.cc.get(..100).unwrap_or(&people.cc),
            date: h.date.unwrap_or(o.received_at()),
            subject: o.subject(),
            text: o.text(),
            html: o.html(),
        };
        let context = ComposeContext {
            resource_base: &options.resource_base,
            related: Some((o.id(), o.parts())),
            encrypted: o.is_private(),
            ..ComposeContext::default()
        };
        quoting(&original, &context)
    });
    quote.await
}

/// What has to be attached so that nothing is missing: everything but the pictures that the quote shows.
fn files_of(s: &Session, o: &Original, quote: &str) -> Vec<Taken> {
    let shown = |p: &RemotePart| {
        let address = pr_mime::part_url(&s.options.resource_base, o.id(), &p.id);
        quote.contains(&format!("{address}\"")) || quote.contains(&format!("{address}/"))
    };
    let files = o
        .parts()
        .iter()
        .filter(|p| matches!(p.role, PartRole::Attachment | PartRole::Inline) && !shown(p));
    files.map(|p| Taken::file(&p.id)).collect()
}

/// The address of the mailing list, if the message does not show it anywhere else.
async fn list(s: &Arc<Session>, o: &Original) -> Option<Address> {
    let h = o.headers();
    let stands = h
        .list_id
        .as_deref()
        .is_some_and(|id| has_list(o.people(), id));
    if !h.list_post || !h.reply_to.is_empty() || stands {
        return None;
    }
    let header = tokio::time::timeout(PATIENCE, o.header(s))
        .await
        .ok()?
        .ok()??;
    list_address(&header)
}
